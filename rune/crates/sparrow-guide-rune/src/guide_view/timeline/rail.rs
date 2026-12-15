use super::*;
use layout::RowScroll;
use sparrow_tv_guide::guide_screen::{GuideScreen, LaneFocus};

pub(super) const WIDTH: f32 = 270.;
const GROUPS_TOP: f32 = 68.;
const PITCH: f32 = 48.;
const HEIGHT: f32 = 46.;
const INSET: f32 = 7.5;
const BOTTOM: f32 = 80.;

fn capacity(l: Layout) -> usize {
    ((l.height - l.band_bottom() - BOTTOM - 12. - GROUPS_TOP + PITCH - HEIGHT) / PITCH) as usize
}

fn index(target: LaneFocus) -> Option<usize> {
    match target {
        LaneFocus::All => Some(0),
        LaneFocus::Group(i) => Some(i + 1),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct RailViewport {
    scroll: RowScroll,
    selected: Option<usize>,
    count: usize,
}

impl RailViewport {
    pub(crate) fn reveal(&mut self, l: Layout, screen: &GuideScreen) {
        let selected = index(screen.selected_lane());
        let count = screen.groups().len() + 1;
        let focused = match l.shown_focus(screen.focus()) {
            ScreenFocus::GroupLane(target) => index(target),
            _ => None,
        };
        let reveal = if self.selected != selected || (self.count != count && focused.is_none()) {
            selected
        } else {
            focused
        };
        self.selected = selected;
        self.count = count;
        self.scroll.reveal(count, capacity(l), reveal);
    }
}

pub(super) fn render(s: &Guide, l: Layout) -> El {
    let h = l.height - l.band_bottom();
    let rows = capacity(l);
    let scroll = s.rail.scroll;
    let first = scroll.first();
    let clipped = scroll.clipped(PITCH);
    let end = (first + rows + usize::from(clipped > 0.)).min(s.screen.groups().len() + 1);
    let focus = l.shown_focus(s.screen.focus());
    let mut rail = l.rect(GUTTER, l.band_bottom(), WIDTH, h).clip_soft(0.);
    let mut list = l
        .rect(0., GROUPS_TOP, WIDTH, h - BOTTOM - 12. - GROUPS_TOP)
        .key("timeline-groups")
        .clip_soft(0.)
        .on_wheel(|s: &mut Guide, e, tx| {
            let l = s.layout.region(s.layout.m.guide);
            let before = s.rail.scroll.offset();
            s.rail.scroll.advance(-e.dy / l.px(PITCH));
            s.rail
                .scroll
                .reveal(s.screen.groups().len() + 1, capacity(l), None);
            if before == s.rail.scroll.offset() {
                return false;
            }
            s.layout.focus_visible = false;
            if !e.precise {
                tx.animated();
            }
            true
        });
    for i in first..end {
        let group = i.checked_sub(1).map(|i| &s.screen.groups()[i]);
        let target = i.checked_sub(1).map_or(LaneFocus::All, LaneFocus::Group);
        let selected = s.screen.selected_lane() == target;
        let focused = focus == ScreenFocus::GroupLane(target);
        let name = match group.map(|g| g.name()) {
            None => "All",
            Some("") => "Ungrouped",
            Some(name) => name,
        };
        let y = (i - first) as f32 * PITCH - clipped;
        let rect = || {
            l.rect(INSET, y, WIDTH - 2. * INSET, HEIGHT)
                .radius(l.px(HEIGHT / 2.))
                .frame_motion(motion())
        };
        if selected {
            list = list.child(rect().key("timeline-selection").fill(Color::srgb(WASH)));
        }
        let mut pill = button(
            rect()
                .key(format!("timeline-group-{i}"))
                .label(name.to_owned())
                .center_y()
                .px(l.px(14.))
                .gap(l.px(8.)),
            ScreenFocus::GroupLane(target),
        );
        let (ink, count) = if focused {
            pill = pill.fill(Color::srgb(ACCENT));
            (Color::srgb(ON_ACCENT), Color::srgba(ON_ACCENT_DIM))
        } else if selected {
            (l.guide_text(), l.secondary(DIM))
        } else {
            pill = pill.hover(Color::srgb(CELL_HOVER));
            (l.secondary(DIM), l.secondary(MUTE))
        };
        pill = pill.child(
            l.text(name, SAIRA, 20., 28., 600.)
                .color(ink)
                .grow(1.)
                .truncate(),
        );
        if let Some(group) = group {
            pill = pill.child(
                l.text(group.channel_count().to_string(), SAIRA, 15., 22., 500.)
                    .color(count),
            );
        }
        list = list.child(pill);
    }
    rail = rail.child(list);
    if end <= s.screen.groups().len() {
        let used = (rows as f32 * PITCH - (PITCH - HEIGHT)).max(0.);
        let y = (GROUPS_TOP + used + h - BOTTOM - 12. - 21.) / 2.;
        rail = rail.child(
            l.icon(&icons::CHEVRON_DOWN, 21., Color::srgba(MUTE))
                .absolute(l.px(21.), l.px(y)),
        );
    }
    let target = ScreenFocus::GroupLane(LaneFocus::ChooseGroups);
    let focused = focus == target;
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let mut choose = button(
        l.rect(0., h - BOTTOM, WIDTH, 50.)
            .key("timeline-choose-groups")
            .label("Choose groups")
            .radius(l.px(25.))
            .center_y()
            .px(l.px(16.))
            .gap(l.px(9.)),
        target,
    );
    if focused {
        choose = choose.fill(Color::srgb(ACCENT));
    } else {
        choose = choose
            .border(l.px(1.5), Color::srgba(FAINT))
            .hover_border(Color::srgba(HOVER_EDGE));
    }
    rail.child(
        choose
            .child(l.icon(&icons::CHOOSE_GROUPS, 21., ink))
            .child(l.text("Choose groups", SAIRA, 20., 28., 600.).color(ink)),
    )
}
