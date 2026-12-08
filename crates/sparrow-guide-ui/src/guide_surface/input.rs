//! Who takes input on the Guide surface.
//!
//! The layers' modal precedence is decided here once. Keys, Back and media
//! keys go to the topmost open layer ([`GuideSurface::top_layer`]) and
//! pointer presses to the topmost drawn one ([`GuideSurface::pointer_layer`]).
//! Inside that layer the keyboard focus and the pointer's target are resolved
//! separately: while the shown screen owns the layer the dock can hold the
//! keyboard focus, and a press on a visible card takes it back.
//!
//! An open text editor takes keys before any layer: `key` hands them to the
//! host's editor first, and `press` ignores navigation while an editor is
//! open.
//!
//! The player's own controls, the fullscreen band and the Pocket player
//! chrome, take presses on their elements and stop propagation, so the root
//! listener resolves only the presses that land outside them. While a sheet
//! is the pointer's layer and drawn in the frame they take none: a press on
//! them is outside the sheet, so the root listener takes it as the sheet's
//! scrim.

use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ToolbarFocus},
    home::HomeFocus,
    search::SearchView,
};

use super::{GuideSurface, Shown};
use crate::guide_view::PocketMode;

/// A layer of the Guide surface that takes input, topmost first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Layer {
    /// First-launch Setup owns every key, Back and the remote's media keys.
    Setup,
    /// The list of Follows, opened over the Sources sheet it returns to.
    Follows,
    /// The Sources sheet.
    Sources,
    Search,
    /// Home's Carrier sheet.
    Carriers,
    /// The Choose groups sheet.
    Groups,
    /// The fullscreen picture with its band and menus.
    Fullscreen,
    /// A portrait phone's Watch screen, drawn in place of the Guide. It has
    /// no keyboard focus, so it takes keys without acting on them.
    Watch,
    /// The shown screen with its toolbar, the time chip's row of hours and
    /// the docked picture.
    Screen,
}

impl Layer {
    /// Follows, Sources, Search, the Carrier sheet or Choose groups.
    pub(super) fn is_sheet(self) -> bool {
        matches!(
            self,
            Self::Follows | Self::Sources | Self::Search | Self::Carriers | Self::Groups
        )
    }
}

impl GuideSurface {
    /// Setup or an open sheet. Fullscreen does not close a sheet, so for
    /// keys a sheet stays above a fullscreen picture that hides it.
    pub(super) fn modal_layer(&self) -> Option<Layer> {
        if self.setup.is_some() {
            Some(Layer::Setup)
        } else if self.follows_list().is_some() {
            Some(Layer::Follows)
        } else if self.source.is_some() {
            Some(Layer::Sources)
        } else if self.search.state().view() != SearchView::Closed {
            Some(Layer::Search)
        } else if self.carrier_sheet_open() {
            Some(Layer::Carriers)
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

    /// The topmost drawn layer. It takes pointer presses. It differs from
    /// [`Self::top_layer`] only when fullscreen arrives over an open sheet:
    /// the picture hides the sheet and takes presses while the sheet keeps
    /// the keys. That case is a known defect; when fullscreen closes or
    /// takes the sheet's keys, this goes away.
    pub(super) fn pointer_layer(&self) -> Layer {
        match self.top_layer() {
            layer if layer.is_sheet() && self.playback.fullscreen() => Layer::Fullscreen,
            layer => layer,
        }
    }

    /// The shown screen's focused toolbar control.
    pub(super) fn toolbar_focus(&self) -> Option<ToolbarFocus> {
        match self.shown {
            Shown::Home => self.home.toolbar_focus(),
            Shown::Guide => match self.screen.focus() {
                ScreenFocus::Toolbar(control) => Some(control),
                _ => None,
            },
        }
    }

    /// Focuses a control on the shown screen's toolbar. Returns false when
    /// that control is not on screen.
    pub(super) fn set_toolbar_focus(&mut self, control: ToolbarFocus) -> bool {
        match self.shown {
            Shown::Home => self.home.set_focus(HomeFocus::Toolbar(control)),
            Shown::Guide => self.screen.set_focus(ScreenFocus::Toolbar(control)),
        }
    }

    /// The toolbar control Left leaves for the dock: the shown screen's
    /// leftmost.
    pub(super) fn leftmost_toolbar(&self) -> ToolbarFocus {
        match self.shown {
            Shown::Home => self.home.toolbar().first(),
            Shown::Guide => self.screen.toolbar().first(),
        }
    }

    /// The shown screen's keyboard focus, or none while the dock holds it.
    /// Home reports only its toolbar's.
    pub(super) fn screen_key_focus(&self) -> ScreenFocus {
        if self.playback.dock_focused() {
            return ScreenFocus::None;
        }
        match self.shown {
            Shown::Home => self
                .home
                .toolbar_focus()
                .map_or(ScreenFocus::None, ScreenFocus::Toolbar),
            Shown::Guide => self.screen.focus(),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{rc::Rc, sync::Arc};

    use gpui::{
        AppContext, Bounds, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
        MouseUpEvent, Pixels, PlatformInput, Point, TestAppContext, VisualTestContext,
        WindowHandle, point, px, size,
    };
    use sparrow_core::ChannelDirection;
    use sparrow_installed_catalog::{InstalledCatalog, SourceConfigurationUpdate};
    use sparrow_installed_playback::tv::{TvPlaybackCommand as Command, TvPlaybackPhase};
    use sparrow_tv_guide::{
        group_chooser::GroupChooserFocus,
        guide_screen::{GuideRead, GuideScreen, LaneFocus, ScreenFocus, ToolbarFocus},
        home::HomeRead,
        now_focus::NowFocus,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::{Layer, Shown};
    use crate::{
        Catalog, FormFactor, GuideHost, GuideSurface, HostEvent, HostKey,
        guide_surface::{
            home_ui,
            playback_ui::tests::{RecordingHost, playing_snapshot},
            pointer_ui::HitTarget,
        },
        guide_view::{
            PocketTool, SourceFocus,
            playback::{PlaybackControl, PlayerClick},
        },
        search_flow::SearchFocus,
    };

    /// Waits, without polling, until a notification of the surface in
    /// `window` finds `done` true. It sets no deadline of its own: what it
    /// waits for may be a real loopback request, a catalog write or a feed
    /// on a loaded machine. A hang ends in the test scheduler's panic once
    /// it has parked 15 seconds with nothing to wake it, a panic that names
    /// no test, so the wait names `what` it waited for as that panic
    /// unwinds through it. (GPUI's `condition` gives up after three seconds
    /// of real time once parking is allowed.) While it waits, the test
    /// scheduler moves its clock by the real time that passes.
    pub(in crate::guide_surface) fn wait_until(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        what: &str,
        done: impl Fn(&GuideSurface) -> bool,
    ) {
        /// Names the wait a panic unwinds through.
        struct Waiting<'a>(&'a str);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    eprintln!("while waiting until {}", self.0);
                }
            }
        }
        let _waiting = Waiting(what);
        let view = window.root(cx).unwrap();
        let (notify, mut notified) = tokio::sync::mpsc::unbounded_channel();
        let _observing = cx.update(|cx| {
            cx.observe(&view, move |_, _| {
                let _ = notify.send(());
            })
        });
        let executor = cx.foreground_executor().clone();
        executor.block_test(async {
            while !view.read_with(cx, |view, _| done(view)) {
                notified
                    .recv()
                    .await
                    .expect("the surface is not dropped while a test waits on it");
            }
        });
        cx.run_until_parked();
    }

    /// A Guide with an activated catalog and nothing loaded.
    pub(in crate::guide_surface) fn surface(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
        size: (f32, f32),
    ) -> WindowHandle<GuideSurface> {
        surface_on(cx, RecordingHost::new(form_factor), size)
    }

    fn surface_on(
        cx: &mut TestAppContext,
        host: Rc<RecordingHost>,
        size: (f32, f32),
    ) -> WindowHandle<GuideSurface> {
        let window = launch(cx, host, size);
        show_guide(cx, window);
        window
    }

    /// The surface as it opens, on Home, with an activated catalog and
    /// nothing loaded.
    pub(in crate::guide_surface) fn launch(
        cx: &mut TestAppContext,
        host: Rc<RecordingHost>,
        size: (f32, f32),
    ) -> WindowHandle<GuideSurface> {
        launch_on(cx, host, size, Arc::new(Catalog::new(None)))
    }

    /// [`launch`] on `catalog`.
    pub(in crate::guide_surface) fn launch_on(
        cx: &mut TestAppContext,
        host: Rc<RecordingHost>,
        (width, height): (f32, f32),
        catalog: Arc<Catalog>,
    ) -> WindowHandle<GuideSurface> {
        cx.update(|cx| cx.set_reduce_motion(true));
        let host: Rc<dyn GuideHost> = host;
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

    /// Shows the Guide over Home, the screen the surface opens on, for the
    /// tests of the Guide itself.
    pub(in crate::guide_surface) fn show_guide(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) {
        window
            .update(cx, |view, _, cx| view.show(Shown::Guide, cx))
            .unwrap();
        cx.run_until_parked();
    }

    /// A Guide with a Channel playing in the dock and focus on Search.
    pub(in crate::guide_surface) fn docked(
        cx: &mut TestAppContext,
        form_factor: FormFactor,
    ) -> WindowHandle<GuideSurface> {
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

    pub(in crate::guide_surface) fn host_event(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        event: HostEvent,
    ) {
        window
            .update(cx, |view, window, cx| view.host_event(event, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    /// A remote key pressed and released, as the Shield sends it.
    pub(in crate::guide_surface) fn remote(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        key: HostKey,
    ) {
        host_event(cx, window, HostEvent::Key { key, held: false });
        host_event(
            cx,
            window,
            HostEvent::KeyUp {
                key,
                canceled: false,
            },
        );
    }

    pub(in crate::guide_surface) fn layer(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
    ) -> Layer {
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

    /// A window position whose hit `wanted` accepts, found on a grid.
    pub(in crate::guide_surface) fn find(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        wanted: impl Fn(Option<HitTarget>) -> bool,
    ) -> Point<Pixels> {
        window
            .update(cx, |view, window, _| {
                let viewport = window.viewport_size();
                let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
                (0..(height / 6.) as usize)
                    .flat_map(|row| {
                        (0..(width / 6.) as usize)
                            .map(move |column| point(px(column as f32 * 6.), px(row as f32 * 6.)))
                    })
                    .find(|&at| wanted(view.hit_test(window, at)))
                    .expect("a position with the wanted hit")
            })
            .unwrap()
    }

    pub(in crate::guide_surface) fn click(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        position: Point<Pixels>,
    ) {
        for event in [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
            }),
        ] {
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
    }

    /// Loads `channels` invented Channels, spread over `groups` Channel
    /// Groups, into the Guide from a loopback M3U. The surface's own catalog
    /// stays empty, so a tune reports that playback is unavailable.
    pub(in crate::guide_surface) fn load_channels(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        channels: usize,
        groups: usize,
    ) -> tempfile::TempDir {
        let channels: Vec<_> = (0..channels)
            .map(|index| {
                (
                    format!("Group {:02}", index % groups),
                    format!("Fjord {index}"),
                )
            })
            .collect();
        let directory = load_m3u(cx, window, &channels, true);
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.screen.groups().len(), groups)
            })
            .unwrap();
        directory
    }

    /// Loads invented Channels, as Channel Group and name pairs, into the
    /// Guide from a loopback M3U, and into Home too when `home` is set.
    pub(in crate::guide_surface) fn load_m3u(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        channels: &[(String, String)],
        home: bool,
    ) -> tempfile::TempDir {
        let (directory, catalog) = fixture_catalog(channels);
        show_catalog(cx, window, &catalog, home);
        directory
    }

    /// An installed catalog of invented Channels, as Channel Group and name
    /// pairs, loaded from a loopback M3U.
    pub(in crate::guide_surface) fn fixture_catalog(
        channels: &[(String, String)],
    ) -> (tempfile::TempDir, Arc<InstalledCatalog>) {
        fixture_catalog_with_guide(channels, None)
    }

    /// [`fixture_catalog`] with an XMLTV `guide`, whose Channels match by
    /// display name.
    pub(in crate::guide_surface) fn fixture_catalog_with_guide(
        channels: &[(String, String)],
        guide: Option<&str>,
    ) -> (tempfile::TempDir, Arc<InstalledCatalog>) {
        let mut m3u = String::from("#EXTM3U\n");
        for (index, (group, name)) in channels.iter().enumerate() {
            m3u.push_str(&format!(
                "#EXTINF:-1 group-title=\"{group}\",{name}\n\
                 https://fixture.invalid/{index}.ts\n"
            ));
        }
        let guide = guide.map(str::to_owned);
        let requests = if guide.is_some() { 2 } else { 1 };
        let directory = tempfile::TempDir::new().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let catalog = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let epg = guide.is_some().then(|| format!("{origin}/guide.xml"));
            let server = tokio::spawn(async move {
                for _ in 0..requests {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = [0; 1024];
                    let read = stream.read(&mut request).await.unwrap();
                    let wants_guide = String::from_utf8_lossy(&request[..read]).contains("guide");
                    let body = match &guide {
                        Some(guide) if wants_guide => guide,
                        _ => &m3u,
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(reply.as_bytes()).await.unwrap();
                }
            });
            let catalog = InstalledCatalog::prepare(directory.path())
                .unwrap()
                .finish_open()
                .await
                .unwrap();
            let change =
                SourceConfigurationUpdate::parse(format!("{origin}/catalog.m3u"), epg).unwrap();
            // The catalog fetches each source the fixture serves, or the
            // wait reports the request that never came.
            let status = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                let status = catalog.replace_configuration(change).await.unwrap();
                server.await.unwrap();
                status
            })
            .await
            .expect("the fixture catalog saves and fetches every source");
            assert!(status.generation().is_some());
            catalog
        });
        (directory, catalog)
    }

    /// Reads `catalog` into the Guide, and into Home too when `home` is set.
    pub(in crate::guide_surface) fn show_catalog(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        catalog: &InstalledCatalog,
        home: bool,
    ) {
        let core = catalog.core();
        window
            .update(cx, |view, _, cx| {
                let now = view.now;
                let mut screen = GuideScreen::new(now.to_utc(), *now.offset(), Default::default());
                screen.set_board_metrics(view.screen.board_metrics());
                screen.catalog_status(&core.status());
                loop {
                    let reads = screen.take_reads();
                    if reads.is_empty() {
                        break;
                    }
                    for read in reads {
                        match read {
                            GuideRead::Status => screen.catalog_status(&core.status()),
                            GuideRead::Groups(request) => {
                                let result = core.list_groups(request.query().clone());
                                screen.groups_completed(request, result);
                            }
                            GuideRead::Guide(request) => {
                                let result = core.guide_window(request.query().clone());
                                screen.guide_completed(request, result);
                            }
                        }
                    }
                }
                view.screen = screen;
                if home {
                    view.home.catalog_status(&core.status());
                    loop {
                        let reads = view.home.take_reads();
                        if reads.is_empty() {
                            break;
                        }
                        for read in reads {
                            match read {
                                HomeRead::Status => view.home.catalog_status(&core.status()),
                                HomeRead::Events(read) => {
                                    view.home.events_completed(read.run(core));
                                }
                                HomeRead::Watched(read) => {
                                    view.home.watched_completed(read.run(core));
                                }
                                HomeRead::Sports(_) => unreachable!("only the Sports timer asks"),
                            }
                        }
                    }
                }
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn each_sheet_takes_keys_back_and_channel_keys_but_not_stop_or_pause(cx: &mut TestAppContext) {
        for sheet in [
            Layer::Sources,
            Layer::Search,
            Layer::Groups,
            Layer::Carriers,
        ] {
            let window = docked(cx, FormFactor::Television);
            let _catalog = (sheet == Layer::Carriers).then(|| {
                let catalog = home_ui::tests::load_events(cx, window);
                window
                    .update(cx, |view, _, cx| view.show(Shown::Home, cx))
                    .unwrap();
                home_ui::tests::open_carriers(cx, window, 0);
                catalog
            });
            if sheet != Layer::Carriers {
                open_sheet(cx, window, sheet);
            }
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
                        Layer::Carriers => {
                            let (chooser, card) = view.home.chooser().unwrap();
                            assert_eq!(chooser.position(card), Some((1, 0)), "Down moves along");
                        }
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

    /// A sheet takes every press outside it as its scrim, the player's
    /// controls beside it included. On each phone layout where the player
    /// takes presses on its own elements, a tap on the control drawn beside
    /// each sheet closes that sheet, one level, and leaves playback as it
    /// was.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "finds the player's controls by debug selector, which GPUI records only with debug assertions"
    )]
    fn a_tap_on_the_player_beside_each_sheet_closes_it_and_leaves_playback(
        cx: &mut TestAppContext,
    ) {
        use sparrow_core::Follows;
        use sparrow_installed_catalog::FollowsState;
        use sparrow_tv_guide::{
            home::{HomeFocus, HomeRow},
            search::SearchView,
        };

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum Sheet {
            Follows,
            Sources,
            Event,
            Groups,
            Search,
            Desk,
        }
        let layouts = [
            ((915., 412.), PlayerClick::Control(PlaybackControl::Pause)),
            ((412., 915.), PlayerClick::Watch),
        ];
        let sheets = [
            Sheet::Follows,
            Sheet::Sources,
            Sheet::Event,
            Sheet::Groups,
            Sheet::Search,
            Sheet::Desk,
        ];
        for (size, control) in layouts {
            for sheet in sheets {
                let (catalog, edits) = Catalog::answering_follows();
                edits.publish(FollowsState::Ready(Arc::new(Follows::default())));
                let host = RecordingHost::new(FormFactor::Handheld);
                let window = launch_on(cx, host, size, Arc::new(catalog));
                let _directory = home_ui::tests::load_events(cx, window);
                window
                    .update(cx, |view, _, cx| {
                        view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                        let shown = match sheet {
                            Sheet::Event => Shown::Home,
                            _ => Shown::Guide,
                        };
                        view.show(shown, cx);
                    })
                    .unwrap();
                cx.run_until_parked();
                let ground = layer(cx, window);
                let below = match sheet {
                    Sheet::Follows => Layer::Sources,
                    _ => ground,
                };
                window
                    .update(cx, |view, window, cx| match sheet {
                        Sheet::Follows | Sheet::Sources => {
                            view.open_sources(cx);
                            if sheet == Sheet::Follows {
                                view.focus_source(SourceFocus::SeeFollows);
                                view.open_follows(cx);
                            }
                        }
                        Sheet::Event => {
                            assert!(view.home.set_focus(HomeFocus::Card {
                                row: HomeRow::NextUp,
                                index: 0,
                            }));
                        }
                        Sheet::Groups => {
                            assert!(
                                view.screen
                                    .set_focus(ScreenFocus::GroupLane(LaneFocus::ChooseGroups))
                            );
                        }
                        Sheet::Search | Sheet::Desk => {
                            view.open_inline_search(false, window, cx);
                            if sheet == Sheet::Desk {
                                // A term the catalog is asked for offers the desk.
                                let timer = view.search.set_generation(view.screen.generation());
                                view.schedule_search(timer, cx);
                                let timer = view.search.edit("Alpha".into());
                                view.schedule_search(timer, cx);
                                let effect = view.search.activate(SearchFocus::Desk);
                                view.search_effect(effect, Some((window, false)), cx);
                            }
                        }
                    })
                    .unwrap();
                match sheet {
                    Sheet::Event => remote(cx, window, HostKey::Menu),
                    Sheet::Groups => remote(cx, window, HostKey::Activate),
                    _ => cx.run_until_parked(),
                }
                let open = match sheet {
                    Sheet::Follows => Layer::Follows,
                    Sheet::Sources => Layer::Sources,
                    Sheet::Event => Layer::Carriers,
                    Sheet::Groups => Layer::Groups,
                    Sheet::Search | Sheet::Desk => Layer::Search,
                };
                assert_eq!(layer(cx, window), open, "{size:?}: {sheet:?} is open");
                if sheet == Sheet::Desk {
                    let desk = window
                        .update(cx, |view, _, _| view.search.state().view())
                        .unwrap();
                    assert_eq!(desk, SearchView::Desk, "{size:?}");
                }
                let still = |cx: &mut TestAppContext| {
                    window
                        .update(cx, |view, _, _| {
                            let attempted = [Command::Pause, Command::Fullscreen]
                                .map(|command| view.playback.attempted(&command));
                            (attempted, view.pocket_mode(), view.playback.fullscreen())
                        })
                        .unwrap()
                };
                let before = still(cx);
                cx.refresh().unwrap();
                cx.run_until_parked();
                let selector: &'static str = format!("{control:?}").leak();
                let at = VisualTestContext::from_window(window.into(), cx)
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{size:?}: {selector} is drawn beside {sheet:?}"));
                click(cx, window, at.center());
                assert_eq!(
                    layer(cx, window),
                    below,
                    "{size:?}: the tap closes {sheet:?}"
                );
                assert_eq!(
                    still(cx),
                    before,
                    "{size:?}: playback as it was under {sheet:?}"
                );
                if sheet == Sheet::Follows {
                    // Sources masks the Watch choice; closing it too shows
                    // that the tap armed none.
                    host_event(cx, window, HostEvent::Back);
                    assert_eq!(layer(cx, window), ground, "{size:?}: Watch was not armed");
                    assert_eq!(still(cx), before, "{size:?}: playback as it was");
                }
            }
        }
    }

    /// The player's controls give way to a sheet only in a frame that draws
    /// it. The first frame of leaving fullscreen draws the player alone, so
    /// a tap on Pause there pauses and the sheet under it stays open; once
    /// the screen is drawn again, the same tap is the sheet's scrim.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "finds the player's controls by debug selector, which GPUI records only with debug assertions"
    )]
    fn the_player_gives_way_only_to_a_sheet_drawn_beside_it(cx: &mut TestAppContext) {
        let pause: &'static str =
            format!("{:?}", PlayerClick::Control(PlaybackControl::Pause)).leak();
        for sheet in [Layer::Search, Layer::Sources] {
            let window = surface(cx, FormFactor::Handheld, (915., 412.));
            let _directory = home_ui::tests::load_events(cx, window);
            window
                .update(cx, |view, window, cx| {
                    view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                    view.show(Shown::Guide, cx);
                    match sheet {
                        Layer::Search => view.open_inline_search(false, window, cx),
                        _ => view.open_sources(cx),
                    }
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(layer(cx, window), sheet);
            window
                .update(cx, |view, _, cx| {
                    view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx);
                    view.reveal_player_controls(cx);
                })
                .unwrap();
            cx.run_until_parked();
            cx.refresh().unwrap();
            cx.run_until_parked();
            let pauses = |cx: &mut TestAppContext| {
                window
                    .update(cx, |view, _, _| view.playback.attempts(&Command::Pause))
                    .unwrap()
            };

            // The exit's first frame, drawn as the update ends: the picture
            // and its band still cover the screen.
            window
                .update(cx, |view, _, cx| {
                    view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                })
                .unwrap();
            let before = pauses(cx);
            let at = VisualTestContext::from_window(window.into(), cx)
                .debug_bounds(pause)
                .unwrap_or_else(|| panic!("{sheet:?}: Pause is drawn as the exit begins"));
            click(cx, window, at.center());
            assert_eq!(pauses(cx), before + 1, "{sheet:?}: the drawn player paused");
            assert_eq!(layer(cx, window), sheet, "{sheet:?} stays open under it");

            // The exit done, the sheet is drawn beside the player.
            cx.refresh().unwrap();
            cx.run_until_parked();
            let still = |cx: &mut TestAppContext| {
                window
                    .update(cx, |view, _, _| {
                        (
                            view.playback.attempts(&Command::Pause),
                            view.pocket_mode(),
                            view.playback.fullscreen(),
                        )
                    })
                    .unwrap()
            };
            let before = still(cx);
            let at = VisualTestContext::from_window(window.into(), cx)
                .debug_bounds(pause)
                .unwrap_or_else(|| panic!("{sheet:?}: Pause is drawn beside it"));
            click(cx, window, at.center());
            assert_eq!(layer(cx, window), Layer::Screen, "the tap closes {sheet:?}");
            assert_eq!(still(cx), before, "{sheet:?}: playback as it was");
        }
    }

    /// On the desktop Ctrl+Up and Ctrl+Down are the Channel keys, and
    /// every sheet swallows them by the remote's rule: they change channel
    /// only with no sheet open.
    #[gpui::test]
    fn each_sheet_swallows_the_keyboards_channel_keys(cx: &mut TestAppContext) {
        let window = docked(cx, FormFactor::Desktop);
        cx.simulate_keystrokes(window.into(), "ctrl-down");
        window
            .update(cx, |view, _, _| {
                assert!(view.playback.zapped(), "no sheet: it zaps")
            })
            .unwrap();
        for sheet in [
            Layer::Sources,
            Layer::Search,
            Layer::Groups,
            Layer::Carriers,
        ] {
            let window = docked(cx, FormFactor::Desktop);
            let _catalog = (sheet == Layer::Carriers).then(|| {
                let catalog = home_ui::tests::load_events(cx, window);
                window
                    .update(cx, |view, _, cx| view.show(Shown::Home, cx))
                    .unwrap();
                home_ui::tests::open_carriers(cx, window, 0);
                catalog
            });
            if sheet != Layer::Carriers {
                open_sheet(cx, window, sheet);
            }
            for keys in ["ctrl-down", "ctrl-up"] {
                cx.simulate_keystrokes(window.into(), keys);
                window
                    .update(cx, |view, _, _| {
                        assert!(!view.playback.zapped(), "{sheet:?} swallows {keys}");
                        assert_eq!(view.top_layer(), sheet, "{sheet:?} stays open");
                    })
                    .unwrap();
            }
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

        // A press lands on the picture that is drawn.
        let picture = find(cx, window, |hit| hit == Some(HitTarget::Picture));
        click(cx, window, picture);
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.pointer_layer(), Layer::Fullscreen);
                assert!(view.playback.controls_visible(), "the press shows the band");
                assert_eq!(view.top_layer(), Layer::Sources);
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
                view.begin_source_draft(Presentation::Setup, cx);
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

    #[gpui::test]
    fn the_dock_takes_keys_from_the_toolbar_and_a_card_click_takes_them_back(
        cx: &mut TestAppContext,
    ) {
        let window = docked(cx, FormFactor::Desktop);
        let _catalog = load_channels(cx, window, 6, 1);
        window
            .update(cx, |view, _, _| {
                assert!(view.set_toolbar_focus(ToolbarFocus::Search))
            })
            .unwrap();
        let focused = |cx: &mut TestAppContext| {
            window
                .update(cx, |view, _, _| {
                    (view.playback.dock_focused(), view.screen.focus())
                })
                .unwrap()
        };
        let search = ScreenFocus::Toolbar(ToolbarFocus::Search);
        let switch = ScreenFocus::Toolbar(ToolbarFocus::Switch);

        // Left from the toolbar's leftmost control, the Switch, enters the
        // dock.
        cx.simulate_keystrokes(window.into(), "right");
        assert_eq!(
            focused(cx),
            (false, ScreenFocus::Toolbar(ToolbarFocus::Sources))
        );
        cx.simulate_keystrokes(window.into(), "left");
        assert_eq!(focused(cx), (false, search));
        cx.simulate_keystrokes(window.into(), "left");
        assert_eq!(focused(cx), (false, switch));
        cx.simulate_keystrokes(window.into(), "left");
        assert_eq!(focused(cx), (true, switch));

        // With the dock focused an arrow belongs to the player: it leaves
        // the dock without moving the Guide.
        cx.simulate_keystrokes(window.into(), "down");
        assert_eq!(focused(cx), (false, switch));
        cx.simulate_keystrokes(window.into(), "left enter");
        window
            .update(cx, |view, _, _| {
                assert!(view.playback.attempted(&Command::Fullscreen));
                assert!(view.feedback.is_none());
            })
            .unwrap();

        // A click on a visible card takes focus from the dock and tunes it.
        cx.simulate_keystrokes(window.into(), "left");
        assert_eq!(focused(cx), (true, switch));
        let card = ScreenFocus::Board(NowFocus::Channel(1));
        let at = find(cx, window, |hit| hit == Some(HitTarget::Screen(card)));
        click(cx, window, at);
        assert_eq!(focused(cx), (false, card));
        window
            .update(cx, |view, _, _| {
                assert_eq!(
                    view.feedback.as_ref().map(|said| said.words()),
                    Some("Playback is unavailable.")
                );
            })
            .unwrap();
    }

    /// The fullscreen band's controls take presses on their own elements and
    /// stop them before the root listener, which takes the presses between.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "finds the controls by debug selector, which GPUI records only with debug assertions"
    )]
    fn a_press_on_a_player_control_stays_with_the_player(cx: &mut TestAppContext) {
        use crate::guide_view::playback::VOLUME_STEP;

        // A control's selector is its click's debug form.
        let pause = "Control(Pause)";
        assert_eq!(
            format!("{:?}", PlayerClick::Control(PlaybackControl::Pause)),
            pause
        );
        // Each press on a fresh band: the target, whether the root sees it,
        // and the command the player sends.
        type Gap = fn(Bounds<Pixels>) -> Point<Pixels>;
        let presses: [(&'static str, Gap, bool, Command); 3] = [
            (pause, |pause| pause.center(), false, Command::Pause),
            (
                VOLUME_STEP,
                |step| step.center(),
                false,
                Command::SetVolume(0.),
            ),
            (
                pause,
                |pause| point(pause.right() + px(2.), pause.center().y),
                true,
                Command::Pause,
            ),
        ];
        for (selector, at, root_sees, command) in presses {
            let window = surface(cx, FormFactor::Desktop, (1280., 720.));
            window
                .update(cx, |view, _, cx| {
                    view.playback_update(playing_snapshot(true, TvPlaybackPhase::Playing), cx);
                    view.reveal_player_controls(cx);
                })
                .unwrap();
            cx.run_until_parked();
            let bounds = VisualTestContext::from_window(window.into(), cx)
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is drawn"));
            let at = at(bounds);
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: at,
                        modifiers: Default::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
            })
            .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |view, window, _| {
                    assert_eq!(
                        view.hit_test(window, at),
                        Some(HitTarget::Band),
                        "{selector}"
                    );
                    assert_eq!(
                        view.pointer.last_press.is_some(),
                        root_sees,
                        "{selector}: the root sees the press"
                    );
                    assert_eq!(
                        view.playback.attempted(&command),
                        !root_sees,
                        "{selector}: the player acts"
                    );
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn compact_pocket_tools_open_their_layer_and_clear_dock_focus(cx: &mut TestAppContext) {
        for (tool, opens) in [
            (PocketTool::Search, Layer::Search),
            (PocketTool::Groups, Layer::Groups),
            (PocketTool::Sources, Layer::Sources),
            (PocketTool::Appearance, Layer::Sources),
        ] {
            let window = surface(cx, FormFactor::Handheld, (412., 915.));
            window
                .update(cx, |view, _, cx| {
                    view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                    assert!(view.set_toolbar_focus(ToolbarFocus::Search));
                })
                .unwrap();
            remote(
                cx,
                window,
                HostKey::Arrow(sparrow_tv_guide::now_focus::Direction::Left),
            );
            window
                .update(cx, |view, _, _| assert!(view.playback.dock_focused()))
                .unwrap();

            let at = find(cx, window, |hit| hit == Some(HitTarget::Tool(tool)));
            click(cx, window, at);
            window
                .update(cx, |view, _, _| {
                    assert_eq!(view.top_layer(), opens, "{tool:?}");
                    assert!(!view.playback.dock_focused(), "{tool:?}");
                    if tool == PocketTool::Appearance {
                        assert_eq!(view.source_focus(), Some(SourceFocus::Backdrop));
                    }
                })
                .unwrap();
        }
    }

    /// A portrait phone playing the first of six Channels, with the Guide
    /// on screen.
    fn portrait_phone(cx: &mut TestAppContext) -> (WindowHandle<GuideSurface>, tempfile::TempDir) {
        let window = surface(cx, FormFactor::Handheld, (412., 915.));
        let directory = load_channels(cx, window, 6, 1);
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(layer(cx, window), Layer::Screen);
        (window, directory)
    }

    /// Whether a key reaching the window goes on past the Guide.
    fn key_propagates(
        cx: &mut TestAppContext,
        window: WindowHandle<GuideSurface>,
        key: &str,
        shift: bool,
    ) -> bool {
        let result = cx
            .update_window(window.into(), |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: Keystroke {
                            key: key.into(),
                            key_char: None,
                            modifiers: Modifiers {
                                shift,
                                ..Default::default()
                            },
                        },
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                )
            })
            .unwrap();
        cx.run_until_parked();
        result.propagate
    }

    /// A portrait phone's Watch screen is drawn in place of the Guide. Keys
    /// from an attached keyboard or remote must not move the Guide under it.
    #[gpui::test]
    fn keys_on_the_watch_screen_leave_the_guide_under_it_alone(cx: &mut TestAppContext) {
        let (window, _directory) = portrait_phone(cx);
        let card = ScreenFocus::Board(NowFocus::Channel(2));
        window
            .update(cx, |view, _, _| {
                assert!(view.screen.set_focus(card));
                view.pocket.show_watch();
                assert_eq!(view.top_layer(), Layer::Watch);
            })
            .unwrap();
        let focus =
            |cx: &mut TestAppContext| window.update(cx, |view, _, _| view.screen.focus()).unwrap();

        // Watch takes the Guide's Desktop shortcuts, so they reach neither
        // the Guide nor the host.
        for (key, shift) in [
            ("tab", false),
            ("tab", true),
            ("home", false),
            ("end", false),
            ("pageup", false),
            ("pagedown", false),
        ] {
            assert!(!key_propagates(cx, window, key, shift), "{key}");
            assert_eq!(focus(cx), card, "{key}");
        }
        cx.simulate_keystrokes(window.into(), "right down left enter");
        remote(
            cx,
            window,
            HostKey::Arrow(sparrow_tv_guide::now_focus::Direction::Left),
        );
        remote(cx, window, HostKey::Activate);
        window
            .update(cx, |view, _, _| {
                assert_eq!(view.top_layer(), Layer::Watch);
                assert_eq!(view.screen.focus(), card);
                assert!(!view.playback.dock_focused());
                assert!(!view.playback.attempted(&Command::Fullscreen));
            })
            .unwrap();

        // Search still opens over Watch, and Back returns to it.
        cx.simulate_keystrokes(window.into(), "/");
        assert_eq!(layer(cx, window), Layer::Search);
        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Watch);
        // Back from Watch shows the Guide.
        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Screen);
    }

    /// The dock can hold the keys on the Guide. A tap that opens Watch
    /// leaves them with nobody, so the Guide that returns does not hand
    /// Enter to the player.
    #[gpui::test]
    fn opening_watch_from_a_focused_dock_lets_go_of_the_keys(cx: &mut TestAppContext) {
        let (window, _directory) = portrait_phone(cx);
        window
            .update(cx, |view, _, _| {
                assert!(view.set_toolbar_focus(ToolbarFocus::Search))
            })
            .unwrap();
        remote(
            cx,
            window,
            HostKey::Arrow(sparrow_tv_guide::now_focus::Direction::Left),
        );
        window
            .update(cx, |view, _, _| assert!(view.playback.dock_focused()))
            .unwrap();

        let dock = find(cx, window, |hit| hit == Some(HitTarget::Dock));
        click(cx, window, dock);
        assert_eq!(layer(cx, window), Layer::Watch);
        window
            .update(cx, |view, _, _| assert!(!view.playback.dock_focused()))
            .unwrap();

        cx.simulate_keystrokes(window.into(), "/");
        assert_eq!(layer(cx, window), Layer::Search);
        host_event(cx, window, HostEvent::Back);
        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Screen);
        remote(cx, window, HostKey::Activate);
        window
            .update(cx, |view, _, _| {
                assert!(!view.playback.attempted(&Command::Fullscreen));
            })
            .unwrap();
    }

    /// On Desktop the docked picture's caption sends the player's Watch
    /// control, but no Watch screen opens, so a dock that held the keys
    /// keeps them.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "finds the caption by debug selector, which GPUI records only with debug assertions"
    )]
    fn a_click_on_the_desktop_dock_caption_leaves_the_dock_its_keys(cx: &mut TestAppContext) {
        let window = surface(cx, FormFactor::Desktop, (520., 850.));
        let _directory = load_channels(cx, window, 6, 1);
        window
            .update(cx, |view, _, cx| {
                view.playback_update(playing_snapshot(false, TvPlaybackPhase::Playing), cx);
                assert!(view.set_toolbar_focus(ToolbarFocus::Search));
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "left");
        window
            .update(cx, |view, _, _| assert!(view.playback.dock_focused()))
            .unwrap();

        let caption = VisualTestContext::from_window(window.into(), cx)
            .debug_bounds("Watch")
            .expect("the dock's caption is drawn");
        click(cx, window, caption.center());
        assert_eq!(layer(cx, window), Layer::Screen);
        cx.simulate_keystrokes(window.into(), "enter");
        window
            .update(cx, |view, _, _| {
                assert!(view.playback.attempted(&Command::Fullscreen));
            })
            .unwrap();
    }

    /// Turning a phone upright can bring Watch back without a tap. The dock
    /// lets go of the keys then too.
    #[gpui::test]
    fn turning_a_phone_upright_into_watch_lets_go_of_the_dock(cx: &mut TestAppContext) {
        use sparrow_installed_playback::tv::TvPauseCause;

        let window = surface(cx, FormFactor::Handheld, (412., 915.));
        let _directory = load_channels(cx, window, 6, 1);
        window
            .update(cx, |view, _, cx| {
                let paused = TvPlaybackPhase::Paused(TvPauseCause::User);
                view.playback_update(playing_snapshot(false, paused), cx);
                view.pocket.show_watch();
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(layer(cx, window), Layer::Watch);

        // Paused, so turning sideways shows the Guide, not fullscreen.
        cx.simulate_window_resize(window.into(), size(px(915.), px(412.)));
        cx.run_until_parked();
        assert_eq!(layer(cx, window), Layer::Screen);
        window
            .update(cx, |view, _, _| {
                assert!(view.set_toolbar_focus(ToolbarFocus::Search))
            })
            .unwrap();
        remote(
            cx,
            window,
            HostKey::Arrow(sparrow_tv_guide::now_focus::Direction::Left),
        );
        window
            .update(cx, |view, _, _| assert!(view.playback.dock_focused()))
            .unwrap();

        cx.simulate_window_resize(window.into(), size(px(412.), px(915.)));
        cx.run_until_parked();
        assert_eq!(layer(cx, window), Layer::Watch);
        window
            .update(cx, |view, _, _| assert!(!view.playback.dock_focused()))
            .unwrap();
        host_event(cx, window, HostEvent::Back);
        assert_eq!(layer(cx, window), Layer::Screen);
        remote(cx, window, HostKey::Activate);
        window
            .update(cx, |view, _, _| {
                assert!(!view.playback.attempted(&Command::Fullscreen));
            })
            .unwrap();
    }
}
