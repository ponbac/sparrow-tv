use super::*;

use sparrow_tv_guide::guide_screen::LaneFocus;

pub(in crate::guide_view) const WIDTH: f32 = 270.;
const GROUPS_TOP: f32 = 76.;
const PITCH: f32 = 48.;
const HEIGHT: f32 = 46.;
const INSET: f32 = 7.5;
const BOTTOM: f32 = 80.;

pub(super) fn render(s: &Guide, l: Layout) -> El {
    let lane_focus = match l.shown_focus(s.screen.focus()) {
        ScreenFocus::GroupLane(target) => Some(target),
        _ => None,
    };
    let version = (
        s.screen.selected_lane(),
        lane_focus,
        lane::groups_fingerprint(&s.screen),
        s.band.slide.glides(),
        s.band.slide.is_settled(),
        s.form == sparrow_guide_session::FormFactor::Television,
        l.memo_key(),
    );
    rune::memo("timeline-rail-memo", version, || render_inner(s, l))
}

fn render_inner(s: &Guide, l: Layout) -> El {
    let h = (l.height - l.band_bottom() - GROUPS_TOP).max(0.);
    let focus = l.shown_focus(s.screen.focus());
    let mut rail = l
        .rect(GUTTER, l.band_bottom() + GROUPS_TOP, WIDTH, h)
        .clip_soft(0.);
    let mut list = rune::col()
        .absolute(0., 0.)
        .size(l.px(WIDTH), l.px((h - BOTTOM - 12.).max(0.)))
        .key("timeline-groups")
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(l.px(12.))
        .clip_soft(0.);
    for i in 0..=s.screen.groups().len() {
        let group = i.checked_sub(1).map(|i| &s.screen.groups()[i]);
        let target = i.checked_sub(1).map_or(LaneFocus::All, LaneFocus::Group);
        let selected = s.screen.selected_lane() == target;
        let focused = focus == ScreenFocus::GroupLane(target);
        let name = group.map_or(lane::ALL.get(l.language), |g| {
            group_name(g.name(), l.language)
        });
        let mut row = el().w_full().h(l.px(PITCH));
        if selected && !s.band.slide.is_settled() {
            row = row.paint_order(-1);
        }
        let rect = || {
            l.rect(INSET, 0., WIDTH - 2. * INSET, HEIGHT)
                .radius(l.px(HEIGHT / 2.))
        };
        row = row.child(lane::ink(
            s,
            selected.then(|| {
                rect()
                    .key(format!("timeline-ink-{i}"))
                    .fill(Color::srgb(WASH))
            }),
        ));
        let mut pill = button(
            rect()
                .key(format!("timeline-group-{i}"))
                .label(name.to_owned())
                .center_y()
                .px(l.px(14.))
                .gap(l.px(8.)),
            ScreenFocus::GroupLane(target),
            s.form == sparrow_guide_session::FormFactor::Television,
        );
        let (ink, count) = if focused {
            pill = pill.fill(Color::srgb(ACCENT));
            (Color::srgb(ON_ACCENT), Color::srgba(ON_ACCENT_DIM))
        } else if selected {
            (l.guide_text(), l.secondary(DIM))
        } else {
            pill = pill.control_hover();
            (l.secondary(DIM), l.secondary(MUTE))
        };
        pill = pill.child(
            l.text(name.to_owned(), SAIRA, 20., 28., 600.)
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
        list = list.child(row.child(pill));
    }
    rail = rail.child(list);
    let target = ScreenFocus::GroupLane(LaneFocus::ChooseGroups);
    let focused = focus == target;
    let ink = Color::srgb(if focused { ON_ACCENT } else { TEXT });
    let mut choose = button(
        l.rect(0., h - BOTTOM, WIDTH, 50.)
            .key("timeline-choose-groups")
            .label(CHOOSE_GROUPS.get(l.language))
            .radius(l.px(25.))
            .center_y()
            .px(l.px(16.))
            .gap(l.px(9.)),
        target,
        s.form == sparrow_guide_session::FormFactor::Television,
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
            .child(l.text(CHOOSE_GROUPS, SAIRA, 20., 28., 600.).color(ink)),
    )
}
