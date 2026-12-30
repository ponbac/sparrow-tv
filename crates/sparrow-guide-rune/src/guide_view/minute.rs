use super::{ACCENT, Layout, ON_ACCENT, SAIRA};
use chrono::{DateTime, FixedOffset, Timelike};
use rune::{Beat, Color, Curve, Easing, El, LoopSpec, Sequence, Transition, el};
use sparrow_core::ChannelId;
use sparrow_language::text;
use sparrow_tv_guide::{guide_screen::GuideScreen, time::programme_at};

pub(crate) fn until_boundary(now: DateTime<FixedOffset>) -> f64 {
    f64::from(60 - now.second()) - f64::from(now.nanosecond()) / 1e9
}

pub(crate) struct Rollover {
    channels: Vec<ChannelId>,
}

impl Rollover {
    pub const SECONDS: f64 = 4.46;

    pub fn at(
        screen: &GuideScreen,
        previous: DateTime<FixedOffset>,
        now: DateTime<FixedOffset>,
    ) -> Option<Self> {
        if now <= previous
            || now - previous > chrono::TimeDelta::seconds(90)
            || now.offset() != previous.offset()
            || screen.viewing_instant().is_some()
        {
            return None;
        }
        let channels: Vec<_> = screen.families()[screen.visible_families(0)]
            .iter()
            .filter_map(|family| {
                let (_, source) = family.preferred_with_schedule(screen.variant_preferences());
                let current = programme_at(source.programmes(), now.to_utc())?;
                (programme_at(source.programmes(), previous.to_utc()) != Some(current))
                    .then(|| source.channel().id().clone())
            })
            .collect();
        (!channels.is_empty()).then_some(Self { channels })
    }

    pub fn includes(&self, id: &ChannelId) -> bool {
        self.channels.contains(id)
    }
}

/// A progress fill, which glides only when the minute turns. A fill that changes
/// because its card shows another programme lands at once.
pub(super) fn meter(s: &crate::Guide, fill: El) -> El {
    if s.minute_turn.is_none() {
        return fill;
    }
    fill.animated_changes()
        .frame_motion(Curve::tween(0.6, Easing::cubic(0.215, 0.61, 0.355, 1.)))
}

pub(super) fn badge(l: Layout, focused: bool, index: usize) -> El {
    const FADE: &[Beat] = &[
        Beat::new(0.).opacity(0.),
        Beat::new(0.16).opacity(0.),
        Beat::new(0.4),
        Beat::new(4.2),
        Beat::new(4.46).opacity(0.),
    ];
    let ink = if focused {
        Color::srgb(ON_ACCENT)
    } else {
        Color::srgba(ACCENT << 8 | 0xdd)
    };
    el().key(format!("starting-{index}"))
        .center_y()
        .gap(l.px(6.))
        .sequence(Sequence::new(FADE))
        .child(el().size(l.px(7.), l.px(7.)).radius(l.px(3.5)).fill(ink))
        .child(
            l.text(text("Starting now", "Börjar nu"), SAIRA, 15., 22., 600.)
                .color(ink),
        )
}

pub(super) fn sweep(l: Layout, focused: bool, index: usize) -> El {
    let ink = Color::srgba(if focused {
        0xffffff20
    } else {
        ACCENT << 8 | 0x18
    });
    let clear = ink.alpha(0.);
    l.rect(0., 0., 180., l.m.board.now.row_height)
        .key(format!("sweep-{index}"))
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0., clear), (0.5, ink), (1., clear)],
        )
        .looping(
            LoopSpec::slide(0.8, [-1., 0.], [l.column_width() / 180., 0.])
                .easing(Easing::EASE_IN_OUT),
        )
        .loop_times(1)
}

/// The toolbar clock. Digits that change roll up.
pub(super) fn clock(s: &crate::Guide, l: Layout, size: f32) -> El {
    let curve = Curve::tween(0.45, Easing::cubic(0.215, 0.61, 0.355, 1.));
    let travel = l.px(size + 4.);
    let mut clock = el().key("clock").animated_changes().mount_whole();
    for (i, digit) in s.now.format("%H:%M").to_string().chars().enumerate() {
        let label = l
            .text(
                digit.to_string(),
                super::SAIRA_CLOCK,
                size,
                size + 10.,
                600.,
            )
            .key(format!("clock-{i}-{digit}"))
            .transition(
                Transition::asymmetric(
                    Transition::offset(0., travel),
                    Transition::offset(0., -travel),
                )
                .combined(Transition::opacity()),
            )
            .transition_motion(curve, curve);
        clock = clock.child(el().key(format!("clock-{i}")).clip_soft(0.).child(label));
    }
    clock
}
