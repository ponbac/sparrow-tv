//! Same tab positions on every page. The underline follows the page and the fill follows focus.
use super::*;
use rune::{Color, Tx, col, el, row};
use sparrow_guide_session::FormFactor;
use sparrow_tv_guide::{
    guide_screen::{ScreenFocus, ToolbarFocus},
    home::{HomeFocus, HomeTab},
    interests::Interests,
};

const TAB: f32 = 48.;

pub(crate) fn fits_update(s: &Guide) -> bool {
    !s.layout.compact_pocket() && page::canvas(s.layout).width >= 1280.
}

const fn tab_name(tab: HomeTab) -> Text {
    match tab {
        HomeTab::Home => HOME,
        HomeTab::Guide => GUIDE,
        HomeTab::Search => SEARCH,
        HomeTab::Interests => home::INTERESTS,
        HomeTab::Sources => SETTINGS,
    }
}

/// Channel navigation leaves the tabs unchanged on most frames.
pub(super) fn guide(s: &Guide, still: bool) -> El {
    let l = page::canvas(s.layout);
    let focus = match s.screen.focus() {
        ScreenFocus::Toolbar(target) if !s.playback.dock_focus => Some(target),
        _ => None,
    };
    let version = (
        (
            focus,
            s.screen.home_toolbar_visible(),
            s.band.refresh,
            still,
        ),
        (
            s.update.toolbar_pill_label(l.language),
            s.update.shows_indicator(),
            l.memo_key(),
        ),
        (
            s.now.timestamp().div_euclid(60),
            s.now.offset().local_minus_utc(),
            s.minute_turn.is_some(),
        ),
    );
    rune::memo("toolbar-memo", version, || {
        l.place(tabs(s, l, HomeTab::Guide, "guide", focus, still).instant_changes())
    })
}

pub(super) fn render(s: &Guide, l: Layout, open: HomeTab) -> El {
    let (prefix, focus) = match open {
        HomeTab::Search => ("search", s.search.tab.map(Into::into)),
        _ => (
            "home",
            match s.home.state.focus() {
                HomeFocus::Tab(tab) if s.interests().is_none_or(Interests::on_tabs) => {
                    Some(tab.into())
                }
                _ => None,
            },
        ),
    };
    tabs(s, l, open, prefix, focus, true)
}

fn tabs(
    s: &Guide,
    l: Layout,
    open: HomeTab,
    prefix: &str,
    focus: Option<ToolbarFocus>,
    still: bool,
) -> El {
    let focus = focus.filter(|_| l.focus_visible);
    let compact = l.width < 900.;
    let pocket = l.width <= 700.;
    let height = if pocket { 66. } else { TAB };
    let mut bar = el()
        .w_full()
        .h(l.px(height))
        .key(format!("{prefix}-tabs"))
        .center_y()
        .gap(l.px(if compact { 2. } else { 8. }));
    for tab in s.screen.tabs() {
        let active = focus == Some(tab.into());
        let ink = Color::srgb(if active { ON_ACCENT } else { TEXT });
        let layout = if pocket {
            col().w(0.).grow(1.).gap(l.px(2.)).radius(l.px(14.))
        } else {
            row()
                .px(l.px(if compact { 12. } else { 18. }))
                .gap(l.px(8.))
                .radius(l.px(TAB / 2.))
        };
        let mut button = layout
            .key(format!("{prefix}-tab-{tab:?}"))
            .role("button")
            .label(tab_name(tab).get(l.language))
            .h(l.px(height))
            .center()
            .pressable()
            .on_press(move |s: &mut Guide, tx: &mut Tx| s.press_tab(tab, tx));
        button = if active {
            button.fill(Color::srgb(ACCENT))
        } else if tab == open {
            button.child(
                el().absolute(0., l.px(height - 3.))
                    .w_full()
                    .h(l.px(3.))
                    .radius(l.px(1.5))
                    .fill(Color::srgb(ACCENT)),
            )
        } else {
            button.control_hover()
        };

        if !compact || pocket {
            let tint = if tab == open && !active {
                Color::srgb(ACCENT)
            } else {
                ink
            };
            button = button.child(match tab {
                HomeTab::Home => l.icon(&icons::HOME, 22., tint),
                HomeTab::Guide => l.icon(&icons::NOW, 22., tint),
                HomeTab::Search => l.icon(&icons::SEARCH, 22., tint),
                HomeTab::Interests => l.icon(&icons::STAR, 22., tint),
                HomeTab::Sources => sources_mark::render(l, tint, s.band.refresh, still),
            });
        }
        let size = if !compact && s.form == FormFactor::Desktop {
            24.
        } else {
            20.
        };
        button = button.child(l.text(tab_name(tab), SAIRA, size, 26., 600.).color(ink));
        if tab == HomeTab::Sources
            && s.update.shows_indicator()
            && !(open == HomeTab::Guide && fits_update(s))
        {
            let dot = Color::srgb(if active { ON_ACCENT } else { ACCENT });
            let mark = el().size(l.px(9.), l.px(9.)).radius(l.px(4.5)).fill(dot);
            button = button.child(mark.absolute(l.px(6.), l.px(6.)));
        }
        bar = bar.child(button);
        if tab == HomeTab::Search && !pocket {
            bar = bar.child(el().grow(1.));
            if open == HomeTab::Guide
                && fits_update(s)
                && let Some(label) = s.update.toolbar_pill_label(l.language)
            {
                bar = bar.child(update(l, label, focus == Some(ToolbarFocus::Update)));
            }
        }
    }
    // On an upright phone the tabs need all of the width.
    if l.width > 700. {
        bar = bar.child(el().pl(l.px(14.)).child(minute::clock(s, l, 24.)));
    }
    el().w_full()
        .h(l.px(page::HEAD))
        .px(l.px(page::gutter(l)))
        .center_y()
        .child(bar)
}

fn update(l: Layout, label: String, active: bool) -> El {
    let ink = Color::srgb(if active { ON_ACCENT } else { ACCENT });
    let mut pill = el()
        .key("update-open")
        .radius(l.px(24.))
        .pressable()
        .on_press(|s: &mut Guide, tx: &mut Tx| {
            s.activate_control(ScreenFocus::Toolbar(ToolbarFocus::Update), tx);
        })
        .size(l.px(184.), l.px(48.))
        .center()
        .px(l.px(14.))
        .gap(l.px(8.));
    pill = if active {
        pill.fill(Color::srgb(ACCENT))
    } else {
        pill.fill(l.surface(CELL))
            .border(l.px(1.), Color::srgba(HOVER_EDGE))
            .control_hover()
    };
    pill.child(l.icon(&sources_mark::UPDATE, 18., ink)).child(
        l.text(label, SAIRA, 19., 26., 600.)
            .shrink()
            .truncate()
            .color(ink),
    )
}
