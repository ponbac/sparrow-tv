//! Who takes input on the Guide surface.
//!
//! The layers' modal precedence is decided here once. Keys, Back and media
//! keys go to the topmost open layer ([`GuideSurface::top_layer`]). Inside
//! that layer the keyboard focus and the pointer's target are resolved
//! separately: while the shown screen owns the layer the dock can hold the
//! keyboard focus, and a press on a visible card takes it back.
//!
//! An open text editor takes keys before any layer: `key` hands them to the
//! host's editor first, and `press` ignores navigation while an editor is
//! open.
//!
//! The player's own controls, the fullscreen band and the Pocket player
//! chrome, take presses on their elements and stop propagation, so the root
//! listener resolves only the presses that land outside them.

use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ToolbarFocus},
    search::SearchView,
};

use super::GuideSurface;
use crate::guide_view::PocketMode;

/// A layer of the Guide surface that takes input, topmost first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Layer {
    /// First-launch Setup owns every key, Back and the remote's media keys.
    Setup,
    /// The Sources sheet.
    Sources,
    Search,
    /// The Choose groups sheet.
    Groups,
    /// The fullscreen picture with its band and menus.
    Fullscreen,
    /// A portrait phone's Watch screen, drawn in place of the Guide.
    Watch,
    /// The shown screen with its toolbar, the time chip's row of hours and
    /// the docked picture.
    Screen,
}

impl Layer {
    /// Sources, Search or Choose groups.
    pub(super) fn is_sheet(self) -> bool {
        matches!(self, Self::Sources | Self::Search | Self::Groups)
    }
}

impl GuideSurface {
    /// Setup or an open sheet. Fullscreen does not close a sheet, so for
    /// keys a sheet stays above a fullscreen picture that hides it.
    pub(super) fn modal_layer(&self) -> Option<Layer> {
        if self.setup.is_some() {
            Some(Layer::Setup)
        } else if self.source.is_some() {
            Some(Layer::Sources)
        } else if self.search.state().view() != SearchView::Closed {
            Some(Layer::Search)
        } else if self.screen.group_chooser().is_some() {
            Some(Layer::Groups)
        } else {
            None
        }
    }

    /// The topmost open layer. It takes keys, Back and media keys.
    pub(super) fn top_layer(&self) -> Layer {
        if let Some(layer) = self.modal_layer() {
            layer
        } else if self.playback.fullscreen() {
            Layer::Fullscreen
        } else if self.pocket_mode() == PocketMode::Watch {
            Layer::Watch
        } else {
            Layer::Screen
        }
    }

    /// The shown screen's focused toolbar control.
    pub(super) fn toolbar_focus(&self) -> Option<ToolbarFocus> {
        match self.screen.focus() {
            ScreenFocus::Toolbar(control) => Some(control),
            _ => None,
        }
    }

    /// Focuses a control on the shown screen's toolbar. Returns false when
    /// that control is not on screen.
    pub(super) fn set_toolbar_focus(&mut self, control: ToolbarFocus) -> bool {
        self.screen.set_focus(ScreenFocus::Toolbar(control))
    }

    /// The shown screen's keyboard focus, or none while the dock holds it.
    pub(super) fn screen_key_focus(&self) -> ScreenFocus {
        if self.playback.dock_focused() {
            ScreenFocus::None
        } else {
            self.screen.focus()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Arc};

    use gpui::{TestAppContext, WindowHandle, px, size};
    use sparrow_core::ChannelDirection;
    use sparrow_installed_playback::tv::{TvPlaybackCommand as Command, TvPlaybackPhase};
    use sparrow_tv_guide::{
        group_chooser::GroupChooserFocus,
        guide_screen::{LaneFocus, ScreenFocus, ToolbarFocus},
    };

    use super::Layer;
    use crate::{
        Catalog, FormFactor, GuideHost, GuideSurface, HostEvent, HostKey,
        guide_surface::playback_ui::tests::{RecordingHost, playing_snapshot},
        guide_view::SourceFocus,
        search_flow::SearchFocus,
    };

    /// A Guide with an activated catalog and nothing loaded.
    fn surface(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        size: (f32, f32),
    ) -> WindowHandle<GuideSurface> {
        surface_on(cx, RecordingHost::new(form_factor), size)
    }

    fn surface_on(
        cx: &mut TestAppContext,
        host: Rc<RecordingHost>,
        (width, height): (f32, f32),
    ) -> WindowHandle<GuideSurface> {
        cx.update(|cx| cx.set_reduce_motion(true));
        let host: Rc<dyn GuideHost> = host;
        let catalog = Arc::new(Catalog::new(None));
        let window = cx.add_window(|window, cx| GuideSurface::new(host, catalog, window, cx));
        cx.simulate_window_resize(window.into(), size(px(width), px(height)));
        // The catalog's first publication, with no activation, comes first.
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.activation = Some(1);
                view.arrival.presented = true;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        window
    }

    /// A Guide with a Channel playing in the dock and focus on Search.
    fn docked(cx: &mut TestAppContext, form_factor: FormFactor) -> WindowHandle<GuideSurface> {
        let window = surface(cx, form_factor, (1280., 720.));
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                assert!(view.set_toolbar_focus(ToolbarFocus::Search));
            })
            .unwrap();
        cx.run_until_parked();
        window
    }

    fn host_event(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, event: HostEvent) {
        window
            .update(cx, |view, window, cx| view.host_event(event, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn remote(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, key: HostKey) {
        host_event(cx, window, HostEvent::Key { key, held: false });
    }

    fn layer(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>) -> Layer {
        window.update(cx, |view, _, _| view.top_layer()).unwrap()
    }

    /// Opens a sheet from the Guide with the remote.
    fn open_sheet(cx: &mut TestAppContext, window: WindowHandle<GuideSurface>, sheet: Layer) {
        window
            .update(cx, |view, _, _| {
                assert!(match sheet {
                    Layer::Sources => view.set_toolbar_focus(ToolbarFocus::Sources),
                    Layer::Search => view.set_toolbar_focus(ToolbarFocus::Search),
                    Layer::Groups => view
                        .screen
                        .set_focus(ScreenFocus::GroupLane(LaneFocus::ChooseGroups)),
                    _ => unreachable!("{sheet:?} is not a sheet"),
                });
            })
            .unwrap();
        remote(cx, window, HostKey::Activate);
        assert_eq!(layer(cx, window), sheet);
    }

    #[gpui::test]
    fn each_sheet_takes_keys_back_and_channel_keys_but_not_stop_or_pause(cx: &mut TestAppContext) {
        for sheet in [Layer::Sources, Layer::Search, Layer::Groups] {
            let window = docked(cx, FormFactor::Television);
            open_sheet(cx, window, sheet);
            window
                .update(cx, |view, _, _| {
                    if sheet == Layer::Search {
                        // A term offers Clear to the right of the field.
                        let _ = view.search.edit("fjord".into());
                    }
                })
                .unwrap();
            let before = window.update(cx, |view, _, _| view.screen.focus()).unwrap();

            let probe = match sheet {
                Layer::Search => sparrow_tv_guide::now_focus::Direction::Right,
                _ => sparrow_tv_guide::now_focus::Direction::Down,
            };
            remote(cx, window, HostKey::Arrow(probe));
            window
                .update(cx, |view, _, _| {
                    assert_eq!(view.top_layer(), sheet, "{sheet:?} stays open");
                    assert_eq!(view.screen.focus(), before, "{sheet:?} keeps the key");
                    assert!(!view.playback.dock_focused());
                    match sheet {
                        Layer::Sources => {
                            assert_eq!(view.source_focus(), Some(SourceFocus::Backdrop));
                        }
                        Layer::Search => assert_eq!(view.search.focus(), SearchFocus::Clear),
                        _ => assert_ne!(
                            view.screen.group_chooser().unwrap().focus(),
                            GroupChooserFocus::Filter,
                            "Down leaves the chooser's filter"
                        ),
                    }
                })
                .unwrap();

            remote(cx, window, HostKey::Channel(ChannelDirection::Next));
            window
                .update(cx, |view, _, _| {
                    assert!(!view.playback.zapped(), "{sheet:?} swallows Channel keys");
                })
                .unwrap();
            remote(cx, window, HostKey::Pause);
            remote(cx, window, HostKey::Stop);
            window
                .update(cx, |view, _, _| {
                    assert!(
                        view.playback.attempted(&Command::Pause),
                        "{sheet:?} lets Pause through"
                    );
                    assert!(
                        view.playback.attempted(&Command::Stop),
                        "{sheet:?} lets Stop through"
                    );
                })
                .unwrap();

            host_event(cx, window, HostEvent::Back);
            assert_eq!(layer(cx, window), Layer::Screen, "Back closes {sheet:?}");
        }
    }

    #[gpui::test]
    fn without_a_sheet_channel_keys_zap(cx: &mut TestAppContext) {
        let window = docked(cx, FormFactor::Television);
        remote(cx, window, HostKey::Channel(ChannelDirection::Next));
        window
            .update(cx, |view, _, _| assert!(view.playback.zapped()))
            .unwrap();
    }

    /// Pins a known defect, not a rule: fullscreen does not close a sheet and
    /// does not draw it, yet the hidden sheet keeps the keys and Back.
    #[gpui::test]
    fn fullscreen_arriving_over_a_sheet_leaves_the_keys_with_the_sheet(cx: &mut TestAppContext) {
        let window = docked(cx, FormFactor::Desktop);
        open_sheet(cx, window, Layer::Sources);
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx);
                assert_eq!(view.top_layer(), Layer::Sources);
            })
            .unwrap();
        cx.run_until_parked();

        remote(
            cx,
            window,
            HostKey::Arrow(sparrow_tv_guide::now_focus::Direction::Down),
        );
        remote(cx, window, HostKey::Channel(ChannelDirection::Next));
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.source_focus(), Some(SourceFocus::Backdrop));
                assert!(!view.playback.controls_visible(), "the band stays hidden");
                assert!(!view.playback.zapped());
            })
            .unwrap();

        // Back closes the hidden sheet first, then leaves fullscreen.
        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Fullscreen);
        window
            .update(cx, |view, _, _| {
                assert!(!view.playback.attempted(&Command::ExitFullscreen));
            })
            .unwrap();
        host_event(cx, window, HostEvent::Back);
        window
            .update(cx, |view, _, _| {
                assert!(view.playback.attempted(&Command::ExitFullscreen));
            })
            .unwrap();
    }

    /// Setup owns the remote. Back steps it back, and waits while a field
    /// editor is opening.
    #[gpui::test]
    fn setup_takes_the_remote_and_back_steps_it_back(cx: &mut TestAppContext) {
        use sparrow_tv_guide::setup::{
            CatalogProgress, DraftView, Setup, SetupControl, SetupKey, SetupStep,
        };

        use crate::{DraftStatus, SourceEvent, guide_surface::source_flow::Presentation};

        let host = RecordingHost::new(FormFactor::Television);
        let window = surface_on(cx, host.clone(), (1280., 720.));
        let mut setup = Setup::start(CatalogProgress::NotConfigured).unwrap();
        let with_m3u = DraftView {
            has_m3u: true,
            has_epg: false,
            busy: false,
        };
        assert!(setup.set_focus(SetupControl::Next, with_m3u));
        setup.press(SetupKey::Activate, with_m3u);
        assert_eq!(setup.step(), SetupStep::Guide);
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                view.setup = Some(setup);
            })
            .unwrap();
        let step = |cx: &mut TestAppContext| {
            window
                .update(cx, |view, _, _| view.setup.as_ref().map(Setup::step))
                .unwrap()
        };

        for key in [
            HostKey::Channel(ChannelDirection::Next),
            HostKey::Pause,
            HostKey::Stop,
        ] {
            remote(cx, window, key);
        }
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.top_layer(), Layer::Setup);
                assert!(!view.playback.zapped());
                assert!(!view.playback.attempted(&Command::Pause));
                assert!(!view.playback.attempted(&Command::Stop));
            })
            .unwrap();

        host_event(cx, window, HostEvent::Back);
        assert_eq!(step(cx), Some(SetupStep::Channels));
        assert_eq!(host.finishes(), 0);

        // Open the M3U field's editor; Back waits until it settles.
        let session = window
            .update(cx, |view, _, cx| {
                view.begin_source_draft(None, Presentation::Setup, cx);
                view.source_sequence
            })
            .unwrap();
        host_event(
            cx,
            window,
            HostEvent::Source {
                session,
                update: SourceEvent::Draft(DraftStatus::Opened),
            },
        );
        remote(cx, window, HostKey::Activate);
        window
            .update(cx, |view, _, _| assert!(view.setup_settling()))
            .unwrap();
        host_event(cx, window, HostEvent::Back);
        assert_eq!(step(cx), Some(SetupStep::Channels));
        assert_eq!(host.finishes(), 0, "Back while settling is ignored");
    }
}
