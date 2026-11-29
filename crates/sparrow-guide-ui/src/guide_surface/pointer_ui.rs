//! Pointer and Desktop keyboard input. One root listener hit-tests the same
//! geometry the views draw, then takes the D-pad path: a click focuses its
//! target without revealing focus, then activates it like Enter.

use gpui::{
    Context, CursorStyle, KeyDownEvent, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, Window, px,
};
use sparrow_core::ChannelDirection;
use sparrow_tv_guide::{
    group_chooser::{GroupChooserFocus, GroupChooserIntent},
    guide_screen::{GuideMode, ScreenAction, ScreenFocus, ScreenKey, ToolbarFocus},
    now_focus::{Direction, NowFocus},
    search::SearchView,
    setup::SetupControl,
    timeline_focus::TimelineFocus,
};

use super::{GuideSurface, TextTarget};
use crate::{
    FormFactor,
    guide_view::{self, Layout, PocketMode, PocketTool, Pointer, SearchHit, SourceFocus},
    search_flow::SearchFocus,
};

/// Logical pixels per wheel line.
const LINE: f32 = 44.;
/// Pointer travel, in logical pixels, that counts as moving over the picture.
const REVEAL_TRAVEL: f32 = 3.;

fn search_shortcut(key: &str, control: bool) -> bool {
    key == "/" || (control && matches!(key, "f" | "k"))
}

/// Something a pointer press can act on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum HitTarget {
    Screen(ScreenFocus),
    /// The docked picture and its caption.
    Dock,
    /// The fullscreen picture.
    Picture,
    /// The fullscreen band. Its controls take presses themselves.
    Band,
    Chooser(GroupChooserFocus),
    Source(SourceFocus),
    Setup(SetupControl),
    Search(SearchFocus),
    /// Outside an open sheet; a press closes the sheet.
    Scrim,
    /// A compact Pocket toolbar control.
    Tool(PocketTool),
    /// An open time chip's slot: 0 is Now, then each offered hour.
    Hour(usize),
}

#[derive(Default)]
pub(super) struct PointerState {
    pub(super) hover: Option<HitTarget>,
    window_hovered: bool,
    window_active: bool,
    position: Option<Point<Pixels>>,
    /// Wheel travel, in layout units, not yet spent on whole rows or half hours.
    rows: f32,
    pan: f32,
    /// What the last press landed on, so a double press needs both on one target.
    last_press: Option<HitTarget>,
}

impl PointerState {
    pub(super) fn new(window_hovered: bool, window_active: bool) -> Self {
        Self {
            window_hovered,
            window_active,
            ..Self::default()
        }
    }

    /// Records a press and returns whether it completes a double press on the
    /// same target. A double click on the dock lands its second press on the
    /// fullscreen picture the first one opened, and must not close it again.
    fn double_press(&mut self, target: Option<HitTarget>, click_count: usize) -> bool {
        let double = click_count >= 2 && target.is_some() && self.last_press == target;
        self.last_press = target;
        double
    }
}

impl GuideSurface {
    fn pointer_host(&self) -> bool {
        self.host.form_factor() != FormFactor::Television
    }

    pub(super) fn pointer_holds_band(&self) -> bool {
        self.playback.controls_visible() && self.pointer.hover == Some(HitTarget::Band)
    }

    pub(super) fn window_hovered(&self) -> bool {
        self.pointer.window_hovered
    }

    pub(super) fn window_active(&self) -> bool {
        self.pointer.window_active
    }

    pub(super) fn set_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.pointer.window_active == active {
            return;
        }
        self.pointer.window_active = active;
        if self.playback.fullscreen() {
            self.arm_fullscreen_idle(cx, false);
        }
    }

    /// Reconciles GPUI's window-hover flag when the platform enters without
    /// emitting `MouseMove` (such as X11 `XinputEnter`). Exits always deliver
    /// `MouseExitEvent`, so a `false` read here is left alone (also keeping
    /// headless `TestWindow`, whose `is_hovered()` is always `false`, faithful).
    pub(super) fn sync_window_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.set_window_hovered(true, cx);
        }
    }

    pub(super) fn set_window_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) -> bool {
        let changed = hovered != self.pointer.window_hovered
            || (!hovered && (self.pointer.hover.is_some() || self.pointer.position.is_some()));
        if !changed {
            return false;
        }
        self.pointer.window_hovered = hovered;
        if !hovered {
            self.pointer.hover = None;
            self.pointer.position = None;
        }
        if self.playback.fullscreen() {
            self.arm_fullscreen_idle(cx, false);
        }
        true
    }

    pub(super) fn cursor(&self) -> CursorStyle {
        match self.pointer.hover {
            Some(
                HitTarget::Search(SearchFocus::Field)
                | HitTarget::Chooser(GroupChooserFocus::Filter)
                | HitTarget::Source(SourceFocus::M3u | SourceFocus::Epg)
                | HitTarget::Setup(SetupControl::Field),
            ) => CursorStyle::IBeam,
            None | Some(HitTarget::Picture | HitTarget::Band | HitTarget::Scrim) => {
                CursorStyle::Arrow
            }
            Some(_) => CursorStyle::PointingHand,
        }
    }

    /// The Guide control under a window position.
    fn hit_test(&mut self, window: &Window, position: Point<Pixels>) -> Option<HitTarget> {
        let layout = self.layout(window);
        let point = [
            f32::from(position.x) / layout.unit,
            f32::from(position.y) / layout.unit,
        ];
        if let Some(setup) = &self.setup {
            let panel = guide_view::SetupPanel {
                setup,
                draft: self.setup_draft(),
                editing: self.source_editor_open(),
                saving: self.setup_saving(),
                now: self.now,
            };
            let area = layout.region(layout.m.safe);
            return guide_view::setup_hit(area, window, &panel, area.local(point))
                .map(HitTarget::Setup);
        }
        self.activation?;
        if self.playback.fullscreen() {
            let band = self.playback.controls_visible()
                && point[1] >= guide_view::playback::band_top(layout);
            return Some(if band {
                HitTarget::Band
            } else {
                HitTarget::Picture
            });
        }
        let sheet = layout.region(layout.m.sheet);
        let sheet_point = sheet.local(point);
        // Pocket sheets fill their region; a press outside it closes them too.
        let scrim = |target: &HitTarget| {
            let [x, y] = sheet_point;
            *target != HitTarget::Scrim
                || x < sheet.width - sheet.sheet_width()
                || y < 0.
                || y >= sheet.height
        };
        if self.sources_sheet_open() {
            return Some(
                self.source_sheet_target(sheet, sheet_point)
                    .map_or(HitTarget::Scrim, HitTarget::Source),
            )
            .filter(scrim);
        }
        if self.screen.group_chooser().is_some() {
            return Some(
                guide_view::group_sheet_hit(sheet, &self.screen, &self.group_viewport, sheet_point)
                    .map_or(HitTarget::Scrim, HitTarget::Chooser),
            )
            .filter(scrim);
        }
        let docked = self.playback.docked() || self.playback.fullscreen();
        let compact = layout.compact_pocket();
        let update_pill_visible = self.band_update_pill_visible(layout);
        if self.search.state().view() != SearchView::Closed {
            if self.search.state().view() == SearchView::Inline && update_pill_visible {
                let guide = layout.region(layout.m.guide);
                let guide_point = guide.local(point);
                if guide_view::band::toolbar_hit(guide, window, docked, true, guide_point)
                    == Some(ToolbarFocus::Update)
                {
                    return Some(HitTarget::Screen(ScreenFocus::Toolbar(
                        ToolbarFocus::Update,
                    )));
                }
            }
            let panel = self.search_panel_inputs(update_pill_visible, None);
            return match guide_view::search_hit(sheet, &panel, &self.search_viewport, sheet_point) {
                SearchHit::Control(focus) => Some(HitTarget::Search(focus)),
                SearchHit::Empty => None,
                SearchHit::Scrim => Some(HitTarget::Scrim),
            };
        }
        if self.playback.docked()
            && guide_view::contains(guide_view::playback::dock_bounds(layout), point)
        {
            return Some(HitTarget::Dock);
        }
        if layout
            .pocket()
            .is_some_and(|pocket| pocket.mode == PocketMode::Watch)
        {
            return None;
        }
        let guide = layout.region(layout.m.guide);
        let point = guide.local(point);
        if compact {
            if let Some(tool) = guide_view::pocket_toolbar_hit(guide, point) {
                return Some(HitTarget::Tool(tool));
            }
        } else if let Some(toolbar) =
            guide_view::band::toolbar_hit(guide, window, docked, update_pill_visible, point)
        {
            return Some(HitTarget::Screen(ScreenFocus::Toolbar(toolbar)));
        }
        let time_chips = self.time_chips_shown(window);
        if self.hours_shown(window) {
            return guide_view::lane::hour_hit(guide, self.chip_hours().len(), point)
                .map(HitTarget::Hour);
        }
        let lane = match self.screen.mode() {
            GuideMode::Now => guide_view::lane::lane_hit(
                guide,
                &self.screen,
                &mut self.now_lane,
                window,
                time_chips,
                point,
            ),
            GuideMode::Timeline => {
                guide_view::timeline::rail_hit(guide, &self.screen, &self.timeline_rail, point)
            }
        };
        if let Some(lane) = lane {
            return Some(HitTarget::Screen(ScreenFocus::GroupLane(lane)));
        }
        let board = match self.screen.mode() {
            GuideMode::Now => self.now_hit(guide, point).map(ScreenFocus::Board),
            GuideMode::Timeline => guide_view::timeline::timeline_hit(guide, &self.screen, point)
                .map(ScreenFocus::TimelineBoard),
        };
        board.map(HitTarget::Screen)
    }

    fn now_hit(&self, layout: Layout, point: [f32; 2]) -> Option<NowFocus> {
        if guide_view::board::retry_hit(layout, &self.screen, point) {
            return Some(NowFocus::Retry);
        }
        if point[1] < layout.m.board.now.top {
            return None;
        }
        let scroll = self.screen.scroll_offset();
        self.screen.visible_families(0).find_map(|index| {
            let card = guide_view::board::card_bounds(layout, index, scroll);
            let [x, y, w, h] = card;
            if !(x..x + w).contains(&point[0]) || !(y..y + h).contains(&point[1]) {
                return None;
            }
            let family = &self.screen.families()[index];
            Some(guide_view::board::card_chip(family, card, point).map_or(
                NowFocus::Channel(index),
                |chip| NowFocus::Variant {
                    family: index,
                    chip,
                },
            ))
        })
    }

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.profile.pointer() != Some(Pointer::Fine) {
            return;
        }
        self.pointer.window_hovered = true;
        let moved = self.pointer.position.is_none_or(|last| {
            let delta = event.position - last;
            f32::from(delta.x).abs() + f32::from(delta.y).abs() > REVEAL_TRAVEL
        });
        if moved {
            self.pointer.position = Some(event.position);
            if self.playback.fullscreen() {
                self.reveal_player_controls(cx);
            }
        } else if self.playback.fullscreen() {
            // Sub-threshold motion still causes the platform to restore a hidden cursor.
            self.arm_fullscreen_idle(cx, false);
        }
        let hover = self.hit_test(window, event.position);
        if hover != self.pointer.hover {
            self.pointer.hover = hover;
            cx.notify();
        }
    }

    pub(super) fn mouse_exit(
        &mut self,
        _: &MouseExitEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.set_window_hovered(false, cx) {
            cx.notify();
        }
    }

    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        self.cancel_arrival(cx);
        let target = self.hit_test(window, event.position);
        let double = self.pointer.double_press(target, event.click_count);
        if target.is_none() && self.search.state().view() != SearchView::Closed {
            return;
        }
        let editing = match self.active_editor.map(|editor| editor.target) {
            Some(TextTarget::Search) => Some(HitTarget::Search(SearchFocus::Field)),
            Some(TextTarget::GroupFilter) => Some(HitTarget::Chooser(GroupChooserFocus::Filter)),
            None if self.source_editor_open() => target.filter(|target| {
                matches!(
                    target,
                    HitTarget::Setup(SetupControl::Field)
                        | HitTarget::Source(SourceFocus::M3u | SourceFocus::Epg)
                )
            }),
            None => None,
        };
        if editing.is_some() && editing == target {
            return;
        }
        // A control press ends editing before activation. Scrims close the layer
        // and let its dismissal retire the editor.
        if target != Some(HitTarget::Scrim) {
            self.retire_query_editor();
            if self.source_editor_open() {
                self.host.cancel_editor();
            }
        }
        let Some(target) = target else {
            cx.notify();
            return;
        };
        match target {
            HitTarget::Setup(control) => {
                let draft = self.setup_draft();
                if self
                    .setup
                    .as_mut()
                    .is_some_and(|setup| setup.set_focus(control, draft))
                {
                    self.press(ScreenKey::Activate, false, window, cx);
                }
            }
            HitTarget::Source(focus) => {
                self.focus_source(focus);
                self.press(ScreenKey::Activate, false, window, cx);
            }
            HitTarget::Chooser(focus) => {
                self.group_viewport.follow_focus();
                let action = self
                    .screen
                    .group_chooser_intent(GroupChooserIntent::Activate(focus));
                self.chooser_action(action, window, cx);
            }
            HitTarget::Search(focus) => {
                self.search_viewport.follow_focus();
                let effect = self.search.activate(focus);
                self.search_effect(effect, Some((window, false)), cx);
            }
            HitTarget::Scrim => {
                self.close_top_layer(window, cx);
            }
            HitTarget::Dock => {
                // A portrait phone's docked picture returns to Watch; the
                // Watch stage, like every other dock, fills the screen.
                if super::pocket_ui::watch_profile(self.host.form_factor(), self.profile)
                    && self.pocket_mode() == PocketMode::Guide
                {
                    self.pocket.show_watch();
                } else {
                    self.playback_set_fullscreen(true);
                }
            }
            HitTarget::Tool(tool) => self.pocket_tool(tool, window, cx),
            HitTarget::Hour(slot) => {
                let hour = slot
                    .checked_sub(1)
                    .and_then(|index| self.chip_hours().get(index).copied());
                self.choose_hour(hour, cx);
            }
            HitTarget::Picture if double => {
                self.playback_set_fullscreen(false);
            }
            // A tap on a handheld's picture shows or hides the band.
            HitTarget::Picture if self.profile.pointer() == Some(Pointer::Coarse) => {
                self.toggle_player_controls(cx);
            }
            HitTarget::Picture | HitTarget::Band => self.reveal_player_controls(cx),
            HitTarget::Screen(focus) => {
                if focus == ScreenFocus::Toolbar(ToolbarFocus::Update)
                    && self.search.state().view() == SearchView::Inline
                {
                    let effect = self.search.back();
                    self.search_effect(effect, Some((window, false)), cx);
                    self.open_sources_on_update(cx);
                } else {
                    self.clear_dock_focus();
                    if self.screen.set_focus(focus) {
                        self.press(ScreenKey::Activate, false, window, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    fn chooser_action(&mut self, action: ScreenAction, window: &Window, cx: &mut Context<Self>) {
        let feedback = match action {
            ScreenAction::GroupVisibilityChanged(change) => self.save_group_visibility(change, cx),
            ScreenAction::EditGroupFilter => {
                (!self.open_group_filter(window)).then_some("Couldn’t open the keyboard.")
            }
            ScreenAction::None | ScreenAction::Unavailable => None,
        };
        if self.screen.group_chooser().is_none() {
            self.retire_query_editor();
        }
        self.show_feedback(feedback, cx);
        self.sync_view(cx);
    }

    pub(super) fn scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self.layout(window);
        let delta = event.delta.pixel_delta(px(LINE));
        let (mut dx, mut dy) = (
            -f32::from(delta.x) / layout.unit,
            -f32::from(delta.y) / layout.unit,
        );
        if event.modifiers.shift && dx == 0. {
            (dx, dy) = (dy, 0.);
        }
        // The Watch screen's details block scrolls itself.
        if layout
            .pocket()
            .is_some_and(|pocket| pocket.mode == PocketMode::Watch)
            && !self.playback.fullscreen()
        {
            return;
        }
        let target = self.hit_test(window, event.position);
        let point = [
            f32::from(event.position.x) / layout.unit,
            f32::from(event.position.y) / layout.unit,
        ];
        let sheet = layout.region(layout.m.sheet);
        let sheet_point = sheet.local(point);
        let in_sheet = sheet_point[0] >= sheet.width - sheet.sheet_width()
            && (0. ..sheet.height).contains(&sheet_point[1]);
        let guide = layout.region(layout.m.guide);
        let point = guide.local(point);
        let time_chips = self.time_chips_shown(window);
        let pixels = matches!(event.delta, ScrollDelta::Pixels(_));
        let timeline = self.screen.mode() == GuideMode::Timeline;
        let mut moved = false;
        match target {
            Some(HitTarget::Picture | HitTarget::Band) => {
                // Only wheel notches change the volume, so trackpad noise cannot.
                if let ScrollDelta::Lines(lines) = event.delta
                    && lines.y != 0.
                {
                    self.set_volume_step(0.05 * lines.y.signum());
                }
                self.reveal_player_controls(cx);
            }
            Some(HitTarget::Source(_)) | None if self.sources_sheet_open() && in_sheet => {
                moved = self.scroll_sources(sheet, dy);
            }
            Some(HitTarget::Chooser(_)) | None
                if self.screen.group_chooser().is_some() && in_sheet =>
            {
                if let Some(rows) = self.scroll_rows(dy, 64., pixels) {
                    self.group_viewport.scroll(rows);
                    moved = true;
                }
            }
            Some(HitTarget::Search(_)) | None
                if self.search.state().view() != SearchView::Closed =>
            {
                let view = self.search.state().view();
                let pitch = if view == SearchView::Desk { 82. } else { 58. };
                if let Some(rows) = self.scroll_rows(dy, pitch, pixels) {
                    self.search_viewport.scroll(view, rows);
                    moved = true;
                }
            }
            Some(HitTarget::Screen(ScreenFocus::GroupLane(_))) | None
                if timeline
                    && (target.is_some()
                        || (self.guide_shown()
                            && guide_view::timeline::rail_scroll_hit(guide, point))) =>
            {
                if let Some(rows) = self.scroll_rows(dy, 48., pixels) {
                    self.timeline_rail.scroll(rows);
                    moved = true;
                }
            }
            Some(HitTarget::Screen(ScreenFocus::GroupLane(_))) => {
                let travel = if dx != 0. { dx } else { dy };
                guide_view::lane::scroll_lane(
                    guide,
                    &self.screen,
                    &mut self.now_lane,
                    window,
                    time_chips,
                    travel,
                );
                moved = true;
            }
            Some(HitTarget::Screen(ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_)))
            | None
                if self.guide_shown()
                    && point[1] >= guide.m.board.board(self.screen.mode()).top =>
            {
                moved = self.screen.scroll_by(dy);
                if timeline && dx != 0. {
                    let half_hour = (guide_view::timeline::track_width(guide) / 4.).max(1.);
                    if pixels {
                        let millis = (f64::from(dx / half_hour) * 1_800_000.).round() as i64;
                        moved |= self
                            .screen
                            .pan_timeline_by(chrono::TimeDelta::milliseconds(millis));
                    } else {
                        self.pointer.pan += dx;
                        let steps = (self.pointer.pan / half_hour).trunc();
                        if steps != 0. {
                            self.pointer.pan -= steps * half_hour;
                            moved |= self.screen.pan_timeline(steps as i64);
                        }
                    }
                }
            }
            _ => {}
        }
        if moved {
            if layout.profile.pointer() == Some(Pointer::Fine) {
                self.pointer.hover = self.hit_test(window, event.position);
            }
            self.sync_view(cx);
        }
    }

    /// The Guide is on screen with no sheet, search or Setup over it.
    fn guide_shown(&self) -> bool {
        self.setup.is_none()
            && !self.playback.fullscreen()
            && !self.sources_sheet_open()
            && self.screen.group_chooser().is_none()
            && self.search.state().view() == SearchView::Closed
    }

    fn scroll_rows(&mut self, travel: f32, pitch: f32, pixels: bool) -> Option<f32> {
        if pixels {
            return (travel != 0.).then_some(travel / pitch);
        }
        self.pointer.rows += travel;
        let rows = (self.pointer.rows / pitch).trunc();
        self.pointer.rows -= rows * pitch;
        (rows != 0.).then_some(rows)
    }

    /// Desktop keyboard shortcuts. Returns whether the key was taken.
    pub(super) fn shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.pointer_host() || self.activation.is_none() || self.setup.is_some() {
            return false;
        }
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let control_key = matches!(key, "f" | "k" | "up" | "down");
        if modifiers.alt || modifiers.platform || (modifiers.control && !control_key) {
            return false;
        }
        let sheet = self.sources_sheet_open()
            || self.screen.group_chooser().is_some()
            || self.search.state().view() != SearchView::Closed;
        match key {
            "escape" if !event.is_held => {
                self.close_top_layer(window, cx);
            }
            key if search_shortcut(key, modifiers.control) => {
                self.playback_set_fullscreen(false);
                if self.search.state().view() != SearchView::Closed {
                    self.search_viewport.follow_focus();
                    let effect = self.search.activate(SearchFocus::Field);
                    self.search_effect(effect, Some((window, false)), cx);
                } else if !sheet
                    && self
                        .screen
                        .set_focus(ScreenFocus::Toolbar(ToolbarFocus::Search))
                {
                    self.press(ScreenKey::Activate, false, window, cx);
                }
            }
            "f" if !event.is_held && !sheet => {
                let fullscreen = !self.playback.fullscreen();
                self.playback_set_fullscreen(fullscreen);
            }
            "g" if !event.is_held => {
                if !self.playback_set_fullscreen(false) && sheet {
                    self.close_top_layer(window, cx);
                }
            }
            "space" if !event.is_held && !sheet => self.toggle_pause(),
            "m" if !event.is_held && !sheet => self.toggle_mute(),
            "-" | "=" | "+" if !sheet => {
                self.set_volume_step(if key == "-" { -0.05 } else { 0.05 });
                self.reveal_player_controls(cx);
            }
            "pageup" | "pagedown" if !sheet && !self.playback.fullscreen() => {
                let metrics = self.screen.board_metrics();
                let geometry = metrics.board(self.screen.mode());
                let rows = (metrics.surface_height - geometry.top) / geometry.pitch;
                let direction = if key == "pageup" {
                    Direction::Up
                } else {
                    Direction::Down
                };
                for _ in 0..(rows.floor() as usize).max(1) {
                    self.press(ScreenKey::Arrow(direction), false, window, cx);
                }
            }
            "home" | "end" if !sheet && !self.playback.fullscreen() => {
                let last = self.screen.families().len().checked_sub(1);
                let family = if key == "home" { Some(0) } else { last };
                let focus = family.map(|family| match self.screen.mode() {
                    GuideMode::Now => ScreenFocus::Board(NowFocus::Channel(family)),
                    GuideMode::Timeline => {
                        ScreenFocus::TimelineBoard(TimelineFocus::Channel(family))
                    }
                });
                if let Some(focus) = focus
                    && self.screen.set_focus(focus)
                {
                    self.screen
                        .scroll_by(if key == "home" { f32::MIN } else { f32::MAX });
                    self.sync_view(cx);
                }
            }
            "tab" if !sheet && !self.playback.fullscreen() => self.next_region(modifiers.shift, cx),
            "up" | "down" if modifiers.control && !self.playback.fullscreen() => {
                let direction = if key == "up" {
                    ChannelDirection::Previous
                } else {
                    ChannelDirection::Next
                };
                self.player_zap(direction, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Tab moves between the toolbar, the lane and the board.
    fn next_region(&mut self, backwards: bool, cx: &mut Context<Self>) {
        let lane = ScreenFocus::GroupLane(self.screen.selected_lane());
        let first = self.screen.visible_families(0).start;
        let board = match self.screen.mode() {
            GuideMode::Now => ScreenFocus::Board(NowFocus::Channel(first)),
            GuideMode::Timeline => ScreenFocus::TimelineBoard(TimelineFocus::Channel(first)),
        };
        let toolbar = ScreenFocus::Toolbar(ToolbarFocus::Search);
        let regions = [toolbar, lane, board];
        let current = match self.screen.focus() {
            ScreenFocus::Toolbar(_) => 0,
            ScreenFocus::GroupLane(_) => 1,
            ScreenFocus::None | ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_) => 2,
        };
        for step in 1..regions.len() {
            let offset = if backwards {
                regions.len() - step
            } else {
                step
            };
            if self
                .screen
                .set_focus(regions[(current + offset) % regions.len()])
            {
                break;
            }
        }
        self.sync_view(cx);
    }

    /// Closes the topmost menu, sheet, search or fullscreen picture. Returns
    /// whether there was one; Back with none open leaves the Guide.
    pub(super) fn close_top_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.source.is_some() {
            self.close_sources(cx);
        } else if self.search.state().view() != SearchView::Closed {
            let effect = self.search.back();
            self.search_effect(effect, Some((window, false)), cx);
        } else if self.screen.group_chooser().is_some() {
            self.screen.group_chooser_intent(GroupChooserIntent::Close);
            self.retire_query_editor();
            self.sync_view(cx);
        } else if self.hours_shown(window) {
            self.toggle_hours(cx);
        } else {
            return self.playback_back(cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{Hsla, PlatformInput, Quad, TestAppContext, VisualTestContext, point, size};
    use sparrow_tv_guide::guide_screen::LaneFocus;

    use super::*;
    use crate::{Catalog, guide_surface::playback_ui::tests::RecordingHost};

    /// Opens a resting Guide and returns the quads painted with the pointer
    /// away from, then over, the control at `position`.
    fn hover_frames(
        cx: &mut TestAppContext,
        (width, height): (f32, f32),
        position: Point<Pixels>,
        target: ScreenFocus,
    ) -> [Vec<Quad>; 2] {
        cx.update(|cx| cx.set_reduce_motion(true));
        let host = RecordingHost::new(FormFactor::Desktop);
        let catalog = Arc::new(Catalog::new(None));
        let window = cx.add_window(|window, cx| GuideSurface::new(host, catalog, window, cx));
        cx.simulate_window_resize(window.into(), size(px(width), px(height)));
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.activation = Some(1);
                view.arrival.presented = true;
                view.screen.catalog_open_failed();
                cx.notify();
            })
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let rest = cx.update(|window, _| window.painted_quads());
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    ..Default::default()
                }),
                cx,
            );
        });
        cx.run_until_parked();
        window
            .update(&mut cx, |view, _, _| {
                assert_eq!(view.pointer.hover, Some(HitTarget::Screen(target)));
                assert_ne!(view.screen.focus(), target);
            })
            .unwrap();
        [rest, cx.update(|window, _| window.painted_quads())]
    }

    #[gpui::test]
    fn a_hovered_control_shows_one_outline_on_its_own_edge(cx: &mut TestAppContext) {
        let search = ScreenFocus::Toolbar(ToolbarFocus::Search);
        let phase = ScreenFocus::GroupLane(LaneFocus::Phase);
        for (viewport, position, target, name) in [
            ((1280., 720.), (900., 40.), search, "Desktop Search"),
            ((1280., 720.), (130., 325.), phase, "view switch"),
            ((480., 900.), (70., 180.), phase, "Pocket time chip"),
        ] {
            let position = point(px(position.0), px(position.1));
            let [rest, hovered] = hover_frames(cx, viewport, position, target);
            // The test window scales by two; nothing else paints over a resting control here.
            let at = position.scale(2.);
            let control = rest.iter().rfind(|quad| quad.bounds.contains(&at)).unwrap();
            let edge = Hsla::from(gpui::rgba(guide_view::HOVER_EDGE));
            // GPUI paints a large hollow border as masked copies of one quad.
            let mut outlines = hovered
                .iter()
                .filter(|quad| quad.border_color == edge)
                .map(|quad| quad.bounds)
                .collect::<Vec<_>>();
            outlines.dedup();
            assert_eq!(outlines, [control.bounds], "{name}");
            assert!(
                hovered
                    .iter()
                    .filter(
                        |quad| quad.bounds == control.bounds && !quad.border_color.is_transparent()
                    )
                    .all(|quad| quad.border_color == edge),
                "{name} keeps its resting border"
            );
        }
    }

    #[test]
    fn desktop_search_shortcuts_require_control_for_letter_keys() {
        assert!(search_shortcut("/", false));
        for key in ["f", "k"] {
            assert!(search_shortcut(key, true));
            assert!(!search_shortcut(key, false));
        }
    }

    #[test]
    fn a_double_click_on_the_dock_keeps_the_picture_it_opened_fullscreen() {
        let mut pointer = PointerState::default();
        // The first press opens fullscreen; the second lands on the picture.
        assert!(!pointer.double_press(Some(HitTarget::Dock), 1));
        assert!(!pointer.double_press(Some(HitTarget::Picture), 2));
        // Two presses on the fullscreen picture leave it.
        assert!(!pointer.double_press(Some(HitTarget::Picture), 1));
        assert!(pointer.double_press(Some(HitTarget::Picture), 2));
        // A press on nothing breaks the pair.
        assert!(!pointer.double_press(None, 1));
        assert!(!pointer.double_press(Some(HitTarget::Picture), 2));
    }
}
