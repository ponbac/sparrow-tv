//! Pointer and Desktop keyboard input. One root listener hit-tests the same
//! geometry the views draw, then takes the D-pad path: a click focuses its
//! target without revealing focus, then activates it like Enter.

use gpui::{
    Context, CursorStyle, KeyDownEvent, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, Window, px,
};
use sparrow_core::ChannelDirection;
use sparrow_tv_guide::{
    follows_list::FollowsListFocus,
    group_chooser::{GroupChooserFocus, GroupChooserIntent},
    guide_screen::{GuideMode, LaneFocus, ScreenAction, ScreenFocus, ScreenKey, ToolbarFocus},
    home::{HomeCard, HomeFocus},
    now_focus::{Direction, NowFocus},
    search::SearchView,
    setup::SetupControl,
    timeline_focus::TimelineFocus,
};

use super::{
    GuideSurface, Layer, Shown, TextTarget, home_ui,
    source_flow::{FieldRequest, Presentation},
};
use crate::{
    FormFactor,
    guide_view::{
        self, CarrierHit, Layout, PocketMode, PocketTool, Pointer, SearchHit, SourceFocus,
    },
    search_flow::SearchFocus,
};

/// Logical pixels per wheel line.
const LINE: f32 = 44.;
/// Pointer travel, in logical pixels, that counts as moving over the picture.
const REVEAL_TRAVEL: f32 = 3.;
/// Pointer travel, in logical pixels, that turns a held press into a drag of
/// the Now lane or of Home's rows.
const DRAG_SLOP: f32 = 4.;

fn search_shortcut(key: &str, control: bool) -> bool {
    key == "/" || (control && matches!(key, "f" | "k"))
}

/// Something a pointer press can act on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum HitTarget {
    /// A control on the shown screen's toolbar.
    Toolbar(ToolbarFocus),
    Screen(ScreenFocus),
    /// A card, its "+N" chip, or the Open the guide button on Home.
    Home(HomeFocus),
    /// A control in Home's Carrier sheet.
    Carrier(CarrierHit),
    /// Close or a row in the list of Follows.
    Follows(FollowsListFocus),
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
    pub(super) last_press: Option<HitTarget>,
    /// A press held until it is released or dragged.
    press: Option<Press>,
}

/// A press on something that scrolls under the pointer: the Now lane's
/// pills sideways, Home's rows both ways. Released within the slop it
/// activates what it landed on; moved past it, it drags and activates
/// nothing.
struct Press {
    origin: Point<Pixels>,
    on: Pressed,
    /// Where the last drag step ended, once the pointer left the slop.
    dragged: Option<Point<Pixels>>,
}

#[derive(Clone)]
enum Pressed {
    /// The Now lane; a pill a release selects, or none between pills.
    Lane(Option<ScreenFocus>),
    /// Home; what a release activates, or none between cards.
    Home(Option<HomeTap>),
}

/// A Home control as it was pressed: the card under it and the catalog
/// generation, so a rebuild that puts something else there cancels the tap.
#[derive(Clone)]
struct HomeTap {
    focus: HomeFocus,
    card: Option<sparrow_tv_guide::home::CardKey>,
    generation: Option<sparrow_core::CatalogGeneration>,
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
        if !active {
            self.pointer.press = None;
            self.disarm_confirmation(cx);
        }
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
                | HitTarget::Setup(SetupControl::Field),
            ) => CursorStyle::IBeam,
            Some(HitTarget::Source(focus)) if focus.is_field() => CursorStyle::IBeam,
            None | Some(HitTarget::Picture | HitTarget::Band | HitTarget::Scrim) => {
                CursorStyle::Arrow
            }
            Some(_) => CursorStyle::PointingHand,
        }
    }

    /// The Guide control under a window position.
    pub(super) fn hit_test(
        &mut self,
        window: &Window,
        position: Point<Pixels>,
    ) -> Option<HitTarget> {
        let layout = self.layout(window);
        let point = [
            f32::from(position.x) / layout.unit,
            f32::from(position.y) / layout.unit,
        ];
        let layer = self.pointer_layer();
        if layer == Layer::Setup {
            let setup = self.setup.as_ref()?;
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
        if self.activation.is_none() {
            // As for keys, only Home's Open the guide works before activation.
            let guide = layout.region(layout.m.guide);
            return (layer == Layer::Screen && self.shown == Shown::Home)
                .then(|| guide_view::home::hit(guide, &self.home, guide.local(point)))
                .flatten()
                .filter(|focus| *focus == HomeFocus::OpenGuide)
                .map(HitTarget::Home);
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
        let docked = self.playback.docked() || self.playback.fullscreen();
        let update_pill_visible = self.band_update_pill_visible(layout);
        match layer {
            Layer::Fullscreen => {
                let band = self.playback.controls_visible()
                    && point[1] >= guide_view::playback::band_top(layout);
                return Some(if band {
                    HitTarget::Band
                } else {
                    HitTarget::Picture
                });
            }
            Layer::Sources => {
                return Some(
                    self.source_sheet_target(sheet, sheet_point)
                        .map_or(HitTarget::Scrim, HitTarget::Source),
                )
                .filter(scrim);
            }
            Layer::Follows => {
                let list = self.follows_list()?;
                return Some(
                    guide_view::follows_sheet_hit(sheet, list, &self.follows_viewport, sheet_point)
                        .map_or(HitTarget::Scrim, HitTarget::Follows),
                )
                .filter(scrim);
            }
            Layer::Carriers => {
                let (_, card) = self.home.chooser()?;
                let follows = self.home.sheet_follows()?;
                return Some(
                    guide_view::carrier_sheet_hit(
                        sheet,
                        card,
                        &follows,
                        &self.carrier_viewport,
                        sheet_point,
                    )
                    .map_or(HitTarget::Scrim, HitTarget::Carrier),
                )
                .filter(scrim);
            }
            Layer::Groups => {
                return Some(
                    guide_view::group_sheet_hit(
                        sheet,
                        &self.screen,
                        &self.group_viewport,
                        sheet_point,
                    )
                    .map_or(HitTarget::Scrim, HitTarget::Chooser),
                )
                .filter(scrim);
            }
            Layer::Search => {
                if self.search.state().view() == SearchView::Inline && update_pill_visible {
                    let guide = layout.region(layout.m.guide);
                    let guide_point = guide.local(point);
                    if guide_view::band::toolbar_hit(guide, window, docked, true, guide_point)
                        == Some(ToolbarFocus::Update)
                    {
                        return Some(HitTarget::Toolbar(ToolbarFocus::Update));
                    }
                }
                let panel = self.search_panel_inputs(update_pill_visible, None);
                return match guide_view::search_hit(
                    sheet,
                    &panel,
                    &self.search_viewport,
                    sheet_point,
                ) {
                    SearchHit::Control(focus) => Some(HitTarget::Search(focus)),
                    SearchHit::Empty => None,
                    SearchHit::Scrim => Some(HitTarget::Scrim),
                };
            }
            // Setup returned above.
            Layer::Setup | Layer::Watch | Layer::Screen => {}
        }
        if self.playback.docked()
            && guide_view::contains(guide_view::playback::dock_bounds(layout), point)
        {
            return Some(HitTarget::Dock);
        }
        if layer == Layer::Watch {
            return None;
        }
        let guide = layout.region(layout.m.guide);
        let point = guide.local(point);
        let home = self.shown == Shown::Home;
        if layout.compact_pocket() {
            let tools = guide_view::pocket_tools(home);
            if let Some(tool) = guide_view::pocket_toolbar_hit(guide, tools, point) {
                return Some(HitTarget::Tool(tool));
            }
        } else if let Some(toolbar) =
            guide_view::band::toolbar_hit(guide, window, docked, update_pill_visible, point)
        {
            return Some(HitTarget::Toolbar(toolbar));
        }
        if home {
            return guide_view::home::hit(guide, &self.home, point).map(HitTarget::Home);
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
        if let Some(press) = &self.pointer.press {
            // A release the window could not see, or a layer, mode or screen
            // that took the pressed surface away, ends the press.
            let gone = event.pressed_button != Some(MouseButton::Left)
                || self.pointer_layer() != Layer::Screen
                || match press.on {
                    Pressed::Lane(_) => {
                        self.shown != Shown::Guide
                            || self.screen.mode() != GuideMode::Now
                            || self.hours_shown(window)
                    }
                    Pressed::Home(_) => self.shown != Shown::Home,
                };
            if gone {
                self.pointer.press = None;
            } else if self.drag(event.position, window) {
                self.sync_view(cx);
            }
        }
        let hover = self.hit_test(window, event.position);
        if hover != self.pointer.hover {
            self.pointer.hover = hover;
            cx.notify();
        }
    }

    /// Moves what a held press is on with the pointer, once it leaves the
    /// slop. Returns whether it moved.
    fn drag(&mut self, position: Point<Pixels>, window: &Window) -> bool {
        let Some(press) = &mut self.pointer.press else {
            return false;
        };
        let last = match press.dragged {
            Some(last) => last,
            // The first step carries the slop too, so what was pressed
            // stays under the pointer.
            None if (position - press.origin).magnitude() >= f64::from(DRAG_SLOP) => press.origin,
            None => return false,
        };
        press.dragged = Some(position);
        match press.on {
            Pressed::Lane(_) => self.drag_lane(last.x - position.x, window),
            Pressed::Home(_) => self.drag_home(last, position, window),
        }
    }

    /// Moves the Now lane by `travel`. Returns whether it moved.
    fn drag_lane(&mut self, travel: Pixels, window: &Window) -> bool {
        let travel = f32::from(travel);
        if travel == 0. {
            return false;
        }
        let before = self.now_lane.position();
        let layout = self.layout(window);
        let time_chips = self.time_chips_shown(window);
        guide_view::lane::scroll_lane(
            layout.region(layout.m.guide),
            &self.screen,
            &mut self.now_lane,
            window,
            time_chips,
            travel / layout.unit,
        );
        self.now_lane.position() != before
    }

    /// Moves Home's rows from `last` to `position`: up and down, and the
    /// row under the pointer sideways. Returns whether they moved.
    fn drag_home(&mut self, last: Point<Pixels>, position: Point<Pixels>, window: &Window) -> bool {
        let layout = self.layout(window);
        let guide = layout.region(layout.m.guide);
        let travel = |from: Pixels, to: Pixels| f32::from(from - to) / layout.unit;
        let row = guide_view::home::row_hit(
            guide,
            &self.home,
            guide.local([
                f32::from(last.x) / layout.unit,
                f32::from(last.y) / layout.unit,
            ]),
        );
        let mut moved = self.home.scroll_by(travel(last.y, position.y));
        if let Some(row) = row {
            moved |= self.home.scroll_row_by(row, travel(last.x, position.x));
        }
        moved
    }

    /// What a press on Home's `focus` holds.
    fn home_tap(&self, focus: HomeFocus) -> HomeTap {
        HomeTap {
            focus,
            card: self.home_card(focus).map(HomeCard::key),
            generation: self.home.generation(),
        }
    }

    /// Whether Home's control still holds what `tap` pressed: the same card,
    /// or none, in the same catalog generation.
    fn home_tap_holds(&self, tap: &HomeTap) -> bool {
        let same = match (&tap.card, self.home_card(tap.focus)) {
            (Some(key), Some(card)) => key.finds(card),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        same && self.home.generation() == tap.generation
    }

    fn home_card(&self, focus: HomeFocus) -> Option<&HomeCard> {
        match focus {
            HomeFocus::Card { row, index } | HomeFocus::More { row, index } => {
                self.home.card(row, index)
            }
            HomeFocus::None | HomeFocus::Toolbar(_) | HomeFocus::OpenGuide => None,
        }
    }

    /// Ends a held press. One released within the slop of where it began
    /// activates what it landed on, if that is still there. A coarse
    /// pointer reports no moves, so the release's own position decides.
    pub(super) fn mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        let Some(press) = self.pointer.press.take() else {
            return;
        };
        if press.dragged.is_some()
            || (event.position - press.origin).magnitude() >= f64::from(DRAG_SLOP)
        {
            return;
        }
        let hit = self.hit_test(window, event.position);
        match press.on {
            Pressed::Lane(Some(focus)) if hit == Some(HitTarget::Screen(focus)) => {
                self.activate_screen(focus, window, cx);
            }
            Pressed::Home(Some(tap))
                if hit == Some(HitTarget::Home(tap.focus)) && self.home_tap_holds(&tap) =>
            {
                self.activate_home(tap.focus, window, cx);
            }
            _ => {}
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
        self.pointer.press = None;
        let target = self.hit_test(window, event.position);
        // Only a press on a control can confirm a clear.
        if !matches!(target, Some(HitTarget::Source(_))) {
            self.disarm_confirmation(cx);
        }
        let double = self.pointer.double_press(target, event.click_count);
        if target.is_none() && self.pointer_layer() == Layer::Search {
            return;
        }
        let editing = match self.active_editor.map(|editor| editor.target) {
            Some(TextTarget::Search) => Some(HitTarget::Search(SearchFocus::Field)),
            Some(TextTarget::GroupFilter) => Some(HitTarget::Chooser(GroupChooserFocus::Filter)),
            None => match self.source.as_ref() {
                Some(source) => match source.request {
                    Some(FieldRequest::Edit(_, field, _)) => target.filter(|target| match target {
                        HitTarget::Setup(SetupControl::Field) => {
                            source.presentation == Presentation::Setup
                        }
                        HitTarget::Source(focus) => focus.field() == Some(field),
                        _ => false,
                    }),
                    _ => None,
                },
                None => None,
            },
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
            // Between Home's cards, or the lane's pills, a press can only
            // drag.
            let on = if self.pointer_layer() == Layer::Screen && self.shown == Shown::Home {
                self.over_home(window, event.position)
                    .then_some(Pressed::Home(None))
            } else {
                self.over_lane_groups(window, event.position)
                    .then_some(Pressed::Lane(None))
            };
            self.pointer.press = on.map(|on| Press {
                origin: event.position,
                on,
                dragged: None,
            });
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
            HitTarget::Source(focus) => self.press_source(focus, window, cx),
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
            // The Now lane scrolls sideways under a held pointer, so its pills
            // wait for the release to tell a click from a drag.
            HitTarget::Screen(
                focus @ ScreenFocus::GroupLane(LaneFocus::All | LaneFocus::Group(_)),
            ) if self.screen.mode() == GuideMode::Now => {
                self.pointer.press = Some(Press {
                    origin: event.position,
                    on: Pressed::Lane(Some(focus)),
                    dragged: None,
                });
            }
            // The Update pill stays beside inline Search, which it closes.
            HitTarget::Toolbar(ToolbarFocus::Update)
                if self.search.state().view() == SearchView::Inline =>
            {
                let effect = self.search.back();
                self.search_effect(effect, Some((window, false)), cx);
                self.open_sources_on_update(cx);
            }
            HitTarget::Toolbar(control) => {
                self.activate_screen(ScreenFocus::Toolbar(control), window, cx);
            }
            // Home's rows scroll under a held pointer, so a card waits for
            // the release to tell a tap from a drag.
            HitTarget::Home(focus) => {
                self.pointer.press = Some(Press {
                    origin: event.position,
                    on: Pressed::Home(Some(self.home_tap(focus))),
                    dragged: None,
                });
            }
            HitTarget::Carrier(hit) => self.activate_carrier(hit, window, cx),
            HitTarget::Follows(hit) => self.press_follows(hit, cx),
            HitTarget::Screen(focus) => self.activate_screen(focus, window, cx),
        }
        cx.notify();
    }

    /// Focuses a Guide control without revealing focus, then activates it.
    /// A press on the shown screen takes the keyboard focus from the dock.
    fn activate_screen(&mut self, focus: ScreenFocus, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_dock_focus();
        let focused = match focus {
            ScreenFocus::Toolbar(control) => self.set_toolbar_focus(control),
            focus => self.screen.set_focus(focus),
        };
        if focused {
            self.press(ScreenKey::Activate, false, window, cx);
        }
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
        let layer = self.pointer_layer();
        // The Watch screen's details block scrolls itself.
        if layer == Layer::Watch {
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
        let guide_shown = layer == Layer::Screen;
        let mut moved = false;
        match target {
            Some(HitTarget::Carrier(_)) | None if layer == Layer::Carriers && in_sheet => {
                if let Some(rows) = self.scroll_rows(dy, guide_view::CARRIER_PITCH, pixels) {
                    self.carrier_viewport.scroll(rows);
                    moved = true;
                }
            }
            Some(HitTarget::Home(_)) | None if guide_shown && self.shown == Shown::Home => {
                if !guide_view::home::in_region(guide, point) {
                    return;
                }
                // A touch drag arrives as wheel travel: it is no tap.
                self.pointer.press = None;
                moved = self.home.scroll_by(dy);
                if dx != 0.
                    && let Some(row) = guide_view::home::row_hit(guide, &self.home, point)
                {
                    moved |= self.home.scroll_row_by(row, dx);
                }
            }
            Some(HitTarget::Picture | HitTarget::Band) => {
                // Only wheel notches change the volume, so trackpad noise cannot.
                if let ScrollDelta::Lines(lines) = event.delta
                    && lines.y != 0.
                {
                    self.set_volume_step(0.05 * lines.y.signum());
                }
                self.reveal_player_controls(cx);
            }
            Some(HitTarget::Follows(_)) | None if layer == Layer::Follows && in_sheet => {
                if let Some(rows) = self.scroll_rows(dy, guide_view::follows_pitch(sheet), pixels) {
                    self.follows_viewport.scroll(rows);
                    moved = true;
                }
            }
            Some(HitTarget::Source(_)) | None if layer == Layer::Sources && in_sheet => {
                // An armed control scrolled out of view must not stay confirmable.
                self.disarm_confirmation(cx);
                moved = self.scroll_sources(sheet, dy);
            }
            Some(HitTarget::Chooser(_)) | None if layer == Layer::Groups && in_sheet => {
                if let Some(rows) = self.scroll_rows(dy, 64., pixels) {
                    self.group_viewport.scroll(rows);
                    moved = true;
                }
            }
            Some(HitTarget::Search(_)) | None if layer == Layer::Search => {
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
                        || (guide_shown
                            && guide_view::timeline::rail_scroll_hit(guide, point))) =>
            {
                if let Some(rows) = self.scroll_rows(dy, 48., pixels) {
                    self.timeline_rail
                        .scroll(guide, self.screen.groups().len() + 1, rows);
                    moved = true;
                }
            }
            Some(HitTarget::Screen(ScreenFocus::GroupLane(_))) | None
                if !timeline
                    && (target.is_some() || self.over_lane_groups(window, event.position)) =>
            {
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
                if guide_shown && point[1] >= guide.m.board.board(self.screen.mode()).top =>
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

    /// The Now lane is on screen and `position` lies in the stretch its pills
    /// scroll through, gaps and padding included.
    fn over_lane_groups(&self, window: &Window, position: Point<Pixels>) -> bool {
        if self.screen.mode() != GuideMode::Now
            || self.shown != Shown::Guide
            || self.pointer_layer() != Layer::Screen
            || self.hours_shown(window)
        {
            return false;
        }
        let layout = self.layout(window);
        let guide = layout.region(layout.m.guide);
        let point = guide.local([
            f32::from(position.x) / layout.unit,
            f32::from(position.y) / layout.unit,
        ]);
        guide_view::lane::groups_scroll_hit(guide, window, self.time_chips_shown(window), point)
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
        let layer = self.top_layer();
        if !self.pointer_host() || layer == Layer::Setup {
            return false;
        }
        if self.activation.is_none() {
            // Before activation only Home's way to the Guide works, so
            // Escape leaves the Guide that way as Back does: see `press`.
            let back = event.keystroke.key == "escape" && !event.is_held;
            if back && self.shown != home_ui::START {
                self.show(home_ui::START, cx);
            }
            return back;
        }
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let control_key = matches!(key, "f" | "k" | "up" | "down");
        if modifiers.alt || modifiers.platform || (modifiers.control && !control_key) {
            return false;
        }
        let sheet = layer.is_sheet();
        // Shortcuts that move the Guide's own focus.
        let guide_keys = layer == Layer::Screen;
        match key {
            "escape" if !event.is_held => {
                self.close_top_layer(window, cx);
            }
            key if search_shortcut(key, modifiers.control) => {
                self.playback_set_fullscreen(false);
                if layer == Layer::Search {
                    self.search_viewport.follow_focus();
                    let effect = self.search.activate(SearchFocus::Field);
                    self.search_effect(effect, Some((window, false)), cx);
                } else if !sheet && self.set_toolbar_focus(ToolbarFocus::Search) {
                    // The Activate below is Search's: a focused dock would
                    // take it as its own and go fullscreen.
                    self.clear_dock_focus();
                    if layer == Layer::Watch {
                        // Search opens over Watch, which takes no keys itself.
                        self.open_inline_search(false, window, cx);
                    } else {
                        self.press(ScreenKey::Activate, false, window, cx);
                    }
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
            "pageup" | "pagedown" | "home" | "end" if guide_keys && self.shown == Shown::Home => {
                self.home_page_key(key, cx);
            }
            "tab" if guide_keys && self.shown == Shown::Home => self.home_next_region(cx),
            "i" if !event.is_held && !modifiers.modified() => {
                if !self.open_follow_sheet(cx) {
                    return false;
                }
            }
            "pageup" | "pagedown" if guide_keys => {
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
            "home" | "end" if guide_keys => {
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
            "tab" if guide_keys => self.next_region(modifiers.shift, cx),
            // Watch takes them so they reach neither the hidden Guide nor the host.
            "pageup" | "pagedown" | "home" | "end" | "tab" if layer == Layer::Watch => {}
            // Sheets swallow Channel keys, as they do the remote's.
            "up" | "down" if modifiers.control && !self.playback.fullscreen() && !sheet => {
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
        const TOOLBAR: usize = 0;
        const LANE: usize = 1;
        const BOARD: usize = 2;
        let current = if self.toolbar_focus().is_some() {
            TOOLBAR
        } else if matches!(self.screen.focus(), ScreenFocus::GroupLane(_)) {
            LANE
        } else {
            BOARD
        };
        for step in [1, 2] {
            let region = if backwards {
                (current + 3 - step) % 3
            } else {
                (current + step) % 3
            };
            let focused = match region {
                TOOLBAR => self.set_toolbar_focus(ToolbarFocus::Search),
                LANE => {
                    let lane = self.screen.selected_lane();
                    self.screen.set_focus(ScreenFocus::GroupLane(lane))
                }
                _ => {
                    let first = self.screen.visible_families(0).start;
                    self.screen.set_focus(match self.screen.mode() {
                        GuideMode::Now => ScreenFocus::Board(NowFocus::Channel(first)),
                        GuideMode::Timeline => {
                            ScreenFocus::TimelineBoard(TimelineFocus::Channel(first))
                        }
                    })
                }
            };
            if focused {
                break;
            }
        }
        self.sync_view(cx);
    }

    /// Steps Setup back, or closes the topmost sheet, menu or fullscreen
    /// picture. Returns whether there was one; Back with none open leaves
    /// the Guide.
    pub(super) fn close_top_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.top_layer() {
            Layer::Setup => {
                // Android can pass Back on before it mounts a requested editor,
                // or before it hands over a submitted draft. Acting on it then
                // would strand the draft.
                if !self.setup_settling() {
                    self.setup_back(window, cx);
                }
            }
            Layer::Follows => {
                self.close_follows(cx);
            }
            Layer::Sources => self.close_sources(cx),
            Layer::Search => {
                let effect = self.search.back();
                self.search_effect(effect, Some((window, false)), cx);
            }
            Layer::Carriers => {
                self.home.close_chooser();
                self.sync_view(cx);
            }
            Layer::Groups => {
                self.screen.group_chooser_intent(GroupChooserIntent::Close);
                self.retire_query_editor();
                self.sync_view(cx);
            }
            Layer::Screen if self.hours_shown(window) => self.toggle_hours(cx),
            layer @ (Layer::Fullscreen | Layer::Watch | Layer::Screen) => {
                if self.playback_back(layer, cx) {
                    return true;
                }
                // Back from the other screen shows the one the app opens on.
                if layer != Layer::Screen || self.shown == home_ui::START {
                    return false;
                }
                self.show(home_ui::START, cx);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{
        AppContext, Hsla, PlatformInput, Quad, TestAppContext, VisualTestContext, WindowHandle,
        point, size,
    };

    use super::*;
    use crate::{
        Catalog,
        guide_surface::{input, playback_ui::tests::RecordingHost},
    };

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
        input::tests::show_guide(cx, window);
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
                let hit = match target {
                    ScreenFocus::Toolbar(control) => HitTarget::Toolbar(control),
                    focus => HitTarget::Screen(focus),
                };
                assert_eq!(view.pointer.hover, Some(hit));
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

    /// A presented Guide with more Channel Groups than the lane fits.
    fn crowded_lane(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        size: (f32, f32),
    ) -> (WindowHandle<GuideSurface>, tempfile::TempDir) {
        let window = input::tests::surface(cx, form_factor, size);
        let directory = input::tests::load_channels(cx, window, 24, 24);
        (window, directory)
    }

    /// The control under a window position.
    fn hit(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        at: Point<Pixels>,
    ) -> Option<HitTarget> {
        window
            .update(cx, |view, window, _| view.hit_test(window, at))
            .unwrap()
    }

    /// A point just inside the right end of the first Channel Group pill
    /// `wanted` accepts, past `fraction` of the lane's width.
    fn pill_at(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        fraction: f32,
        wanted: impl Fn(ScreenFocus) -> bool,
    ) -> Option<(Point<Pixels>, ScreenFocus)> {
        let ([x, y], width, unit) = window
            .update(cx, |view, window, _| {
                let layout = view.layout(window);
                let guide = layout.region(layout.m.guide);
                let lane = (guide.m.board.timeline.top + guide.m.board.now.top) / 2.;
                (
                    [guide.origin[0], guide.origin[1] + lane],
                    guide.width,
                    layout.unit,
                )
            })
            .unwrap();
        let mut found: Option<(Point<Pixels>, ScreenFocus)> = None;
        let mut inside = None;
        for step in 0..800 {
            let at = point(
                px((x + width * (fraction + step as f32 / 800.)) * unit),
                px(y * unit),
            );
            match hit(cx, window, at) {
                Some(HitTarget::Screen(focus @ ScreenFocus::GroupLane(LaneFocus::Group(_))))
                    if found.is_none_or(|(_, first)| first == focus) && wanted(focus) =>
                {
                    // Keep the point before the last, clear of the pill's edge.
                    found = inside.or(Some((at, focus)));
                    inside = Some((at, focus));
                }
                _ if found.is_some() => break,
                _ => {}
            }
        }
        found
    }

    fn selected(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> ScreenFocus {
        window
            .update(cx, |view, _, _| {
                ScreenFocus::GroupLane(view.screen.selected_lane())
            })
            .unwrap()
    }

    fn send(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        events: Vec<PlatformInput>,
    ) {
        for event in events {
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
    }

    /// Where the selected group's ink is painted, in window pixels. GPUI
    /// records it only where its debug assertions are on.
    fn ink(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Option<f32> {
        let bounds = VisualTestContext::from_window(window.into(), cx)
            .debug_bounds(guide_view::lane::SELECTED_INK);
        assert!(
            bounds.is_some() || !cfg!(debug_assertions),
            "the selected group's ink"
        );
        bounds.map(|bounds| f32::from(bounds.origin.x))
    }

    /// Drags 40 pixels left from `at` one pixel at a time, and checks the
    /// lane is painted where the pointer took it before the release.
    fn drag_left(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        gesture: fn(Point<Pixels>, &[f32]) -> Vec<PlatformInput>,
        at: Point<Pixels>,
    ) {
        let rest = ink(cx, window);
        let travel = (0..=40).map(|step| -step as f32).collect::<Vec<_>>();
        let mut events = gesture(at, &[&travel[..], &[-40.]].concat());
        let release = events.pop().unwrap();
        send(cx, window, events);
        if let (Some(rest), Some(now)) = (rest, ink(cx, window)) {
            // Painted bounds snap to device pixels, half a pixel at this scale.
            let moved = rest - now;
            assert!(
                (moved - 40.).abs() <= 0.5,
                "the lane is painted as it moves: {moved}"
            );
        }
        send(cx, window, vec![release]);
    }

    fn touches(at: Point<Pixels>, travel: &[f32]) -> Vec<PlatformInput> {
        let last = travel.len() - 1;
        travel
            .iter()
            .enumerate()
            .map(|(index, dx)| {
                PlatformInput::Touch(gpui::TouchEvent {
                    id: gpui::TouchId(0),
                    phase: match index {
                        0 => gpui::TouchPhase::Started,
                        index if index == last => gpui::TouchPhase::Ended,
                        _ => gpui::TouchPhase::Moved,
                    },
                    position: point(at.x + px(*dx), at.y),
                    predicted_position: None,
                    force: None,
                })
            })
            .collect()
    }

    fn mouse_drag(at: Point<Pixels>, travel: &[f32]) -> Vec<PlatformInput> {
        let to = |dx: f32| point(at.x + px(dx), at.y);
        let last = travel.len() - 1;
        travel
            .iter()
            .enumerate()
            .map(|(index, dx)| match index {
                0 => PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: to(*dx),
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                index if index == last => PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: to(*dx),
                    modifiers: Default::default(),
                    click_count: 1,
                }),
                _ => PlatformInput::MouseMove(MouseMoveEvent {
                    position: to(*dx),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                }),
            })
            .collect()
    }

    /// A press on a pill that stays inside the slop selects its group. One
    /// dragged further carries the lane with the pointer, painted while the
    /// press is held, and selects nothing.
    fn drag_and_press(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        gesture: fn(Point<Pixels>, &[f32]) -> Vec<PlatformInput>,
    ) {
        // A pill on the right, so the drag below keeps its ink in view.
        let (at, pill) = pill_at(cx, window, 0.7, |_| true).expect("a Channel Group pill");
        send(cx, window, gesture(at, &[0., -2., -2.]));
        assert_eq!(selected(cx, window), pill);

        // Start on another pill, so a drag that selected would show, near
        // its right end: a gap passes under the start soon after a finger
        // clears the touch slop.
        let (end, other) = pill_at(cx, window, 0.3, |focus| focus != pill).expect("another pill");
        let at = point(end.x - px(10.), end.y);
        assert_eq!(hit(cx, window, at), Some(HitTarget::Screen(other)));
        drag_left(cx, window, gesture, at);
        assert_eq!(
            hit(cx, window, point(at.x - px(40.), at.y)),
            Some(HitTarget::Screen(other))
        );
        assert_eq!(selected(cx, window), pill);

        // A drag may start off the pills, in the lane's padding below them.
        let unit = window
            .update(cx, |view, window, _| view.layout(window).unit)
            .unwrap();
        let (at, _) = pill_at(cx, window, 0.3, |_| true).expect("a pill");
        let below = point(at.x, at.y + px(32. * unit));
        assert_eq!(hit(cx, window, below), None);
        drag_left(cx, window, gesture, below);
        assert_eq!(selected(cx, window), pill);
    }

    #[gpui::test]
    fn a_mouse_drags_the_channel_group_lane_and_a_click_selects(cx: &mut TestAppContext) {
        let (window, _directory) = crowded_lane(cx, FormFactor::Desktop, (900., 700.));
        drag_and_press(cx, window, mouse_drag);
    }

    #[gpui::test]
    fn a_finger_drags_the_channel_group_lane_and_a_tap_selects(cx: &mut TestAppContext) {
        let (window, _directory) = crowded_lane(cx, FormFactor::Handheld, (412., 915.));
        drag_and_press(cx, window, touches);
    }

    /// The Watch screen is drawn in place of the Guide. A press beside the
    /// Watch picture, where the hidden Guide's Channel Group lane would be,
    /// does not hold that lane for a drag.
    #[gpui::test]
    fn a_press_beside_the_watch_picture_leaves_the_hidden_lane_alone(cx: &mut TestAppContext) {
        use sparrow_installed_playback::tv::TvPlaybackPhase;

        use crate::guide_surface::playback_ui::tests::playing_snapshot;

        let (window, _directory) = crowded_lane(cx, FormFactor::Handheld, (580., 582.));
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                view.pocket.show_watch();
            })
            .unwrap();
        cx.run_until_parked();
        let at = point(px(562.), px(174.));
        window
            .update(cx, |view, window, _| {
                assert_eq!(view.top_layer(), Layer::Watch);
                assert_eq!(view.hit_test(window, at), None);
                view.pocket.leave_watch(PocketMode::Watch);
                assert!(
                    view.over_lane_groups(window, at),
                    "the hidden lane lies under the press"
                );
                view.pocket.show_watch();
            })
            .unwrap();
        cx.run_until_parked();
        send(
            cx,
            window,
            vec![PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            })],
        );
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.top_layer(), Layer::Watch);
                assert!(view.pointer.press.is_none());
            })
            .unwrap();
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
