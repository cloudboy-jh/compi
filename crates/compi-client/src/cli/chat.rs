//! `compi chat`: open a chat at the terminal, hand a prompt to a thread by ID,
//! or start a thread in a folder without disturbing the calling pane.
use super::content::{self, Placed};
use super::{CliError, Options, Output, submit, targets, threads};
use crate::config::{ChatOpen, ChatWorktreeMode, LoadedConfig};
use crate::{DaemonClient, cli_window::Action, connection::ConnectionTarget};
use compi_protocol::chat::{ChatContent, ChatHarness, MAX_CHAT_PROMPT_BYTES};
use compi_protocol::{
    ClientMessage, ContentEnvironment, LayoutNode, PaneContent, Project, SplitAxis, SplitGeometry,
    WorkspaceMutation, WorkspaceSnapshot,
};
use serde_json::json;

/// `--agent` names no agent.
pub(super) fn unknown_agent() -> CliError {
    CliError::usage(format!(
        "--agent must be {}",
        crate::chat::agent_list(|agent| agent.program.to_owned())
    ))
}

pub(super) fn validate_handoff(options: &Options) -> Result<(), CliError> {
    let prompt = if options.args.get(1).is_some_and(|action| action == "send") {
        if options.args[2].trim().is_empty() {
            return Err(CliError::usage("chat send requires a thread ID"));
        }
        &options.args[3]
    } else {
        match (
            options.values.get("--folder"),
            options.values.get("--prompt"),
        ) {
            (None, None) => return Ok(()),
            (Some(folder), Some(prompt)) if !folder.is_empty() => prompt,
            _ => {
                return Err(CliError::usage(
                    "supply both --folder PATH and --prompt TEXT",
                ));
            }
        }
    };
    if prompt.trim().is_empty() || prompt.len() > MAX_CHAT_PROMPT_BYTES {
        return Err(CliError::usage(format!(
            "prompt must be nonblank and at most {MAX_CHAT_PROMPT_BYTES} bytes"
        )));
    }
    Ok(())
}

pub(super) fn run(
    client: &mut DaemonClient,
    state: &WorkspaceSnapshot,
    target: &ConnectionTarget,
    options: &Options,
    config: &LoadedConfig,
) -> Result<Output, CliError> {
    if options.args.get(1).is_some_and(|action| action == "send") {
        let (id, prompt) = (&options.args[2], &options.args[3]);
        if let Some((chat, project)) = threads::find_open_chat(&state.sessions, |chat, project| {
            (chat.id == *id).then_some((chat, project))
        }) {
            let project = config.chat_project(&chat.environment, chat.project_folder(), project);
            return send(client, config, chat, &project, prompt);
        }
        let thread = client
            .list_threads()?
            .into_iter()
            .find(|thread| thread.chat.id == *id)
            .ok_or_else(|| CliError::target(format!("thread {id} was not found")))?;
        // It may have opened since our workspace snapshot. Do not create a second
        // tab if the daemon already lists it as open.
        if !thread.open {
            open_thread(client, state, options, &thread.chat)?;
        }
        let project = config.chat_project(
            &thread.chat.environment,
            thread.chat.project_folder(),
            thread.project.as_ref(),
        );
        return send(client, config, &thread.chat, &project, prompt);
    }
    if let Some(path) = options.values.get("--folder") {
        let (environment, folder) = handoff_folder(client, state, options, path)?;
        let (environment, folder) = crate::chat::chat_folder(environment, folder);
        let repo = client.resolve_project_folder(environment.clone(), folder.clone())?;
        let project = config.chat_project(&environment, &folder, Some(&repo));
        let agent = match options.values.get("--agent") {
            Some(program) => ChatHarness::parse(program).ok_or_else(unknown_agent)?,
            None => config.new_thread_agent(Some(&project)),
        };
        let chat = crate::chat::new_chat(agent, environment, folder, config.chat_prefer(agent));
        open_thread(client, state, options, &chat)?;
        return send(client, config, &chat, &project, &options.values["--prompt"]).map_err(
            |mut error| {
                error.message = format!(
                    "opened thread {}, but prompt acceptance was not confirmed: {}",
                    chat.id, error.message
                );
                error
            },
        );
    }
    let (_, tab, leaf) = targets::pane(state, options)?;
    if let LayoutNode::Content { pane_id, content } = &leaf {
        return Err(CliError::new(
            3,
            "terminal_pane_required",
            format!(
                "pane {pane_id} shows {}; chat needs a terminal pane",
                content.label()
            ),
        ));
    }
    let caller = content::caller(client, state, options)?;
    let folder = caller.directory.clone().ok_or_else(|| {
        CliError::usage(
            "the shell has not reported its current directory; enable OSC 7 shell integration",
        )
    })?;
    let agent = match options.values.get("--agent") {
        Some(program) => ChatHarness::parse(program).ok_or_else(unknown_agent)?,
        // The chat shows in the caller's tab, so it is in that tab's project.
        None => config.new_thread_agent(tab.project.as_ref()),
    };
    let chat = crate::chat::new_chat(
        agent,
        caller.environment.clone(),
        folder,
        config.chat_prefer(agent),
    );
    chat.validate().map_err(CliError::usage)?;
    let content = PaneContent::Chat(chat.clone());
    let placed = match (config.chat_open, caller.surface) {
        (ChatOpen::Beside, Some(surface)) => {
            let receipt = submit(
                client,
                state,
                WorkspaceMutation::OpenContent {
                    pane_id: caller.id.clone(),
                    axis: SplitAxis::Horizontal,
                    // In the terminal's cells; the window lays the panes out in pixels.
                    geometry: SplitGeometry {
                        width: f32::from(surface.cols),
                        height: f32::from(surface.rows),
                        min_width: 20.0,
                        min_height: 4.0,
                        divider: 1.0,
                    },
                    content,
                },
                None,
            )?;
            let opened = receipt
                .affected_panes
                .iter()
                .find(|pane| **pane != caller.id)
                .cloned()
                .ok_or_else(|| {
                    CliError::new(1, "pane_missing", "the new chat pane was not reported")
                })?;
            Placed {
                pane_id: opened,
                receipt: Some(receipt),
            }
        }
        _ => {
            let receipt = submit(
                client,
                state,
                WorkspaceMutation::ShowView {
                    pane_id: caller.id.clone(),
                    content,
                },
                None,
            )?;
            Placed {
                pane_id: caller.id.clone(),
                receipt: Some(receipt),
            }
        }
    };
    let pane_id = placed.pane_id.clone();
    let (text, mut value) = content::report(
        client,
        target,
        options,
        &placed,
        &format!("{} · {}", chat.harness.name(), chat.folder),
        Action::FocusPane { pane_id },
    )?;
    value["chat"] = json!(chat.id);
    value["folder"] = json!(chat.folder);
    Ok(Output::Report { text, value })
}

fn open_thread(
    client: &mut DaemonClient,
    state: &WorkspaceSnapshot,
    options: &Options,
    chat: &ChatContent,
) -> Result<(), CliError> {
    let session = targets::workspace(state, options)?;
    submit(
        client,
        state,
        WorkspaceMutation::OpenThread {
            session_id: session.id.clone(),
            chat: chat.clone(),
        },
        None,
    )?;
    Ok(())
}

fn send(
    client: &mut DaemonClient,
    config: &LoadedConfig,
    chat: &ChatContent,
    project: &Project,
    prompt: &str,
) -> Result<Output, CliError> {
    client.chat_request(ClientMessage::HandoffChat {
        chat: chat.id.clone(),
        text: prompt.to_owned(),
        files: Vec::new(),
        images: Vec::new(),
        worktree: config.new_thread_worktree(Some(project)) == ChatWorktreeMode::Worktree,
        approval: config.chat_approval,
        picks: config.new_session_picks(chat.harness, Some(project)),
    })?;
    Ok(Output::Report {
        text: format!("{}\n", chat.id),
        value: json!({"chat": chat.id}),
    })
}

/// Resolve against the invoking shell unless a different pane supplies the base.
/// A chat's harness can run in WSL even when its inherited surface is a Windows shell.
fn handoff_folder(
    client: &mut DaemonClient,
    state: &WorkspaceSnapshot,
    options: &Options,
    path: &str,
) -> Result<(ContentEnvironment, String), CliError> {
    if options.pane.is_some()
        || options.surface.is_some()
            && (options.connect.is_some() || options.surface != super::shell_surface())
    {
        let caller = content::caller(client, state, options)?;
        let folder = content::resolve_path(caller.directory.as_deref(), path, caller.windows)?;
        return Ok((caller.environment, folder));
    }
    if options.connect.is_some() {
        // The invoking shell's directory is not a directory on the remote host.
        return Ok((
            ContentEnvironment::Host,
            content::resolve_path(None, path, false)?,
        ));
    }
    #[cfg(windows)]
    if let Ok(distribution) = std::env::var("WSL_DISTRO_NAME")
        && !distribution.is_empty()
        && !std::path::Path::new(path).is_absolute()
    {
        let base = std::env::var("COMPI_SHELL_CWD").ok();
        let folder = content::resolve_path(base.as_deref(), path, false)?;
        return Ok((ContentEnvironment::Wsl { distribution }, folder));
    }
    let current = std::env::current_dir().map_err(|err| CliError::usage(err.to_string()))?;
    let folder = content::resolve_path(current.to_str(), path, cfg!(windows))?;
    Ok((ContentEnvironment::Host, folder))
}
