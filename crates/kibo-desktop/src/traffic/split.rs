//! Native Iced dividers. Each drag starts with the actual fitted size, so
//! reversing direction after resizing a window never uses a stale preference.
use super::{App, Event as E, M, Tab, View};

pub(crate) const GAP: f32 = 5.;
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Bottom,
    Advisory,
    Rows,
    Intercept,
    Collections,
    Notes,
    Inspector,
    Tree,
    Issues,
}
#[derive(Default)]
pub(super) struct Sizes {
    pub(super) bottom: Option<f32>,
    pub(super) advisory: Option<f32>,
    pub(super) intercept_height: Option<f32>,
    rows: [Option<f32>; Tab::ALL.len()],
    collections: Option<f32>,
    notes: Option<f32>,
    inspector: [Option<f32>; Tab::ALL.len()],
    tree: Option<f32>,
    issues: Option<f32>,
}
impl Sizes {
    pub fn set(&mut self, tab: Tab, part: Part, value: Option<f32>) {
        let slot = match part {
            Part::Bottom => &mut self.bottom,
            Part::Advisory => &mut self.advisory,
            Part::Intercept => &mut self.intercept_height,
            Part::Rows => &mut self.rows[tab as usize],
            Part::Collections => &mut self.collections,
            Part::Notes => &mut self.notes,
            Part::Inspector => &mut self.inspector[tab as usize],
            Part::Tree => &mut self.tree,
            Part::Issues => &mut self.issues,
        };
        *slot = value.map(|v| v.round().max(0.));
    }
    pub fn inspector(&self, tab: Tab, available: f32, default: f32) -> f32 {
        let min = if tab == Tab::Target { 226. } else { 190. };
        self.inspector[tab as usize]
            .unwrap_or(default)
            .clamp(min, (available - 445.).max(min))
    }
    pub fn sites(&self, w: f32, show: bool) -> (f32, Option<f32>) {
        let max = w - 438. - 2. * GAP;
        let tree = self
            .tree
            .unwrap_or((w * 0.18).clamp(155., 338.))
            .clamp(145., (max - if show { 235. } else { 0. }).max(145.));
        let issues = show.then(|| {
            self.issues
                .unwrap_or((w * 0.245).clamp(235., 500.))
                .clamp(235., (max - tree).max(235.))
        });
        (tree, issues)
    }
}
impl App {
    pub(super) fn collection_width(&self) -> f32 {
        let w = self.width / self.zoom;
        self.traffic
            .sizes
            .collections
            .unwrap_or((w - 855.).clamp(204., 383.))
            .clamp(200., (w - 620.).max(200.))
    }
    pub(super) fn notes_height(&self) -> f32 {
        let h = self.workspace_height();
        self.traffic
            .sizes
            .notes
            .unwrap_or((h * 0.12).clamp(57., 158.))
            .clamp(48., (h - 530.).max(67.))
    }
    pub(super) fn rows_height(&self, has_paging: bool) -> f32 {
        let h = self.workspace_height();
        let short = h < 680.;
        let stacked = self.traffic.layout == crate::message_view::Layout::Stacked;
        let desired = match self.tab {
            Tab::Proxy if self.page() == 2 => (h - 170.) * 0.38 - 26.,
            Tab::Organizer => h * 0.245,
            Tab::Target => h * 0.165,
            _ => h * 0.22,
        };
        let chrome = match self.tab {
            Tab::Organizer => (if short { 229. } else { 265. }) + self.notes_height(),
            Tab::Target => 255.,
            Tab::Dashboard => 315.,
            _ => 245.,
        };
        let extra = if has_paging { 26. } else { 0. };
        let viewer = if stacked {
            195.
        } else if short {
            148.
        } else {
            180.
        };
        let max = (h - chrome - extra - viewer).max(if stacked { 40. } else { 69. });
        self.traffic.sizes.rows[self.tab as usize]
            .unwrap_or(desired)
            .clamp(32., max)
    }
}

pub(super) fn divider(part: Part, value: f32, reverse: bool) -> View<'static> {
    let horizontal = matches!(
        part,
        Part::Rows | Part::Intercept | Part::Notes | Part::Bottom
    );
    resize_handle(value, horizontal, reverse, move |v| {
        M::Traffic(E::Resize(part, v))
    })
}

pub(crate) fn resize_handle(
    value: f32,
    horizontal: bool,
    reverse: bool,
    on_resize: impl Fn(Option<f32>) -> M + 'static,
) -> View<'static> {
    crate::components::table::split_resize_handle(value, horizontal, reverse, GAP, on_resize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::table::Divider;
    use iced::widget::canvas::{self, Program};
    use iced::{Point, Rectangle, Size, mouse};
    use mouse::{Button, Event};

    #[test]
    fn bottom_panel_grows_on_drag_up_and_right_click_restores_default() {
        let divider = Divider {
            on_resize: Box::new(|v| M::Traffic(E::Resize(Part::Notes, v))),
            value: 100.,
            horizontal: true,
            reverse: true,
        };
        let bounds = Rectangle::new(Point::new(0., 200.), Size::new(700., GAP));
        let cursor = mouse::Cursor::Available(Point::new(10., 202.));
        let mut state = None;
        let mut send =
            |event| divider.update(&mut state, &canvas::Event::Mouse(event), bounds, cursor);
        let drag = Event::CursorMoved {
            position: Point::new(10., 172.),
        };
        assert!(send(drag).is_none());
        assert!(send(Event::ButtonPressed(Button::Left)).is_some());
        let msg = send(drag).unwrap().into_inner().0;
        assert!(matches!(msg, Some(M::Traffic(E::Resize(Part::Notes, Some(v)))) if v == 130.));
        assert!(send(Event::ButtonReleased(Button::Left)).is_some());
        assert!(send(drag).is_none());
        let reset = send(Event::ButtonPressed(Button::Right))
            .unwrap()
            .into_inner()
            .0;
        assert!(matches!(
            reset,
            Some(M::Traffic(E::Resize(Part::Notes, None)))
        ));
    }

    #[test]
    fn wide_tree_leaves_room_to_reopen_inspector() {
        let mut app = crate::traffic::tests::sample();
        app.width = 1500.;
        app.traffic.sizes.set(Tab::Target, Part::Tree, Some(1400.));
        assert!(app.history_width() < 570.);
        let _ = app.update(M::Traffic(E::Inspector));
        assert!(app.message_layout().1.is_some());
    }
}
