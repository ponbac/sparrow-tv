use rune::Pixels;
use sparrow_desktop_host::DesktopPlayback;
use std::sync::Weak;
pub async fn present(
    playback: &DesktopPlayback,
    picture: Pixels,
    ambient: sparrow_guide_rune::guide_view::ambient::Ambient,
) {
    let mut players = playback.subscribe();
    let Ok(Some(player)) = players.wait_for(Option::is_some).await.map(|p| p.clone()) else {
        return;
    };
    let Some(mut frames) = Weak::upgrade(&player).map(|p| p.subscribe_frames()) else {
        return;
    };
    let mut spare = Vec::new();
    let mut serial = None;
    while frames.changed().await.is_ok() {
        let Some(player) = player.upgrade() else {
            break;
        };
        let frame = player.latest_frame();
        let next = frame.as_ref().map(|f| f.serial);
        if next == serial {
            continue;
        }
        serial = next;
        spare = if let Some(frame) = frame {
            ambient.sample(frame.ambient);
            // mpv retains the BGRA frame for recovery. Swizzle during the one
            // copy into Rune's recycled upload buffer.
            spare.resize(frame.bgra.len(), 0);
            for (&[b, g, r, a], pixel) in frame
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .zip(spare.as_chunks_mut::<4>().0)
            {
                *pixel = [r, g, b, a];
            }
            picture.replace(frame.width, frame.height, spare)
        } else {
            picture.replace(0, 0, Vec::new())
        };
    }
}
