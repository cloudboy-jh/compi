//! Review: a content pane listing, per project, the commits since you last reviewed it
//! and the agent that made each, under its work not committed yet
//! (`compi_protocol::review`). What the pane shows, every project or one, lives in the
//! daemon (`PaneContent::Review`); the lists, folds and reads are this window's.
//!
//! A pane reads its projects when first shown, then every `REFRESH` while active,
//! one read at a time. Rows hand off to the diff views beside the pane: the
//! Uncommitted row opens the repository's Changes list, a commit row that commit's
//! changes, as `compi diff COMMIT` does. **Mark reviewed** marks the HEAD the list showed.
use super::changes::{fold_chevron, line_counts};
use super::content::{LanguageHint, language_icon};
use super::*;
use crate::gui::controls::{self, ChipTone, IconName};
use crate::gui::language_icons::LanguageIcon;
use compi_protocol::chat::ChatHarness;
use compi_protocol::review::{
    MAX_REVIEW_PROJECTS, ProjectReview, ReviewCommit, ReviewContent, ReviewHistory, ReviewState,
};
use compi_protocol::{ContentEnvironment, FolderContent, PaneContent, Project};
use gpui::{AnyElement, ClickEvent, ElementId};

/// How often a shown pane reads its projects again.
const REFRESH: Duration = Duration::from_secs(15);
/// Projects with nothing new get a line each up to this many; more share one line.
const UP_TO_DATE_LINES: usize = 3;

/// One Review pane's client state.
struct ReviewPane {
    focus: FocusHandle,
    /// The projects the last read asked for, in order.
    projects: Vec<Project>,
    /// The last read's answer; `None` before the first.
    reviews: Option<Vec<ProjectReview>>,
    /// Projects whose rows are folded away.
    folded: HashSet<Project>,
    /// The project last unfolded, when it unfolded, and a counter for fresh reveals.
    unfolding: Option<(Project, Instant, u64)>,
    unfold_count: u64,
    /// A read is out.
    reading: bool,
    /// The last read finished then.
    read_at: Option<Instant>,
    /// Why the last read failed; the list shown is the one before.
    error: Option<String>,
    /// Projects whose Mark reviewed is on its way.
    marking: HashSet<Project>,
    /// Marks answered so far: a read that started before one may predate it.
    marks: u64,
}

/// A commit, or the Changes list, to show in the Files pane of `repo` beside Review pane
/// `beside` once that pane is drawn.
struct PendingChanges {
    beside: PaneId,
    environment: ContentEnvironment,
    repo: String,
    /// The commit's full id; `None` for the work not committed yet.
    commit: Option<String>,
}

/// The Review panes of this window.
#[derive(Default)]
pub(in crate::gui) struct ReviewUi {
    panes: HashMap<PaneId, ReviewPane>,
    changes: Option<PendingChanges>,
}

/// Whether `content` shows Review.
fn is_review(content: &PaneContent) -> bool {
    content.review().is_some()
}

/// Whether `history` has anything since review: commits, or work not committed yet.
fn has_news(history: &ReviewHistory) -> bool {
    !history.commits.is_empty() || history.uncommitted.files > 0
}

/// Lines `history`'s commits and uncommitted work add and remove.
fn history_lines(history: &ReviewHistory) -> (u64, u64) {
    history.commits.iter().fold(
        (
            u64::from(history.uncommitted.added),
            u64::from(history.uncommitted.removed),
        ),
        |(added, removed), commit| {
            (
                added + u64::from(commit.added),
                removed + u64::from(commit.removed),
            )
        },
    )
}

/// The agents credited in `history`, each once, newest first.
fn history_agents(history: &ReviewHistory) -> Vec<ChatHarness> {
    let mut agents = Vec::new();
    for commit in &history.commits {
        if let Some(by) = &commit.by
            && !agents.contains(&by.harness)
        {
            agents.push(by.harness);
        }
    }
    agents
}

/// `count` and `noun`, plural but for one: "1 commit", "3 commits".
fn counted(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// The icon of the file type `kind` names: an extension, or a file name without one.
fn kind_icon(kind: &str) -> Option<LanguageIcon> {
    language_icon(LanguageHint::Path(&format!("x.{kind}")))
        .or_else(|| language_icon(LanguageHint::Path(kind)))
}

/// What a commit's icon says: a merge, a tag, a revert, else the file type it changed
/// most.
enum CommitIcon {
    Glyph(IconName),
    Language(LanguageIcon),
}

fn commit_icon(commit: &ReviewCommit) -> CommitIcon {
    if commit.merge {
        CommitIcon::Glyph(IconName::GitMerge)
    } else if !commit.tags.is_empty() {
        CommitIcon::Glyph(IconName::Tag)
    } else if commit.summary.starts_with("Revert \"") {
        CommitIcon::Glyph(IconName::Undo2)
    } else {
        commit
            .kinds
            .first()
            .and_then(|kind| kind_icon(&kind.kind))
            .map_or(CommitIcon::Glyph(IconName::File), CommitIcon::Language)
    }
}

impl CompiApp {
    /// The Review command: this window's Review pane, else Review of the selected tab's
    /// project (every project for a tab in Home or outside a project) in place of the
    /// focused terminal, else beside the focused pane, else in a tab of its own.
    pub(super) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((session, tab, pane_id)) = self.window_kind_pane(is_review) {
            self.show_kind_pane(&session, tab, &pane_id);
            return;
        }
        let project = self
            .selected_tab()
            .and_then(|tab| tab.project.clone())
            .filter(|project| !self.is_home_project(project));
        self.place_content(
            PaneContent::Review(ReviewContent { project }),
            true,
            window,
            cx,
        );
    }

    /// A project heading's Review: Review of `project` beside the focused pane.
    pub(super) fn open_project_review(
        &mut self,
        project: Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.place_content(
            PaneContent::Review(ReviewContent {
                project: Some(project),
            }),
            false,
            window,
            cx,
        );
    }

    /// Review moved from `from` to pane `to` with its view: its list and folds go along.
    pub(super) fn move_review_pane(&mut self, from: &PaneId, to: &PaneId) {
        if let Some(pane) = self.review.panes.remove(from) {
            self.review.panes.insert(to.clone(), pane);
        }
    }

    /// The projects `content` lists: its one, else every project Review lists.
    fn review_projects(&self, content: &ReviewContent) -> Vec<Project> {
        match &content.project {
            Some(project) => vec![project.clone()],
            None => {
                let mut projects = self.config.review_projects();
                projects.truncate(MAX_REVIEW_PROJECTS);
                projects
            }
        }
    }

    /// Before drawing: state for each Review pane, a read for each shown one that has
    /// none yet, whose projects changed or whose last read is `REFRESH` old, and a
    /// commit or Changes list waiting for its Files pane shown once it is drawn.
    pub(super) fn prepare_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let content_of = |pane: &PaneId| match content::find_pane_content(workspace, pane) {
            Some(PaneContent::Review(review)) => Some(review.clone()),
            _ => None,
        };
        let moving = self.views.moving_from();
        self.review
            .panes
            .retain(|pane, _| content_of(pane).is_some() || moving == Some(pane));
        let shown: Vec<(PaneId, ReviewContent)> = self
            .shown_content_panes()
            .filter_map(|pane| Some((pane.clone(), content_of(pane)?)))
            .collect();
        for (pane_id, content) in shown {
            let projects = self.review_projects(&content);
            let pane = self
                .review
                .panes
                .entry(pane_id.clone())
                .or_insert_with(|| ReviewPane {
                    focus: cx.focus_handle(),
                    projects: Vec::new(),
                    reviews: None,
                    folded: HashSet::new(),
                    unfolding: None,
                    unfold_count: 0,
                    reading: false,
                    read_at: None,
                    error: None,
                    marking: HashSet::new(),
                    marks: 0,
                });
            let due = pane.projects != projects
                || pane
                    .read_at
                    .is_none_or(|read| window.is_window_active() && read.elapsed() >= REFRESH);
            if !pane.reading && due {
                self.read_review(pane_id, projects, cx);
            }
        }
        self.show_review_changes(window, cx);
    }

    /// Reads `projects`' reviews for pane `pane_id` on a background thread; the answer
    /// is dropped when the pane is gone, and read again when a mark landed meanwhile.
    /// The window draws again `REFRESH` later, which reads again while the pane shows.
    fn read_review(&mut self, pane_id: PaneId, projects: Vec<Project>, cx: &mut Context<Self>) {
        let Some(pane) = self.review.panes.get_mut(&pane_id) else {
            return;
        };
        pane.reading = true;
        pane.projects = projects.clone();
        let marks = pane.marks;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    (|| -> crate::Result<_> { target.connect_existing()?.read_review(projects) })()
                        .map_err(|error| error.to_string())
                })
                .await;
            let updated = this.update(cx, |this, cx| {
                if let Some(pane) = this.review.panes.get_mut(&pane_id) {
                    pane.reading = false;
                    if pane.marks != marks {
                        pane.read_at = None;
                    } else {
                        pane.read_at = Some(Instant::now());
                        match read {
                            Ok(reviews) => {
                                pane.reviews = Some(reviews);
                                pane.error = None;
                            }
                            Err(error) => pane.error = Some(error),
                        }
                    }
                }
                cx.notify();
            });
            if updated.is_err() {
                return;
            }
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Mark reviewed: `project` is reviewed up to `head`, the HEAD its list showed; its
    /// entry becomes the daemon's answer.
    fn mark_reviewed(
        &mut self,
        pane_id: &PaneId,
        project: Project,
        head: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.review.panes.get_mut(pane_id) else {
            return;
        };
        if !pane.marking.insert(project.clone()) {
            return;
        }
        let target = self.target.clone();
        let pane_id = pane_id.clone();
        cx.spawn(async move |this, cx| {
            let marked = {
                let project = project.clone();
                cx.background_executor()
                    .spawn(async move {
                        (|| -> crate::Result<_> { target.connect()?.mark_reviewed(project, head) })(
                        )
                        .map_err(|error| error.to_string())
                    })
                    .await
            };
            this.update(cx, |this, cx| {
                let Some(pane) = this.review.panes.get_mut(&pane_id) else {
                    return;
                };
                pane.marking.remove(&project);
                pane.marks += 1;
                match marked {
                    Ok(Some(review)) => {
                        if let Some(entry) = pane
                            .reviews
                            .iter_mut()
                            .flatten()
                            .find(|entry| entry.project == project)
                        {
                            *entry = review;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let name = this.project_name(&project);
                        this.global_error = Some(format!("Cannot mark {name} reviewed: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows `commit` (the Changes list for `None`) of `repo` in its Files pane beside
    /// Review pane `beside`, opening one there when the tab has none.
    fn open_review_changes(
        &mut self,
        beside: &PaneId,
        environment: ContentEnvironment,
        repo: String,
        commit: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = PendingChanges {
            beside: beside.clone(),
            environment,
            repo,
            commit,
        };
        if self.review_changes_pane(&pending).is_none() {
            let content = PaneContent::Files(FolderContent {
                environment: pending.environment.clone(),
                root: pending.repo.clone(),
                tabs: Vec::new(),
                active: None,
            });
            if !self.open_content_beside(beside, content) {
                return;
            }
        }
        self.review.changes = Some(pending);
        self.show_review_changes(window, cx);
    }

    /// The Files pane at `pending`'s repository in the tab of its Review pane.
    fn review_changes_pane(&self, pending: &PendingChanges) -> Option<PaneId> {
        let tab = self
            .workspace
            .as_ref()?
            .sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .find(|tab| layout_contains_pane(&tab.layout, &pending.beside))?;
        content::reusable_content(
            &tab.layout,
            &pending.beside,
            &pending.environment,
            Some(&pending.repo),
            None,
        )
        .map(|(pane_id, _)| pane_id.clone())
    }

    /// The waiting commit or Changes list, once its Files pane is drawn; forgotten when
    /// the pane did not open.
    fn show_review_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = &self.review.changes else {
            return;
        };
        match self.review_changes_pane(pending) {
            Some(pane_id) if self.content.panes.contains_key(&pane_id) => {
                let Some(pending) = self.review.changes.take() else {
                    return;
                };
                self.focus_pane(pane_id.clone());
                match pending.commit {
                    Some(id) => self.show_commit_changes(&pane_id, id, window, cx),
                    None => self.show_changes_list(&pane_id, window, cx),
                }
            }
            Some(_) => {}
            None if !self.mutation_pending => self.review.changes = None,
            None => {}
        }
    }

    /// Opens thread `chat`, the one a commit is credited to, as the palette's Threads do.
    fn open_review_thread(&mut self, chat: String, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.target.clone();
        cx.spawn_in(window, async move |this, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move { palette::fetch_threads(&target) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match listed {
                    Ok(threads) => {
                        let found = threads
                            .iter()
                            .find(|thread| thread.chat.id == chat)
                            .map(|thread| thread.chat.clone());
                        this.sidebar_threads_listed(threads);
                        match found {
                            Some(chat) => this.open_thread(chat, window, cx),
                            None => {
                                this.global_error = Some("That thread no longer exists".into());
                            }
                        }
                    }
                    Err(error) => {
                        this.global_error = Some(format!("Cannot list the threads: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether `pane` is a Review pane with client state, and its focus handle.
    pub(super) fn review_pane_focus(&self, pane: &PaneId) -> Option<&FocusHandle> {
        self.review.panes.get(pane).map(|pane| &pane.focus)
    }

    /// Whether `focused` is inside one of this window's Review panes.
    pub(super) fn review_owns(&self, focused: &FocusHandle, window: &Window, cx: &App) -> bool {
        self.review
            .panes
            .values()
            .any(|pane| *focused == pane.focus || pane.focus.contains_focused(window, cx))
    }

    /// Where the keyboard should go in the focused Review pane `pane_id`: the pane, or
    /// `None` when it is there.
    pub(super) fn review_keyboard(
        &self,
        pane_id: &PaneId,
        window: &Window,
        cx: &App,
    ) -> Option<FocusHandle> {
        let pane = self.review.panes.get(pane_id)?;
        (!pane.focus.contains_focused(window, cx)).then(|| pane.focus.clone())
    }

    /// Keys in a Review pane: Esc shows a terminal's shell again.
    fn review_key_down(
        &mut self,
        pane_id: &PaneId,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let modifiers = &key.modifiers;
        let plain = !modifiers.control && !modifiers.alt && !modifiers.platform && !modifiers.shift;
        if !self.handle_app_key(event, window, cx) && key.key == "escape" && plain {
            self.escape_to_shell(pane_id);
        }
        // Nothing typed in Review reaches a shell.
        cx.stop_propagation();
        cx.notify();
    }

    /// One Review pane: the header, then the list.
    pub(super) fn render_review_pane(&self, pane_id: &PaneId, cx: &Context<Self>) -> AnyElement {
        let Some(pane) = self.review.panes.get(pane_id) else {
            return div().into_any_element();
        };
        let colors = *self.colors();
        let content = self
            .workspace
            .as_ref()
            .and_then(|workspace| content::find_pane_content(workspace, pane_id))
            .and_then(PaneContent::review);
        let key_pane = pane_id.clone();
        let click_pane = pane_id.clone();
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .track_focus(&pane.focus)
            .text_color(color(modal_text_color(colors.foreground, &colors)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.review_key_down(&key_pane, event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if let Some(pane) = this.review.panes.get(&click_pane) {
                        window.focus(&pane.focus, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(self.render_review_header(
                pane_id,
                content.and_then(|content| content.project.as_ref()),
                cx,
            ))
            .child(self.render_review_body(pane_id, pane, cx))
            .into_any_element()
    }

    /// The header line: Review, the project shown alone, and All projects for it.
    fn render_review_header(
        &self,
        pane_id: &PaneId,
        project: Option<&Project>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let all = project.map(|_| {
            let pane_id = pane_id.clone();
            controls::text_button("review-all-projects", "All projects")
                .header()
                .tooltip("Review every project")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mutate(
                        WorkspaceMutation::UpdateContent {
                            pane_id: pane_id.clone(),
                            content: PaneContent::Review(ReviewContent::default()),
                        },
                        false,
                    );
                    cx.notify();
                }))
        });
        div()
            .flex_none()
            .h(px(HEIGHT_TOOLBAR))
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(color(colors.border))
            .child(controls::glyph(IconName::GitCommitHorizontal, muted))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Review"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(UI_MICRO_TEXT_SIZE))
                    .text_color(muted)
                    .children(project.map(|project| self.project_name(project))),
            )
            .children(all)
            .into_any_element()
    }

    /// A centred message in place of the list.
    fn review_message(
        &self,
        title: &'static str,
        detail: Option<String>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let actions = detail.map(|detail| {
            div()
                .max_w(px(480.0))
                .text_size(ui_rems(UI_MICRO_TEXT_SIZE))
                .child(detail)
                .into_any_element()
        });
        controls::empty_state(title, actions, cx)
            .flex_1()
            .min_h_0()
            .into_any_element()
    }

    /// The list: a summary, a block per project with something new, a line per project
    /// that failed, then the projects up to date.
    fn render_review_body(
        &self,
        pane_id: &PaneId,
        pane: &ReviewPane,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(reviews) = &pane.reviews else {
            return match &pane.error {
                Some(error) => self.review_message("Cannot read Review", Some(error.clone()), cx),
                None => self.review_message("Reading Git history…", None, cx),
            };
        };
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let mut active = Vec::new();
        let mut failed = Vec::new();
        let mut current = Vec::new();
        for (index, review) in reviews.iter().enumerate() {
            match &review.state {
                ReviewState::NotRepository => {}
                ReviewState::Failed { message } => failed.push((review, message)),
                ReviewState::Read(history) if has_news(history) => {
                    active.push((index, review, &**history));
                }
                ReviewState::Read(history) => current.push((review, &**history)),
            }
        }
        if active.is_empty() && failed.is_empty() {
            return self.review_message(
                "Nothing new since your last review",
                pane.error.clone(),
                cx,
            );
        }
        let commits: usize = active
            .iter()
            .map(|(_, _, history)| history.commits.len())
            .sum();
        let (added, removed) = active
            .iter()
            .map(|(_, _, history)| history_lines(history))
            .fold((0, 0), |(added, removed), (more, fewer)| {
                (added + more, removed + fewer)
            });
        let summary = (!active.is_empty()).then(|| {
            div()
                .flex_none()
                .px(ui_rems(8.0))
                .pb(ui_rems(6.0))
                .flex()
                .items_center()
                .gap_1()
                .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                .text_color(muted)
                .child(format!(
                    "Since your last review · {} · {}",
                    counted(active.len(), "project"),
                    counted(commits, "commit"),
                ))
                .when((added, removed) != (0, 0), |line| line.child("·"))
                .children(line_counts(added, removed, &colors))
        });
        let error = pane.error.as_ref().map(|error| {
            controls::inline_error(format!("Not updated: {error}"), colors.background, cx)
                .flex_none()
                .px(ui_rems(8.0))
                .pb(ui_rems(6.0))
        });
        let blocks = active.into_iter().map(|(index, review, history)| {
            self.render_review_project(pane_id, pane, index, review, history, cx)
        });
        let failures = failed.into_iter().map(|(review, message)| {
            self.review_line(
                &review.project,
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .text_color(muted)
                    .child(message.clone())
                    .into_any_element(),
            )
        });
        let up_to_date = if current.len() <= UP_TO_DATE_LINES {
            current
                .into_iter()
                .map(|(review, history)| {
                    self.review_line(
                        &review.project,
                        div()
                            .flex()
                            .items_center()
                            .gap(ui_rems(8.0))
                            .child(self.review_branch(history))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                                    .text_color(muted)
                                    .child("Up to date"),
                            )
                            .into_any_element(),
                    )
                })
                .collect::<Vec<_>>()
        } else {
            vec![
                div()
                    .flex_none()
                    .h(ui_rems(HEIGHT_ROW))
                    .px(ui_rems(8.0))
                    .flex()
                    .items_center()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .text_color(muted)
                    .child(format!("{} more projects up to date", current.len()))
                    .into_any_element(),
            ]
        };
        div()
            .id("review-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_3()
            .py_3()
            .flex()
            .flex_col()
            .gap_1()
            .children(summary)
            .children(error)
            .children(blocks)
            .children(failures)
            .children(up_to_date)
            .into_any_element()
    }

    /// The branch, and the commits it has that its upstream lacks.
    fn review_branch(&self, history: &ReviewHistory) -> Div {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let warm = color(modal_text_color(colors.modified, &colors));
        let mono = self.typography.font.family.clone();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(ui_rems(8.0))
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .font_family(mono)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(muted)
                    .child(controls::glyph(IconName::GitBranch, muted))
                    .child(
                        history
                            .branch
                            .clone()
                            .unwrap_or_else(|| "detached HEAD".to_owned()),
                    ),
            )
            .when(history.ahead > 0, |line| {
                line.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(warm)
                        .child(controls::glyph(IconName::ArrowUp, warm))
                        .child(format!("{} not pushed", history.ahead)),
                )
            })
    }

    /// A project's one line without rows: its icon and name, then `rest`.
    fn review_line(&self, project: &Project, rest: AnyElement) -> AnyElement {
        div()
            .flex_none()
            .h(ui_rems(HEIGHT_ROW))
            .px(ui_rems(8.0))
            .flex()
            .items_center()
            .gap(ui_rems(8.0))
            .child(div().flex_none().w(px(14.0)))
            .child(self.project_icon(Some(project), ICON_MARK))
            .child(
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.project_name(project)),
            )
            .child(div().flex_1().min_w_0().child(rest))
            .into_any_element()
    }

    /// The agent mark of `harness`, its name and `detail` in a tooltip.
    fn review_mark(
        &self,
        id: impl Into<ElementId>,
        harness: ChatHarness,
        detail: Option<&'static str>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex_none()
            .size(px(ICON_MARK))
            .child(
                gpui::img(chat::harness_mark(harness))
                    .flex_none()
                    .size(px(ICON_MARK)),
            )
            .tooltip_show_delay(controls::tooltip_delay())
            .tooltip(controls::tooltip(
                harness.name(),
                detail.map(SharedString::from),
                None,
            ))
    }

    /// A project with something new: its line, then, unfolded, its uncommitted work and
    /// commits, the pushed ones under a divider.
    fn render_review_project(
        &self,
        pane_id: &PaneId,
        pane: &ReviewPane,
        index: usize,
        review: &ProjectReview,
        history: &ReviewHistory,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let project = &review.project;
        let folded = pane.folded.contains(project);
        let (added, removed) = history_lines(history);
        let marks = history_agents(history)
            .into_iter()
            .enumerate()
            .map(|(agent, harness)| {
                self.review_mark(("review-agent", index * 64 + agent), harness, None)
            });
        let reason = if history.head.is_none() {
            Some("This repository has no commit yet")
        } else if history.commits.is_empty() {
            Some("No commits since your last review")
        } else {
            None
        };
        let (mark_pane, mark_project, head) = (
            pane_id.clone(),
            project.clone(),
            history.head.clone().unwrap_or_default(),
        );
        let mark = controls::text_button(("review-mark-reviewed", index), "Mark reviewed")
            .tooltip("Clear these commits from Review")
            .loading(pane.marking.contains(project))
            .disabled_because(reason)
            .tab_stop(false)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mark_reviewed(&mark_pane, mark_project.clone(), head.clone(), cx);
                cx.stop_propagation();
            }));
        let (fold_pane, fold_project) = (pane_id.clone(), project.clone());
        let line = div()
            .id(("review-project", index))
            .relative()
            .h(ui_rems(HEIGHT_ROW))
            .px(ui_rems(8.0))
            .flex()
            .items_center()
            .gap(ui_rems(8.0))
            .rounded(ui_rems(RADIUS_CONTROL))
            .child(
                controls::hover_fill(
                    "hover",
                    controls::CLEAR,
                    colors.surface_hover,
                    colors.pressed,
                )
                .rounded(ui_rems(RADIUS_CONTROL)),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(pane) = this.review.panes.get_mut(&fold_pane) {
                    if pane.folded.remove(&fold_project) {
                        pane.unfold_count = pane.unfold_count.wrapping_add(1);
                        pane.unfolding =
                            Some((fold_project.clone(), Instant::now(), pane.unfold_count));
                    } else {
                        pane.folded.insert(fold_project.clone());
                        if pane
                            .unfolding
                            .as_ref()
                            .is_some_and(|(project, _, _)| project == &fold_project)
                        {
                            pane.unfolding = None;
                        }
                    }
                }
                cx.notify();
            }))
            .child(fold_chevron(folded, muted))
            .child(self.project_icon(Some(project), ICON_MARK))
            .child(
                div()
                    .flex_none()
                    .text_size(ui_rems(UI_BODY_TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.project_name(project)),
            )
            .child(self.review_branch(history))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .text_color(muted)
                    .child(counted(history.commits.len(), "commit"))
                    .when((added, removed) != (0, 0), |counts| counts.child("·"))
                    .children(line_counts(added, removed, &colors)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(marks),
            )
            .child(mark);
        let unfolding = pane.unfolding.as_ref().and_then(|(p, since, count)| {
            (p == project && !motion::reduced() && since.elapsed() < motion::layout())
                .then_some(*count)
        });
        let rows = if folded {
            Vec::new()
        } else {
            let rows = self.render_review_rows(pane_id, index, review, history, cx);
            if let Some(count) = unfolding {
                let id = SharedString::from(format!("review-unfold-{pane_id}-{count}"));
                rows.into_iter()
                    .enumerate()
                    .map(|(row_index, row)| {
                        motion::reveal(
                            ElementId::NamedInteger(id.clone(), row_index as u64),
                            true,
                            motion::ROOM,
                            row,
                            |row, frame| {
                                div().opacity(frame.progress).child(row).into_any_element()
                            },
                        )
                        .into_any_element()
                    })
                    .collect()
            } else {
                rows
            }
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .rounded(ui_rems(RADIUS_CARD))
            .when(!folded, |block| block.pb_1().bg(color(colors.surface)))
            .child(line)
            .children(rows)
            .into_any_element()
    }

    /// The rows of an unfolded project: Uncommitted, the commits newest first with the
    /// pushed divider above the first pushed one, and a note when older ones were cut.
    fn render_review_rows(
        &self,
        pane_id: &PaneId,
        index: usize,
        review: &ProjectReview,
        history: &ReviewHistory,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let now_ms = crate::chat::now_ms();
        let environment = &review.project.environment;
        let mut rows = Vec::new();
        let uncommitted = history.uncommitted;
        if uncommitted.files > 0 {
            let (pane, environment, repo) =
                (pane_id.clone(), environment.clone(), history.repo.clone());
            rows.push(
                review_row(("review-uncommitted", index), &colors)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_review_changes(
                            &pane,
                            environment.clone(),
                            repo.clone(),
                            None,
                            window,
                            cx,
                        );
                        cx.notify();
                    }))
                    .child(row_slot().child(controls::glyph(IconName::Pencil, muted)))
                    .child(row_slot())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .italic()
                            .child("Uncommitted")
                            .child(div().text_color(muted).child(format!(
                                " · {}",
                                counted(uncommitted.files as usize, "file")
                            ))),
                    )
                    .child(self.review_row_end(
                        None,
                        "now".to_owned(),
                        Some((u64::from(uncommitted.added), u64::from(uncommitted.removed))),
                    ))
                    .into_any_element(),
            );
        }
        let first_pushed = history.upstream.as_ref().and_then(|upstream| {
            let at = history.commits.iter().position(|commit| commit.pushed)?;
            Some((at, upstream))
        });
        for (row, commit) in history.commits.iter().enumerate() {
            if let Some((_, upstream)) = first_pushed.filter(|(at, _)| *at == row) {
                rows.push(self.review_pushed_divider(upstream));
            }
            rows.push(self.render_review_commit(
                pane_id,
                index * 1024 + row,
                review,
                history,
                commit,
                now_ms,
                cx,
            ));
        }
        if history.truncated {
            rows.push(
                div()
                    .h(ui_rems(HEIGHT_ROW))
                    .px(ui_rems(8.0))
                    .flex()
                    .items_center()
                    .gap(ui_rems(8.0))
                    .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
                    .text_color(muted)
                    .child(div().flex_none().w(px(14.0)))
                    .child(row_slot())
                    .child(row_slot())
                    .child("Older commits not shown")
                    .into_any_element(),
            );
        }
        rows
    }

    /// "Pushed to `upstream`" above the first commit the upstream has.
    fn review_pushed_divider(&self, upstream: &str) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        div()
            .mx(ui_rems(8.0))
            .h(ui_rems(HEIGHT_ROW))
            .flex()
            .items_center()
            .gap(ui_rems(8.0))
            .border_t_1()
            .border_color(color(colors.border))
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .text_color(muted)
            .child(div().flex_none().w(px(14.0)))
            .child(row_slot().child(controls::glyph(IconName::CloudUpload, muted)))
            .child("Pushed to")
            .child(
                div()
                    .font_family(self.typography.font.family.clone())
                    .child(upstream.to_owned()),
            )
            .into_any_element()
    }

    /// A commit's row: its icon, its agent's mark, tags and summary, short id, age and
    /// lines. A click shows its changes; a click on the mark of a commit a chat made
    /// opens that chat.
    #[allow(clippy::too_many_arguments)]
    fn render_review_commit(
        &self,
        pane_id: &PaneId,
        row: usize,
        review: &ProjectReview,
        history: &ReviewHistory,
        commit: &ReviewCommit,
        now_ms: u64,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        let icon = match commit_icon(commit) {
            CommitIcon::Glyph(icon) => controls::glyph(icon, muted).into_any_element(),
            CommitIcon::Language(icon) => icon.image(self.theme.is_dark()).into_any_element(),
        };
        let kinds = (!commit.kinds.is_empty()).then(|| {
            commit
                .kinds
                .iter()
                .map(|kind| format!("{} {}", kind.kind, counted(kind.lines as usize, "line")))
                .collect::<Vec<_>>()
                .join(" · ")
        });
        let icon = div()
            .id(("review-commit-icon", row))
            .flex_none()
            .w(px(ICON_MARK))
            .flex()
            .items_center()
            .justify_center()
            .child(icon)
            .when_some(kinds, |slot, kinds| {
                slot.tooltip_show_delay(controls::tooltip_delay())
                    .tooltip(controls::tooltip(
                        "Lines changed by file type",
                        Some(kinds.into()),
                        None,
                    ))
            });
        let mark = commit.by.as_ref().map(|by| {
            let detail = by.chat.as_ref().map(|_| "In a chat; click to open it");
            let mark = self.review_mark(("review-commit-mark", row), by.harness, detail);
            match &by.chat {
                Some(chat) => {
                    let chat = chat.clone();
                    mark.cursor_pointer().on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.open_review_thread(chat.clone(), window, cx);
                            cx.stop_propagation();
                        },
                    ))
                }
                None => mark,
            }
        });
        let tags = commit
            .tags
            .iter()
            .map(|tag| controls::chip(tag.clone(), ChipTone::Tint(colors.modified)));
        let age_ms = u64::try_from(commit.time).unwrap_or(0).saturating_mul(1000);
        let (pane, environment, repo, id) = (
            pane_id.clone(),
            review.project.environment.clone(),
            history.repo.clone(),
            commit.id.clone(),
        );
        review_row(("review-commit", row), &colors)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_review_changes(
                    &pane,
                    environment.clone(),
                    repo.clone(),
                    Some(id.clone()),
                    window,
                    cx,
                );
                cx.notify();
            }))
            .child(icon)
            .child(row_slot().children(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(tags)
                    .child(div().min_w_0().truncate().child(commit.summary.clone())),
            )
            .child(self.review_row_end(
                Some(&commit.short),
                crate::chat::age_label(age_ms, now_ms),
                (!commit.merge).then(|| (u64::from(commit.added), u64::from(commit.removed))),
            ))
            .into_any_element()
    }

    /// A row's right end: the short id, the age and the lines in fixed columns, so rows
    /// line up.
    fn review_row_end(&self, short: Option<&str>, age: String, lines: Option<(u64, u64)>) -> Div {
        let colors = *self.colors();
        let muted = color(modal_text_color(colors.muted, &colors));
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(ui_rems(8.0))
            .text_size(ui_rems(UI_SMALL_TEXT_SIZE))
            .child(
                div()
                    .w(ui_rems(64.0))
                    .text_color(muted)
                    .font_family(self.typography.font.family.clone())
                    .children(short.map(str::to_owned)),
            )
            .child(
                div()
                    .w(ui_rems(32.0))
                    .flex()
                    .justify_end()
                    .text_color(muted)
                    .child(age),
            )
            .child(
                div().w(ui_rems(96.0)).flex().justify_end().children(
                    lines.and_then(|(added, removed)| line_counts(added, removed, &colors)),
                ),
            )
    }
}

/// A row of a project's list, clickable, its first column under the project's icon.
fn review_row(id: impl Into<ElementId>, colors: &ThemeColors) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .h(ui_rems(HEIGHT_ROW))
        .mx(ui_rems(4.0))
        .px(ui_rems(4.0))
        .flex()
        .items_center()
        .gap(ui_rems(8.0))
        .rounded(ui_rems(RADIUS_CONTROL))
        .cursor_pointer()
        .text_size(ui_rems(UI_BODY_TEXT_SIZE))
        .child(
            controls::hover_fill(
                "hover",
                controls::CLEAR,
                colors.surface_hover,
                colors.pressed,
            )
            .rounded(ui_rems(RADIUS_CONTROL)),
        )
        .child(div().flex_none().w(px(14.0)))
}

/// A row's icon or mark column.
fn row_slot() -> Div {
    div()
        .flex_none()
        .w(px(ICON_MARK))
        .flex()
        .items_center()
        .justify_center()
}

#[cfg(test)]
mod tests {
    use super::*;
    use compi_protocol::review::{ReviewCredit, ReviewKind, ReviewTotals};

    #[test]
    fn a_commit_icon_says_what_happened_before_what_it_changed() {
        let commit = |summary: &str, merge: bool, tags: &[&str], kinds: &[&str]| ReviewCommit {
            summary: summary.into(),
            merge,
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            kinds: kinds
                .iter()
                .map(|kind| ReviewKind {
                    kind: (*kind).to_owned(),
                    lines: 1,
                })
                .collect(),
            ..ReviewCommit::default()
        };
        let glyph = |commit: &ReviewCommit| match commit_icon(commit) {
            CommitIcon::Glyph(icon) => Some(icon),
            CommitIcon::Language(_) => None,
        };
        assert_eq!(
            glyph(&commit("Merge branch x", true, &["v1"], &["rs"])),
            Some(IconName::GitMerge)
        );
        assert_eq!(
            glyph(&commit("Release", false, &["v1"], &["rs"])),
            Some(IconName::Tag)
        );
        assert_eq!(
            glyph(&commit("Revert \"Warm WSL\"", false, &[], &["rs"])),
            Some(IconName::Undo2)
        );
        assert!(matches!(
            commit_icon(&commit("Fix", false, &[], &["rs", "md"])),
            CommitIcon::Language(LanguageIcon::Rust)
        ));
        assert!(matches!(
            commit_icon(&commit("Docs", false, &[], &["md"])),
            CommitIcon::Language(LanguageIcon::Markdown)
        ));
        assert_eq!(
            glyph(&commit("Image", false, &[], &["png"])),
            Some(IconName::File)
        );
        assert_eq!(
            glyph(&commit("Empty", false, &[], &[])),
            Some(IconName::File)
        );
    }

    #[test]
    fn a_projects_totals_and_agents_cover_its_commits_and_uncommitted_work() {
        let by = |harness| {
            Some(ReviewCredit {
                harness,
                chat: None,
            })
        };
        let history = ReviewHistory {
            commits: vec![
                ReviewCommit {
                    added: 10,
                    removed: 2,
                    by: by(ChatHarness::Codex),
                    ..ReviewCommit::default()
                },
                ReviewCommit {
                    added: 5,
                    by: by(ChatHarness::Claude),
                    ..ReviewCommit::default()
                },
                ReviewCommit {
                    removed: 7,
                    by: by(ChatHarness::Codex),
                    ..ReviewCommit::default()
                },
            ],
            uncommitted: ReviewTotals {
                files: 1,
                added: 1,
                removed: 1,
            },
            ..ReviewHistory::default()
        };
        assert_eq!(history_lines(&history), (16, 10));
        assert_eq!(
            history_agents(&history),
            [ChatHarness::Codex, ChatHarness::Claude]
        );
        assert!(has_news(&history));
        assert!(!has_news(&ReviewHistory::default()));
    }
}
