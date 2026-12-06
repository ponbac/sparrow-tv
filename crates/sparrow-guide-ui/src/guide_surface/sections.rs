//! Each section is laid out in Guide coordinates. Its stable origin lets GPUI
//! replay the previous scene while independently painted decorations move.
use super::*;
use gpui::{Entity, StyleRefinement, WeakEntity};
use guide_view::{Layout, SlideFrame, arrival::Wave, home::EventPreview};
use sparrow_tv_guide::home::{HomeCard, HomeFocus};

#[derive(Clone, Copy)]
enum Section {
    Band,
    Lane,
    Board,
    Home,
}

struct SectionView {
    owner: WeakEntity<GuideSurface>,
    section: Section,
}

impl Render for SectionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = self
            .owner
            .update(cx, |owner, cx| {
                let frame = owner
                    .sections
                    .frame
                    .expect("Guide frame set before children render");
                let layout = frame.layout;
                let wave = frame.wave;
                let slide = frame.slide;
                let minute = frame.minute.frame(owner.minute_tick.as_ref());
                let marker = owner
                    .sections
                    .board
                    .key
                    .as_ref()
                    .and_then(|key| key.marker.as_ref());
                let home = frame.shown == Shown::Home;
                let section = match self.section {
                    Section::Band if layout.compact_pocket() => guide_view::pocket_toolbar(
                        layout,
                        guide_view::pocket_tools(home),
                        frame.band_focus,
                        match frame.hover {
                            ScreenFocus::Toolbar(toolbar) => Some(toolbar),
                            _ => None,
                        },
                        minute,
                        frame.inline_search,
                        frame.update_badge,
                        frame.refresh,
                    ),
                    Section::Band => guide_view::band::render(
                        layout,
                        guide_view::GuideBand {
                            minute,
                            preview: owner
                                .sections
                                .band
                                .key
                                .as_ref()
                                .and_then(|key| key.preview.as_ref()),
                            description: owner
                                .sections
                                .band
                                .key
                                .as_ref()
                                .and_then(|key| key.description.as_ref()),
                            docked: frame.docked,
                            inline_search: frame.inline_search,
                            focus: frame.band_focus,
                            hover: match frame.hover {
                                ScreenFocus::Toolbar(toolbar) => Some(toolbar),
                                _ => None,
                            },
                            update_pill: owner
                                .sections
                                .band
                                .key
                                .as_ref()
                                .and_then(|key| key.update_pill.as_deref()),
                            update_badge: frame.update_badge,
                            refresh: frame.refresh,
                            home,
                            event: owner
                                .sections
                                .band
                                .key
                                .as_ref()
                                .and_then(|key| key.event.as_ref()),
                        },
                        &owner.icons,
                        wave,
                    ),
                    Section::Home => guide_view::home::render(
                        layout,
                        guide_view::home::HomeView {
                            home: &owner.home,
                            focus: frame.home_focus,
                            hover: frame.home_hover,
                            marker: owner
                                .sections
                                .home
                                .key
                                .as_ref()
                                .and_then(|key| key.marker.as_ref()),
                            now: minute.now.to_utc(),
                        },
                        &owner.icons,
                    ),
                    Section::Lane => match owner.screen.mode() {
                        GuideMode::Now => {
                            let viewing = owner.screen.viewing_instant();
                            let label = super::pocket_ui::time_chip_label(viewing);
                            let hours = if frame.hours_open {
                                owner.chip_hours()
                            } else {
                                Vec::new()
                            };
                            guide_view::lane::render(
                                layout,
                                &owner.screen,
                                &mut owner.now_lane,
                                window,
                                (slide, wave),
                                frame.lane_hover(),
                                frame.time_chips.then_some(guide_view::lane::TimeChips {
                                    label: &label,
                                    hours: &hours,
                                    open: frame.hours_open,
                                    viewing,
                                }),
                            )
                        }
                        GuideMode::Timeline => guide_view::timeline::rail(
                            layout,
                            &owner.screen,
                            &mut owner.timeline_rail,
                            slide,
                            frame.lane_hover(),
                        ),
                    },
                    Section::Board => match owner.screen.mode() {
                        GuideMode::Now => guide_view::board::render(
                            layout,
                            &owner.screen,
                            minute,
                            &owner.icons,
                            marker,
                            (slide, wave),
                            match frame.hover {
                                ScreenFocus::Board(focus) => Some(focus),
                                _ => None,
                            },
                        ),
                        GuideMode::Timeline => guide_view::timeline::render(
                            layout,
                            &owner.screen,
                            minute,
                            &owner.icons,
                            marker,
                            slide,
                            match frame.hover {
                                ScreenFocus::TimelineBoard(focus) => Some(focus),
                                _ => None,
                            },
                        ),
                    },
                };
                if matches!(self.section, Section::Board) {
                    owner.arm_badge_timer(cx);
                }
                section
            })
            .unwrap();
        div().relative().size_full().child(section)
    }
}

struct Cached<K> {
    name: &'static str,
    view: Entity<SectionView>,
    key: Option<K>,
    revision: usize,
}

impl<K: PartialEq> Cached<K> {
    fn new(section: Section, cx: &mut Context<GuideSurface>) -> Self {
        let owner = cx.weak_entity();
        Self {
            name: match section {
                Section::Band => "band",
                Section::Lane => "lane",
                Section::Board => "board",
                Section::Home => "home",
            },
            view: cx.new(|_| SectionView { owner, section }),
            key: None,
            revision: 0,
        }
    }

    fn element(
        &mut self,
        key: K,
        moving: bool,
        viewport: gpui::Size<gpui::Pixels>,
    ) -> impl IntoElement {
        // A new element id discards the old scene during this very draw.
        // notify() during render would take effect on a later frame.
        if self.key.as_ref() != Some(&key) {
            self.key = Some(key);
            self.revision = self.revision.wrapping_add(1);
        }
        let layer = div().id((self.name, self.revision)).absolute().inset_0();
        if moving {
            layer.child(self.view.clone())
        } else {
            layer.child(
                self.view.clone().cached(
                    StyleRefinement::default()
                        .w(viewport.width)
                        .h(viewport.height),
                ),
            )
        }
    }
}

/// A region's placement, so inset or class changes redraw cached sections.
fn area(layout: Layout) -> [u32; 4] {
    [
        layout.origin[0],
        layout.origin[1],
        layout.width,
        layout.height,
    ]
    .map(f32::to_bits)
}

#[derive(PartialEq)]
struct BandInputs {
    area: [u32; 4],
    toolbar: Option<ToolbarFocus>,
    hover: ScreenFocus,
    docked: bool,
    inline_search: bool,
    translucent: bool,
    preview: Option<guide_view::PreviewSelection>,
    description: Option<SharedString>,
    now: i64,
    icons: u64,
    update_pill: Option<String>,
    update_badge: bool,
    refresh: guide_view::SourcesRefresh,
    shown: Shown,
    event: Option<EventPreview>,
}

#[derive(PartialEq)]
struct HomeInputs {
    area: [u32; 4],
    /// Everything Home draws besides focus, scroll and the clock: its rows,
    /// state and metrics, and whether the toolbar leaves Open the guide
    /// after the rows. See `HomeScreen::revision`.
    revision: u64,
    focus: HomeFocus,
    hover: Option<HomeFocus>,
    /// The rows' vertical offset, then each row's first card, as bits.
    scroll: Vec<u32>,
    marker: Option<guide_view::playing_marker::PlayingMarker>,
    translucent: bool,
    now: i64,
    icons: u64,
}

#[derive(PartialEq)]
struct LaneInputs {
    area: [u32; 4],
    /// Open, the hour shown, and the local clock hour and UTC offset, in
    /// seconds, that set the offered hours.
    chips: Option<(bool, Option<i64>, i64, i32)>,
    mode: GuideMode,
    selected: LaneFocus,
    focus: Option<LaneFocus>,
    hover: Option<LaneFocus>,
    /// Where the Now lane and the Timeline rail are scrolled to.
    scroll: ((usize, f32), f32),
    translucent: bool,
    catalog: u64,
}

#[derive(PartialEq)]
struct BoardInputs {
    area: [u32; 4],
    viewing: Option<i64>,
    marker: Option<guide_view::playing_marker::PlayingMarker>,
    mode: GuideMode,
    focus: ScreenFocus,
    hover: ScreenFocus,
    selected: LaneFocus,
    scroll: f32,
    translucent: bool,
    catalog: u64,
    page: Option<PageStatus>,
    notice: Option<sparrow_tv_guide::guide_screen::ScreenNotice>,
    now: i64,
    axis: i64,
    icons: u64,
}

#[derive(Clone, Copy)]
pub(super) struct GuideFrame {
    pub viewport: gpui::Size<gpui::Pixels>,
    pub layout: Layout,
    pub minute: guide_view::MinuteSample,
    pub wave: Wave,
    pub slide: SlideFrame,
    pub docked: bool,
    pub inline_search: bool,
    pub band_focus: ScreenFocus,
    /// The Guide control under the pointer.
    pub hover: ScreenFocus,
    /// The lane starts with the time chip, and whether its hours are open.
    pub time_chips: bool,
    pub hours_open: bool,
    /// Where the Now lane's pills are scrolled to: the first shown, and how
    /// far it is clipped.
    pub lane_scroll: (usize, f32),
    /// The Timeline rail's rows scrolled past.
    pub rail_scroll: f32,
    pub update_badge: bool,
    pub refresh: guide_view::SourcesRefresh,
    pub shown: Shown,
    /// Home's focus to draw, and the Home control under the pointer.
    pub home_focus: HomeFocus,
    pub home_hover: Option<HomeFocus>,
}

impl GuideFrame {
    fn lane_hover(&self) -> Option<LaneFocus> {
        match self.hover {
            ScreenFocus::GroupLane(lane) => Some(lane),
            _ => None,
        }
    }
}

pub(super) struct Sections {
    band: Cached<BandInputs>,
    lane: Cached<LaneInputs>,
    board: Cached<BoardInputs>,
    home: Cached<HomeInputs>,
    frame: Option<GuideFrame>,
}

impl Sections {
    pub(super) fn new(cx: &mut Context<GuideSurface>) -> Self {
        Self {
            band: Cached::new(Section::Band, cx),
            lane: Cached::new(Section::Lane, cx),
            board: Cached::new(Section::Board, cx),
            home: Cached::new(Section::Home, cx),
            frame: None,
        }
    }
}

impl Sections {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn guide(
        &mut self,
        screen: &GuideScreen,
        home: &HomeScreen,
        preview: Option<&guide_view::PreviewSelection>,
        description: Option<&SharedString>,
        icons: &ChannelIcons,
        marker: Option<guide_view::playing_marker::PlayingMarker>,
        update_pill: Option<String>,
        frame: GuideFrame,
        minute: guide_view::MinuteFrame,
    ) -> Div {
        self.frame = Some(frame);
        let GuideFrame {
            viewport,
            layout,
            wave,
            slide,
            docked,
            inline_search,
            ..
        } = frame;
        let ticking = minute.ticking();
        let translucent = layout.translucent;
        let arriving = wave != Wave::REST;
        let sliding = slide != SlideFrame::SETTLED;
        let focus = screen.focus();
        let toolbar = match frame.band_focus {
            ScreenFocus::Toolbar(t) => Some(t),
            _ => None,
        };
        let lane = match layout.shown_focus(focus) {
            ScreenFocus::GroupLane(l) => Some(l),
            _ => None,
        };
        let active = match layout.shown_focus(focus) {
            shown @ (ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_)) => shown,
            _ => ScreenFocus::None,
        };
        let hover = |region: fn(&ScreenFocus) -> bool| {
            Some(frame.hover)
                .filter(region)
                .unwrap_or(ScreenFocus::None)
        };
        let now = minute.now.timestamp();
        let viewing = screen.viewing_instant().map(|instant| instant.timestamp());
        let shown_home = frame.shown == Shown::Home;
        // The band previews Home's focused card, except on a compact phone,
        // whose band is the toolbar alone.
        let home_card = home
            .focused_card()
            .filter(|_| shown_home && !layout.compact_pocket());
        let band = self.band.element(
            BandInputs {
                area: area(layout),
                toolbar,
                hover: hover(|focus| matches!(focus, ScreenFocus::Toolbar(_))),
                docked,
                inline_search,
                translucent,
                preview: if shown_home {
                    home_card.and_then(HomeCard::channel).map(|card| {
                        guide_view::PreviewSelection::from_family(
                            card.family(),
                            home.variant_preferences(),
                        )
                    })
                } else {
                    preview.cloned()
                },
                description: description.cloned().filter(|_| !shown_home),
                now,
                icons: icons.revision(),
                update_pill,
                update_badge: frame.update_badge,
                refresh: frame.refresh,
                shown: frame.shown,
                event: home_card
                    .and_then(HomeCard::event)
                    .map(|card| EventPreview::new(card, minute.now.to_utc())),
            },
            arriving || ticking,
            viewport,
        );
        let root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family(guide_view::SAIRA)
            .text_color(layout.guide_text())
            .child(band);
        if shown_home {
            let home = self.home.element(
                HomeInputs {
                    area: area(layout),
                    revision: home.revision(),
                    focus: frame.home_focus,
                    hover: frame.home_hover,
                    scroll: std::iter::once(home.scroll_offset())
                        .chain(home.rows().iter().map(|row| row.first))
                        .map(f32::to_bits)
                        .collect(),
                    marker,
                    translucent,
                    now,
                    icons: icons.revision(),
                },
                arriving,
                viewport,
            );
            return root.child(home);
        }
        let lane = self.lane.element(
            LaneInputs {
                area: area(layout),
                chips: frame.time_chips.then(|| {
                    // Offered hours start at local full hours, which need not
                    // fall on UTC hours.
                    let offset = minute.now.offset().local_minus_utc();
                    let hour = if frame.hours_open {
                        (now + i64::from(offset)).div_euclid(3600)
                    } else {
                        0
                    };
                    (frame.hours_open, viewing, hour, offset)
                }),
                mode: screen.mode(),
                selected: screen.selected_lane(),
                focus: lane,
                hover: frame.lane_hover(),
                scroll: (frame.lane_scroll, frame.rail_scroll),
                translucent,
                catalog: screen.content_revision(),
            },
            arriving || sliding,
            viewport,
        );
        let board = self.board.element(
            BoardInputs {
                area: area(layout),
                viewing,
                marker,
                mode: screen.mode(),
                focus: active,
                hover: hover(|focus| {
                    matches!(focus, ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_))
                }),
                selected: screen.selected_lane(),
                scroll: screen.scroll_offset(),
                translucent,
                catalog: screen.content_revision(),
                page: screen.page_status(),
                notice: screen.notice(),
                now,
                axis: screen.timeline().map_or(0, |t| t.starts_at().timestamp()),
                icons: icons.revision(),
            },
            arriving || sliding || ticking,
            viewport,
        );
        root.child(lane).child(board)
    }
}
