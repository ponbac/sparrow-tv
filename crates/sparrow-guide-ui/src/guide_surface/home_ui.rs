//! Home beside the Guide: which screen is shown, Home's keys, pointer and
//! actions, its reads, and Watch History as it ranks it.

use gpui::{Context, Window};
use sparrow_installed_catalog::WatchHistoryState;
use sparrow_tv_guide::{
    guide_screen::{ScreenKey, ToolbarFocus},
    home::{HomeAction, HomeFocus, HomeHistory, HomeJump, HomeRead, Viewed, ViewedSubject},
};

use super::GuideSurface;
use crate::guide_view::{self, CarrierHit};

/// The screen under the band's toolbar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Shown {
    Home,
    Guide,
}

/// The screen the surface opens on, and that Back returns to.
pub(super) const START: Shown = Shown::Guide;

/// The toolbar controls the keyboard steps along on `shown`, left to right:
/// those its toolbar draws on `layout` that take keys. The compact Pocket
/// toolbar draws Search and then its tools; a wider band draws the Switch
/// first where it fits, and the update pill when it shows.
pub(super) fn toolbar_controls(
    layout: guide_view::Layout,
    docked: bool,
    update_pill: bool,
    shown: Shown,
) -> Vec<ToolbarFocus> {
    if layout.compact_pocket() {
        let tools = guide_view::pocket_tools(shown == Shown::Home);
        return std::iter::once(ToolbarFocus::Search)
            .chain(tools.into_iter().filter_map(guide_view::PocketTool::keyed))
            .collect();
    }
    let switch = guide_view::band::fits_switch(layout, docked).then_some(ToolbarFocus::Switch);
    let update = update_pill.then_some(ToolbarFocus::Update);
    [
        switch,
        Some(ToolbarFocus::Search),
        update,
        Some(ToolbarFocus::Sources),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Watch History as Home ranks it. The text stays in memory only.
pub(super) fn home_history(state: &WatchHistoryState) -> HomeHistory {
    match state {
        WatchHistoryState::Loading => HomeHistory::Loading,
        WatchHistoryState::Off => HomeHistory::Off,
        WatchHistoryState::Ready(history) => HomeHistory::Ready(
            history
                .records()
                .iter()
                .map(|record| {
                    let channel = record.channel();
                    Viewed {
                        ended_at: record.ended_at(),
                        watched_seconds: record.watched_seconds(),
                        group: channel.group().to_owned(),
                        subject: channel.subject().map(|subject| ViewedSubject {
                            title: subject.title().to_owned(),
                            sides: subject
                                .home()
                                .zip(subject.away())
                                .map(|(home, away)| (home.to_owned(), away.to_owned())),
                            label: subject.label().map(str::to_owned),
                            starts_at: subject.starts_at(),
                        }),
                    }
                })
                .collect(),
        ),
    }
}

impl GuideSurface {
    /// Shows `shown`. The dock gives up focus, so the next key acts on
    /// the screen in view.
    pub(super) fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        self.pointer.hover = None;
        self.clear_dock_focus();
        if shown == Shown::Home {
            self.home.focus_content();
        }
        self.sync_view(cx);
        // `sync_view` repaints only an activated surface, and Open the guide
        // works before activation.
        cx.notify();
    }

    /// Home's geometry, and the toolbar controls each screen steps along on
    /// this layout.
    pub(super) fn sync_home_layout(&mut self, layout: guide_view::Layout, update_pill: bool) {
        let mut metrics = guide_view::home::metrics(layout.region(layout.m.guide));
        metrics.chips = guide_view::carrier_chip_lines(layout.region(layout.m.sheet));
        self.home.set_metrics(metrics);
        let docked = self.playback.docked();
        self.home
            .set_toolbar(&toolbar_controls(layout, docked, update_pill, Shown::Home));
        self.screen
            .set_toolbar(&toolbar_controls(layout, docked, update_pill, Shown::Guide));
    }

    /// Whether a window point lies in Home's region. Beside or under it, as
    /// in a short landscape phone's picture column, the gap under the
    /// toolbar or a bottom inset, nothing of Home is drawn, so a drag or
    /// wheel travel there does not scroll it.
    pub(super) fn over_home(&self, window: &Window, position: gpui::Point<gpui::Pixels>) -> bool {
        let layout = self.layout(window);
        let guide = layout.region(layout.m.guide);
        let point = guide.local([
            f32::from(position.x) / layout.unit,
            f32::from(position.y) / layout.unit,
        ]);
        guide_view::home::in_region(guide, point)
    }

    /// Keys on Home and on its Carrier sheet.
    pub(super) fn home_key(&mut self, key: ScreenKey, window: &mut Window, cx: &mut Context<Self>) {
        let playing = self.home_playing();
        let action = self.home.press(key, playing.as_ref());
        self.home_action(action, window, cx);
    }

    fn home_action(&mut self, action: HomeAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            HomeAction::None => {}
            HomeAction::Tune(tune) => self.home_tune(tune, cx),
            HomeAction::Unavailable => {
                self.show_feedback(Some("This action is unavailable."), cx);
            }
            HomeAction::ShowGuide => self.show(Shown::Guide, cx),
            HomeAction::Search => self.open_inline_search(false, window, cx),
            HomeAction::Update => self.open_sources_on_update(cx),
            HomeAction::Sources => self.open_sources(cx),
        }
        self.sync_view(cx);
    }

    /// A press on Home: focus its target without revealing focus, then
    /// Activate it.
    pub(super) fn activate_home(
        &mut self,
        focus: HomeFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_dock_focus();
        if self.home.set_focus(focus) {
            self.home_key(ScreenKey::Activate, window, cx);
        }
    }

    /// A press in the open Carrier sheet.
    pub(super) fn activate_carrier(
        &mut self,
        hit: CarrierHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.home.chooser().and_then(|(_, card)| hit.focus(card));
        if let Some(focus) = focus
            && self.home.set_chooser_focus(focus)
        {
            self.home_key(ScreenKey::Activate, window, cx);
        }
    }

    /// Page keys move Home a screen of rows; Home and End reach the ends of
    /// the focused row. Keys act on what is in view, so the dock gives up
    /// focus.
    pub(super) fn home_page_key(&mut self, key: &str, cx: &mut Context<Self>) {
        self.clear_dock_focus();
        self.home.jump(match key {
            "pageup" => HomeJump::PageUp,
            "pagedown" => HomeJump::PageDown,
            "home" => HomeJump::RowStart,
            _ => HomeJump::RowEnd,
        });
        self.sync_view(cx);
    }

    /// Tab moves between Home's toolbar and its rows.
    pub(super) fn home_next_region(&mut self, cx: &mut Context<Self>) {
        self.clear_dock_focus();
        if self.home.toolbar_focus().is_some() {
            self.home.focus_content();
        } else {
            self.set_toolbar_focus(ToolbarFocus::Search);
        }
        self.sync_view(cx);
    }

    /// Sends Home's queued reads, its Events read first.
    pub(super) fn dispatch_home_reads(&mut self, cx: &Context<Self>) {
        for read in self.home.take_reads() {
            let read = match read {
                HomeRead::Status => {
                    self.catalog.reconcile_status();
                    continue;
                }
                HomeRead::Events(read) => read,
            };
            let unavailable = read.unavailable();
            let Some(task) = self.catalog.read(move |core| read.run(core)) else {
                self.home.events_completed(unavailable);
                continue;
            };
            cx.spawn(async move |view, cx| {
                let completion = task.await.unwrap_or(unavailable);
                let _ = view.update(cx, |view, cx| {
                    let before = view.home.revision();
                    view.home.events_completed(completion);
                    if view.home.revision() != before {
                        view.sync_view(cx);
                    }
                });
            })
            .detach();
        }
    }

    /// The Guide region's layout.
    pub(super) fn guide_layout(&self, window: &Window) -> guide_view::Layout {
        let layout = self.layout(window);
        layout.region(layout.m.guide)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, Timelike, Utc};
    use gpui::{
        AppContext, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        TestAppContext, WindowHandle, point, px,
    };
    use sparrow_core::ChannelDirection;
    use sparrow_tv_guide::{
        guide_screen::{ScreenFocus, ToolbarFocus},
        home::{HomeFocus, HomeRow},
        now_focus::Direction,
    };

    use super::Shown;
    use crate::{
        FormFactor, HostEvent, HostKey,
        guide_surface::{
            GuideSurface, Layer,
            input::tests::{click, docked, find, host_event, layer, load_m3u, remote, surface},
            pointer_ui::HitTarget,
        },
    };

    const ORBIT: &str = "Orbit Play XYZ SE";
    const TIDE: &str = "Tidecast XYZ SE";
    const FIRST: HomeFocus = HomeFocus::Card {
        row: HomeRow::NextUp,
        index: 0,
    };

    /// A status-first Event Channel name for a match `minutes` from now.
    fn event(home: &str, away: &str, minutes: i64) -> String {
        let now = Utc::now()
            .with_second(0)
            .unwrap()
            .with_nanosecond(0)
            .unwrap();
        let starts = now + TimeDelta::minutes(minutes);
        format!(
            "NEXT | {home} VS {away} | {} UTC",
            starts.format("%a %d %b %H:%M")
        )
    }

    /// Two Events in Next up, both opening soon enough to tune; the first is
    /// on two services.
    fn load_events(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> tempfile::TempDir {
        let channels = [
            (ORBIT, event("Alpha FC", "Beta FC", 5)),
            (TIDE, event("Alpha FC", "Beta FC", 5)),
            (ORBIT, event("Gamma FC", "Delta FC", 10)),
        ]
        .map(|(group, name)| (group.to_owned(), name));
        let directory = load_m3u(cx, window, &channels, true);
        let rows = window
            .update(cx, |view, _, _| view.home.rows().len())
            .unwrap();
        assert_eq!(rows, 1, "both Events are in Next up");
        directory
    }

    fn shown(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Shown {
        window.update(cx, |view, _, _| view.shown).unwrap()
    }

    fn feedback(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> Option<&'static str> {
        window.update(cx, |view, _, _| view.feedback).unwrap()
    }

    /// Shows Home from the Guide with the toolbar's Switch.
    fn switch_to_home(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) {
        window
            .update(cx, |view, _, _| {
                assert!(view.set_toolbar_focus(ToolbarFocus::Switch));
            })
            .unwrap();
        remote(cx, window, HostKey::Activate);
        assert_eq!(shown(cx, window), Shown::Home);
    }

    #[gpui::test]
    fn the_switch_shows_home_and_back_returns_to_the_guide(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Television, (1920., 1080.));
        let _catalog = load_events(cx, window);
        assert_eq!(shown(cx, window), Shown::Guide);

        switch_to_home(cx, window);
        // Home opens on its content, not on the Switch that showed it.
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, FIRST);

        // Up reaches the toolbar's Search, and Left the Switch, which shows
        // the Guide again.
        remote(cx, window, HostKey::Arrow(Direction::Up));
        remote(cx, window, HostKey::Arrow(Direction::Left));
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, HomeFocus::Toolbar(ToolbarFocus::Switch));
        remote(cx, window, HostKey::Activate);
        assert_eq!(shown(cx, window), Shown::Guide);

        // Back on Home's rows shows the Guide.
        switch_to_home(cx, window);
        host_event(cx, window, HostEvent::Back);
        assert_eq!(shown(cx, window), Shown::Guide);

        // Activate on a card tunes it; this surface has no player.
        switch_to_home(cx, window);
        assert_eq!(feedback(cx, window), None);
        remote(cx, window, HostKey::Activate);
        assert_eq!(feedback(cx, window), Some("Playback is unavailable."));
        assert_eq!(shown(cx, window), Shown::Home);
    }

    #[gpui::test]
    fn the_search_shortcut_opens_search_from_a_home_card(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Desktop, (1280., 720.));
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        cx.simulate_keystrokes(window.into(), "ctrl-k");
        assert_eq!(layer(cx, window), Layer::Search);
        cx.simulate_keystrokes(window.into(), "escape");
        assert_eq!(layer(cx, window), Layer::Screen);
        assert_eq!(shown(cx, window), Shown::Home);
    }

    #[gpui::test]
    fn left_from_homes_switch_enters_the_dock(cx: &mut TestAppContext) {
        let window = docked(cx, FormFactor::Desktop);
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        cx.simulate_keystrokes(window.into(), "up");
        let state = |cx: &mut TestAppContext| {
            window
                .update(cx, |view, _, _| {
                    (view.playback.dock_focused(), view.home.focus())
                })
                .unwrap()
        };
        assert_eq!(state(cx), (false, HomeFocus::Toolbar(ToolbarFocus::Search)));
        cx.simulate_keystrokes(window.into(), "left");
        assert_eq!(state(cx), (false, HomeFocus::Toolbar(ToolbarFocus::Switch)));
        cx.simulate_keystrokes(window.into(), "left");
        assert!(state(cx).0, "Left from the Switch enters the dock");
        // Back with the dock focused leaves Home shown.
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.screen_key_focus(), ScreenFocus::None);
            })
            .unwrap();
        assert_eq!(shown(cx, window), Shown::Home);
    }

    #[gpui::test]
    fn the_carrier_sheet_takes_back_and_channel_keys(cx: &mut TestAppContext) {
        let window = docked(cx, FormFactor::Desktop);
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        // The first card is on two services: Right reaches its "+1".
        remote(cx, window, HostKey::Arrow(Direction::Right));
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(
            focus,
            HomeFocus::More {
                row: HomeRow::NextUp,
                index: 0
            }
        );
        remote(cx, window, HostKey::Activate);
        assert_eq!(layer(cx, window), Layer::Carriers);

        remote(cx, window, HostKey::Channel(ChannelDirection::Next));
        cx.simulate_keystrokes(window.into(), "ctrl-down");
        window
            .update(cx, |view, _, _| {
                assert!(!view.playback.zapped(), "the sheet swallows Channel keys");
            })
            .unwrap();
        assert_eq!(layer(cx, window), Layer::Carriers);

        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Screen);
        assert_eq!(shown(cx, window), Shown::Home);
    }

    #[gpui::test]
    fn the_carrier_sheet_closes_from_its_close_button(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Desktop, (1280., 720.));
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        let more = find(cx, window, |hit| {
            matches!(hit, Some(HitTarget::Home(HomeFocus::More { .. })))
        });
        click(cx, window, more);
        assert_eq!(layer(cx, window), Layer::Carriers);
        let close = find(cx, window, |hit| {
            hit == Some(HitTarget::Carrier(crate::guide_view::CarrierHit::Close))
        });
        click(cx, window, close);
        assert_eq!(layer(cx, window), Layer::Screen);
    }

    fn drag(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        from: gpui::Point<gpui::Pixels>,
        to: gpui::Point<gpui::Pixels>,
    ) {
        let events = [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: to,
                modifiers: Default::default(),
                click_count: 1,
            }),
        ];
        for event in events {
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn a_click_on_a_card_tunes_and_a_drag_from_it_does_not(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Desktop, (1280., 720.));
        let _catalog = load_events(cx, window);
        switch_to_home(cx, window);
        let second = HomeFocus::Card {
            row: HomeRow::NextUp,
            index: 1,
        };
        let at = find(cx, window, |hit| hit == Some(HitTarget::Home(second)));
        // A drag that ends on the card it began on is still no tap.
        drag(cx, window, at, point(at.x + px(20.), at.y));
        assert_eq!(feedback(cx, window), None, "a drag tunes nothing");

        let at = find(cx, window, |hit| hit == Some(HitTarget::Home(second)));
        click(cx, window, at);
        assert_eq!(feedback(cx, window), Some("Playback is unavailable."));
        let focus = window.update(cx, |view, _, _| view.home.focus()).unwrap();
        assert_eq!(focus, second);
    }
}
