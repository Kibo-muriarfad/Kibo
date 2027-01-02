//! Status bar and bottom panels. Their search, selection and split positions
//! belong to the workspace, independently of the active tool.
mod table;
mod view;

use super::{App, Issue, M, Part, Popup, Tab, View, issues};
use crate::{
    Activity,
    report::{self, Selection},
    widgets::*,
};
use iced::{Center, Fill, Subscription, Task, keyboard, widget::*};
use std::collections::BTreeSet;
use table::Layout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Log,
    Issues,
}
impl Panel {
    pub fn name(self) -> &'static str {
        match self {
            Self::Log => "Event log",
            Self::Issues => "All issues",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialog {
    Columns,
    Filter,
    Actions,
    Delete,
}
impl Dialog {
    pub fn title(self) -> &'static str {
        match self {
            Self::Columns => "Table layout",
            Self::Filter => "Filter issues",
            Self::Actions => "Selected issues",
            Self::Delete => "Delete issues?",
        }
    }
}

#[derive(Default)]
pub struct State {
    pub panel: Option<Panel>,
    pub(super) chosen: BTreeSet<usize>,
    selection: BTreeSet<usize>,
    focus: Option<usize>,
    anchor: Option<usize>,
    pub(crate) modifiers: keyboard::Modifiers,
    layout: Layout,
    memory: Option<(u64, u64)>,
    memory_snapshot: Option<kibo::proxy::memory_guard::MemorySnapshot>,
    thread_snapshot: Option<kibo::core::resource_pool::ThreadBudgetSnapshot>,
}
#[derive(Debug, Clone)]
pub enum Event {
    Toggle(Panel),
    Restore,
    Memory,
    Modifiers(keyboard::Modifiers),
    Search(String),
    Sort(usize),
    Show(usize, bool),
    Defaults,
    Severity(usize, bool),
    FilterAll,
    More,
    Select(usize),
    Context(usize),
    Actions(Selection),
    Mark(bool),
    SetSeverity(String),
    Delete,
}

use Event as E;
fn send(e: E) -> M {
    M::Dock(e)
}
pub fn actions(s: Selection) -> M {
    send(E::Actions(s))
}
pub fn reset_scroll(id: &'static str) -> Task<M> {
    operation::snap_to(id, operation::RelativeOffset::START)
}

impl State {
    fn clear_selection(&mut self) {
        self.selection.clear();
        self.focus = None;
        self.anchor = None;
    }

    fn select(&mut self, id: usize, order: &[usize]) {
        self.focus = super::table::select_rows(
            order,
            id,
            self.modifiers,
            &mut self.anchor,
            &mut self.selection,
        );
    }
}

impl App {
    pub(crate) fn reset_issue_selection(&mut self) {
        self.dock.clear_selection();
        self.dock.chosen.clear();
        self.traffic.findings = issues::Browser::default();
        self.traffic.definitions.reset();
        if matches!(
            self.popup,
            Some(Popup::Dock(Dialog::Actions | Dialog::Delete))
        ) {
            self.popup = None;
        }
    }

    fn mutate_chosen_issues(&mut self, mut apply: impl FnMut(&mut Issue) -> bool) {
        let mut changed = false;
        let p = &mut self.project;
        for (id, issue) in p
            .issues
            .iter_mut()
            .chain(
                p.header_audit
                    .iter_mut()
                    .flat_map(|a| a.findings.iter_mut()),
            )
            .enumerate()
        {
            if self.dock.chosen.contains(&id) {
                changed |= apply(issue);
            }
        }
        if changed {
            self.mark_dirty();
            self.reset_issue_selection();
        }
    }

    fn mark_chosen(&mut self, mark: bool) {
        self.mutate_chosen_issues(|issue| {
            if mark && !issue.false_positive() {
                issue.set_severity("False positive")
            } else if !mark {
                issue.restore_reported_severity()
            } else {
                false
            }
        });
    }

    fn set_chosen_severity(&mut self, severity: String) {
        self.mutate_chosen_issues(|issue| issue.set_severity(&severity));
    }

    fn delete_chosen(&mut self) {
        let mut id = 0;
        let mut keep = |_: &Issue| {
            let retained = !self.dock.chosen.contains(&id);
            id += 1;
            retained
        };
        self.project.issues.retain(&mut keep);
        if let Some(a) = &mut self.project.header_audit {
            a.findings.retain(&mut keep);
        }
        let had_chosen = !self.dock.chosen.is_empty();
        self.mark_dirty_if(had_chosen);
        self.reset_issue_selection();
    }

    pub(crate) fn refresh_memory(&mut self) {
        if self.settings.store.current.memory {
            let snap = kibo::proxy::memory_guard::memory_snapshot();
            let used = kibo::proxy::memory_guard::effective_process_memory_bytes();
            self.dock.memory = (used > 0 && snap.total_physical > 0)
                .then_some((used, snap.total_physical));
            self.dock.memory_snapshot = Some(snap);
            self.dock.thread_snapshot = Some(kibo::core::resource_pool::thread_snapshot());
        } else {
            self.dock.memory = None;
            self.dock.memory_snapshot = None;
            self.dock.thread_snapshot = None;
        }
    }

    pub(crate) fn dock_event(&mut self, e: E) -> Task<M> {
        match e {
            E::Memory => self.refresh_memory(),
            E::Modifiers(m) => self.dock.modifiers = m,
            E::Toggle(panel) => {
                self.popup = None;
                self.dock.modifiers = keyboard::Modifiers::default();
                self.dock.panel = (self.dock.panel != Some(panel)).then_some(panel);
                self.traffic.sizes.bottom = None;
            }
            E::Restore => {
                self.dock.panel = None;
                self.traffic.sizes.bottom = None;
                self.traffic.sizes.advisory = None;
                self.go(Tab::Dashboard, 0);
                return self.sync_panes();
            }
            E::Select(id) => {
                let order = self
                    .dock
                    .layout
                    .rows(self.issues())
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>();
                if order.contains(&id) {
                    self.dock.select(id, &order);
                }
                return reset_scroll("dock-advisory");
            }
            E::Context(id) => {
                let total = self.issues().count();
                if id >= total {
                    return Task::none();
                }
                if !self.dock.selection.contains(&id) {
                    self.dock.clear_selection();
                    self.dock.selection.insert(id);
                    self.dock.anchor = Some(id);
                }
                self.dock.focus = Some(id);
                self.dock.chosen = self
                    .dock
                    .selection
                    .iter()
                    .copied()
                    .filter(|chosen_id| *chosen_id < total)
                    .collect();
                if !self.dock.chosen.is_empty() {
                    self.popup = Some(Popup::Dock(Dialog::Actions));
                }
                return reset_scroll("dock-advisory");
            }
            E::Actions(selection) => {
                let total = self.issues().count();
                self.dock.chosen = match selection {
                    Selection::One(id) => (id < total).then_some(id).into_iter().collect(),
                    Selection::Group(_) | Selection::Visible => self
                        .group_items(selection)
                        .into_iter()
                        .map(|(id, _)| id)
                        .filter(|id| *id < total)
                        .collect(),
                    Selection::Chosen => self
                        .dock
                        .selection
                        .iter()
                        .copied()
                        .filter(|id| *id < total)
                        .collect(),
                    Selection::All => (0..total).collect(),
                };
                if !self.dock.chosen.is_empty() {
                    self.popup = Some(Popup::Dock(Dialog::Actions));
                }
            }
            E::Mark(value) if self.popup == Some(Popup::Dock(Dialog::Actions)) => {
                self.mark_chosen(value);
                self.popup = None;
            }
            E::SetSeverity(severity) if self.popup == Some(Popup::Dock(Dialog::Actions)) => {
                self.set_chosen_severity(severity);
                self.popup = None;
            }
            E::Delete if self.popup == Some(Popup::Dock(Dialog::Delete)) => {
                self.delete_chosen();
                self.popup = None;
            }
            E::Delete | E::Mark(_) | E::SetSeverity(_) => (),
            E::More => self.dock.layout.update(E::More),
            other => {
                if matches!(other, E::Search(_) | E::Severity(..) | E::FilterAll) {
                    self.dock.clear_selection();
                }
                self.dock.layout.update(other);
                return reset_scroll("dock-rows");
            }
        }
        Task::none()
    }

    pub(crate) fn footer_subscription(&self) -> Subscription<M> {
        let memory = if self.settings.store.current.memory && !self.projects.welcome {
            iced::time::every(std::time::Duration::from_secs(2)).map(|_| send(E::Memory))
        } else {
            Subscription::none()
        };
        Subscription::batch([
            memory,
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                    Some(send(E::Modifiers(m)))
                }
                iced::Event::Window(iced::window::Event::Unfocused) => {
                    Some(send(E::Modifiers(Default::default())))
                }
                _ => None,
            }),
        ])
    }
}

#[cfg(test)]
mod tests;
