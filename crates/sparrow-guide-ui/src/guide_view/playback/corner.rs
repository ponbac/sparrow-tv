//! Fullscreen station ID, channel dial and player menu.
use super::{
    super::{MinuteFrame, Pointer, contains},
    PlaybackControl as Control, *,
};

pub(super) const HEIGHT: f32 = 144.;
const NEIGHBOUR: f32 = 64.;
const ROW: f32 = 80.;

pub(crate) struct Corner {
    bounds: [f32; 4],
    dial: bool,
}

impl Corner {
    pub(crate) fn new(layout: Layout, aspect: Option<f32>, dial: bool) -> Self {
        let [_, top, _, h] = layout.m.safe;
        let (left, span) = band_span(layout);
        let width = span.clamp(
            0.,
            if dial && !layout.picture_above_guide {
                860.
            } else {
                1040.
            },
        );
        let margin = if layout.pocket().is_some() { 16. } else { 48. };
        // Android only supplies the native viewport, so assume a widescreen feed there.
        let picture_bottom = (layout.height + layout.width / aspect.unwrap_or(16. / 9.)) / 2.;
        let y = if layout.picture_above_guide {
            band_top(layout)
        } else if picture_bottom + HEIGHT + 2. * margin <= top + h {
            picture_bottom + margin
        } else {
            top + margin.min((h - HEIGHT).max(0.))
        };
        let stacked = HEIGHT + 2. * NEIGHBOUR;
        let height = if dial && !layout.picture_above_guide && y + stacked + margin <= top + h {
            stacked
        } else {
            HEIGHT.min(h)
        };
        Self {
            bounds: [left, y, width, height],
            dial,
        }
    }

    pub(crate) fn contains(&self, point: [f32; 2]) -> bool {
        contains(self.bounds, point)
    }

    pub(crate) fn render(
        &self,
        layout: Layout,
        playback: &PlaybackOverlay<'_>,
        actions: &[Control],
        visible: f32,
        minute: MinuteFrame,
        pointer: Option<&PlayerPointer>,
    ) -> Div {
        let [x, y, w, h] = self.bounds;
        let stacked = self.dial && h > HEIGHT;
        let small = w < 740.;
        let mut panel = layout
            .rect(x, y, w, h)
            .rounded(layout.px(22.))
            .overflow_hidden()
            .font_family(SAIRA)
            .text_color(rgb(TEXT))
            .bg(rgba(INK << 8 | 232))
            .opacity(visible);
        let entry = |index: usize| playback.reel.and_then(|rows| rows[index].as_ref());
        if stacked {
            panel = panel
                .child(neighbour(layout, entry(0), true, w))
                .child(neighbour(layout, entry(1), false, w));
        }
        let status = match playback.stage {
            PlaybackStage::Reconnecting => "Retrying",
            PlaybackStage::Failed => "Failed",
            stage => stage.label(),
        };
        let badge = div()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .w(layout.px(if small { 84. } else { 116. }))
            .child(
                layout
                    .text(SAIRA_CLOCK, 48., 52., 600.)
                    .when(self.dial, |n| n.text_color(rgb(ACCENT)))
                    .child(zap::number(
                        layout,
                        playback,
                        54.,
                        if small { 38. } else { 48. },
                        if small { 23. } else { 30. },
                        if small { 84. } else { 116. },
                    )),
            )
            .child(
                layout
                    .text(SAIRA, if small { 19. } else { 23. }, 28., 600.)
                    .flex()
                    .items_center()
                    .gap(layout.px(9.))
                    .when(playback.stage == PlaybackStage::Playing, |live| {
                        live.child(div().size(layout.px(14.)).rounded_full().bg(rgb(TALLY)))
                    })
                    .when(playback.stage == PlaybackStage::Failed, |s| {
                        s.text_color(rgb(ERROR))
                    })
                    .child(status),
            );
        let row = layout
            .rect(0., if stacked { NEIGHBOUR } else { 0. }, w, h.min(HEIGHT))
            .flex()
            .items_center()
            .px(layout.px(if small { 12. } else { 24. }))
            .gap(layout.px(if small { 10. } else { 20. }))
            .when(self.dial, |row| {
                row.bg(rgba(ACCENT << 8 | 0x18))
                    .border_l(layout.px(7.))
                    .border_color(rgb(ACCENT))
            })
            .child(badge)
            .child(
                div()
                    .w(layout.px(2.))
                    .h(layout.px(80.))
                    .flex_none()
                    .bg(rgba(FAINT)),
            )
            .child(identity(layout, playback, minute, small))
            .when(!self.dial, |row| {
                row.children(actions.iter().map(|action| {
                    let focused = playback.focus.is_some_and(|focus| focus.same_slot(*action));
                    if *action == Control::Restart && !small {
                        let ink = rgb(if focused { ON_ACCENT } else { TEXT });
                        return clickable(
                            layout.text(SAIRA, 30., 34., 600.),
                            pointer,
                            PlayerClick::Control(*action),
                        )
                        .flex_none()
                        .h(layout.px(88.))
                        .px(layout.px(22.))
                        .flex()
                        .gap(layout.px(12.))
                        .items_center()
                        .rounded(layout.px(16.))
                        .text_color(ink)
                        .bg(rgb(if focused { ACCENT } else { CELL_ELAPSED }))
                        .child(layout.icon(RESTART, 32., ink))
                        .child("Retry");
                    }
                    pocket::icon_control(
                        layout,
                        *action,
                        if small { 76. } else { 92. },
                        focused,
                        pointer,
                    )
                }))
            })
            .when(self.dial && !stacked && !small, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(layout.px(240.))
                        .child(neighbour_text(layout, entry(0), true))
                        .child(neighbour_text(layout, entry(1), false)),
                )
            });
        panel.child(row)
    }

    /// With an opaque player or too little room for a list, the menu takes the corner's place.
    pub(crate) fn menu_rows(&self, layout: Layout) -> usize {
        if layout.picture_above_guide {
            return 0;
        }
        let [_, y, _, h] = self.bounds;
        let [_, top, _, safe_height] = layout.m.safe;
        let available = (y - top).max(top + safe_height - (y + h));
        ((available - 36.) / ROW) as usize
    }

    pub(crate) fn menu(
        &self,
        layout: Layout,
        playback: &PlaybackOverlay<'_>,
        focused: usize,
        entries: &[MenuEntry<'_>],
        pointer: Option<&PlayerPointer>,
    ) -> Div {
        let [x, y, w, h] = self.bounds;
        let [_, top, _, safe_height] = layout.m.safe;
        let above = y - top;
        let below = top + safe_height - (y + h);
        let rows = self.menu_rows(layout);
        let strip = rows < 2;
        let (left, span) = band_span(layout);
        let width = if strip { span.max(0.) } else { 544f32.min(w) };
        let capacity = if strip {
            ((width - 164.) / 360.).max(1.) as usize
        } else {
            rows
        };
        let start = focused.min(entries.len().saturating_sub(1)) / capacity * capacity;
        let end = (start + capacity).min(entries.len());
        let height = if strip {
            ROW + 16.
        } else {
            (end - start) as f32 * ROW + 16.
        };
        let (mx, my) = if strip {
            (left, y + (h - height) / 2.)
        } else {
            (
                x + w - width,
                if below >= above {
                    y + h + 12.
                } else {
                    y - height - 12.
                },
            )
        };
        let page = |previous: bool| {
            let target = if previous {
                start.checked_sub(1)
            } else {
                (end < entries.len()).then_some(end)
            };
            div()
                .w(layout.px(64.))
                .flex_none()
                .children(target.map(|index| {
                    clickable(div(), pointer, PlayerClick::Page(index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(layout.px(ROW))
                        .child(layout.icon(
                            if previous {
                                include_bytes!("../../../assets/icons/chevron-left.svg")
                            } else {
                                super::NEXT_PAGE
                            },
                            32.,
                            rgb(ACCENT),
                        ))
                }))
        };
        let paged = entries.len() > capacity;
        let panel = layout
            .rect(mx, my, width, height)
            .flex()
            .items_center()
            .p(layout.px(8.))
            .rounded(layout.px(18.))
            .bg(rgba(INK << 8 | 248))
            .when(paged, |p| p.child(page(true)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .when(!strip, |list| list.flex_col())
                    .children(entries.iter().enumerate().take(end).skip(start).map(
                        |(index, entry)| {
                            entry.row(layout, playback, pointer, index, index == focused, strip)
                        },
                    )),
            )
            .when(paged, |p| p.child(page(false)));
        div()
            .absolute()
            .inset_0()
            .child(clickable(
                div().absolute().inset_0().occlude(),
                pointer,
                PlayerClick::Dismiss,
            ))
            .child(panel)
    }
}

fn identity(
    layout: Layout,
    playback: &PlaybackOverlay<'_>,
    minute: MinuteFrame,
    small: bool,
) -> Div {
    let programme = playback.programme.as_ref();
    let title = programme.map_or(playback.channel_name, |p| p.title);
    let channel = if title.trim() == playback.channel_name.trim() {
        ""
    } else {
        playback.channel_name
    };
    let detail = playback.feedback.unwrap_or(channel);
    let secondary = layout
        .text(
            SAIRA,
            if small || playback.feedback.is_some() {
                21.
            } else {
                26.
            },
            32.,
            500.,
        )
        .flex()
        .items_center()
        .gap(layout.px(14.))
        .text_color(rgba(DIM))
        .child(div().min_w_0().flex_1().truncate().child(detail.to_owned()))
        .when(playback.muted, |row| {
            row.child(layout.icon(MUTED, 26., rgb(ACCENT)))
        })
        .when(
            !small
                && layout.profile.pointer() == Some(Pointer::Fine)
                && !playback.muted
                && playback.volume < 1.,
            |row| row.child(format!("{:.0}%", playback.volume * 100.)),
        )
        .when_some(
            programme.filter(|_| !small && playback.feedback.is_none()),
            |row, p| {
                row.child(
                    div()
                        .flex_none()
                        .child(format!("{} min left", p.minutes_left)),
                )
            },
        )
        .when(
            playback.feedback.is_none() && (!small || detail.is_empty()),
            |row| row.child(minute.clock(layout, 26.)),
        );
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(layout.px(4.))
        .child(
            layout
                .text(SAIRA_TITLE, if small { 32. } else { 44. }, 50., 700.)
                .truncate()
                .child(title.to_owned()),
        )
        .child(secondary)
}

fn neighbour(layout: Layout, entry: Option<&(u32, String)>, previous: bool, width: f32) -> Div {
    layout
        .rect(
            44.,
            if previous { 0. } else { NEIGHBOUR + HEIGHT },
            width - 88.,
            NEIGHBOUR,
        )
        .flex()
        .items_center()
        .child(neighbour_text(layout, entry, previous))
}

fn neighbour_text(layout: Layout, entry: Option<&(u32, String)>, previous: bool) -> Div {
    layout
        .text(SAIRA, 26., 38., 500.)
        .flex()
        .items_center()
        .gap(layout.px(18.))
        .text_color(rgba(DIM))
        .when_some(entry, |row, (number, name)| {
            row.child(
                div()
                    .text_color(rgb(ACCENT))
                    .child(if previous { "▲" } else { "▼" }),
            )
            .child(
                layout
                    .text(SAIRA_CLOCK, 26., 32., 600.)
                    .child(number.to_string()),
            )
            .child(div().min_w_0().truncate().child(name.clone()))
        })
}

pub(crate) struct MenuEntry<'a> {
    pub(crate) label: &'a str,
    action: Option<Control>,
    detail: Option<&'a str>,
}

impl<'a> MenuEntry<'a> {
    pub(crate) fn choice(label: &'a str) -> Self {
        Self {
            label,
            action: None,
            detail: None,
        }
    }

    pub(crate) fn action(action: Control, playback: &PlaybackOverlay<'a>, layout: Layout) -> Self {
        let (label, detail) = match action {
            Control::ExitFullscreen if layout.pocket().is_some() => ("Exit fullscreen", None),
            Control::ExitFullscreen => ("Back to Guide", None),
            Control::SetMuted(true) => ("Mute", None),
            Control::SetMuted(false) => ("Unmute", None),
            Control::Restart => ("Restart stream", None),
            Control::CopyDiagnostics => (playback.copy_label, None),
            Control::AudioTrack => ("Audio", playback.audio_track),
            Control::Quality => ("Quality", playback.quality),
            Control::PictureInPicture => ("Picture in picture", None),
            Control::Stop => ("Stop", None),
            Control::EnterFullscreen | Control::Pause | Control::Resume | Control::More => {
                unreachable!("only overflow actions have menu entries")
            }
        };
        Self {
            label,
            action: Some(action),
            detail,
        }
    }

    fn row(
        &self,
        layout: Layout,
        playback: &PlaybackOverlay<'_>,
        pointer: Option<&PlayerPointer>,
        index: usize,
        focused: bool,
        strip: bool,
    ) -> Div {
        let ink = if focused { ON_ACCENT } else { TEXT };
        let slider = matches!(self.action, Some(Control::SetMuted(_)))
            && layout.profile.pointer() == Some(Pointer::Fine);
        clickable(
            layout.text(SAIRA, 28., 34., 600.),
            pointer,
            PlayerClick::Pick(index),
        )
        .h(layout.px(ROW))
        .min_w_0()
        .flex()
        .items_center()
        .when(strip, |item| item.flex_1())
        .rounded(layout.px(12.))
        .px(layout.px(16.))
        .gap(layout.px(14.))
        .text_color(rgb(ink))
        .when(focused, |item| item.bg(rgb(ACCENT)))
        .when(!focused, |item| item.hover(|h| h.bg(rgb(CELL_ELAPSED))))
        .when_some(self.action, |item, action| {
            item.child(layout.icon(pocket::control_icon(action), 32., rgb(ink)))
        })
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(self.label.to_owned()),
        )
        .when_some(self.detail, |item, detail| {
            item.child(
                div()
                    .max_w(layout.px(180.))
                    .truncate()
                    .child(detail.to_owned()),
            )
        })
        .when(slider, |item| {
            item.group("player-volume").child(
                volume_slider(layout, playback, pointer)
                    .invisible()
                    .group_hover("player-volume", |style| style.visible()),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FormFactor, Insets, guide_view::Profile};
    use gpui::{px, size};

    #[test]
    fn corner_and_dial_fit_the_safe_area_and_opaque_strip() {
        for (form, width, height) in [
            (FormFactor::Television, 1920., 1080.),
            (FormFactor::Handheld, 844., 390.),
            (FormFactor::Handheld, 390., 844.),
        ] {
            let mut layout = Layout::placed(
                Profile::select(form, (width, height), None),
                size(px(width), px(height)),
                Insets {
                    left: 44.,
                    top: 24.,
                    bottom: 32.,
                    ..Default::default()
                },
                Default::default(),
            );
            let [left, top, w, h] = layout.m.safe;
            for opaque in [false, true] {
                layout.picture_above_guide = opaque;
                for dial in [false, true] {
                    let corner = Corner::new(layout, None, dial);
                    let [x, y, width, height] = corner.bounds;
                    assert!(x >= left && x + width <= left + w);
                    assert!(y >= top && y + height <= top + h + 0.01);
                    if opaque {
                        assert_eq!(y, band_top(layout));
                        assert_eq!(corner.menu_rows(layout), 0);
                    } else if form == FormFactor::Television {
                        assert!(x + width < layout.width * 0.6 && y < 100.);
                    }
                }
            }
        }
    }
}
