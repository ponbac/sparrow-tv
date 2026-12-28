//! The player's bar while a match plays: its Channels and teams along the bottom.

use super::{
    corner::{action_button, volume},
    *,
};
use crate::guide_view::home;
use rune::{AnimExt, Tx, col};
use sparrow_tv_guide::home::HomeItem;

const BUTTON: f32 = 72.;

/// Where the menus of the bar open from.
pub(super) fn bounds(l: Layout) -> [f32; 4] {
    let [left, top, w, h] = l.m.safe;
    let gutter = if l.pocket().is_some() { 24. } else { 48. };
    let bottom = if l.pocket().is_some() { 20. } else { 44. };
    [
        left + gutter,
        top + h - bottom - BUTTON,
        w - 2. * gutter,
        BUTTON,
    ]
}

pub(super) fn render(l: Layout, s: &Guide, event: usize) -> El {
    let p = &s.playback;
    let [x, y, w, h] = bounds(l);
    let above = 134.;
    let ink = Color::srgb(INK);
    let top = y - above - 130.;
    let shade = l
        .rect(0., top, l.width, l.height - top)
        .linear_gradient(
            std::f32::consts::PI,
            [
                (0., ink.alpha(0.)),
                (0.48, ink.alpha(0.88)),
                (1., ink.alpha(0.98)),
            ],
        )
        .on_backdrop_press(|s: &mut Guide, tx: &mut Tx| s.playback.reveal(tx.clock()));
    let item = HomeItem::Event(event);
    let name = home::names(s, item).0;
    let size = home::title_size(&name, w - 160.).clamp(36., 62.);
    let time = clock_time(s.now.to_utc());
    let clock = row()
        .center_y()
        .gap(l.px(14.))
        .children(volume(l, p, w < 740.))
        .child(l.text(time, SAIRA_CLOCK, 31., 38., 600.));
    let words = l
        .rect(x, 0., w, above - 24.)
        .justify_between()
        .items_end()
        .gap(l.px(24.))
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(l.px(8.))
                .child(home::status_line(s, l, item))
                .child(home::title_line(l, &name, size).w_full().truncate()),
        )
        .child(clock);

    let focus = match p.control.filter(|_| l.focus_visible) {
        Some(Control::Choice(index)) => Some(index),
        _ => None,
    };
    let press = |s: &mut Guide, index, tx: &mut Tx| {
        s.layout.focus_visible = false;
        s.playback.menu = None;
        s.activate_player(Control::Choice(index), tx);
    };
    // The choices scroll beside the buttons when the window is narrow.
    let strip = el().grow(1.).min_w(0.).scroll_x().scroll_margin(l.px(40.));
    let choices = home::choices(s, l, event, focus, press);
    let choices = home::choice_strip("player-choices", strip, focus, choices);
    let buttons = p.actions().into_iter();
    let buttons = buttons.map(|control| action_button(l, p, control, BUTTON, w < 1000.));
    // The pointer holds the bar while it is over what can be read or pressed.
    let panel = l
        .rect(0., y - above - top, l.width, l.height - y + above)
        .key("player-island")
        .on_hover_change(|s: &mut Guide, inside, tx| {
            if !inside {
                s.playback.leave_island(tx.clock());
            }
        })
        .child(words)
        .child(
            l.rect(x, above, w, h)
                .center_y()
                .gap(l.px(14.))
                .child(choices)
                .children(buttons),
        );
    // The picture is on its way over the lists, where this would lie on top of them.
    let [grown, _] = p.growth.shown(false);
    let comes = Curve::tween(0.28, Easing::EASE_OUT).delay(if grown < 1. { 0.18 } else { 0. });
    shade
        .key("player-match")
        .instant_changes()
        .transition(Transition::opacity())
        .transition_motion(comes, Curve::tween(0.48, Easing::EASE_OUT))
        .child(panel)
}
