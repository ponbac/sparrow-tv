use gpui::{App, RenderImage, WindowHandle};
use sparrow_desktop_host::DesktopPlayback;
use sparrow_guide_ui::{GuideSurface, HostEvent};
use std::sync::{Arc, Weak};
pub(super) fn present(
    playback: Arc<DesktopPlayback>,
    window: WindowHandle<GuideSurface>,
    cx: &App,
) {
    let mut player = playback.subscribe();
    let background = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let Ok(player) = player
            .wait_for(Option::is_some)
            .await
            .map(|player| player.clone())
        else {
            return;
        };
        let Some(mut ready) = player
            .as_ref()
            .and_then(Weak::upgrade)
            .map(|p| p.subscribe_frames())
        else {
            return;
        };
        let mut serial = None;
        loop {
            ready.borrow_and_update();
            let frame = player
                .as_ref()
                .and_then(Weak::upgrade)
                .and_then(|p| p.latest_frame());
            let next = frame.as_ref().map(|frame| frame.serial);
            if next != serial {
                serial = next;
                let epoch = playback.ambient_epoch();
                let ambient = frame.as_ref().map(|frame| frame.ambient);
                let picture = if let Some(frame) = frame {
                    background
                        .spawn(async move {
                            let pixels = image::RgbaImage::from_raw(
                                frame.width,
                                frame.height,
                                frame.bgra.clone(),
                            )?;
                            Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
                        })
                        .await
                } else {
                    None
                };
                if cx
                    .update(|cx| {
                        window.update(cx, |view, window, cx| {
                            view.host_event(HostEvent::LivePicture(picture), window, cx);
                            if let Some(colors) = ambient.filter(|_| epoch != 0) {
                                view.host_event(HostEvent::Ambient { epoch, colors }, window, cx);
                            }
                        })
                    })
                    .is_err()
                {
                    break;
                }
            }
            if ready.changed().await.is_err() {
                break;
            }
        }
    })
    .detach();
}
