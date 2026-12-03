//! Signing model providers in and out from a chat, and what the agent says of its
//! sign-ins. All of it runs the agent's own commands where the chat runs, so they reach
//! the same program, credentials and broker as the chat; OpenCode's go through its
//! server instead (`opencode::accounts`).
//!
//! - OMP: `get_login_providers` in ephemeral RPC mode lists the active install's
//!   sign-ins, including extensions. `omp usage --json` adds account details and lost
//!   credentials. `omp login <provider>` signs in; sign-out is in its own window.
//! - Claude Code: `claude auth login --claudeai|--console`, `claude auth logout`,
//!   `claude auth status --json`.
//! - Codex: `codex login` (ChatGPT) or `codex login --with-api-key` (the key on its
//!   standard input), `codex logout`, `codex login status`.
//! - Pi: signs in and out only in its own window (`/login`, `/logout`). It lists only
//!   the models it has credentials for, so its providers are theirs (`pi_providers`).
//!
//! A login's output is read as it comes (`Output`): it says the page to open, what it
//! waits for and whether it worked; its prompts end a line without ending it, and the
//! answer goes to its standard input.
use super::launch::{self, Arg, LAUNCH_MARK};
use compi_protocol::chat::{
    API_KEY_METHOD, ChatAccount, ChatContent, ChatHarness, ChatLoginStep, ChatProvider,
    ChatSignInMethod, valid_provider,
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, process::Stdio};

/// What a login's output said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Signal {
    /// The page to sign in on.
    Url(String),
    /// A line about how it goes ("Waiting for browser authentication...").
    Note(String),
    /// It waits for something typed back (an authorization code).
    Prompt(String),
    /// Signed in, as the account when it says.
    Done(Option<String>),
    Failed(String),
}

/// Reads a login's output as it comes, line by line, and the unfinished line its prompt
/// leaves.
#[derive(Default)]
pub(super) struct Output {
    pending: String,
    /// The previous line said a page follows.
    url_next: bool,
    /// The unfinished line was reported as a prompt.
    prompted: bool,
}

impl Output {
    pub(super) fn feed(&mut self, text: &str) -> Vec<Signal> {
        self.pending.push_str(text);
        let mut signals = Vec::new();
        while let Some(end) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=end).collect();
            self.prompted = false;
            self.line(&plain(&line), &mut signals);
        }
        let tail = plain(&self.pending);
        let tail = tail.trim();
        if !self.prompted && (tail.ends_with(':') || tail.ends_with('>')) {
            self.prompted = true;
            signals.push(Signal::Prompt(
                tail.trim_end_matches([':', '>']).trim().to_owned(),
            ));
        }
        signals
    }

    /// The prompt was answered: the next output starts a line of its own.
    pub(super) fn answered(&mut self) {
        self.pending.clear();
        self.prompted = false;
    }

    fn line(&mut self, line: &str, signals: &mut Vec<Signal>) {
        let line = line.trim();
        if line.is_empty() || line.starts_with(LAUNCH_MARK.trim()) {
            return;
        }
        if std::mem::take(&mut self.url_next) && line.starts_with("http") {
            signals.push(Signal::Url(line.to_owned()));
            return;
        }
        if line.ends_with(':') && (line.contains("URL") || line.contains("link")) {
            // "Open this URL in your browser:", "… navigate to this URL to authenticate:"
            self.url_next = true;
        } else if let Some((_, url)) = line
            .split_once(": http")
            .filter(|(said, _)| said.contains("visit") || said.ends_with("Sign in at"))
        {
            // "If the browser didn't open, visit: https://…"
            signals.push(Signal::Url(format!("http{url}")));
        } else if let Some(rest) = line.strip_prefix("Logged in to ") {
            let account = rest
                .split_once(" as ")
                .map(|(_, account)| account.to_owned());
            signals.push(Signal::Done(account));
        } else if line.starts_with("Login successful")
            || line.starts_with("Successfully logged in")
            || line.starts_with("Successfully logged out")
        {
            signals.push(Signal::Done(None));
        } else if let Some(reason) = failure(line) {
            signals.push(Signal::Failed(reason.to_owned()));
        } else if line.starts_with("No credentials were stored") {
            signals.push(Signal::Failed(line.to_owned()));
        } else if !line.starts_with("Local shortcut") && !line.starts_with("Credentials saved to") {
            signals.push(Signal::Note(line.to_owned()));
        }
    }
}

/// What a line says went wrong, when it says a login failed.
fn failure(line: &str) -> Option<&str> {
    ["Login failed: ", "Couldn't log in: ", "Error: "]
        .iter()
        .find_map(|start| line.strip_prefix(start))
}

/// How a sign-in program that ended went, by the `step` its output got to, its exit
/// `code` and the tail of its error output. It worked once it said so, or once it exited
/// with 0 without saying it failed: what else it wrote to its error output, a warning or
/// a profile's note, is only the reason given when it did fail.
pub(super) fn ended(
    step: Option<&ChatLoginStep>,
    code: Option<i32>,
    stderr: &str,
) -> Result<(), String> {
    let said_failed = match step {
        Some(ChatLoginStep::Done { .. }) => return Ok(()),
        Some(ChatLoginStep::Failed { message }) => Some(message.as_str()),
        _ if code == Some(0) => return Ok(()),
        _ => None,
    };
    let lines = || {
        stderr
            .lines()
            .rev()
            .map(|line| plain(line).trim().to_owned())
    };
    let said = lines()
        .find_map(|line| failure(&line).map(str::to_owned))
        .or_else(|| said_failed.map(str::to_owned))
        .or_else(|| lines().find(|line| !line.is_empty()));
    Err(said.unwrap_or_else(|| match code {
        Some(code) => format!("It stopped (exit code {code})."),
        None => "It stopped.".to_owned(),
    }))
}

/// `text` without terminal colour codes, links' markup and carriage returns.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                // An operating system command (a link's `ESC ] 8 ;; url`), ended by BEL
                // or `ESC \`.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if c != '\r' {
            out.push(c);
        }
    }
    out
}

/// How a sign-in runs.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Way {
    /// The agent's program with `args`. With `key`, the answer is an API key, asked for
    /// at once with that prompt and handed over as the program's whole input.
    Program {
        args: Vec<&'static str>,
        provider_arg: bool,
        key: Option<String>,
    },
    /// OpenCode's server.
    Server,
}

/// Claude Code's one provider, and Codex's.
const ANTHROPIC: &str = "anthropic";
const OPENAI: &str = "openai";
/// Claude Code's ways to sign in.
const CLAUDE_SUBSCRIPTION: &str = "claudeai";
const CLAUDE_CONSOLE: &str = "console";
/// Codex's way to sign in with a ChatGPT account.
const CHATGPT: &str = "chatgpt";

/// How `harness` signs `provider` in the way `method` says, or its own.
pub(super) fn sign_in_way(
    harness: ChatHarness,
    provider: &str,
    method: Option<&str>,
) -> Result<Way, String> {
    if !valid_provider(provider) {
        return Err(format!("{provider} isn't a provider name"));
    }
    let only = |id: &str| {
        if provider == id {
            Ok(())
        } else {
            Err(format!(
                "{} signs in to {} only",
                harness.name(),
                provider_name(id)
            ))
        }
    };
    let program = |args: &[&'static str]| Way::Program {
        args: args.to_vec(),
        provider_arg: false,
        key: None,
    };
    match harness {
        ChatHarness::Omp => Ok(Way::Program {
            args: vec!["login"],
            provider_arg: true,
            key: None,
        }),
        ChatHarness::Claude => {
            only(ANTHROPIC)?;
            Ok(match method {
                Some(CLAUDE_CONSOLE) => program(&["auth", "login", "--console"]),
                _ => program(&["auth", "login", "--claudeai"]),
            })
        }
        ChatHarness::Codex => {
            only(OPENAI)?;
            Ok(match method {
                Some(API_KEY_METHOD) => Way::Program {
                    args: vec!["login", "--with-api-key"],
                    provider_arg: false,
                    key: Some("Paste your OpenAI API key".into()),
                },
                _ => program(&["login"]),
            })
        }
        ChatHarness::OpenCode => Ok(Way::Server),
        ChatHarness::Pi => {
            Err("Pi signs in only in its own window: run pi in a terminal, then /login".into())
        }
    }
}

/// The arguments that sign `harness` out, when it signs out with a command.
pub(super) fn sign_out_args(harness: ChatHarness) -> Result<&'static [&'static str], String> {
    match harness {
        ChatHarness::Claude => Ok(&["auth", "logout"]),
        ChatHarness::Codex => Ok(&["logout"]),
        ChatHarness::Omp => Err("OMP signs out only in its own window (/logout there)".into()),
        ChatHarness::Pi => Err("Pi signs out only in its own window (/logout there)".into()),
        ChatHarness::OpenCode => unreachable!("OpenCode signs out through its server"),
    }
}

/// Asks the same install, from the same folder, as the chat. OpenCode and Pi get their
/// providers from the running agent instead.
pub(super) fn check_providers(
    content: &ChatContent,
    model_providers: &[String],
) -> Option<Vec<ChatProvider>> {
    let prepared = launch::programs(content);
    let command = |words: &[&str]| {
        let args: Vec<_> = words.iter().map(|word| Arg::word(*word)).collect();
        launch::command(content, &[], &args, &prepared)
            .ok()
            .map(|(command, _)| command)
    };
    let args: &[&str] = match content.harness {
        ChatHarness::Omp => {
            let read = |args: &[&str], request: Option<&[u8]>| {
                launch::output_within(command(args)?, super::LIST_TIMEOUT, request)
            };
            // ACP exposes usage but no login registry. Do not save a session, send a
            // prompt, or let an extension ask questions during this one RPC request.
            let registry = read(
                &["--mode", "rpc", "--no-session", "--no-ui"],
                Some(b"{\"type\":\"get_login_providers\",\"id\":\"providers\"}\n"),
            )
            .and_then(|output| rpc_registry(&output))
            .or_else(|| {
                // Older agents may only expose the broker's sign-in catalogue.
                let output = read(&["auth-broker", "list", "--json"], None)?;
                serde_json::from_str(json_body(&output)).ok()
            })
            .unwrap_or_default();
            if registry.is_empty() {
                return Some(Vec::new());
            }
            let usage = read(&["usage", "--json"], None).and_then(|output| json(&output));
            let mut providers = omp_providers(registry, &usage.unwrap_or(Value::Null));
            check_unreported_accounts(&mut providers, |id| {
                model_providers
                    .iter()
                    .any(|model| model == id)
                    .then(|| read(&["usage", "--json", "--provider", id], None))
                    .flatten()
            });
            return Some(providers);
        }
        ChatHarness::Claude => &["auth", "status", "--json"],
        ChatHarness::Codex => &["login", "status"],
        ChatHarness::OpenCode | ChatHarness::Pi => return None,
    };
    let output = command(args)?.stdin(Stdio::null()).output().ok()?;
    let provider = match content.harness {
        ChatHarness::Claude => claude_provider(&json(&String::from_utf8_lossy(&output.stdout))?),
        // Codex can write its status to stderr rather than stdout.
        ChatHarness::Codex => codex_provider(&String::from_utf8_lossy(&output.stdout))
            .or_else(|| codex_provider(&String::from_utf8_lossy(&output.stderr)))?,
        _ => unreachable!(),
    };
    Some(vec![provider])
}

/// Shell profiles can write output before the launch mark. Its folder can itself
/// contain JSON delimiters; skip the entire line.
fn json_body(said: &str) -> &str {
    said.split_once(LAUNCH_MARK)
        .and_then(|(_, mark)| mark.split_once('\n'))
        .map_or(said, |(_, rest)| rest)
        .trim()
}

fn json(said: &str) -> Option<Value> {
    let body = json_body(said);
    serde_json::from_str(&body[body.find('{')?..]).ok()
}

/// OMP omits providers without usage endpoints from its general report. Naming
/// one explicitly returns its stored accounts, without exposing any keys.
pub(super) fn check_unreported_accounts(
    providers: &mut [ChatProvider],
    mut status: impl FnMut(&str) -> Option<String>,
) {
    for provider in providers {
        if provider
            .accounts
            .iter()
            .any(|account| account.expired.is_none())
        {
            continue;
        }
        if let Some(usage) = status(&provider.id).and_then(|said| json(&said))
            && let Some(scoped) = omp_providers(
                vec![OmpLoginProvider {
                    id: provider.id.clone(),
                    name: None,
                    available: None,
                    authenticated: None,
                }],
                &usage,
            )
            .into_iter()
            .find(|scoped| scoped.id == provider.id)
        {
            provider.accounts.extend(
                scoped
                    .accounts
                    .into_iter()
                    .filter(|account| account.expired.is_none()),
            );
        }
    }
}

#[derive(Deserialize)]
struct OmpLoginProvider {
    id: String,
    name: Option<String>,
    // The older broker catalogue gives neither availability nor authentication.
    available: Option<bool>,
    authenticated: Option<bool>,
}

fn rpc_registry(output: &str) -> Option<Vec<OmpLoginProvider>> {
    output.lines().find_map(|line| {
        let mut frame: Value = serde_json::from_str(line).ok()?;
        if frame["type"] != "response"
            || frame["id"] != "providers"
            || frame["command"] != "get_login_providers"
            || frame["success"] != true
        {
            return None;
        }
        serde_json::from_value(frame.get_mut("data")?.get_mut("providers")?.take()).ok()
    })
}

/// Only the install's login registry says which providers accept `omp login`. Its
/// model catalogue can also include local endpoints with no sign-in. Conversely a
/// registry provider need not have any models yet.
fn omp_providers(registry: Vec<OmpLoginProvider>, usage: &Value) -> Vec<ChatProvider> {
    let mut details: HashMap<&str, Vec<ChatAccount>> = HashMap::new();
    for report in usage["reports"].as_array().into_iter().flatten() {
        let Some(id) = report["provider"].as_str() else {
            continue;
        };
        let metadata = &report["metadata"];
        let plan = metadata["subscriptionPlan"]
            .as_str()
            .or_else(|| metadata["planType"].as_str())
            .map(capitalized);
        details.entry(id).or_default().push(ChatAccount {
            id: None,
            label: metadata["email"].as_str().map(str::to_owned),
            plan,
            expired: None,
        });
    }
    for account in usage["accountsWithoutUsage"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(id) = account["provider"].as_str() else {
            continue;
        };
        details.entry(id).or_default().push(ChatAccount {
            label: account["email"]
                .as_str()
                .or_else(|| account["accountId"].as_str())
                .map(str::to_owned),
            plan: (account["type"] == "api_key").then(|| "API key".to_owned()),
            ..ChatAccount::default()
        });
    }
    for credential in usage["disabledCredentials"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(id) = credential["provider"].as_str() else {
            continue;
        };
        details.entry(id).or_default().push(ChatAccount {
            id: None,
            label: credential["email"]
                .as_str()
                .or_else(|| credential["accountId"].as_str())
                .map(str::to_owned),
            plan: None,
            expired: Some(reason(credential["cause"].as_str().unwrap_or("Signed out"))),
        });
    }
    registry
        .into_iter()
        .filter(|provider| provider.available != Some(false))
        .map(|provider| {
            let mut accounts = details.remove(provider.id.as_str()).unwrap_or_default();
            // API keys, external credentials and extension providers need not have a
            // usage endpoint. Respect OMP's positive auth result without double counting.
            if provider.authenticated == Some(true)
                && !accounts.iter().any(|account| account.expired.is_none())
            {
                accounts.insert(0, ChatAccount::default());
            }
            ChatProvider {
                id: provider.id,
                name: provider.name,
                accounts,
                methods: Vec::new(),
                sign_out: false,
                adds_accounts: true,
            }
        })
        .collect()
}

/// Pi's providers: the ones its models come from, each with credentials Pi does not
/// describe; it signs them in and out in its own window only.
pub(super) fn pi_providers(model_providers: &[String]) -> Vec<ChatProvider> {
    model_providers
        .iter()
        .map(|id| ChatProvider {
            id: id.clone(),
            name: None,
            accounts: vec![ChatAccount::default()],
            methods: Vec::new(),
            sign_out: false,
            adds_accounts: false,
        })
        .collect()
}

/// The provider's own words in `cause` (an OAuth error's description), else its start.
fn reason(cause: &str) -> String {
    let described = cause
        .split_once("error_description")
        .and_then(|(_, rest)| rest.split('"').map(str::trim).find(|part| part.len() > 1));
    match described {
        Some(description) => description.trim_end_matches('\\').to_owned(),
        None => cause.chars().take(160).collect(),
    }
}

/// Claude Code's provider, from `claude auth status --json`.
fn claude_provider(status: &Value) -> ChatProvider {
    let account = (status["loggedIn"] == true).then(|| ChatAccount {
        id: None,
        label: status["email"].as_str().map(str::to_owned),
        plan: match status["subscriptionType"].as_str() {
            Some(plan) => Some(format!("Claude {}", capitalized(plan))),
            None if status["authMethod"] == "claude.ai" => Some("Claude subscription".into()),
            None if status["apiKeySource"].is_string() || status["authMethod"] == "api_key" => {
                Some("API key".into())
            }
            None => None,
        },
        expired: None,
    });
    ChatProvider {
        id: ANTHROPIC.into(),
        name: Some(provider_name(ANTHROPIC).into()),
        accounts: account.into_iter().collect(),
        methods: vec![
            method(CLAUDE_SUBSCRIPTION, "Claude subscription"),
            method(CLAUDE_CONSOLE, "Anthropic Console (pay per use)"),
        ],
        sign_out: true,
        adds_accounts: false,
    }
}

/// Codex's provider, from `codex login status`: `Logged in using ChatGPT`, `Logged in
/// using an API key - sk-…`, `Not logged in`.
fn codex_provider(said: &str) -> Option<ChatProvider> {
    let account = said.lines().map(str::trim).find_map(|line| {
        if line.starts_with("Not logged in") {
            return Some(None);
        }
        let how = line.strip_prefix("Logged in using ")?;
        let plan = if how.starts_with("ChatGPT") {
            "ChatGPT".to_owned()
        } else if how.contains("API key") {
            "API key".to_owned()
        } else {
            capitalized(how)
        };
        Some(Some(ChatAccount {
            plan: Some(plan),
            ..ChatAccount::default()
        }))
    })?;
    Some(ChatProvider {
        id: OPENAI.into(),
        name: Some(provider_name(OPENAI).into()),
        accounts: account.into_iter().collect(),
        methods: vec![
            method(CHATGPT, "ChatGPT account"),
            method(API_KEY_METHOD, "API key"),
        ],
        sign_out: true,
        adds_accounts: false,
    })
}

pub(super) fn method(id: &str, label: &str) -> ChatSignInMethod {
    ChatSignInMethod {
        id: id.to_owned(),
        label: label.to_owned(),
    }
}

fn provider_name(id: &str) -> &str {
    match id {
        ANTHROPIC => "Anthropic",
        OPENAI => "OpenAI",
        _ => id,
    }
}

/// `text` with its first letter upper case (`max` → `Max`).
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_gives_its_page_then_waits_for_a_code_then_signs_in() {
        let mut output = Output::default();
        assert_eq!(
            output
                .feed("\u{1e}compi-agent linux /home/me/compi\n\nOpen this URL in your browser:\n"),
            []
        );
        assert_eq!(
            output.feed("https://claude.ai/oauth/authorize?code=true\n\n"),
            [Signal::Url(
                "https://claude.ai/oauth/authorize?code=true".into()
            )]
        );
        assert_eq!(
            output.feed("Waiting for browser authentication...\n"),
            [Signal::Note("Waiting for browser authentication...".into())]
        );
        // The prompt comes without a line end, maybe in pieces; it is reported once.
        assert_eq!(output.feed("Paste the authorization code (or full"), []);
        assert_eq!(
            output.feed(" redirect URL): "),
            [Signal::Prompt(
                "Paste the authorization code (or full redirect URL)".into()
            )]
        );
        assert_eq!(output.feed(""), []);
        output.answered();
        assert_eq!(
            output.feed("\u{1b}[32m\nLogged in to Anthropic as me@example.com\n\u{1b}[39m"),
            [Signal::Done(Some("me@example.com".into()))]
        );
        assert_eq!(
            output.feed("Credentials saved to /home/me/.omp/agent.db\n"),
            []
        );
    }

    #[test]
    fn claude_code_s_login_links_its_page_and_asks_for_a_code_if_needed() {
        let mut output = Output::default();
        assert_eq!(
            output.feed(
                "Opening browser to sign in…\nIf the browser didn't open, visit: \u{1b}]8;;https://claude.com/cai/oauth/authorize?x=1\u{7}https://claude.com/cai/oauth/authorize?x=1\u{1b}]8;;\u{7}\nPaste code here if prompted > "
            ),
            [
                Signal::Note("Opening browser to sign in…".into()),
                Signal::Url("https://claude.com/cai/oauth/authorize?x=1".into()),
                Signal::Prompt("Paste code here if prompted".into()),
            ]
        );
        output.answered();
        assert_eq!(output.feed("Login successful.\n"), [Signal::Done(None)]);
    }

    #[test]
    fn codex_s_login_names_its_page_after_a_blank_line() {
        let mut output = Output::default();
        let signals = output.feed(
            "Starting local login server on http://localhost:1455.\nIf your browser did not open, navigate to this URL to authenticate:\n\nhttps://auth.openai.com/oauth/authorize?a=b\n\nOn a remote or headless machine? Use `codex login --device-auth` instead.\nSuccessfully logged in\n",
        );
        assert_eq!(
            signals,
            [
                Signal::Note("Starting local login server on http://localhost:1455.".into()),
                Signal::Url("https://auth.openai.com/oauth/authorize?a=b".into()),
                Signal::Note(
                    "On a remote or headless machine? Use `codex login --device-auth` instead."
                        .into()
                ),
                Signal::Done(None),
            ]
        );
    }

    #[test]
    fn a_failed_login_says_why() {
        let mut output = Output::default();
        assert_eq!(
            output.feed("Login failed: token exchange failed\r\n"),
            [Signal::Failed("token exchange failed".into())]
        );
        assert_eq!(
            output.feed("No credentials were stored for Anthropic.\n"),
            [Signal::Failed(
                "No credentials were stored for Anthropic.".into()
            )]
        );
        assert_eq!(
            output.feed("Couldn't log in: the code expired\n"),
            [Signal::Failed("the code expired".into())]
        );
    }

    #[test]
    fn omp_login_catalog_keeps_model_less_extensions_and_merges_accounts_by_id() {
        let usage = serde_json::json!({
            "reports": [{
                "provider": "anthropic",
                "metadata": { "email": "me@example.com", "subscriptionPlan": "Max 5x" }
            }],
            "accountsWithoutUsage": [{
                "provider": "openrouter", "type": "api_key"
            }],
            "disabledCredentials": [{
                "id": 4,
                "provider": "anthropic",
                "type": "oauth",
                "cause": "oauth refresh failed: OAuthError: anthropic token refresh failed: 400 {\"error\": \"invalid_grant\", \"error_description\": \"Refresh token expired\"}",
                "email": "old@example.com"
            }, {
                "provider": "openai-codex",
                "cause": "revoked"
            }]
        });
        let output = concat!(
            "\u{1e}compi-agent linux /home/[me]\n{\"type\":\"ready\"}\n",
            r#"{"id":"providers","type":"response","command":"get_login_providers","success":true,"data":{"providers":["#,
            r#"{"id":"anthropic","authenticated":true},{"id":"openai-codex","authenticated":false},"#,
            r#"{"id":"my-extension","name":"My Extension","available":true,"authenticated":false},"#,
            r#"{"id":"openrouter","authenticated":true},{"id":"from-env","authenticated":true},"#,
            r#"{"id":"paused","available":false}]}}"#,
        );
        let providers = omp_providers(rpc_registry(output).unwrap(), &usage);
        assert_eq!(providers[2].name.as_deref(), Some("My Extension"));
        let summary: Vec<_> = providers
            .iter()
            .map(|provider| {
                let accounts: Vec<_> = provider
                    .accounts
                    .iter()
                    .map(|account| {
                        (
                            account.label.clone(),
                            account.plan.clone(),
                            account.expired.clone(),
                        )
                    })
                    .collect();
                (provider.id.as_str(), accounts)
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "anthropic",
                    vec![
                        (Some("me@example.com".into()), Some("Max 5x".into()), None),
                        (
                            Some("old@example.com".into()),
                            None,
                            Some("Refresh token expired".into())
                        ),
                    ]
                ),
                ("openai-codex", vec![(None, None, Some("revoked".into()))]),
                ("my-extension", vec![]),
                ("openrouter", vec![(None, Some("API key".into()), None)]),
                ("from-env", vec![(None, None, None)]),
            ]
        );
        assert!(
            providers
                .iter()
                .all(|provider| provider.adds_accounts && !provider.sign_out)
        );
    }

    #[test]
    fn omp_finds_stored_keys_without_usage_and_preserves_known_accounts() {
        let mut listed = omp_providers(
            ["openrouter", "missing", "moonshot", "anthropic"]
                .map(|id| OmpLoginProvider {
                    id: id.into(),
                    name: None,
                    available: None,
                    authenticated: None,
                })
                .into(),
            &serde_json::json!({
                "reports": [{"provider": "anthropic", "metadata": {"email": "work"}}],
                "disabledCredentials": [{"provider": "openrouter", "cause": "revoked"}],
                "accountsWithoutUsage": [{"provider": "moonshot", "type": "api_key"}]
            }),
        );
        check_unreported_accounts(&mut listed, |id| match id {
            "openrouter" => Some(
                serde_json::json!({
                    "accountsWithoutUsage": [
                        {"provider": "openrouter", "type": "api_key"},
                        {"provider": "openrouter", "type": "oauth", "email": "personal"}
                    ],
                    "disabledCredentials": [{"provider": "openrouter", "cause": "revoked"}]
                })
                .to_string(),
            ),
            "missing" => Some(r#"{"accountsWithoutUsage":[]}"#.into()),
            _ => panic!("already has an active account: {id}"),
        });
        let accounts = &listed
            .iter()
            .find(|p| p.id == "openrouter")
            .unwrap()
            .accounts;
        assert_eq!(accounts.len(), 3);
        assert_eq!(accounts[0].expired.as_deref(), Some("revoked"));
        assert_eq!(accounts[1].plan.as_deref(), Some("API key"));
        assert_eq!(accounts[2].label.as_deref(), Some("personal"));
        assert!(
            listed
                .iter()
                .find(|p| p.id == "missing")
                .unwrap()
                .accounts
                .is_empty()
        );
    }

    #[test]
    fn claude_code_and_codex_say_how_they_are_signed_in() {
        let claude = claude_provider(&json(r#"{"loggedIn": true, "authMethod": "claude.ai", "email": "me@example.com", "subscriptionType": "max"}"#).unwrap());
        assert_eq!(claude.accounts[0].label.as_deref(), Some("me@example.com"));
        assert_eq!(claude.accounts[0].plan.as_deref(), Some("Claude Max"));
        let signed_out = claude_provider(&json(r#"{"loggedIn": false}"#).unwrap());
        assert!(signed_out.accounts.is_empty());

        let codex = codex_provider("Logged in using ChatGPT\n").unwrap();
        assert_eq!(codex.accounts[0].plan.as_deref(), Some("ChatGPT"));
        let key = codex_provider("Logged in using an API key - sk-proj-***ABCD\n").unwrap();
        assert_eq!(key.accounts[0].plan.as_deref(), Some("API key"));
        let none = codex_provider("Not logged in\n").unwrap();
        assert!(none.accounts.is_empty());
        assert_eq!(codex_provider(""), None);
    }

    #[test]
    fn each_agent_signs_in_its_own_way() {
        assert_eq!(
            sign_in_way(ChatHarness::Claude, "anthropic", Some("console")),
            Ok(Way::Program {
                args: vec!["auth", "login", "--console"],
                provider_arg: false,
                key: None
            })
        );
        assert!(sign_in_way(ChatHarness::Claude, "openai", None).is_err());
        assert!(matches!(
            sign_in_way(ChatHarness::Codex, "openai", Some(API_KEY_METHOD)),
            Ok(Way::Program { key: Some(_), .. })
        ));
        assert!(sign_in_way(ChatHarness::Omp, "bad provider", None).is_err());
    }

    #[test]
    fn a_sign_in_fails_by_its_exit_or_its_error_not_by_other_error_output() {
        let waiting = ChatLoginStep::Waiting { note: None };
        let noise = "Warning: Node 18 is deprecated\n(node:4242) ExperimentalWarning: fetch\n";
        assert_eq!(ended(Some(&waiting), Some(0), noise), Ok(()));
        assert_eq!(
            ended(Some(&ChatLoginStep::Done { account: None }), Some(1), noise),
            Ok(())
        );
        assert_eq!(
            ended(
                Some(&waiting),
                Some(1),
                "Error: token exchange failed\nWarning: still deprecated\n"
            ),
            Err("token exchange failed".into())
        );
        let failed = ChatLoginStep::Failed {
            message: "No credentials were stored".into(),
        };
        assert_eq!(
            ended(Some(&failed), Some(0), noise),
            Err("No credentials were stored".into())
        );
        assert_eq!(
            ended(Some(&waiting), Some(2), ""),
            Err("It stopped (exit code 2).".into())
        );
    }
}
