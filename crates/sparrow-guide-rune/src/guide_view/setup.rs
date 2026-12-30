use super::*;
use rune::{Color, Easing, LoopSpec, Tx, el};
use sparrow_tv_guide::setup::{
    FailureReason, FoundSummary, Setup, SetupControl, SetupField, SetupMessage, SetupStep,
};

pub(super) fn address(s: &Guide, l: Layout, field: SetupField, placeholder: Text, size: f32) -> El {
    if let Some((active, edit)) = &s.source.editor
        && *active == field
    {
        return l
            .text_field(edit, placeholder, size, size + 8.)
            .autofill(rune::Autofill::Off)
            .key("source-editor")
            .w_full()
            .on_edit_opt(|s: &mut Guide| s.source.editor.as_mut().map(|(_, edit)| edit))
            .on_focus_change(move |s: &mut Guide, focused, tx| {
                if !focused
                    && s.source
                        .editor
                        .as_ref()
                        .is_some_and(|(active, _)| *active == field)
                {
                    s.finish_edit(false, tx);
                }
            })
            .on_submit(|s: &mut Guide, tx: &mut Tx| s.finish_edit(true, tx))
            .on_escape(|s: &mut Guide, tx| s.finish_edit(false, tx));
    }
    let filled = s.source.draft().has(field);
    l.text(
        if filled {
            text("Address entered", "Adressen är ifylld")
        } else {
            placeholder
        },
        SAIRA,
        size,
        size + 8.,
        400.,
    )
    .color(if filled {
        Color::srgb(TEXT)
    } else {
        Color::srgba(MUTE)
    })
    .truncate()
}

fn control(button: El, control: SetupControl, focused: bool) -> El {
    button
        .key(format!("setup-{control:?}"))
        .role("button")
        .fill(Color::srgb(if focused { ACCENT } else { PLATE }))
        .control_hover()
        .pressable()
        .center()
        .on_press(move |s: &mut Guide, tx: &mut Tx| s.setup_click(control, tx))
}

pub(super) fn render(s: &Guide, setup: &Setup, still: bool, keyboard: f32) -> El {
    let l = s.layout.region(s.layout.m.safe);
    let x = ((l.width - 1600.) / 2.).max(if l.pocket().is_some() { 27. } else { 80. });
    let w = l.width - 2. * x;
    let draft = s.source.draft();
    let focus = setup.focus();
    let ready = setup.guide_ready();
    let copy_y = if setup.message().is_some() {
        470.
    } else {
        430.
    };
    let (action_y, bottom) = match setup.step() {
        SetupStep::Channels | SetupStep::Guide => (copy_y + 130., copy_y + 192.),
        SetupStep::Failed(_) => (420., 550.),
        SetupStep::Found if setup.summary().is_some() => (700., 762.),
        _ => (0., 640.),
    };
    let lift = (bottom + 24. - l.height).max(0.);
    let lift = if s.source.editor.is_some() && keyboard > 0. {
        lift.max((394. + 24. + keyboard - l.height).min(298.))
    } else if l.insets.ime > 0. && s.source.editor.is_some() {
        lift.min(298.)
    } else {
        lift
    };
    // Keep progress below the top edge when the error line needs extra space.
    let progress_shift = (lift - 57.).max(0.);
    let mut page = l
        .rect(0., -lift, l.width, l.height + lift)
        .key(format!("setup-{:?}", setup.step()));
    let headline = |y, value| {
        let size = if w >= 1500. {
            96.
        } else {
            (w / 18.).clamp(48., 68.)
        };
        l.rect(x, y, w, 2. * (size + 8.)).child(
            l.text(value, SAIRA_PREVIEW, size, size + 6., 700.)
                .w_full()
                .wrap(),
        )
    };
    let copy = |y, value| {
        l.rect(x, y, w.min(1000.), 120.).child(
            l.text(value, SAIRA, 27., 40., 400.)
                .w_full()
                .wrap()
                .color(Color::srgba(DIM)),
        )
    };
    let ink = |focused| Color::srgb(if focused { ON_ACCENT } else { TEXT });
    match setup.step() {
        SetupStep::Channels | SetupStep::Guide => {
            let Some(field) = setup.field() else {
                return el();
            };
            let (step, title, placeholder, description) = match field {
                SetupField::M3u => (
                    0,
                    text(
                        "Where do your channels come from?",
                        "Var kommer dina kanaler ifrån?",
                    ),
                    text("Enter the M3U address", "Ange M3U-adressen"),
                    text(
                        "Your TV provider gives you this as an M3U link. Zippa loads your channels from it and keeps the address on this device.",
                        "Du får den som en M3U-länk av din tv-leverantör. Zippa hämtar dina kanaler därifrån och sparar adressen på den här enheten.",
                    ),
                ),
                SetupField::Epg => (
                    1,
                    text("Add programme times?", "Vill du ha programtider?"),
                    text("Enter the XMLTV address", "Ange XMLTV-adressen"),
                    text(
                        "A guide source shows what is on now and next. You can add it later in Settings.",
                        "En guidekälla visar vad som går nu och härnäst. Du kan lägga till den senare i Inställningar.",
                    ),
                ),
            };
            for index in 0..2 {
                let color = if index == step {
                    ACCENT
                } else if index < step {
                    ACCENT_ELAPSED
                } else {
                    PLATE
                };
                page = page.child(
                    l.rect(x + index as f32 * 160., 96. + progress_shift, 150., 6.)
                        .radius(l.px(3.))
                        .fill(Color::srgb(color)),
                );
            }
            page = page
                .child(
                    l.rect(x + 338., 84. + progress_shift, 140., 30.).child(
                        l.text(
                            say!(l.language, "{} of 2", "{} av 2", step + 1),
                            SAIRA,
                            22.,
                            30.,
                            500.,
                        )
                        .color(Color::srgba(MUTE)),
                    ),
                )
                .child(headline(150. + progress_shift, title))
                .child(copy(copy_y, description));
            let filled = draft.has(field);
            let width = if filled { w - 190. } else { w };
            let focused = focus == SetupControl::Field || s.source.editor.is_some();
            let mut input = l
                .rect(x, 298., width, 96.)
                .key("setup-Field")
                .cursor(rune::Cursor::Text)
                .radius(l.px(12.))
                .fill(Color::srgb(CELL))
                .border(
                    l.px(if focused { 3. } else { 1.5 }),
                    if focused {
                        Color::srgb(ACCENT)
                    } else {
                        Color::srgba(FAINT)
                    },
                )
                .hover_border(Color::srgb(ACCENT))
                .px(l.px(32.))
                .center_y()
                .child(address(s, l, field, placeholder, 32.));
            if s.source.editor.is_none() {
                input = input
                    .pressable()
                    .role("button")
                    .on_press(|s: &mut Guide, tx: &mut Tx| s.setup_click(SetupControl::Field, tx));
            }
            page = page.child(input);
            if filled {
                let focused = focus == SetupControl::Clear;
                page = page.child(
                    control(
                        l.rect(x + width + 20., 298., 170., 96.).radius(l.px(12.)),
                        SetupControl::Clear,
                        focused,
                    )
                    .child(
                        l.text(text("Clear", "Rensa"), SAIRA, 26., 32., 600.)
                            .color(ink(focused)),
                    ),
                );
            }
        }
        SetupStep::Failed(reason) => {
            page = page
                .child(headline(
                    150.,
                    text(
                        "Couldn’t load your channels",
                        "Kunde inte läsa in dina kanaler",
                    ),
                ))
                .child(copy(300., failure_copy(reason)));
        }
        SetupStep::Found if setup.summary().is_some() => {
            let accent = Color::srgb(ACCENT);
            page = page.child(l.rect(0., 470., l.width, 2.).linear_gradient(
                90_f32.to_radians(),
                [(0., accent.alpha(0.)), (1., accent.alpha(0.6))],
            ));
            if let Some(FoundSummary::Counted {
                channels,
                groups,
                first,
            }) = setup.summary()
            {
                let size = (300. - (lift - 143.).max(0.) / 0.848)
                    .min((w - 120.) / (channels.to_string().len() as f32 * 0.72));
                let mut count = l.text(channels.to_string(), SAIRA_NUMBER, size, size, 250.);
                if !still {
                    let total = *channels;
                    count = count
                        .key(format!("setup-count-{:?}", setup.summary_generation()))
                        .live_text(&s.count_text)
                        .on_mount(move |s: &mut Guide, tx| s.start_count(total, tx));
                }
                page = page.child(
                    l.rect(x, 170. + (300. - size) * 0.848, w, size)
                        .child(count),
                );
                let line = found_line(*channels, *groups, l.language);
                let size = 56_f32.min((w - 10.) / (line.chars().count() as f32 * 0.53));
                page = page.child(l.rect(x + 10., 500., w - 10., 70.).child(l.text(
                    line,
                    SAIRA_TITLE,
                    size,
                    68.,
                    650.,
                )));
                let mut names = l
                    .rect(x + 10., 590., w - 10., 40.)
                    .flex_wrap()
                    .gap(l.px(34.))
                    .clip_soft(0.);
                for (name, n) in first {
                    names = names.child(
                        el().gap(l.px(8.))
                            .child(
                                l.text(
                                    group_name(name, l.language).to_owned(),
                                    SAIRA,
                                    26.,
                                    36.,
                                    600.,
                                )
                                .max_w(l.px(280.))
                                .truncate()
                                .color(Color::srgba(DIM)),
                            )
                            .child(
                                l.text(n.to_string(), SAIRA, 26., 36., 400.)
                                    .color(Color::srgba(MUTE)),
                            ),
                    );
                }
                if *groups > first.len() {
                    names = names.child(
                        l.text(
                            say!(
                                l.language,
                                "and {} more",
                                "och {} till",
                                groups - first.len()
                            ),
                            SAIRA,
                            26.,
                            36.,
                            400.,
                        )
                        .color(Color::srgba(MUTE)),
                    );
                }
                page = page.child(names);
            } else {
                page = page.child(headline(
                    330.,
                    text("Your channels are ready", "Dina kanaler är klara"),
                ));
            }
        }
        _ => {
            let accent = Color::srgb(ACCENT);
            let sweep = l
                .rect(0., 470., 640., 2.)
                .key("setup-sweep")
                .linear_gradient(
                    90_f32.to_radians(),
                    [
                        (0., accent.alpha(0.)),
                        (0.5, accent),
                        (1., accent.alpha(0.)),
                    ],
                )
                .looping(
                    LoopSpec::slide(1.6, [-1., 0.], [l.width / 640., 0.]).easing(Easing::LINEAR),
                );
            let detail = text(
                "Zippa is reading your channel source for the first time. Large lists can take a minute.",
                "Zippa läser din kanalkälla för första gången. Långa listor kan ta en minut.",
            );
            page = page
                .child(headline(
                    330.,
                    text("Loading your channels", "Läser in dina kanaler"),
                ))
                .child(copy(520., detail))
                .child(sweep);
        }
    }
    if let Some(message) = setup.message() {
        page = page.child(
            l.rect(x, if setup.field().is_some() { 412. } else { 510. }, w, 40.)
                .child(
                    l.text(message_copy(message), SAIRA, 24., 32., 500.)
                        .color(Color::srgb(ERROR))
                        .wrap(),
                ),
        );
    }
    if action_y > 0. {
        let mut row = l
            .rect(
                x + if setup.step() == SetupStep::Found {
                    10.
                } else {
                    0.
                },
                action_y,
                w,
                62.,
            )
            .gap(l.px(18.));
        for &action in setup.rows(draft)[1] {
            let focused = focus == action;
            let button = control(
                el().h_full().px(l.px(30.)).radius(l.px(31.)),
                action,
                focused,
            )
            .child(
                l.text(action_label(action, ready), SAIRA, 24., 32., 600.)
                    .color(ink(focused)),
            );
            row = row.child(if setup.step() == SetupStep::Found && !ready {
                button.opacity(0.6)
            } else {
                button
            });
        }
        page = page.child(row.key("setup-actions"));
    }
    l.place(
        el().w_full()
            .h_full()
            .fill(Color::srgb(INK))
            .child(
                l.rect(l.width - 240., 27., 200., 62.)
                    .center_y()
                    .justify_end()
                    .child(l.text(clock_time(s.now.to_utc()), SAIRA_CLOCK, 30., 30., 600.)),
            )
            .child(page),
    )
}
const fn action_label(control: SetupControl, guide_ready: bool) -> Text {
    match control {
        SetupControl::Next => text("Next", "Nästa"),
        SetupControl::Skip => text("Skip for now", "Hoppa över"),
        SetupControl::Load => text("Load channels", "Hämta kanaler"),
        SetupControl::TryAgain => TRY_AGAIN,
        SetupControl::ChangeSources => text("Change sources", "Ändra källor"),
        SetupControl::OpenGuide if guide_ready => text("Open the guide", "Öppna guiden"),
        SetupControl::OpenGuide => text("Finishing the guide…", "Gör klart guiden…"),
        SetupControl::Field | SetupControl::Clear => text("", ""),
    }
}
fn found_line(channel_count: u64, group_count: usize, language: Language) -> String {
    let channels = if channel_count == 1 {
        text("channel", "kanal")
    } else {
        text("channels", "kanaler")
    };
    let groups = if group_count == 1 {
        text("group", "grupp")
    } else {
        text("groups", "grupper")
    };
    let (channels, groups) = (channels.get(language), groups.get(language));
    say!(
        language,
        "{channels} in {group_count} {groups}",
        "{channels} i {group_count} {groups}"
    )
}
const fn failure_copy(reason: FailureReason) -> Text {
    match reason {
        FailureReason::Unreachable => text(
            "Zippa couldn’t reach the channel source. Check the address and this TV’s network connection.",
            "Zippa kunde inte nå kanalkällan. Kontrollera adressen och tv:ns nätverksanslutning.",
        ),
        FailureReason::Interrupted => text(
            "The download stopped before it finished. Try again in a moment.",
            "Hämtningen avbröts innan den var klar. Försök igen om en stund.",
        ),
        FailureReason::Refused => text(
            "The channel source refused the request. Check the address with your TV provider.",
            "Kanalkällan nekade åtkomst. Kontrollera adressen med din tv-leverantör.",
        ),
        FailureReason::TimedOut => text(
            "The channel source took too long to answer. Try again in a moment.",
            "Kanalkällan svarade inte i tid. Försök igen om en stund.",
        ),
        FailureReason::NotChannelList => text(
            "The address didn’t return an M3U channel list. Check that it is the M3U link from your provider.",
            "Adressen gav ingen kanallista i M3U-format. Kontrollera att det är M3U-länken från din leverantör.",
        ),
        FailureReason::NoChannels => text(
            "The channel list has no channels Zippa can play.",
            "Kanallistan har inga kanaler som Zippa kan spela.",
        ),
        FailureReason::TooLarge => text(
            "The channel list is too large for this TV.",
            "Kanallistan är för stor för den här tv:n.",
        ),
        FailureReason::Storage => text(
            "Zippa couldn’t store the channels on this TV. Try again, or restart the TV if it keeps happening.",
            "Zippa kunde inte spara kanalerna på tv:n. Försök igen, eller starta om tv:n om det fortsätter.",
        ),
    }
}
const fn message_copy(message: SetupMessage) -> Text {
    match message {
        SetupMessage::InvalidM3u | SetupMessage::InvalidEpg => text(
            "Enter a full web address that starts with http:// or https://.",
            "Ange en fullständig webbadress som börjar med http:// eller https://.",
        ),
        SetupMessage::SaveFailed => text(
            "Couldn’t save the sources. Try again.",
            "Kunde inte spara källorna. Försök igen.",
        ),
        SetupMessage::KeyboardUnavailable => text(
            "Couldn’t open the keyboard.",
            "Kunde inte öppna tangentbordet.",
        ),
        SetupMessage::SavedAddressesUnavailable => text(
            "Couldn’t read the saved addresses. Enter them again.",
            "Kunde inte läsa de sparade adresserna. Ange dem igen.",
        ),
        SetupMessage::RetryUnavailable => text(
            "Couldn’t start loading. Try again.",
            "Kunde inte börja hämta. Försök igen.",
        ),
        SetupMessage::DraftUnavailable => text(
            "Couldn’t open the address editor.",
            "Kunde inte öppna adressfältet.",
        ),
    }
}
