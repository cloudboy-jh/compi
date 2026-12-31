//! Optional constraints on the complete listing, independent of its ordering.
use super::super::super::changes::truncate_middle;
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Facet {
    Project,
    Branch,
    Checkout,
    Agent,
    Environment,
    Activity,
}

impl Facet {
    const ALL: [Self; 6] = [
        Self::Project,
        Self::Branch,
        Self::Checkout,
        Self::Agent,
        Self::Environment,
        Self::Activity,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::Branch => "Branch",
            Self::Checkout => "Checkout",
            Self::Agent => "Agent",
            Self::Environment => "Environment",
            Self::Activity => "Activity",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Project => IconName::Folder,
            Self::Branch => IconName::GitBranch,
            Self::Checkout => IconName::ListTree,
            Self::Agent => IconName::Brain,
            Self::Environment => IconName::Server,
            Self::Activity => IconName::Clock,
        }
    }

    fn value(self, item: &SessionItem) -> &str {
        match self {
            Self::Project => &item.project_key,
            Self::Branch => item.branch.as_deref().unwrap_or_default(),
            Self::Checkout if item.linked => "Worktrees",
            Self::Checkout if item.branch.is_some() => "Main checkout",
            Self::Checkout => "Other folders",
            Self::Agent => item.harness.name(),
            Self::Environment => &item.environment,
            Self::Activity => match item.activity {
                ThreadActivity::Working => "Running",
                ThreadActivity::Waiting => "Waiting",
                ThreadActivity::Idle => "Completed",
            },
        }
    }
}

#[derive(Clone)]
pub(super) struct Filter {
    facet: Facet,
    value: SharedString,
    label: SharedString,
}

impl Filter {
    pub(super) fn new(facet: Facet, item: &SessionItem) -> Self {
        let value: SharedString = facet.value(item).into();
        let label = if facet == Facet::Project {
            item.project.name().into()
        } else {
            value.clone()
        };
        Self {
            facet,
            value,
            label,
        }
    }

    pub(super) fn matches(&self, item: &SessionItem) -> bool {
        self.facet.value(item) == self.value.as_ref()
    }
}

impl CompiApp {
    pub(super) fn change_session_filter(
        &mut self,
        chat: &str,
        facet: Option<Facet>,
        choice: Option<Filter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = self
            .chat
            .chats
            .get_mut(chat)
            .and_then(|model| model.sessions.as_mut())
        else {
            return;
        };
        sheet
            .filters
            .retain(|f| facet.is_some_and(|facet| f.facet != facet));
        sheet.filters.extend(choice);
        sheet.filters_open = false;
        sheet.arrange(cx);
        window.focus(&sheet.search_focus(cx), cx);
        cx.notify();
    }

    pub(super) fn session_filters(
        &self,
        chat: &str,
        sheet: &SessionSheet,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id: SharedString = chat.into();
        let mut entries = Vec::new();
        if sheet.filters_open {
            for facet in Facet::ALL {
                let current = sheet.filters.iter().find(|filter| filter.facet == facet);
                let option = |label: SharedString, choice: Option<Filter>| {
                    let checked = current.map(|f| &f.value) == choice.as_ref().map(|f| &f.value);
                    let chat = id.clone();
                    controls::menu_item(
                        label,
                        cx.listener(move |this, _, window, cx| {
                            this.change_session_filter(
                                &chat,
                                Some(facet),
                                choice.clone(),
                                window,
                                cx,
                            );
                        }),
                    )
                    .checked(checked)
                    .into()
                };
                // Constrain each list by the other chips, not its own selection.
                let mut values = BTreeMap::new();
                for item in sheet.items.iter() {
                    let value = facet.value(item);
                    if value.is_empty()
                        || sheet
                            .filters
                            .iter()
                            .any(|f| f.facet != facet && !f.matches(item))
                    {
                        continue;
                    }
                    let name = if facet == Facet::Project {
                        item.project.name()
                    } else {
                        value
                    };
                    values.entry((name, value)).or_insert(item);
                }
                let mut options = vec![option("All".into(), None)];
                let mut values = values.into_iter().peekable();
                let mut previous = None;
                let limit = if sheet.wide { 32 } else { 19 };
                while let Some(((name, _), item)) = values.next() {
                    let duplicate = previous == Some(name)
                        || values.peek().is_some_and(|((next, _), _)| *next == name);
                    previous = Some(name);
                    let choice = Filter::new(facet, item);
                    let label = if duplicate {
                        let root = item.project.root.trim_end_matches(['/', '\\']);
                        let parent = root.rsplit_once(['/', '\\']).map_or(root, |(dir, _)| dir);
                        truncate_middle(&format!("{name} · {parent}"), limit)
                            .into_owned()
                            .into()
                    } else {
                        match truncate_middle(name, limit) {
                            std::borrow::Cow::Borrowed(_) => choice.label.clone(),
                            std::borrow::Cow::Owned(short) => short.into(),
                        }
                    };
                    options.push(option(label, Some(choice)));
                }
                entries.push(controls::submenu_with_icon(
                    facet.icon(),
                    facet.label(),
                    options,
                ));
            }
            if !sheet.filters.is_empty() {
                entries.push(controls::MenuEntry::Separator);
                let chat = id.clone();
                entries.push(
                    controls::menu_item(
                        "Clear filters",
                        cx.listener(move |this, _, window, cx| {
                            this.change_session_filter(&chat, None, None, window, cx);
                        }),
                    )
                    .into(),
                );
            }
        }
        controls::menu(
            "session-filter-menu",
            text_button("session-filter-button", "Filters")
                .header()
                .icon(IconName::SlidersHorizontal)
                .key("tab")
                .menu_open(sheet.filters_open),
            sheet.filters_open,
            entries,
        )
        .anchor(Anchor::TopRight)
        .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
            if let Some(sheet) = this
                .chat
                .chats
                .get_mut(id.as_ref())
                .and_then(|model| model.sessions.as_mut())
            {
                sheet.filters_open = *open;
                if !open {
                    window.focus(&sheet.search_focus(cx), cx);
                }
                cx.notify();
            }
        }))
        .into_any_element()
    }

    pub(super) fn session_filter_chips(
        &self,
        chat: &str,
        sheet: &SessionSheet,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id: SharedString = chat.into();
        div()
            .id("session-filter-chips")
            .flex_none()
            .flex()
            .items_center()
            .gap_1p5()
            .px_1()
            .pt_2()
            .overflow_x_scroll()
            .children(sheet.filters.iter().map(|filter| {
                let chat = id.clone();
                let facet = filter.facet;
                div().max_w(ui_rems(220.)).flex().flex_none().child(
                    text_button(
                        ("remove-filter", facet as usize),
                        format!("{}: {}", facet.label(), filter.label),
                    )
                    .soft()
                    .icon(IconName::X)
                    .shrink()
                    .detail("Remove filter")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_session_filter(&chat, Some(facet), None, window, cx);
                    })),
                )
            }))
    }
}
