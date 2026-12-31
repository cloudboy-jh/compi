//! Pi's driver: its RPC mode (`pi --mode rpc`), one JSON object per line. Compi writes
//! commands (`get_state`, `prompt`, `abort`, `set_model`, …), each with an `id` that
//! Pi's `response` repeats; Pi writes those responses and its session's events as they
//! come (`message_update` deltas, `tool_execution_*`, and `agent_settled` once a run,
//! with its retries and steered prompts, is over).
//!
//! Pi opens its session at start: Compi lists its models and commands, reads its state
//! (the session, its file, model and thinking level) and puts a new session on the
//! user's picks. A saved session starts Pi on it (`--session-id`); the running Pi opens
//! another by its file (`switch_session`) or a new one (`new_session`), its messages
//! replayed (`get_messages`) unless Compi's transcript holds them. A prompt sent while a
//! run goes steers it (`streamingBehavior: "steer"`): Pi takes it before its next model
//! call and shows it as a user message then. Model and thinking level change at once
//! (`set_model`, `set_thinking_level`); Pi keeps them as its defaults.
//!
//! Pi never asks before it runs a tool, so its chats offer no permissions; its
//! extensions' dialogs (`extension_ui_request`) are questions. Its sessions are its files
//! (`<agent dir>/sessions/<folder key>/<time>_<session>.jsonl`), listed as Claude Code's
//! are (`claude::store`).
#[cfg(test)]
mod tests;

use super::claude::store::{self as files, Format};
use super::codex::items::diff_sides;
use super::launch::Arg;
use super::{Chat, Driver, Inner, Prompt, SessionsReply, Wire, head, now_ms, tail};
use compi_protocol::chat::{
    ChatAnswer, ChatAnswers, ChatChoice, ChatCommand, ChatDiff, ChatEntry, ChatEvent, ChatField,
    ChatHarness, ChatOption, ChatQuestion, ChatStatus, ChatTool, ChatToolStatus, ChatUsage,
    MAX_CHAT_DIFF_BYTES, MAX_CHAT_TOOL_INPUT_BYTES, MAX_CHAT_TOOL_OUTPUT_BYTES,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

/// Pi's driver, as the chat core calls it.
pub(super) const WIRE: Wire = Wire {
    // Pi never asks before it runs a tool.
    configured_approval: |_| None,
    launch_args: |inner, _| launch_args(inner),
    environment: |_| Vec::new(),
    start,
    handle: |_, inner, message| handle(inner, message),
    line: |_, _, _| {},
    session_with_first_prompt: false,
    prompt,
    // Pi takes prompts into a running run once it has started.
    steer: Some((can_steer, steer)),
    cancel,
    interrupt,
    answer: |_, _| Err("Pi never asks before it runs a tool".into()),
    answer_question,
    set_option: |_, inner, option, value| set_option(inner, option, value),
    list_sessions: |_, inner| list_sessions(inner),
    // Its files say each session's first prompt and last reply.
    fill_sessions: |_, _| {},
    switch_session: Some(switch_session),
    cancel_asks,
    forget_asks: |inner| inner.pi().asks.clear(),
    fail_pending: |inner| inner.pi().pending.clear(),
    forget_transcript: |inner| inner.pi().forget_transcript(),
};

/// Pi's session files: `<time>_<session>.jsonl`, a `session` header, then its entries
/// (`message`, `session_info` naming it, model and thinking level changes).
const FILES: Format = Format {
    store: "sessions",
    project: |key| key.starts_with("--") && key.ends_with("--"),
    id: |name| name.rsplit_once('_').map(|(_, id)| id),
    cwd: |entry| entry["cwd"].as_str().filter(|_| entry["type"] == "session"),
    titles: &[("session_info", "name")],
    prompt: |entry| message_text(entry, "user"),
    reply: |entry| message_text(entry, "assistant"),
};

/// What the Pi driver keeps of the running Pi and its session.
#[derive(Default)]
pub(super) struct Pi {
    next_request: u64,
    /// The commands Compi sent that Pi has not answered, by ID.
    pending: HashMap<String, Pending>,
    /// Extension dialogs Pi waits on, oldest first: the first shows.
    asks: VecDeque<Ask>,
    /// Prompts steered into the running run, in order, until Pi takes each.
    steering: VecDeque<Prompt>,
    models: Vec<Model>,
    /// The session's model, `provider/id`, and thinking level, with the levels the model
    /// takes.
    model: Option<String>,
    level: Option<String>,
    levels: Vec<String>,
    /// The session's file, as the running Pi names it: its folder holds the folder's
    /// sessions.
    session_file: Option<String>,
    /// The running Pi was started on a saved session.
    resumed: bool,
    /// Compi asked the running run to stop.
    interrupting: bool,
    /// How the latest reply ended (`stop`, `length`, `error`, `aborted`), and its error.
    stop: Option<String>,
    failure: Option<String>,
    /// The content blocks of the reply being streamed whose text came in deltas.
    streamed: HashSet<u64>,
    /// Every command written, for tests to read.
    #[cfg(test)]
    sent: Vec<Value>,
}

impl Pi {
    pub(super) fn current_level(&self) -> Option<&str> {
        self.level.as_deref()
    }

    pub(super) fn confirmed_level(&self, value: &str) -> bool {
        self.current_level() == Some(value) && self.levels.iter().any(|level| level == value)
    }

    /// The transcript was replaced: its entries are no longer where the driver saw them.
    fn forget_transcript(&mut self) {
        self.streamed.clear();
        self.steering.clear();
    }
}

impl Inner {
    /// The Pi driver's state; only a Pi chat has one.
    fn pi(&mut self) -> &mut Pi {
        match &mut self.driver {
            Driver::Pi(pi) => pi,
            _ => unreachable!("a Pi chat speaks Pi's RPC mode"),
        }
    }

    fn pi_state(&self) -> &Pi {
        match &self.driver {
            Driver::Pi(pi) => pi,
            _ => unreachable!("a Pi chat speaks Pi's RPC mode"),
        }
    }
}

/// What a command Compi sent was for.
enum Pending {
    Models,
    Commands,
    /// The session's state; while it opens, how.
    State(Option<Opening>),
    /// A resumed session's messages, replayed; then it goes on opening.
    Replay(Opening),
    /// The user's model for a new session.
    PickModel(String),
    /// Pi can clamp the previous model's effort when switching.
    AfterModel,
    /// The model's thinking levels; while the session opens, how.
    Levels(Option<Opening>),
    /// The user's thinking level for a new session.
    PickLevel(String),
    SetModel(String),
    SetLevel(String),
    Prompt,
    Steer,
    /// Another session, or a new one, in the running Pi.
    Switch(Opening),
    Stats,
    /// Commands whose answer changes nothing (`abort`).
    Quiet,
}

/// How a session opens: a new one takes the user's picks, a resumed one keeps its own
/// and replays its messages unless Compi's transcript holds them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Opening {
    New,
    Resumed,
}

/// An extension's dialog Pi waits on, by its request ID and kind (`select`, `confirm`,
/// `input`, `editor`).
struct Ask {
    request: String,
    method: String,
    shown: ChatQuestion,
}

/// A model Pi offers.
#[derive(Debug, Clone, PartialEq)]
struct Model {
    /// `provider/id`.
    value: String,
    name: String,
}

/// Pi's arguments: its RPC mode, the chat's note at the end of its system prompt, and a
/// saved session to open, by its ID.
fn launch_args(inner: &mut Inner) -> Vec<Arg> {
    let session = inner.state.session.clone();
    let pi = inner.pi();
    pi.resumed = session.is_some();
    pi.interrupting = false;
    pi.stop = None;
    pi.failure = None;
    pi.streamed.clear();
    pi.steering.clear();
    let mut args = vec![
        Arg::word("--mode"),
        Arg::word("rpc"),
        Arg::Note("--append-system-prompt"),
    ];
    if let Some(session) = session {
        args.extend([Arg::word("--session-id"), Arg::word(session)]);
    }
    args
}

/// Asks Pi for its models and commands; its state follows.
fn start(inner: &mut Inner) {
    request(inner, "get_available_models", json!({}), Pending::Models);
    request(inner, "get_commands", json!({}), Pending::Commands);
}

/// Writes `message`.
fn send(inner: &mut Inner, message: Value) {
    #[cfg(test)]
    inner.pi().sent.push(message.clone());
    inner.write(&message);
}

/// Sends command `kind` with `fields`, its answer going to `pending`.
fn request(inner: &mut Inner, kind: &str, fields: Value, pending: Pending) {
    let pi = inner.pi();
    pi.next_request += 1;
    let id = format!("compi-{}", pi.next_request);
    pi.pending.insert(id.clone(), pending);
    let mut command = Map::new();
    command.insert("id".into(), id.into());
    command.insert("type".into(), kind.into());
    if let Value::Object(fields) = fields {
        command.extend(fields);
    }
    send(inner, Value::Object(command));
}

/// One message from Pi: a command's answer or an event.
fn handle(inner: &mut Inner, message: Value) {
    match message["type"].as_str().unwrap_or_default() {
        "response" => response(inner, &message),
        "agent_start" => run_started(inner),
        "message_start" => message_start(inner, &message["message"]),
        "message_update" => message_update(inner, &message["assistantMessageEvent"]),
        "message_end" => message_end(inner, &message["message"]),
        "tool_execution_start" => tool_execution(inner, &message, None),
        "tool_execution_update" => {
            let output = result_text(&message["partialResult"]["content"]);
            tool_execution(inner, &message, Some(output));
        }
        "tool_execution_end" => tool_ended(
            inner,
            message["toolCallId"].as_str().unwrap_or_default(),
            message["toolName"].as_str().unwrap_or_default(),
            &message["result"],
            message["isError"].as_bool() == Some(true),
        ),
        "auto_retry_start" => {
            let error = message["errorMessage"]
                .as_str()
                .unwrap_or("The reply failed");
            inner.emit(ChatEvent::Entry {
                entry: ChatEntry::Error {
                    message: format!("{error} (retrying)"),
                },
            });
        }
        "agent_settled" => settled(inner),
        "thinking_level_changed" => {
            inner.pi().level = message["level"].as_str().map(str::to_owned);
            publish_options(inner);
        }
        "session_info_changed" => title(inner, message["name"].as_str()),
        "extension_ui_request" => dialog(inner, &message),
        "extension_error" => eprintln!(
            "compi-daemon: chat {}: a Pi extension failed: {}",
            inner.chat_id,
            message["error"].as_str().unwrap_or("unknown error")
        ),
        _ => {}
    }
}

fn response(inner: &mut Inner, message: &Value) {
    let Some(pending) = message["id"]
        .as_str()
        .and_then(|id| inner.pi().pending.remove(id))
    else {
        return;
    };
    let result = if message["success"].as_bool() == Some(true) {
        Ok(&message["data"])
    } else {
        Err(message["error"]
            .as_str()
            .filter(|error| !error.is_empty())
            .unwrap_or("unknown error")
            .to_owned())
    };
    let harness = ChatHarness::Pi.name();
    match (pending, result) {
        (Pending::Models, Ok(data)) => {
            inner.initialized = true;
            inner.pi().models = models(&data["models"]);
            let opening = if inner.pi().resumed {
                Opening::Resumed
            } else {
                Opening::New
            };
            request(inner, "get_state", json!({}), Pending::State(Some(opening)));
        }
        (Pending::Models | Pending::State(Some(_)) | Pending::AfterModel, Err(error)) => inner
            .emit(ChatEvent::Status {
                status: ChatStatus::Failed {
                    message: format!("{harness} didn't start: {error}"),
                },
            }),
        (Pending::Commands, Ok(data)) => {
            let commands = commands(&data["commands"]);
            if commands != inner.state.commands {
                inner.emit(ChatEvent::Commands { commands });
            }
        }
        (Pending::State(opening), Ok(data)) => state(inner, data, opening),
        (Pending::Replay(opening), result) => {
            match result {
                Ok(data) => replay(inner, &data["messages"]),
                Err(error) => eprintln!(
                    "compi-daemon: chat {} couldn't replay Pi's session: {error}",
                    inner.chat_id
                ),
            }
            opened(inner, opening);
        }
        (Pending::PickModel(model), result) => {
            if let Err(error) = result {
                eprintln!(
                    "compi-daemon: chat {} kept its model, not {model}: {error}",
                    inner.chat_id
                );
            }
            request(inner, "get_state", json!({}), Pending::AfterModel);
        }
        (Pending::AfterModel, Ok(data)) => {
            state(inner, data, None);
            request(
                inner,
                "get_available_thinking_levels",
                json!({}),
                Pending::Levels(Some(Opening::New)),
            );
        }
        (Pending::Levels(opening), result) => {
            inner.pi().levels = result
                .ok()
                .and_then(|data| data["levels"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|level| level.as_str().map(str::to_owned))
                .collect();
            let pi = inner.pi_state();
            let pick = inner.picks.thought_level.clone().filter(|level| {
                opening == Some(Opening::New)
                    && pi.level.as_ref() != Some(level)
                    && pi.levels.contains(level)
            });
            match (opening, pick) {
                (_, Some(level)) => request(
                    inner,
                    "set_thinking_level",
                    json!({ "level": level }),
                    Pending::PickLevel(level),
                ),
                (Some(_), None) => ready(inner),
                (None, None) => publish_options(inner),
            }
        }
        (Pending::PickLevel(level), result) => {
            if result.is_ok() {
                inner.pi().level = Some(level);
            }
            ready(inner);
        }
        (Pending::SetModel(model), Ok(_)) => {
            inner.pi().model = Some(model);
            publish_options(inner);
            // The model's levels, and the level Pi kept or clamped for it.
            request(
                inner,
                "get_available_thinking_levels",
                json!({}),
                Pending::Levels(None),
            );
            request(inner, "get_state", json!({}), Pending::State(None));
        }
        (Pending::SetLevel(level), Ok(_)) => {
            inner.pi().level = Some(level);
            publish_options(inner);
        }
        (Pending::SetModel(_) | Pending::SetLevel(_), Err(error)) => inner.emit(ChatEvent::Entry {
            entry: ChatEntry::Error {
                message: format!("{harness} didn't change the setting: {error}"),
            },
        }),
        // Pi turned the prompt down before it began (no model, no credentials).
        (Pending::Prompt, Err(error)) => {
            if inner.state.working() {
                inner.prompt_ended(Err(error));
            }
        }
        // The steered prompt waits its turn, first in line.
        (Pending::Steer, Err(_)) => {
            if let Some(prompt) = inner.pi().steering.pop_back() {
                inner.enqueue(prompt, true);
                inner.send_queued();
            }
        }
        (Pending::Switch(opening), Ok(data)) if data["cancelled"] != true => {
            request(inner, "get_state", json!({}), Pending::State(Some(opening)));
        }
        // Pi stayed on its session, which the chat shows again.
        (Pending::Switch(_), result) => {
            let error = result
                .err()
                .unwrap_or_else(|| "an extension cancelled it".into());
            inner.emit(ChatEvent::Entry {
                entry: ChatEntry::Error {
                    message: format!("Couldn't open the session: {error}"),
                },
            });
            request(
                inner,
                "get_state",
                json!({}),
                Pending::State(Some(Opening::Resumed)),
            );
        }
        (Pending::Stats, Ok(data)) => usage(inner, data),
        (Pending::State(None) | Pending::Commands | Pending::Stats | Pending::Quiet, _)
        | (Pending::Prompt | Pending::Steer, Ok(_)) => {}
    }
}

/// The models `get_available_models` lists: the ones Pi has credentials for.
fn models(models: &Value) -> Vec<Model> {
    models
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let value = model_value(model)?;
            let name = model["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map_or_else(|| value.clone(), str::to_owned);
            Some(Model { value, name })
        })
        .collect()
}

/// A model as Compi names it, `provider/id`; `None` for none, which Pi without
/// credentials reports as a model of provider `unknown`.
fn model_value(model: &Value) -> Option<String> {
    let provider = model["provider"].as_str().filter(|p| *p != "unknown")?;
    let id = model["id"].as_str()?;
    Some(format!("{provider}/{id}"))
}

/// Slash commands, as `get_commands` lists them: extensions', prompt templates and
/// skills.
fn commands(commands: &Value) -> Vec<ChatCommand> {
    commands
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|command| {
            Some(ChatCommand {
                name: command["name"].as_str()?.to_owned(),
                description: command["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                hint: None,
            })
        })
        .collect()
}

/// Pi's state: its session, the session's file, name, model and thinking level. While a
/// session opens, it goes on opening.
fn state(inner: &mut Inner, data: &Value, opening: Option<Opening>) {
    let pi = inner.pi();
    pi.session_file = data["sessionFile"].as_str().map(str::to_owned);
    pi.model = model_value(&data["model"]);
    pi.level = data["thinkingLevel"].as_str().map(str::to_owned);
    if let Some(session) = data["sessionId"].as_str()
        && inner.state.session.as_deref() != Some(session)
    {
        inner.emit(ChatEvent::Session {
            session: Some(session.to_owned()),
        });
        inner.save_thread(false);
    }
    title(inner, data["sessionName"].as_str());
    publish_options(inner);
    let Some(opening) = opening else {
        return;
    };
    inner.end_thought();
    inner.prompted_with = None;
    if opening == Opening::Resumed && !inner.skip_replay {
        request(inner, "get_messages", json!({}), Pending::Replay(opening));
    } else {
        opened(inner, opening);
    }
}

/// The session's name, when Pi has one.
fn title(inner: &mut Inner, name: Option<&str>) {
    if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty())
        && inner.state.title.as_deref() != Some(name)
    {
        inner.emit(ChatEvent::Title {
            title: Some(name.to_owned()),
        });
    }
}

/// The session is open: a new one gets the user's model when Pi lists it, then the
/// model's thinking levels follow.
fn opened(inner: &mut Inner, opening: Opening) {
    let pi = inner.pi_state();
    let pick = inner.picks.model.clone().filter(|model| {
        opening == Opening::New
            && pi.model.as_ref() != Some(model)
            && pi.models.iter().any(|offered| offered.value == *model)
    });
    match pick.as_deref().and_then(|model| model.split_once('/')) {
        Some((provider, id)) => {
            let fields = json!({ "provider": provider, "modelId": id });
            let model = pick.clone().expect("picked");
            request(inner, "set_model", fields, Pending::PickModel(model));
        }
        None => request(
            inner,
            "get_available_thinking_levels",
            json!({}),
            Pending::Levels(Some(opening)),
        ),
    }
}

/// The session is ready for prompts.
fn ready(inner: &mut Inner) {
    publish_options(inner);
    inner.skip_replay = false;
    inner.emit(ChatEvent::Status {
        status: ChatStatus::Ready,
    });
    inner.send_queued();
}

/// A thinking level as people read it.
fn level_name(level: &str) -> String {
    match level {
        "xhigh" => "Extra high".to_owned(),
        other => {
            let mut chars = other.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        }
    }
}

/// The session's settings: the model, and its thinking level when it thinks.
fn options(pi: &Pi) -> Vec<ChatOption> {
    let choice = |value: &str, name: &str| ChatChoice {
        value: value.to_owned(),
        name: name.to_owned(),
        description: None,
        group: None,
    };
    let mut options = Vec::new();
    if let Some(model) = &pi.model {
        let mut choices: Vec<ChatChoice> = pi
            .models
            .iter()
            .map(|offered| choice(&offered.value, &offered.name))
            .collect();
        if !choices.iter().any(|offered| offered.value == *model) {
            choices.push(choice(model, model));
        }
        options.push(ChatOption {
            id: "model".into(),
            name: "Model".into(),
            category: Some("model".into()),
            current: model.clone(),
            choices,
        });
    }
    // A model that does not think offers `off` alone.
    if pi.levels.len() > 1 {
        let current = pi.level.clone().unwrap_or_else(|| pi.levels[0].clone());
        let mut choices: Vec<ChatChoice> = pi
            .levels
            .iter()
            .map(|level| choice(level, &level_name(level)))
            .collect();
        if !choices.iter().any(|offered| offered.value == current) {
            choices.push(choice(&current, &level_name(&current)));
        }
        options.push(ChatOption {
            id: "thought_level".into(),
            name: "Thinking".into(),
            category: Some("thought_level".into()),
            current,
            choices,
        });
    }
    options
}

fn publish_options(inner: &mut Inner) {
    let options = options(inner.pi_state());
    if options != inner.state.options {
        inner.emit(ChatEvent::Options { options });
    }
}

/// Sets `option` to `value`, one of its choices, at once.
fn set_option(inner: &mut Inner, option: String, value: String) -> Result<(), String> {
    match option.as_str() {
        "model" => {
            let Some((provider, id)) = value.split_once('/') else {
                return Err(format!("{value} names no provider"));
            };
            let fields = json!({ "provider": provider, "modelId": id });
            request(inner, "set_model", fields, Pending::SetModel(value));
        }
        "thought_level" => {
            let fields = json!({ "level": value });
            request(
                inner,
                "set_thinking_level",
                fields,
                Pending::SetLevel(value),
            );
        }
        _ => return Err(format!("the harness has no setting {option}")),
    }
    Ok(())
}

/// A prompt as `prompt` takes it: its text with the attached files' paths, and its
/// images.
fn prompt_fields(prompt: &Prompt) -> Value {
    let mut text = prompt.text.clone();
    if !prompt.files.is_empty() {
        if !text.trim().is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&prompt.files.join("\n"));
    }
    let mut fields = json!({ "message": text });
    if !prompt.images.is_empty() {
        fields["images"] = prompt
            .images
            .iter()
            .map(|image| json!({ "type": "image", "data": image.data, "mimeType": image.mime }))
            .collect();
    }
    fields
}

/// Starts a run on `prompt`.
fn prompt(inner: &mut Inner, prompt: &Prompt) {
    let pi = inner.pi();
    pi.interrupting = false;
    pi.stop = None;
    pi.failure = None;
    request(inner, "prompt", prompt_fields(prompt), Pending::Prompt);
}

/// Whether Pi takes a prompt into the running run: once it answered.
fn can_steer(inner: &Inner) -> bool {
    inner.initialized
}

/// Hands `prompt` to the running run, which takes it before its next model call; the
/// transcript shows it then.
fn steer(inner: &mut Inner, _: &str, prompt: Prompt) -> Result<(), String> {
    let mut fields = prompt_fields(&prompt);
    fields["streamingBehavior"] = "steer".into();
    inner.pi().steering.push_back(prompt);
    request(inner, "prompt", fields, Pending::Steer);
    Ok(())
}

/// Stops the running run: its open dialogs are cancelled.
fn cancel(inner: &mut Inner) {
    inner.pi().interrupting = true;
    inner.cancel_requests();
    interrupt(inner);
}

/// Asks Pi to stop the running run.
fn interrupt(inner: &mut Inner) {
    request(inner, "abort", json!({}), Pending::Quiet);
}

/// A run began; one Pi began by itself (an extension's) shows as working.
fn run_started(inner: &mut Inner) {
    if inner.initialized && inner.state.status == ChatStatus::Ready {
        let since_ms = now_ms();
        inner.unseen = None;
        inner.activity_ms = since_ms;
        inner.emit(ChatEvent::Status {
            status: ChatStatus::Working { since_ms },
        });
    }
}

/// A message begins: a steered prompt Pi takes now shows; a reply starts streaming.
fn message_start(inner: &mut Inner, message: &Value) {
    match message["role"].as_str() {
        Some("user") if inner.state.working() => {
            if let Some(prompt) = inner.pi().steering.pop_front() {
                inner.end_thought();
                inner.activity_ms = now_ms();
                inner.push_prompt(&prompt);
            }
        }
        Some("assistant") => inner.pi().streamed.clear(),
        _ => {}
    }
}

/// One event of the reply being streamed: text, reasoning, or a whole tool call.
fn message_update(inner: &mut Inner, event: &Value) {
    let index = event["contentIndex"].as_u64().unwrap_or_default();
    let delta = event["delta"].as_str().unwrap_or_default();
    match event["type"].as_str() {
        Some("text_delta") => {
            inner.pi().streamed.insert(index);
            reply_text(inner, delta);
        }
        Some("thinking_delta") => {
            inner.pi().streamed.insert(index);
            thought_text(inner, delta, now_ms(), None);
        }
        Some("toolcall_end") => tool_called(inner, &event["toolCall"]),
        _ => {}
    }
}

/// Reply text: onto the reply being shown, else a new one; a thought before it ends.
fn reply_text(inner: &mut Inner, text: &str) {
    if text.is_empty() {
        return;
    }
    inner.end_thought();
    inner.activity_ms = now_ms();
    inner.append(
        text.to_owned(),
        |text| ChatEntry::Agent { text },
        |last| matches!(last, ChatEntry::Agent { .. }),
    );
}

/// Reasoning: onto the thought still streaming, else a new one begun at `started_ms`
/// (and ended at `ended_ms`, for one a session replays).
fn thought_text(inner: &mut Inner, text: &str, started_ms: u64, ended_ms: Option<u64>) {
    if text.trim().is_empty() {
        return;
    }
    if ended_ms.is_some() {
        inner.emit(ChatEvent::Entry {
            entry: ChatEntry::Thought {
                text: text.to_owned(),
                started_ms,
                ended_ms,
            },
        });
        return;
    }
    inner.append(
        text.to_owned(),
        |text| ChatEntry::Thought {
            text,
            started_ms,
            ended_ms: None,
        },
        |last| matches!(last, ChatEntry::Thought { ended_ms: None, .. }),
    );
}

/// The reply finished: its text and reasoning that did not stream show whole, its tool
/// calls get their cards, and how it ended is kept for the run's end.
fn message_end(inner: &mut Inner, message: &Value) {
    if message["role"] != "assistant" {
        return;
    }
    for (index, block) in message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let streamed = inner.pi_state().streamed.contains(&(index as u64));
        match block["type"].as_str() {
            Some("text") if !streamed => {
                reply_text(inner, block["text"].as_str().unwrap_or_default());
            }
            Some("thinking") if !streamed => {
                let text = block["thinking"].as_str().unwrap_or_default();
                thought_text(inner, text, now_ms(), None);
            }
            // A call `toolcall_end` did not show.
            Some("toolCall")
                if block["id"]
                    .as_str()
                    .is_some_and(|id| !inner.tools.contains_key(id)) =>
            {
                tool_called(inner, block);
            }
            _ => {}
        }
    }
    let pi = inner.pi();
    pi.streamed.clear();
    pi.stop = message["stopReason"].as_str().map(str::to_owned);
    pi.failure = message["errorMessage"].as_str().map(str::to_owned);
}

/// The model called a tool: its card, waiting to run.
fn tool_called(inner: &mut Inner, call: &Value) {
    let Some(id) = call["id"].as_str() else {
        return;
    };
    let mut tool = inner.tool_call(id);
    describe(
        &mut tool,
        call["name"].as_str().unwrap_or_default(),
        &call["arguments"],
    );
    inner.end_thought();
    inner.activity_ms = now_ms();
    inner.put_tool(tool);
}

/// A tool runs, with its output so far when `output` says.
fn tool_execution(inner: &mut Inner, event: &Value, output: Option<Option<String>>) {
    let Some(id) = event["toolCallId"].as_str() else {
        return;
    };
    let mut tool = inner.tool_call(id);
    if tool.name.is_none() {
        let name = event["toolName"].as_str().unwrap_or_default();
        describe(&mut tool, name, &event["args"]);
    }
    tool.status = ChatToolStatus::Running;
    if let Some(Some(output)) = output {
        tool.output = Some(tail(output, MAX_CHAT_TOOL_OUTPUT_BYTES));
    }
    inner.end_thought();
    inner.put_tool(tool);
}

/// A tool finished with `result` (its content and details): its output, and an edit's
/// changes as Pi's patch shows them. One the user's stop ended is stopped.
fn tool_ended(inner: &mut Inner, id: &str, name: &str, result: &Value, failed: bool) {
    if id.is_empty() {
        return;
    }
    let mut tool = inner.tool_call(id);
    if tool.name.is_none() {
        describe(&mut tool, name, &Value::Null);
    }
    tool.status = match (failed, inner.pi_state().interrupting) {
        (false, _) => ChatToolStatus::Completed,
        (true, true) => ChatToolStatus::Stopped,
        (true, false) => ChatToolStatus::Failed,
    };
    tool.ended_ms = Some(now_ms());
    if let Some(output) = result_text(&result["content"]) {
        tool.output = Some(tail(output, MAX_CHAT_TOOL_OUTPUT_BYTES));
    }
    if let (Some(patch), Some(path)) = (
        result["details"]["patch"].as_str(),
        tool.locations.first().cloned(),
    ) && let Some((old, new)) = diff_sides(patch)
    {
        let side = |text: String| (text.len() <= MAX_CHAT_DIFF_BYTES).then_some(text);
        tool.diffs = vec![ChatDiff {
            path,
            old_text: side(old),
            new_text: side(new),
        }];
    }
    inner.put_tool(tool);
}

/// A tool result's text: its text blocks, an image noted as one; `None` when empty.
fn result_text(content: &Value) -> Option<String> {
    let text = content
        .as_array()?
        .iter()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => block["text"].as_str().map(str::to_owned),
            Some("image") => Some("[image]".to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

/// Fills in a Pi tool call as the transcript shows it: its name, kind, title, input, the
/// file it works on, and an edit's or write's changes.
fn describe(tool: &mut ChatTool, name: &str, input: &Value) {
    tool.name = Some(name.to_owned());
    tool.kind = match name {
        "bash" => "execute",
        "read" => "read",
        "edit" | "write" => "edit",
        "grep" | "find" | "ls" => "search",
        _ => "other",
    }
    .to_owned();
    let field = |key: &str| {
        input[key]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let path = field("path");
    tool.title = match name {
        "bash" => field("command").map(str::to_owned),
        "read" => path.map(|path| format!("Read {path}")),
        "edit" => path.map(|path| format!("Edit {path}")),
        "write" => path.map(|path| format!("Write {path}")),
        "grep" => field("pattern").map(|pattern| format!("Grep {pattern}")),
        "find" => field("pattern").map(|pattern| format!("Find {pattern}")),
        "ls" => Some(format!("List {}", path.unwrap_or("."))),
        _ => None,
    }
    .unwrap_or_else(|| name.to_owned());
    if input.is_null() {
        return;
    }
    let text = serde_json::to_string_pretty(input).unwrap_or_default();
    tool.input = Some(head(text, MAX_CHAT_TOOL_INPUT_BYTES));
    tool.locations = path.map(str::to_owned).into_iter().collect();
    let (Some(path), true) = (path, tool.diffs.is_empty()) else {
        return;
    };
    let side = |text: &Value| {
        text.as_str()
            .filter(|text| text.len() <= MAX_CHAT_DIFF_BYTES)
            .map(str::to_owned)
    };
    let diff = |old: &Value, new: &Value| ChatDiff {
        path: path.to_owned(),
        old_text: side(old),
        new_text: side(new),
    };
    tool.diffs = match name {
        // Older Pis edit one block at a time.
        "edit" if input["edits"].is_array() => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|edit| diff(&edit["oldText"], &edit["newText"]))
            .collect(),
        "edit" => vec![diff(&input["oldText"], &input["newText"])],
        "write" => vec![diff(&Value::Null, &input["content"])],
        _ => Vec::new(),
    };
}

/// The run is over, its retries and steered prompts too: it ended as its last reply did,
/// or stopped. Steered prompts Pi did not take wait their turn, first in line; the
/// session's usage follows.
fn settled(inner: &mut Inner) {
    let pi = inner.pi();
    let interrupting = std::mem::take(&mut pi.interrupting);
    let stop = pi.stop.take();
    let failure = pi.failure.take();
    let untaken: Vec<Prompt> = pi.steering.drain(..).collect();
    pi.streamed.clear();
    for prompt in untaken.into_iter().rev() {
        inner.enqueue(prompt, true);
    }
    if inner.state.working() {
        let reason = |reason: &str| Ok(json!({ "stopReason": reason }));
        let result = match stop.as_deref() {
            _ if interrupting => reason("cancelled"),
            Some("aborted") => reason("cancelled"),
            Some("error") => Err(failure.unwrap_or_else(|| "The reply failed.".to_owned())),
            Some("length") => reason("max_tokens"),
            _ => reason("end_turn"),
        };
        inner.prompt_ended(result);
    } else {
        inner.send_queued();
    }
    request(inner, "get_session_stats", json!({}), Pending::Stats);
}

/// Context use and cost, from `get_session_stats`; the context's tokens are unknown
/// right after a compaction, so the last known stay.
fn usage(inner: &mut Inner, data: &Value) {
    let context = &data["contextUsage"];
    let Some(size) = context["contextWindow"].as_u64().filter(|size| *size > 0) else {
        return;
    };
    let used = context["tokens"]
        .as_u64()
        .or_else(|| inner.state.usage.as_ref().map(|usage| usage.used))
        .unwrap_or_default();
    let usage = ChatUsage {
        used,
        size,
        cost: data["cost"].as_f64(),
        currency: data["cost"].is_number().then(|| "USD".to_owned()),
    };
    if inner.state.usage.as_ref() != Some(&usage) {
        inner.emit(ChatEvent::Usage { usage: Some(usage) });
    }
}

/// An extension asks through Pi: a dialog (`select`, `confirm`, `input`, `editor`) is a
/// question; the rest (notices, status, titles) shows nothing.
fn dialog(inner: &mut Inner, request: &Value) {
    let (Some(id), Some(method)) = (request["id"].as_str(), request["method"].as_str()) else {
        return;
    };
    let title = request["title"].as_str().unwrap_or("Pi asks").to_owned();
    let choice = |value: &str| ChatChoice {
        value: value.to_owned(),
        name: value.to_owned(),
        description: None,
        group: None,
    };
    let choices = match method {
        "select" => request["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| option.as_str().map(choice))
            .collect(),
        "confirm" => vec![choice("Yes"), choice("No")],
        "input" | "editor" => Vec::new(),
        _ => return,
    };
    let message = match request["message"].as_str().filter(|text| !text.is_empty()) {
        Some(message) => format!("{title}\n\n{message}"),
        None => title.clone(),
    };
    let shown = ChatQuestion {
        id: super::metadata::next_id(),
        message,
        fields: vec![ChatField {
            key: "value".into(),
            title,
            choices,
            multi: false,
            other: false,
            required: true,
        }],
    };
    inner.pi().asks.push_back(Ask {
        request: id.to_owned(),
        method: method.to_owned(),
        shown,
    });
    show_ask(inner);
}

/// Shows the first dialog Pi waits on, unless it shows.
fn show_ask(inner: &mut Inner) {
    let Some(question) = inner.pi().asks.front().map(|ask| ask.shown.clone()) else {
        return;
    };
    if inner.state.question.as_ref() != Some(&question) {
        inner.emit(ChatEvent::Question {
            question: Some(question),
        });
    }
}

/// Answers the dialog that shows; `None` cancels it. The next one waiting shows.
fn answer_question(inner: &mut Inner, answers: Option<ChatAnswers>) -> Result<(), String> {
    let Some(ask) = inner.pi().asks.pop_front() else {
        return Err("that question was already answered".into());
    };
    let answer = answers.and_then(|mut answers| answers.remove("value"));
    let value = match answer {
        Some(ChatAnswer::Choices { values }) => values.into_iter().next(),
        Some(ChatAnswer::Text { text }) => Some(text),
        None => None,
    };
    let mut response = json!({ "type": "extension_ui_response", "id": ask.request });
    match (ask.method.as_str(), value) {
        ("confirm", Some(value)) => response["confirmed"] = (value == "Yes").into(),
        (_, Some(value)) => response["value"] = value.into(),
        (_, None) => response["cancelled"] = true.into(),
    }
    send(inner, response);
    inner.emit(ChatEvent::Question { question: None });
    show_ask(inner);
    Ok(())
}

/// Cancels every dialog Pi waits on.
fn cancel_asks(inner: &mut Inner) {
    let asks: Vec<Ask> = inner.pi().asks.drain(..).collect();
    for ask in asks {
        send(
            inner,
            json!({ "type": "extension_ui_response", "id": ask.request, "cancelled": true }),
        );
    }
}

/// A session Pi replays (`get_messages`): its prompts, replies, reasoning and tool calls
/// with their results.
fn replay(inner: &mut Inner, messages: &Value) {
    for message in messages.as_array().into_iter().flatten() {
        let at = message["timestamp"].as_u64().unwrap_or_else(now_ms);
        match message["role"].as_str() {
            Some("user") => {
                if let Some(text) = files::text(&message["content"]) {
                    inner.emit(ChatEvent::Entry {
                        entry: ChatEntry::User {
                            text,
                            files: Vec::new(),
                            images: Vec::new(),
                            sent_ms: None,
                            ended_ms: None,
                        },
                    });
                }
            }
            Some("assistant") => {
                for block in message["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("thinking") => {
                            let text = block["thinking"].as_str().unwrap_or_default();
                            thought_text(inner, text, at, Some(at));
                        }
                        Some("text") => {
                            reply_text(inner, block["text"].as_str().unwrap_or_default())
                        }
                        Some("toolCall") => tool_called(inner, block),
                        _ => {}
                    }
                }
            }
            Some("toolResult") => tool_ended(
                inner,
                message["toolCallId"].as_str().unwrap_or_default(),
                message["toolName"].as_str().unwrap_or_default(),
                message,
                message["isError"].as_bool() == Some(true),
            ),
            _ => {}
        }
    }
    if inner.thread.is_none() && !inner.state.entries.is_empty() {
        inner.start_thread();
    }
}

/// A session file's message text of `role`, when the entry is one.
fn message_text(entry: &Value, role: &str) -> Option<String> {
    let message = &entry["message"];
    if entry["type"] != "message" || message["role"] != role {
        return None;
    }
    files::text(&message["content"])
}

/// The folder holding `path`, a Windows or a Linux path.
fn parent_folder(path: &str) -> Option<&str> {
    path.rfind(['/', '\\'])
        .map(|end| &path[..end])
        .filter(|parent| !parent.is_empty())
}

/// The active file locates Pi's own store, including a custom agent directory.
fn sessions_folder(inner: &Inner) -> Result<&str, String> {
    inner
        .pi_state()
        .session_file
        .as_deref()
        .and_then(parent_folder)
        .ok_or_else(|| {
            format!(
                "{} didn't say where it keeps its sessions",
                ChatHarness::Pi.name()
            )
        })
}

fn list_sessions(inner: &Inner) -> Result<SessionsReply, String> {
    let folder =
        files::reachable(&inner.agent_environment(), sessions_folder(inner)?).ok_or_else(|| {
            format!(
                "{}'s sessions can't be read from here",
                ChatHarness::Pi.name()
            )
        })?;
    files::list_sessions(ChatHarness::Pi, folder, inner.agent_folder(), &FILES)
}

pub(super) fn export_entries(chat: &Chat, session: &str) -> Result<Vec<ChatEntry>, String> {
    let (environment, folder) = {
        let inner = chat.lock();
        (
            inner.agent_environment(),
            sessions_folder(&inner)?.to_owned(),
        )
    };
    let current = files::reachable(&environment, &folder).ok_or_else(|| {
        format!(
            "{}'s sessions can't be read from here",
            ChatHarness::Pi.name()
        )
    })?;
    let path = files::session_file(&current, &FILES, session)?;
    super::saved::export_entries(&path)
}

/// The file of session `session` beside the running session's, as Pi names it.
fn session_path(inner: &Inner, session: &str) -> Option<String> {
    let file = inner.pi_state().session_file.as_deref()?;
    let folder = parent_folder(file)?;
    let reachable = files::reachable(&inner.agent_environment(), folder)?;
    let suffix = format!("_{session}.jsonl");
    let name = std::fs::read_dir(reachable)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .find(|name| name.ends_with(&suffix))?;
    let separator = if files::is_windows_path(folder) {
        '\\'
    } else {
        '/'
    };
    Some(format!("{folder}{separator}{name}"))
}

/// Opens `session`, or a new session, in the running Pi.
fn switch_session(_: &Chat, inner: &mut Inner, session: Option<String>) {
    let pi = inner.pi();
    pi.interrupting = false;
    pi.stop = None;
    pi.failure = None;
    let Some(session) = session else {
        request(
            inner,
            "new_session",
            json!({}),
            Pending::Switch(Opening::New),
        );
        return;
    };
    match session_path(inner, &session) {
        Some(path) => request(
            inner,
            "switch_session",
            json!({ "sessionPath": path }),
            Pending::Switch(Opening::Resumed),
        ),
        None => {
            inner.emit(ChatEvent::Entry {
                entry: ChatEntry::Error {
                    message: format!(
                        "{} has no session {session} in this folder",
                        ChatHarness::Pi.name()
                    ),
                },
            });
            request(
                inner,
                "get_state",
                json!({}),
                Pending::State(Some(Opening::Resumed)),
            );
        }
    }
}

#[test]
fn export_finds_pis_timestamped_session_only_in_its_store() {
    let root = std::env::temp_dir().join(format!("compi-pi-export-{}", std::process::id()));
    let store = root.join("sessions");
    let project = store.join("--gone--");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("time_other.jsonl"), [
        r#"{"type":"session","id":"other","cwd":"/gone"}"#,
        r#"{"type":"message","id":"u","parentId":null,"message":{"role":"user","content":"first"}}"#,
        r#"{"type":"message","id":"a","parentId":"u","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
    ].join("\n")).unwrap();
    let chat = Chat {
        content: compi_protocol::chat::ChatContent {
            id: "pi-export".into(),
            harness: ChatHarness::Pi,
            environment: compi_protocol::ContentEnvironment::Host,
            folder: "/here".into(),
            prefer: None,
            session: Some("current".into()),
            worktree: None,
            draft_location: None,
        },
        instance: None,
        inner: std::sync::Mutex::new(Inner {
            driver: Driver::Pi(Box::default()),
            ..Inner::default()
        }),
    };
    chat.lock().pi().session_file = Some(
        store
            .join("--here--/time_current.jsonl")
            .display()
            .to_string(),
    );
    let entries = export_entries(&chat, "other").unwrap();
    assert!(matches!(entries.as_slice(),
        [ChatEntry::User { text, .. }, ChatEntry::Agent { text: answer }]
        if text == "first" && answer == "done"));
    assert!(export_entries(&chat, "../--gone--/time_other.jsonl").is_err());
    chat.lock().pi().session_file = Some(
        store
            .join("custom/time_current.jsonl")
            .display()
            .to_string(),
    );
    assert!(export_entries(&chat, "other").is_err());
    assert!(chat.lock().pi_state().sent.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}
