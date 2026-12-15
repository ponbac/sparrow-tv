use super::*;
pub(super) fn render(root: El, s: &Guide, station: &Station) -> El {
    let l = s.layout;
    let p = &s.playback;
    let mut layer = l
        .rect(0., 0., l.width, l.height)
        .key("player-fullscreen")
        .on_pointer_move_local(|s: &mut Guide, event, tx| {
            s.layout.focus_visible = false;
            tx.set_cursor(None);
            s.playback.pointer_move([event.x, event.y], tx.clock());
        })
        .on_press(|s: &mut Guide, tx: &mut rune::Tx| {
            s.playback.menu = None;
            s.playback.reveal(tx.clock());
        });
    if p.visible {
        let (w, h) = s.picture.size();
        let aspect = if h == 0 {
            16. / 9.
        } else {
            w as f32 / h as f32
        };
        let bounds = corner::bounds(l, aspect, p.dial);
        layer = layer.child(corner::island(l, s, station, bounds));
        if let Some(menu) = p.menu {
            layer = layer.child(corner::menu(l, p, menu, bounds));
        }
    }
    root.child(layer)
}
