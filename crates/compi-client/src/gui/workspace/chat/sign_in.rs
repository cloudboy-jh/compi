//! Model providers from the chat, for every agent. `/providers` lists the providers the
//! chat's agent can sign in to, with the accounts it keeps and buttons to sign in, add
//! an account or sign out. `/login` and `/logout` list them over the message box, in
//! the `/` list's place (`provider_picks`): the chat's provider first, a row per way to
//! sign in or per account to sign out; typing filters them, Enter runs the highlighted
//! one, and a name no row matches (`/login moonshot`) is signed in as typed. A card
//! above the message box offers a sign-in when the chat's model belongs to a provider
//! whose sign-in the agent can no longer use, or when the last turn failed for want of
//! one; then it follows the sign-in the daemon runs where the chat runs (`SignInChat`):
//! the page to open, a code or key to paste into the message box, and how it ended.
//! `/update` updates the agent, and its card says how it went.
use super::models::{provider_icon, provider_name};
use super::*;
use compi_protocol::chat::{
    ChatAccount, ChatAgentUpdate, ChatLogin, ChatProvider, ChatUpdateStep, model_provider,
};

/// What the chat offers to sign in.
#[derive(Debug, PartialEq)]
pub(super) struct Offer<'a> {
    pub(super) provider: &'a str,
    /// The account the agent can no longer use, when that is why.
    pub(super) expired: Option<&'a ChatAccount>,
}

/// The provider the chat's model comes from: its model's provider, else the agent's
/// only one.
pub(super) fn chat_provider(state: &ChatState) -> Option<&str> {
    if let Some(provider) = state
        .option("model")
        .and_then(|model| model_provider(&model.current))
    {
        return Some(provider);
    }
    match (state.providers.as_deref(), state.harness) {
        (Some([only]), _) => Some(&only.id),
        (_, ChatHarness::Claude) => Some("anthropic"),
        (_, ChatHarness::Codex) => Some("openai"),
        _ => None,
    }
}

/// The sign-in to offer: the chat's provider, when the agent lost its sign-in or the
/// last turn failed for want of one.
pub(super) fn sign_in_offer(state: &ChatState) -> Option<Offer<'_>> {
    let provider = chat_provider(state)?;
    let known = state
        .providers
        .iter()
        .flatten()
        .find(|known| known.id == provider);
    if state.harness == ChatHarness::Omp && known.is_none() {
        return None;
    }
    let accounts = known.map_or(&[][..], |known| known.accounts.as_slice());
    if let Some(expired) = accounts.first()
        && accounts.iter().all(|account| account.expired.is_some())
    {
        return Some(Offer {
            provider,
            expired: Some(expired),
        });
    }
    let failed = matches!(
        state.entries.last(),
        Some(ChatEntry::Error { message }) if auth_failure(message)
    );
    failed.then_some(Offer {
        provider,
        expired: None,
    })
}

/// Whether a turn's error says the provider wants signing in.
fn auth_failure(message: &str) -> bool {
    let message = message.to_lowercase();
    [
        "401",
        "unauthorized",
        "invalid_grant",
        "refresh token",
        "not logged in",
        "not authenticated",
        "authentication failed",
        "invalid api key",
        "no api key",
        "no credentials",
        "oauth token has expired",
        "/login",
    ]
    .iter()
    .any(|said| message.contains(said))
}

/// The provider `named` names, by its ID or name, among the chat's; else `named` as an
/// ID.
fn find_provider(state: &ChatState, named: &str) -> String {
    state
        .providers
        .iter()
        .flatten()
        .find(|provider| {
            provider.id.eq_ignore_ascii_case(named)
                || provider_label(state, &provider.id).eq_ignore_ascii_case(named)
        })
        .map_or_else(|| named.to_lowercase(), |provider| provider.id.clone())
}

/// `provider`'s name, as the agent gives it or Compi knows it.
fn provider_label(state: &ChatState, provider: &str) -> String {
    state
        .providers
        .iter()
        .flatten()
        .find(|known| known.id == provider)
        .and_then(|known| known.name.clone())
        .unwrap_or_else(|| provider_name(provider))
}

/// Where the chat's agent runs, as the cards name it.
fn place(chat: &ChatContent) -> String {
    match &chat.environment {
        ContentEnvironment::Wsl { distribution } => format!("WSL ({distribution})"),
        ContentEnvironment::Host if cfg!(windows) => "Windows".to_owned(),
        ContentEnvironment::Host => "this computer".to_owned(),
    }
}

/// Keep the account's identity, plan and state short. A full expiration reason is
/// available on hover in the provider list.
fn account_line(account: &ChatAccount) -> String {
    let mut line = account.label.clone().unwrap_or_default();
    for part in account
        .plan
        .as_deref()
        .into_iter()
        .chain(account.expired.as_ref().map(|_| "Expired"))
    {
        if !line.is_empty() {
            line.push_str(" · ");
        }
        line.push_str(part);
    }
    if line.is_empty() {
        "Signed in".into()
    } else {
        line
    }
}

fn account_status(harness: ChatHarness, accounts: &[ChatAccount]) -> String {
    match accounts {
        [] if harness == ChatHarness::Omp => "No account reported".into(),
        [] => "Not signed in".into(),
        [only] => account_line(only),
        many => {
            let expired = many
                .iter()
                .filter(|account| account.expired.is_some())
                .count();
            if expired == 0 {
                format!("{} accounts", many.len())
            } else {
                format!("{} accounts · {expired} expired", many.len())
            }
        }
    }
}

/// A row of the provider list `/login` and `/logout` open over the message box.
#[derive(Debug, PartialEq)]
pub(super) struct ProviderPick<'a> {
    pub(super) provider: &'a str,
    /// The way to sign in (`ChatSignInMethod::id`), or the account to sign out
    /// (`ChatAccount::id`); `None` for the agent's own way, or all its accounts.
    pub(super) choice: Option<&'a str>,
    /// What picking it does: `Sign in`, `Add account`, a way's name, `Sign out`.
    pub(super) action: &'a str,
    /// The accounts the row is about.
    pub(super) accounts: &'a [ChatAccount],
}

/// The provider list's rows for `query` (part of a provider's ID or name, any case): the
/// chat's provider first, then the others in the agent's order. Signing out lists only
/// the accounts the agent can sign out from the chat. For OMP a model provider alone
/// is not evidence of login support; wait for the installed agent's registry.
pub(super) fn provider_picks<'a>(
    state: &'a ChatState,
    query: &str,
    sign_out: bool,
) -> Vec<ProviderPick<'a>> {
    let query = query.trim().to_lowercase();
    let matches = |id: &str| {
        query.is_empty()
            || id.to_lowercase().contains(&query)
            || provider_label(state, id).to_lowercase().contains(&query)
    };
    let current = chat_provider(state);
    let mut picks = Vec::new();
    match &state.providers {
        Some(providers) => {
            let first = providers
                .iter()
                .filter(|known| Some(known.id.as_str()) == current);
            let rest = providers
                .iter()
                .filter(|known| Some(known.id.as_str()) != current);
            for provider in first.chain(rest).filter(|known| matches(&known.id)) {
                push_picks(provider, sign_out, &mut picks);
            }
        }
        None if sign_out || state.harness == ChatHarness::Omp => {}
        None => {
            let mut ids: Vec<&str> = current.into_iter().collect();
            let listed = state
                .option("model")
                .into_iter()
                .flat_map(|option| &option.choices)
                .filter_map(|choice| model_provider(&choice.value));
            for id in listed {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            picks.extend(
                ids.into_iter()
                    .filter(|id| matches(id))
                    .map(|provider| ProviderPick {
                        provider,
                        choice: None,
                        action: "Sign in",
                        accounts: &[],
                    }),
            );
        }
    }
    picks
}

/// `provider`'s rows: one per way to sign in (one for the agent's own way), or one per
/// account to sign out (one for them all when the agent can't tell them apart).
fn push_picks<'a>(provider: &'a ChatProvider, sign_out: bool, picks: &mut Vec<ProviderPick<'a>>) {
    let accounts = provider.accounts.as_slice();
    let pick =
        |choice: Option<&'a str>, action: &'a str, accounts: &'a [ChatAccount]| ProviderPick {
            provider: &provider.id,
            choice,
            action,
            accounts,
        };
    if sign_out {
        if !provider.sign_out || accounts.is_empty() {
            return;
        }
        if accounts.iter().all(|account| account.id.is_some()) {
            picks.extend(accounts.iter().map(|account| {
                pick(
                    account.id.as_deref(),
                    "Sign out",
                    std::slice::from_ref(account),
                )
            }));
        } else {
            picks.push(pick(None, "Sign out", accounts));
        }
    } else if provider.methods.is_empty() {
        let action = match (accounts.is_empty(), provider.adds_accounts) {
            (true, _) => "Sign in",
            (false, true) => "Add account",
            (false, false) => "Sign in again",
        };
        picks.push(pick(None, action, accounts));
    } else {
        picks.extend(
            provider
                .methods
                .iter()
                .map(|method| pick(Some(&method.id), &method.label, accounts)),
        );
    }
}

/// A provider list row's name and the line under it: its accounts, or that there are
/// none.
pub(super) fn pick_text(state: &ChatState, pick: &ProviderPick) -> (String, String) {
    (
        provider_label(state, pick.provider),
        account_status(state.harness, pick.accounts),
    )
}

fn account_hint(
    line: gpui::Div,
    id: (&'static str, usize),
    account: &ChatAccount,
    colors: &ThemeColors,
) -> AnyElement {
    if let Some(reason) = &account.expired {
        line.id(id)
            .text_color(color(colors.error))
            .tooltip_show_delay(controls::tooltip_delay())
            .tooltip(controls::tooltip(
                "Sign-in expired",
                Some(reason.clone().into()),
                None,
            ))
            .into_any_element()
    } else {
        line.into_any_element()
    }
}

/// Name and status stay together; actions wrap to the right edge on a narrow pane.
fn identity_row(
    colors: &ThemeColors,
    provider: Option<&str>,
    title: String,
    status: impl IntoElement,
    buttons: Vec<AnyElement>,
) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .child(
            div()
                .flex_1()
                .flex_basis(ui_rems(140.0))
                .min_w_0()
                .max_w_full()
                .flex()
                .items_center()
                .gap_2()
                .when_some(provider, |row, id| {
                    row.child(provider_icon(Some(id), &title, colors))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(color(modal_text_color(colors.muted, colors)))
                        .child(
                            div()
                                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color(colors.foreground))
                                .child(title),
                        )
                        .child(status),
                ),
        )
        .when(!buttons.is_empty(), |row| {
            row.child(
                div()
                    .ml_auto()
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_1p5()
                    .children(buttons),
            )
        })
}

impl CompiApp {
    /// The sign-in card: the sign-in running, else one to offer; nothing otherwise.
    pub(super) fn render_chat_sign_in(
        &self,
        chat: &ChatContent,
        state: &ChatState,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(login) = &state.login {
            return Some(self.render_sign_in_progress(chat, state, login, cx));
        }
        let offer = sign_in_offer(state)?;
        let name = provider_label(state, offer.provider);
        let status = match offer.expired {
            Some(account) => match &account.label {
                Some(label) => format!("Sign-in expired · {label}").into(),
                None => "Sign-in expired".into(),
            },
            None => "Sign-in required".into(),
        };
        let (id, provider) = (chat.id.clone(), offer.provider.to_owned());
        let sign_in = text_button("chat-sign-in", "Sign in")
            .primary()
            .header()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.sign_in_chat(&id, provider.clone(), None, window, cx);
                cx.notify();
            }));
        let id = chat.id.clone();
        let more = text_button("chat-sign-in-providers", "Providers")
            .header()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_chat_providers(&id, window, cx);
                cx.notify();
            }));
        Some(self.chat_card(
            Some(offer.provider),
            name,
            status,
            None,
            vec![sign_in.into_any_element(), more.into_any_element()],
        ))
    }

    fn render_sign_in_progress(
        &self,
        chat: &ChatContent,
        state: &ChatState,
        login: &ChatLogin,
        cx: &Context<Self>,
    ) -> AnyElement {
        let name = provider_label(state, &login.provider);
        let open = login.url.clone().map(|url| {
            text_button("chat-sign-in-open", "Open sign-in page")
                .primary()
                .header()
                .shrink()
                .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))
                .into_any_element()
        });
        let id = chat.id.clone();
        let dismiss = |label: &'static str| {
            let id = id.clone();
            text_button("chat-sign-in-dismiss", label)
                .header()
                .ghost()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let message = ClientMessage::CancelChatSignIn { chat: id.clone() };
                    this.chat_action(&id, message, window, cx);
                    cx.notify();
                }))
                .into_any_element()
        };
        let (doing, done, failed) = if login.sign_out {
            ("Signing out…", "Signed out", "Sign-out failed")
        } else {
            ("Signing in…", "Signed in", "Sign-in failed")
        };
        let (status, detail, buttons) = match &login.step {
            ChatLoginStep::Waiting { note } => (
                if login.url.is_some() && !login.sign_out {
                    "Waiting for browser sign-in".into()
                } else {
                    doing.into()
                },
                note.clone(),
                open.into_iter().chain([dismiss("Cancel")]).collect(),
            ),
            ChatLoginStep::Code { prompt } => (
                "Waiting for input".into(),
                Some(format!(
                    "{prompt}. Use the message box below and press Enter."
                )),
                open.into_iter().chain([dismiss("Cancel")]).collect(),
            ),
            ChatLoginStep::Done { account } => (
                match account {
                    Some(account) => format!("{done} · {account}").into(),
                    None => done.into(),
                },
                None,
                vec![dismiss("Dismiss")],
            ),
            ChatLoginStep::Failed { message } => {
                let (id, provider, sign_out) =
                    (chat.id.clone(), login.provider.clone(), login.sign_out);
                let retry = text_button("chat-sign-in-retry", "Try again")
                    .primary()
                    .header()
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if sign_out {
                            this.sign_out_chat(&id, provider.clone(), None, window, cx);
                        } else {
                            this.sign_in_chat(&id, provider.clone(), None, window, cx);
                        }
                        cx.notify();
                    }))
                    .into_any_element();
                (
                    failed.into(),
                    Some(message.clone()),
                    vec![retry, dismiss("Dismiss")],
                )
            }
        };
        self.chat_card(Some(&login.provider), name, status, detail, buttons)
    }

    /// The update card while the daemon shows the chat's agent's update and the user
    /// hasn't dismissed it.
    pub(super) fn render_chat_update(
        &self,
        chat: &ChatContent,
        state: &ChatState,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let update = state.update.as_ref()?;
        let model = self.chat.chats.get(&chat.id)?;
        if model.update_seen.as_ref() == Some(update) {
            return None;
        }
        let agent = format!("{} in {}", chat.harness.name(), place(chat));
        let dismiss = {
            let (id, update) = (chat.id.clone(), update.clone());
            text_button("chat-update-dismiss", "Dismiss")
                .header()
                .ghost()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(model) = this.chat.chats.get_mut(&id) {
                        model.update_seen = Some(update.clone());
                    }
                    cx.notify();
                }))
                .into_any_element()
        };
        let (title, detail, buttons) = match &update.step {
            ChatUpdateStep::Running { note } => (
                format!("Updating {agent}"),
                note.clone()
                    .unwrap_or_else(|| "Running its updater…".to_owned()),
                Vec::new(),
            ),
            ChatUpdateStep::Done => {
                let ChatAgentUpdate { from, to, .. } = update;
                let (title, detail) = match (from, to) {
                    (Some(from), Some(to)) if from != to => (
                        format!("Updated {agent}"),
                        format!("{from} → {to}. Its chats started again on their sessions."),
                    ),
                    (_, Some(to)) => (
                        format!("{agent} is up to date"),
                        format!("It has the newest version, {to}."),
                    ),
                    _ => (
                        format!("Updated {agent}"),
                        "Its chats started again on their sessions.".to_owned(),
                    ),
                };
                (title, detail, vec![dismiss])
            }
            ChatUpdateStep::Failed { message } => {
                let id = chat.id.clone();
                let retry = text_button("chat-update-retry", "Try again")
                    .primary()
                    .header()
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        let message = ClientMessage::UpdateChatAgent { chat: id.clone() };
                        this.chat_action(&id, message, window, cx);
                        cx.notify();
                    }))
                    .into_any_element();
                (
                    format!("Could not update {agent}"),
                    message.clone(),
                    vec![retry, dismiss],
                )
            }
        };
        Some(self.chat_card(None, title, detail.into(), None, buttons))
    }

    /// The providers list (`/providers`), while open: each provider with its accounts and
    /// its buttons.
    pub(super) fn render_chat_providers(
        &self,
        chat: &ChatContent,
        state: &ChatState,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.chat.chats.get(&chat.id)?.providers_open {
            return None;
        }
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let agent = format!("{} in {}", chat.harness.name(), place(chat));
        let id = chat.id.clone();
        let close = text_button("chat-providers-close", "Close")
            .header()
            .ghost()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(model) = this.chat.chats.get_mut(&id) {
                    model.providers_open = false;
                }
                cx.notify();
            }));
        let id = chat.id.clone();
        let refresh = text_button("chat-providers-refresh", "Refresh")
            .header()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let message = ClientMessage::CheckChatProviders { chat: id.clone() };
                this.chat_action(&id, message, window, cx);
                cx.notify();
            }));
        // The title keeps its width; Refresh and Close wrap under it on a narrow pane.
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .child(
                div()
                    .flex_1()
                    .flex_basis(ui_rems(140.0))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color(colors.foreground))
                            .child("Model providers"),
                    )
                    .child(
                        div()
                            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                            .text_color(muted)
                            .child(agent.clone()),
                    ),
            )
            .child(
                div()
                    .ml_auto()
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_1p5()
                    .child(refresh)
                    .child(close),
            );
        let body = match &state.providers {
            None => controls::empty_state(format!("Asking {agent}…"), None, cx).into_any_element(),
            Some(providers) if providers.is_empty() => controls::empty_state(
                format!("{agent} lists no providers. Sign in with /login and a provider's name."),
                None,
                cx,
            )
            .into_any_element(),
            Some(providers) => {
                div()
                    .id("chat-providers-list")
                    .max_h(ui_rems(280.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(providers.iter().enumerate().map(|(index, provider)| {
                        self.render_provider_row(chat, index, provider, cx)
                    }))
                    .into_any_element()
            }
        };
        Some(
            div()
                .flex_none()
                .w_full()
                .max_w(ui_rems(rows::CARD_MAX_WIDTH))
                .flex()
                .flex_col()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(ui_rems(RADIUS_CARD))
                .border_1()
                .border_color(color(colors.border))
                .bg(color(colors.surface))
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }

    fn render_provider_row(
        &self,
        chat: &ChatContent,
        index: usize,
        provider: &ChatProvider,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let name = provider
            .name
            .clone()
            .unwrap_or_else(|| provider_name(&provider.id));
        let signed_in = !provider.accounts.is_empty();
        let mut buttons: Vec<AnyElement> = Vec::new();
        let sign_in = |label: String, method: Option<String>, button: usize| {
            let (id, provider) = (chat.id.clone(), provider.id.clone());
            text_button(("chat-provider-sign-in", index * 8 + button), label)
                .shrink()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.sign_in_chat(&id, provider.clone(), method.clone(), window, cx);
                    cx.notify();
                }))
                .into_any_element()
        };
        if provider.methods.is_empty() {
            let label = match (signed_in, provider.adds_accounts) {
                (false, _) => "Sign in",
                (true, true) => "Add account",
                (true, false) => "Sign in again",
            };
            buttons.push(sign_in(label.to_owned(), None, 0));
        } else {
            for (button, method) in provider.methods.iter().enumerate().take(7) {
                buttons.push(sign_in(
                    method.label.clone(),
                    Some(method.id.clone()),
                    button,
                ));
            }
        }
        // Keep a single sign-out with the other actions. If multiple accounts can
        // sign out separately, put the button next to the account it affects.
        let accounts = &provider.accounts;
        let separate = accounts.len() > 1 && accounts.iter().all(|account| account.id.is_some());
        if provider.sign_out && signed_in && !separate {
            let account = match accounts.as_slice() {
                [only] => only.id.clone(),
                _ => None,
            };
            buttons.push(self.sign_out_button(chat, provider, account, index * 8 + 7, cx));
        }
        let status = div().child(account_status(chat.harness, accounts));
        let status = match accounts.as_slice() {
            [only] => account_hint(status, ("chat-provider-status", index), only, &colors),
            _ => status.into_any_element(),
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .py_1p5()
            .when(index > 0, |row| {
                row.border_t_1().border_color(color(colors.border))
            })
            .child(identity_row(
                &colors,
                Some(&provider.id),
                name,
                status,
                buttons,
            ))
            .when(accounts.len() > 1, |row| {
                row.children(accounts.iter().enumerate().map(|(number, account)| {
                    let key = (index * 8 + 7) * 64 + number;
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        // Under the name, past the provider's mark and the gap after it.
                        .pl_6()
                        .pt_1()
                        .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                        .text_color(muted)
                        .child(account_hint(
                            div().flex_1().min_w_0().child(account_line(account)),
                            ("chat-provider-account", key),
                            account,
                            &colors,
                        ))
                        .when(provider.sign_out && separate, |row| {
                            row.child(self.sign_out_button(
                                chat,
                                provider,
                                account.id.clone(),
                                key,
                                cx,
                            ))
                        })
                }))
            })
            .into_any_element()
    }

    fn sign_out_button(
        &self,
        chat: &ChatContent,
        provider: &ChatProvider,
        account: Option<String>,
        key: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (id, provider) = (chat.id.clone(), provider.id.clone());
        text_button(("chat-provider-sign-out", key), "Sign out")
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.sign_out_chat(&id, provider.clone(), account.clone(), window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Keep the provider, status and actions together. Only an outstanding step or
    /// failure needs the extra line spanning the card.
    fn chat_card(
        &self,
        provider: Option<&str>,
        title: String,
        status: SharedString,
        detail: Option<String>,
        buttons: Vec<AnyElement>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        div()
            .w_full()
            .max_w(ui_rems(rows::CARD_MAX_WIDTH))
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .rounded(ui_rems(RADIUS_CARD))
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.surface))
            .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
            .child(identity_row(&colors, provider, title, status, buttons))
            .when_some(detail, |card, detail| {
                card.child(div().pt_1().text_color(muted).child(detail))
            })
            .into_any_element()
    }

    /// Opens the providers list and asks the agent for them again.
    pub(super) fn open_chat_providers(
        &mut self,
        chat: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.providers_open = true;
        let message = ClientMessage::CheckChatProviders {
            chat: chat.to_owned(),
        };
        self.chat_action(chat, message, window, cx);
    }

    /// `/login` and `/logout`: the provider `argument` names, by its ID or name; without
    /// one, the list of the chat's providers to pick from.
    pub(super) fn login_command(
        &mut self,
        chat: &str,
        argument: &str,
        sign_out: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if argument.is_empty() {
            self.open_provider_list(chat, sign_out, window, cx);
            return;
        }
        let Some(state) = self
            .chat
            .chats
            .get(chat)
            .and_then(|model| model.state.as_ref())
        else {
            return;
        };
        let provider = find_provider(state, argument);
        if sign_out {
            self.sign_out_chat(chat, provider, None, window, cx);
        } else {
            self.sign_in_chat(chat, provider, None, window, cx);
        }
    }

    /// Puts `/login ` (or `/logout `) in the message box, which lists the chat's
    /// providers over it, and asks the agent for them again.
    fn open_provider_list(
        &mut self,
        chat: &str,
        sign_out: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        let text = if sign_out { "/logout " } else { "/login " };
        model.dismissed = None;
        model.composer.update(cx, |composer, cx| {
            composer.set_value(text.to_owned(), window, cx);
            let end = composer.text().offset_to_position(text.len());
            composer.set_cursor_position(end, window, cx);
        });
        self.chat_composer_changed(chat, cx);
        let message = ClientMessage::CheckChatProviders {
            chat: chat.to_owned(),
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Runs the provider list's row the user picked: signs its provider in, the way it
    /// names, or signs its account (or all of them) out; the message box empties.
    pub(super) fn pick_provider(
        &mut self,
        chat: &str,
        provider: String,
        choice: Option<String>,
        sign_out: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.chat.chats.get_mut(chat) else {
            return;
        };
        model.completion = None;
        model.composer.update(cx, |composer, cx| {
            composer.set_value(String::new(), window, cx);
        });
        if sign_out {
            self.sign_out_chat(chat, provider, choice, window, cx);
        } else {
            self.sign_in_chat(chat, provider, choice, window, cx);
        }
    }

    /// Starts signing `provider` in for chat `chat`'s agent, the way `method` says or
    /// its own.
    pub(super) fn sign_in_chat(
        &mut self,
        chat: &str,
        provider: String,
        method: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = ClientMessage::SignInChat {
            chat: chat.to_owned(),
            provider,
            method,
        };
        self.chat_action(chat, message, window, cx);
    }

    /// Signs `provider` out of chat `chat`'s agent: `account`, else all its accounts.
    fn sign_out_chat(
        &mut self,
        chat: &str,
        provider: String,
        account: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = ClientMessage::SignOutChat {
            chat: chat.to_owned(),
            provider,
            account,
        };
        self.chat_action(chat, message, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::chat::{ChatChoice, ChatOption, ChatSignInMethod};

    #[test]
    fn account_status_distinguishes_missing_active_and_expired_accounts() {
        let active = ChatAccount {
            label: Some("work".into()),
            plan: Some("Pro".into()),
            ..ChatAccount::default()
        };
        let expired = ChatAccount {
            expired: Some("Refresh token revoked".into()),
            ..ChatAccount::default()
        };
        let status = |accounts: &[ChatAccount]| account_status(ChatHarness::Omp, accounts);
        assert_eq!(status(&[]), "No account reported");
        assert_eq!(account_status(ChatHarness::Codex, &[]), "Not signed in");
        assert_eq!(status(&[ChatAccount::default()]), "Signed in");
        assert_eq!(status(std::slice::from_ref(&active)), "work · Pro");
        assert_eq!(status(std::slice::from_ref(&expired)), "Expired");
        assert_eq!(status(&[active, expired]), "2 accounts · 1 expired");
    }

    fn state(model: &str) -> ChatState {
        ChatState {
            harness: ChatHarness::Omp,
            options: vec![ChatOption {
                id: "model".into(),
                name: "Model".into(),
                category: Some("model".into()),
                current: model.into(),
                choices: Vec::<ChatChoice>::new(),
            }],
            ..ChatState::default()
        }
    }

    fn provider(id: &str, accounts: Vec<ChatAccount>) -> ChatProvider {
        ChatProvider {
            id: id.into(),
            name: None,
            accounts,
            methods: Vec::new(),
            sign_out: false,
            adds_accounts: true,
        }
    }

    #[test]
    fn the_models_provider_is_offered_when_its_sign_in_expired_or_a_turn_wanted_one() {
        let mut chat = state("anthropic/claude-opus-5-5");
        assert_eq!(sign_in_offer(&chat), None);
        // Another provider's lost sign-in is not this model's problem.
        let revoked = ChatAccount {
            expired: Some("revoked".into()),
            ..ChatAccount::default()
        };
        chat.providers = Some(vec![provider("openai-codex", vec![revoked])]);
        assert_eq!(sign_in_offer(&chat), None);
        chat.entries.push(ChatEntry::Error {
            message: "anthropic: 401 Unauthorized".into(),
        });
        assert_eq!(sign_in_offer(&chat), None);
        chat.providers
            .as_mut()
            .unwrap()
            .push(provider("anthropic", vec![]));
        assert_eq!(
            sign_in_offer(&chat),
            Some(Offer {
                provider: "anthropic",
                expired: None
            })
        );
        let lost = ChatAccount {
            label: Some("me@example.com".into()),
            expired: Some("Refresh token expired".into()),
            ..ChatAccount::default()
        };
        chat.providers.as_mut().unwrap()[1]
            .accounts
            .push(lost.clone());
        assert_eq!(
            sign_in_offer(&chat),
            Some(Offer {
                provider: "anthropic",
                expired: Some(&lost)
            })
        );
    }

    #[test]
    fn agents_with_one_provider_offer_it_when_a_turn_wanted_a_sign_in() {
        let mut chat = state("opus");
        chat.harness = ChatHarness::Claude;
        chat.entries.push(ChatEntry::Error {
            message: "Invalid API key · Please run /login".into(),
        });
        assert_eq!(
            sign_in_offer(&chat),
            Some(Offer {
                provider: "anthropic",
                expired: None
            })
        );
        chat.harness = ChatHarness::Codex;
        chat.entries.push(ChatEntry::Error {
            message: "The model is overloaded".into(),
        });
        assert_eq!(sign_in_offer(&chat), None);
    }

    #[test]
    fn a_provider_is_found_by_its_id_or_name() {
        let mut chat = state("anthropic/claude-opus-5-5");
        chat.providers = Some(vec![ChatProvider {
            name: Some("GitHub Copilot".into()),
            ..provider("github-copilot", Vec::new())
        }]);
        assert_eq!(find_provider(&chat, "GitHub Copilot"), "github-copilot");
        assert_eq!(find_provider(&chat, "github-copilot"), "github-copilot");
        assert_eq!(find_provider(&chat, "Moonshot"), "moonshot");
    }

    fn rows<'a>(picks: &[ProviderPick<'a>]) -> Vec<(&'a str, Option<&'a str>, &'a str)> {
        picks
            .iter()
            .map(|pick| (pick.provider, pick.choice, pick.action))
            .collect()
    }

    #[test]
    fn login_lists_the_chats_provider_first_then_the_others_matching_what_is_typed() {
        let mut chat = state("openrouter/anthropic/claude-opus-4");
        let me = ChatAccount {
            label: Some("me@example.com".into()),
            ..ChatAccount::default()
        };
        chat.providers = Some(vec![
            provider("anthropic", vec![me]),
            ChatProvider {
                name: Some("GitHub Copilot".into()),
                ..provider("github-copilot", Vec::new())
            },
            provider("openrouter", Vec::new()),
            ChatProvider {
                methods: vec![
                    ChatSignInMethod {
                        id: "chatgpt".into(),
                        label: "ChatGPT account".into(),
                    },
                    ChatSignInMethod {
                        id: "api-key".into(),
                        label: "API key".into(),
                    },
                ],
                ..provider("openai", Vec::new())
            },
        ]);
        assert_eq!(
            rows(&provider_picks(&chat, "", false)),
            [
                ("openrouter", None, "Sign in"),
                ("anthropic", None, "Add account"),
                ("github-copilot", None, "Sign in"),
                ("openai", Some("chatgpt"), "ChatGPT account"),
                ("openai", Some("api-key"), "API key"),
            ]
        );
        assert_eq!(
            rows(&provider_picks(&chat, " Router", false)),
            [("openrouter", None, "Sign in")]
        );
        assert_eq!(
            rows(&provider_picks(&chat, "copilot", false)),
            [("github-copilot", None, "Sign in")]
        );
        let anthropic = &provider_picks(&chat, "anthropic", false)[0];
        assert_eq!(
            pick_text(&chat, anthropic),
            ("Anthropic".to_owned(), "me@example.com".to_owned())
        );
    }

    #[test]
    fn logout_lists_the_accounts_the_agent_signs_out_from_the_chat() {
        let mut chat = state("anthropic/claude-opus-5-5");
        let account = |id: &str| ChatAccount {
            id: Some(id.into()),
            ..ChatAccount::default()
        };
        chat.providers = Some(vec![
            provider("anthropic", vec![account("a"), account("b")]),
            provider("openrouter", Vec::new()),
        ]);
        // The agent signs none out here.
        assert!(provider_picks(&chat, "", true).is_empty());
        chat.providers.as_mut().unwrap()[0].sign_out = true;
        chat.providers.as_mut().unwrap()[1].sign_out = true;
        assert_eq!(
            rows(&provider_picks(&chat, "", true)),
            [
                ("anthropic", Some("a"), "Sign out"),
                ("anthropic", Some("b"), "Sign out"),
            ]
        );
        // Accounts it can't tell apart sign out together.
        chat.providers.as_mut().unwrap()[0].accounts = vec![ChatAccount::default()];
        assert_eq!(
            rows(&provider_picks(&chat, "", true)),
            [("anthropic", None, "Sign out")]
        );
    }

    #[test]
    fn before_the_agent_lists_providers_login_offers_its_models_ones() {
        let mut chat = state("openrouter/z-ai/glm-5");
        chat.options[0].choices = ["anthropic/claude-opus-5-5", "openrouter/z-ai/glm-5"]
            .into_iter()
            .map(|value| ChatChoice {
                value: value.into(),
                name: value.into(),
                description: None,
                group: None,
            })
            .collect();
        assert!(provider_picks(&chat, "", false).is_empty());
        chat.harness = ChatHarness::OpenCode;
        assert_eq!(
            rows(&provider_picks(&chat, "", false)),
            [
                ("openrouter", None, "Sign in"),
                ("anthropic", None, "Sign in"),
            ]
        );
        assert!(provider_picks(&chat, "", true).is_empty());
    }
}
