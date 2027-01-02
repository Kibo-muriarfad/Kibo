//! Detached Proxy HTTP History window reading the project archive directly.
use super::{App, Event as E, HISTORY_ROW_HEIGHT, M, Traffic, highlight, row_window};
use crate::{
    Tab, View,
    message_view::{HttpSource, Layout, Pane},
    widgets::*,
};
use iced::{
    Fill, Size, Task,
    widget::{column, *},
    window,
};
use kibo::Project;

pub(crate) struct HistoryWindow {
    pub(crate) id: window::Id,
    selected: Option<usize>,
    marked: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
    scroll_y: f32,
    scroll_id: Id,
    search: String,
    size: Size,
    panes: [Pane; 2],
}

impl HistoryWindow {
    pub(crate) fn on_entries_removed(&mut self, project: &Project, zoom: f32) -> Task<M> {
        self.selected = None;
        self.marked.clear();
        self.anchor = None;
        self.scroll_y = 0.;
        self.sync(project, zoom)
    }

    fn rows(&self, app: &App) -> Vec<usize> {
        let mut rows = app
            .project
            .proxy_rows(&self.search, &app.traffic.proxy_history);
        rows.retain(|&i| app.traffic.intercept.visible(i));
        app.traffic.order[Tab::Proxy as usize].sort_with_meta(
            &mut rows,
            &app.project.entries,
            &app.project.entry_meta,
        );
        rows
    }

    fn pane_width(&self, zoom: f32) -> f32 {
        ((self.size.width / zoom - 24.) / 2.).max(200.)
    }

    pub(crate) fn sync(&mut self, project: &Project, zoom: f32) -> Task<M> {
        let width = self.pane_width(zoom);
        let id = self.id;
        let selected = self.selected.filter(|&i| i < project.entries.len());
        let hydrated = selected.and_then(|i| {
            project
                .is_entry_cold(i)
                .then(|| project.hydrate_entry(i))
                .flatten()
        });
        let entry = hydrated
            .as_ref()
            .or_else(|| selected.and_then(|i| project.entries.get(i)));
        let mut tasks = Vec::new();
        for (side, pane) in self.panes.iter_mut().enumerate() {
            let response = side == 1;
            if let (Some(i), Some(entry)) = (selected, entry) {
                let raw = if response {
                    &entry.response
                } else {
                    &entry.request
                };
                let (changed, task) = pane.sync_history(
                    i,
                    raw,
                    entry.http_encoding[side],
                    HttpSource::History,
                    width,
                    side,
                );
                tasks.push(task);
                if changed {
                    tasks.push(pane.restore_scroll(response));
                }
            } else {
                pane.sync(None, "", width);
            }
        }
        Task::batch(tasks).map(move |msg| M::HistoryWindow(id, Box::new(msg)))
    }

    pub(crate) fn update(
        &mut self,
        msg: M,
        app: &App,
        status: &mut String,
    ) -> Task<M> {
        let id = self.id;
        match msg {
            M::Traffic(E::TableScroll(y)) => {
                self.scroll_y = y;
                return Task::none();
            }
            M::Traffic(E::Select(i)) => {
                let rows = self.rows(app);
                if rows.contains(&i) {
                    self.selected = super::table::select_rows(
                        &rows,
                        i,
                        app.dock.modifiers,
                        &mut self.anchor,
                        &mut self.marked,
                    );
                }
            }
            M::Search(term) => {
                self.search = term;
                self.scroll_y = 0.;
                self.selected = None;
                self.marked.clear();
                self.anchor = None;
            }
            M::Resized(_, size) => self.size = size,
            M::Pane(response, action) => {
                return self.panes[usize::from(response)]
                    .handle(response, action)
                    .map(move |msg| M::HistoryWindow(id, Box::new(msg)));
            }
            M::DocumentReady(side, token, columns, result) => {
                if let Some(pane) = self.panes.get_mut(side)
                    && let Err(error) = pane.prepared(token, columns, result)
                {
                    *status = error.into();
                }
                return Task::none();
            }
            _ => return Task::none(),
        }
        self.sync(&app.project, app.zoom)
    }

    pub(crate) fn view<'a>(&'a self, app: &'a App) -> View<'a> {
        let id = self.id;
        let rows = self.rows(app);
        let available = (self.size.width / app.zoom - 16.).max(320.);
        let height = ((self.size.height / app.zoom - 100.) * 0.36).clamp(120., 360.);
        let window = row_window(rows.len(), self.scroll_y, height, HISTORY_ROW_HEIGHT);
        let order = &app.traffic.order[Tab::Proxy as usize];
        let heading = order.header(Tab::Proxy, available);
        let minimum = order.total_width(Tab::Proxy, available);
        let horizontal = available < minimum;
        let mut list = crate::components::table::virtual_rows(
            window.clone(),
            None,
            HISTORY_ROW_HEIGHT,
            |n| {
                let i = rows[n];
                let e = &app.project.entries[i];
                let line = order.values(
                    Tab::Proxy,
                    i,
                    e,
                    app.project.entry_meta_at(i),
                    self.selected == Some(i),
                    available,
                );
                highlight::history_row(
                    line,
                    M::Traffic(E::Select(i)),
                    e.highlight,
                    self.selected == Some(i) || self.marked.contains(&i),
                    app.settings.store.current.zebra && n % 2 == 1,
                )
                .into()
            },
        );
        if rows.is_empty() {
            list = list.push(container(label("No HTTP history items")).padding(12));
        }
        if window.end < rows.len() {
            list = list.push(space().height((rows.len() - window.end) as f32 * HISTORY_ROW_HEIGHT));
        }
        let body = scrollable(list)
            .id(self.scroll_id.clone())
            .height(height)
            .on_scroll(|v| M::Traffic(E::TableScroll(v.absolute_offset().y)));
        let table: View = if horizontal {
            let bar = scrollable::Scrollbar::new()
                .width(9)
                .scroller_width(9)
                .spacing(0);
            scrollable(column![heading, body].width(minimum))
                .width(Fill)
                .direction(scrollable::Direction::Horizontal(bar))
                .into()
        } else {
            column![heading, body].into()
        };
        let pane_width = self.pane_width(app.zoom);
        let pane = |side: usize| {
            self.panes[side].view(side == 1, pane_width, Layout::Columns, false, false)
        };
        let split = row![pane(0), rule::vertical(1), pane(1)]
            .spacing(8)
            .height(Fill);
        let body: View = column![
            row![
                bold("HTTP history"),
                field("Search URL", &self.search, M::Search).width(280),
                space().width(Fill),
                label(format!("{} items", rows.len()))
            ]
            .spacing(12)
            .align_y(iced::Center),
            table,
            rule::horizontal(1),
            split,
        ]
        .padding(10)
        .spacing(8)
        .height(Fill)
        .into();
        body.map(move |msg| M::HistoryWindow(id, Box::new(msg)))
    }
}

impl App {
    pub(crate) fn open_history_window(&mut self) -> Task<M> {
        self.popup = None;
        let size = Size::new(1120., 740.);
        let (id, open) = window::open(window::Settings {
            size,
            min_size: Some(Size::new(820., 500.)),
            position: window::Position::Centered,
            icon: crate::icon(),
            exit_on_close_request: false,
            ..Default::default()
        });
        let mut panes = [Pane::detached(), Pane::detached()];
        for (side, pane) in panes.iter_mut().enumerate() {
            pane.configure(side, &self.settings.store.current, None);
        }
        let mut win = HistoryWindow {
            id,
            selected: self.selected(&self.table_rows()),
            marked: std::collections::BTreeSet::new(),
            anchor: None,
            scroll_y: 0.,
            scroll_id: Id::unique(),
            search: self.search.clone(),
            size,
            panes,
        };
        let sync = win.sync(&self.project, self.zoom);
        self.traffic.history_windows.insert(id, win);
        open.map(|_| M::Ignore).chain(sync)
    }

    pub(crate) fn history_window_event(&mut self, id: window::Id, msg: M) -> Task<M> {
        let Some(mut win) = self.traffic.history_windows.remove(&id) else {
            return Task::none();
        };
        let mut status = std::mem::take(&mut self.status);
        let task = win.update(msg, self, &mut status);
        self.status = status;
        self.traffic.history_windows.insert(id, win);
        task
    }

    pub(crate) fn sync_history_windows(&mut self) -> Task<M> {
        let ids: Vec<window::Id> = self.traffic.history_windows.keys().copied().collect();
        let mut tasks = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(mut win) = self.traffic.history_windows.remove(&id) {
                tasks.push(win.sync(&self.project, self.zoom));
                self.traffic.history_windows.insert(id, win);
            }
        }
        Task::batch(tasks)
    }

    pub(crate) fn on_entries_removed_history_windows(&mut self) -> Task<M> {
        let ids: Vec<window::Id> = self.traffic.history_windows.keys().copied().collect();
        let mut tasks = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(mut win) = self.traffic.history_windows.remove(&id) {
                tasks.push(win.on_entries_removed(&self.project, self.zoom));
                self.traffic.history_windows.insert(id, win);
            }
        }
        Task::batch(tasks)
    }
}

impl Traffic {
    pub(crate) fn close_history_window(&mut self, id: &window::Id) -> bool {
        self.history_windows.remove(id).is_some()
    }
}
