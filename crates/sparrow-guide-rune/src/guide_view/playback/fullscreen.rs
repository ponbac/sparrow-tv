use super::*;
pub(super) fn render(s: &Guide, station: &Station) -> El {
    let l = s.layout;
    let p = &s.playback;
    // The line of a match lies where Home has its lists, so it makes way for them.
    let leaves = if s.home_staged() { 0.12 } else { 0.3 };
    let mut layer = l
        .rect(0., 0., l.width, l.height)
        .key("player-fullscreen")
        .transition(Transition::opacity())
        .transition_motion(Anim::INSTANT, Curve::tween(leaves, Easing::EASE_OUT))
        .on_pointer_move_local(|s: &mut Guide, event, tx| {
            s.layout.focus_visible = false;
            tx.set_cursor(None);
            if s.form == sparrow_guide_session::FormFactor::Handheld {
                return;
            }
            s.playback.pointer_move([event.x, event.y], tx.clock());
        })
        .on_backdrop_press(|s: &mut Guide, tx: &mut rune::Tx| {
            if s.form == sparrow_guide_session::FormFactor::Handheld {
                s.playback.tap_picture(tx.clock());
            } else {
                s.playback.menu = None;
                s.playback.reveal(tx.clock());
            }
        })
        .on_double_press(|s: &mut Guide| {
            s.toggle_fullscreen();
        });
    if p.visible {
        let (w, h) = s.picture.as_ref().map_or((0, 0), Pixels::size);
        let aspect = if h == 0 {
            16. / 9.
        } else {
            w as f32 / h as f32
        };
        let event = s.home.state.playing_event().filter(|_| !p.dial);
        let bounds = match event {
            Some(_) => match_line::bounds(l),
            None => corner::bounds(l, aspect, p.dial),
        };
        layer = layer.child(match event {
            Some(event) => match_line::render(l, s, event),
            None => corner::island(l, s, station, bounds),
        });
        if let Some(menu) = p.menu {
            layer = layer.child(corner::menu(l, p, menu, bounds));
        }
    }
    layer
}
