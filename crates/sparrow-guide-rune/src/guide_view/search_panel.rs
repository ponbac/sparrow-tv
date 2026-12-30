//! The Search page: the field and the groups with matches beside the results.

use super::{
    ACCENT, ACCENT_ELAPSED, Backdrop, CELL, CELL_ELAPSED, ControlStyle, DIM, FAINT, INK, Layout,
    MUTE, ON_ACCENT, ON_ACCENT_DIM, PLATE, SAIRA, SAIRA_NOTICE, SAIRA_TITLE, TEXT, TRY_AGAIN, WASH,
    board::{minutes_left_label, quality_tags},
    channel_icon::{Plate, plate},
    clock_time, group_name, icons,
    layout::{BAND_TOP, GUTTER, Words},
    navigation, page, programme_title, short_date,
};
use crate::Guide;
use chrono::{DateTime, FixedOffset, Local, TimeDelta};
use rune::{Color, El, ScrollSpec, col, el, row};
use sparrow_core::{ChannelIcon, GuideProgramme, GuideSearchScope, GuideSearchSection};
use sparrow_guide_session::{
    FormFactor,
    search_flow::{SearchFlow, SearchFocus},
};
use sparrow_language::{Language, Text, say, text};
use sparrow_tv_guide::{
    search::{SearchLine, SearchRow, SearchStatus},
    time::{Day, elapsed_fraction, minutes_left},
};
use std::{borrow::Cow, ops::Range};

/// Narrower pages put the groups in a row above the results.
const COLUMNS_MIN: f32 = 1100.;
const FIELD_HEIGHT: f32 = 58.;
const RAIL_ROW: f32 = 54.;
const ROW_HEIGHT: f32 = 78.;
const STACKED_ROW_HEIGHT: f32 = 92.;
const ROW_GAP: f32 = 4.;
const MORE_HEIGHT: f32 = 50.;
const HEADING_HEIGHT: f32 = 50.;
const FOLD_HEIGHT: f32 = 84.;
const TITLE_HEIGHT: f32 = 92.;
const CHIP_HEIGHT: f32 = 50.;

/// Whether the page has room only for one column.
pub(crate) fn stacked(layout: Layout) -> bool {
    layout.m.safe[2] < COLUMNS_MIN
}

/// The Channel Icons of the visible lines.
pub(crate) fn visible_icons(flow: &SearchFlow, visible: Range<usize>) -> Vec<&str> {
    let state = flow.state();
    state
        .lines()
        .iter()
        .take(visible.end)
        .skip(visible.start)
        .filter_map(|line| match line {
            SearchLine::Row(index) => state.rows()[*index].channel().icon(),
            _ => None,
        })
        .map(ChannelIcon::as_str)
        .collect()
}

pub(crate) fn render(s: &Guide, keyboard: f32) -> El {
    let l = page::canvas(s.layout);
    let page = el()
        .key("search-page")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .fill(Color::srgb(INK))
        .on_backdrop_press(|_: &mut Guide| {});
    let height = l.height - s.layout.px(keyboard) / l.unit;
    let content = if stacked(s.layout) {
        stacked_page(s, l, height)
    } else {
        columns_page(s, l, height)
    };
    page.child(l.place(
        content.child(
            navigation::render(s, l, sparrow_tv_guide::home::HomeTab::Search).absolute(0., 0.),
        ),
    ))
}

fn columns_page(s: &Guide, l: Layout, height: f32) -> El {
    let rail = (l.width * 0.30).clamp(420., 520.);
    let x = GUTTER + rail + page::GAP;
    let below = BAND_TOP + FIELD_HEIGHT + page::GAP;
    let flow = &s.search.flow;
    let mut groups = col()
        .key("search-groups")
        .absolute(l.px(GUTTER), l.px(below))
        .size(l.px(rail), l.px((height - below).max(0.)))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .clip_soft(0.)
        .gap(l.px(ROW_GAP))
        .pb(l.px(page::GAP));
    groups = groups.children(flow.scopes().map(|scope| {
        let inset = if matches!(scope, GuideSearchScope::Group(_)) {
            24.
        } else {
            0.
        };
        el().w_full().pl(l.px(inset)).child(
            scope_control(s, l, scope)
                .w_full()
                .h(l.px(RAIL_ROW))
                .px(l.px(16.))
                .radius(l.px(8.)),
        )
    }));
    groups = groups.children(recents(s, l));
    el().w_full()
        .h_full()
        .child(head(s, l, GUTTER, rail))
        .child(groups)
        .child(results(
            s,
            l,
            [x, BAND_TOP, l.width - x - GUTTER, height - BAND_TOP],
        ))
}

fn stacked_page(s: &Guide, l: Layout, height: f32) -> El {
    let width = l.width - 2. * page::gutter(l);
    let mut page = el()
        .w_full()
        .h_full()
        .child(head(s, l, page::gutter(l), width));
    let mut top = BAND_TOP + FIELD_HEIGHT + 14.;
    let flow = &s.search.flow;
    if flow.scopes().next().is_some() {
        page = page.child(
            row()
                .key("search-groups")
                .absolute(0., l.px(top))
                .size(l.px(l.width), l.px(CHIP_HEIGHT))
                .scroll_x()
                .scroll_x_wheel(true)
                .clip_soft(0.)
                .gap(l.px(8.))
                .px(l.px(page::gutter(l)))
                .children(flow.scopes().map(|scope| {
                    scope_control(s, l, scope)
                        .h(l.px(CHIP_HEIGHT))
                        .max_w(l.px(width))
                        .px(l.px(18.))
                        .radius(l.px(CHIP_HEIGHT / 2.))
                })),
        );
        top += CHIP_HEIGHT + 10.;
    }
    let area = [page::gutter(l), top, width, (height - top).max(0.)];
    if !flow.recent().is_empty() {
        return page.child(
            col()
                .key("search-groups")
                .absolute(l.px(area[0]), l.px(area[1]))
                .size(l.px(area[2]), l.px(area[3]))
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .clip_soft(0.)
                .gap(l.px(ROW_GAP))
                .children(recents(s, l)),
        );
    }
    page.child(results(s, l, area))
}

/// The way back for a pointer, then the field. A remote has its own Back.
fn head(s: &Guide, l: Layout, x: f32, width: f32) -> El {
    let back = if s.form == FormFactor::Television {
        0.
    } else {
        FIELD_HEIGHT + 10.
    };
    let mut head = l.rect(x, BAND_TOP, width, FIELD_HEIGHT);
    if back > 0. {
        head = head.child(
            l.rect(0., 0., FIELD_HEIGHT, FIELD_HEIGHT)
                .key("search-close")
                .role("button")
                .label(text("Close search", "Stäng sökningen").get(l.language))
                .radius(l.px(FIELD_HEIGHT / 2.))
                .center()
                .fill(Color::srgb(CELL))
                .control_hover()
                .pressable()
                .on_press(Guide::dismiss_search)
                .child(l.icon(&icons::CHEVRON_LEFT, 26., Color::srgb(TEXT))),
        );
    }
    head.child(field(s, l, back, width - back))
}

fn field(s: &Guide, l: Layout, x: f32, width: f32) -> El {
    const TEXT_LEFT: f32 = 54.;
    const CLEAR: f32 = 50.;
    let flow = &s.search.flow;
    let focused = s.search.tab.is_none() && flow.focus() == SearchFocus::Field;
    let mut field = l
        .rect(x, 0., width, FIELD_HEIGHT)
        .radius(l.px(FIELD_HEIGHT / 2.))
        .fill(Color::srgb(CELL))
        .border(
            l.px(if focused { 3. } else { 2. }),
            if focused {
                Color::srgb(ACCENT)
            } else {
                Color::srgba(FAINT)
            },
        )
        .pressable()
        .cursor(rune::Cursor::Text)
        .hover_border(Color::srgba(super::HOVER_EDGE))
        .on_press(|s: &mut Guide, tx: &mut rune::Tx| s.search_press(SearchFocus::Field, tx))
        .child(
            l.icon(&icons::SEARCH, 22., Color::srgba(DIM))
                .absolute(l.px(20.), l.px((FIELD_HEIGHT - 22.) / 2.)),
        )
        .child(
            l.text_field(
                &s.search.editor,
                text("Search channels and programmes", "Sök kanaler och program"),
                21.,
                28.,
            )
            .input_mode(rune::InputMode::Search)
            .key("search-input")
            .absolute(l.px(TEXT_LEFT), l.px((FIELD_HEIGHT - 28.) / 2.))
            .w(l.px((width - TEXT_LEFT - CLEAR).max(1.)))
            .on_edit(|s: &mut Guide| &mut s.search.editor)
            .on_input_change(Guide::search_changed)
            .on_input_key(Guide::search_key)
            .on_focus_change(|s: &mut Guide, focused, tx| {
                if focused
                    && (s.search.tab.is_some() || s.search.flow.focus() != SearchFocus::Field)
                {
                    s.search_action(SearchFocus::Field, tx);
                }
            }),
        );
    if !flow.term().is_empty() {
        let focused = shown_focus(s) == Some(SearchFocus::Clear);
        field = field.child(
            action(
                s,
                l.rect(width - CLEAR, 8., 42., 42.)
                    .radius(l.px(21.))
                    .center()
                    .label(text("Clear search", "Rensa sökningen").get(l.language)),
                SearchFocus::Clear,
            )
            .child(l.icon(&icons::CLOSE, 20., supporting(focused))),
        );
    }
    field
}

/// The focus that a key moved. A pointer hides it.
fn shown_focus(s: &Guide) -> Option<SearchFocus> {
    (s.layout.focus_visible && s.search.tab.is_none()).then(|| s.search.flow.focus())
}

fn action(s: &Guide, e: El, target: SearchFocus) -> El {
    let e = e
        .key(focus_key(target))
        .on_press(move |s: &mut Guide, tx: &mut rune::Tx| s.search_press(target, tx))
        .pressable();
    if shown_focus(s) == Some(target) {
        e.fill(Color::srgb(ACCENT))
    } else {
        e.control_hover()
    }
}

pub(crate) fn focus_key(target: SearchFocus) -> String {
    format!("search-{target:?}")
}

fn ink(focused: bool) -> Color {
    Color::srgb(if focused { ON_ACCENT } else { TEXT })
}

fn supporting(focused: bool) -> Color {
    Color::srgba(if focused { ON_ACCENT_DIM } else { DIM })
}

/// One group choice and its number of matches.
fn scope_control(s: &Guide, l: Layout, scope: GuideSearchScope) -> El {
    let flow = &s.search.flow;
    let state = flow.state();
    let (label, count) = match scope {
        GuideSearchScope::Overview => (
            text("Your groups", "Dina grupper").get(l.language),
            state.own_count(),
        ),
        GuideSearchScope::Hidden => (
            text("Hidden groups", "Dolda grupper").get(l.language),
            state.hidden_count(),
        ),
        GuideSearchScope::Group(id) => state.hidden_group(id).map_or(("", 0), |group| {
            (group_name(group.name(), l.language), group.count)
        }),
    };
    let target = SearchFocus::Scope(scope);
    let focused = shown_focus(s) == Some(target);
    let selected = state.scope() == scope;
    let mut base = row()
        .center_y()
        .gap(l.px(12.))
        .fill(Color::srgb(if selected {
            WASH
        } else if stacked(s.layout) {
            CELL
        } else {
            INK
        }));
    let icon = match scope {
        GuideSearchScope::Overview => Some(&icons::NOW),
        GuideSearchScope::Hidden => Some(&icons::HIDDEN),
        GuideSearchScope::Group(_) => None,
    };
    if let Some(icon) = icon {
        base = base.child(l.icon(icon, 22., ink(focused)));
    }
    let weight = if matches!(scope, GuideSearchScope::Group(_)) {
        500.
    } else {
        650.
    };
    action(s, base, target)
        .child(
            l.text(label.to_owned(), SAIRA, 20., 28., weight)
                .color(ink(focused))
                .grow(1.)
                .shrink()
                .truncate(),
        )
        .child(
            l.text(count.to_string(), SAIRA, 19., 28., 500.)
                .color(supporting(focused)),
        )
}

fn recents(s: &Guide, l: Layout) -> Vec<El> {
    let recent = s.search.flow.recent();
    if recent.is_empty() {
        return Vec::new();
    }
    let entry = |target, label: String, weight, dim: bool| {
        let focused = shown_focus(s) == Some(target);
        action(
            s,
            row()
                .w_full()
                .h(l.px(RAIL_ROW))
                .center_y()
                .px(l.px(16.))
                .radius(l.px(8.)),
            target,
        )
        .child(
            l.text(label, SAIRA, 20., 28., weight)
                .color(if dim {
                    supporting(focused)
                } else {
                    ink(focused)
                })
                .shrink()
                .truncate(),
        )
    };
    std::iter::once(heading(
        l,
        text("Recent searches", "Senaste sökningar"),
        None,
    ))
    .chain(
        recent.iter().enumerate().map(|(index, search)| {
            entry(SearchFocus::Recent(index), search.to_string(), 600., false)
        }),
    )
    .chain(std::iter::once(entry(
        SearchFocus::ClearRecent,
        text("Clear recent searches", "Rensa senaste sökningar")
            .get(l.language)
            .to_owned(),
        500.,
        true,
    )))
    .collect()
}

fn heading(l: Layout, label: impl Words, count: Option<usize>) -> El {
    let mut heading = row()
        .w_full()
        .h(l.px(HEADING_HEIGHT))
        .center_y()
        .radius(l.px(10.))
        .fill(Color::srgb(CELL_ELAPSED))
        .gap(l.px(12.))
        .px(l.px(16.))
        .child(
            l.text(label, SAIRA_TITLE, 26., 32., 650.)
                .shrink()
                .truncate(),
        );
    if let Some(count) = count {
        heading = heading.child(
            l.text(count.to_string(), SAIRA, 21., 28., 600.)
                .color(Color::srgba(MUTE)),
        );
    }
    heading
}

fn title(l: Layout, title: impl Words, detail: impl Words) -> El {
    col()
        .shrink()
        .grow(1.)
        .gap(l.px(2.))
        .child(
            l.text(title, SAIRA_TITLE, 34., 40., 700.)
                .shrink()
                .truncate(),
        )
        .child(
            l.text(detail, SAIRA, 18., 24., 400.)
                .color(Color::srgba(DIM))
                .shrink()
                .truncate(),
        )
}

fn results(s: &Guide, l: Layout, [x, y, w, h]: [f32; 4]) -> El {
    let flow = &s.search.flow;
    let state = flow.state();
    let mut area = l.rect(x, y, w, h);
    if state.status() != SearchStatus::Ready {
        return area.child(notice(s, l, w, h));
    }
    let mut top = 0.;
    if let Some(name) = flow.listed_group() {
        let button = 190.;
        let focused = shown_focus(s) == Some(SearchFocus::ShowGroup);
        area = area.child(
            l.rect(16., 0., w - 16., TITLE_HEIGHT)
                .center_y()
                .gap(l.px(20.))
                .child(title(
                    l,
                    group_name(&name, l.language).to_owned(),
                    text("Hidden from your guide", "Dold i din guide"),
                ))
                .child(
                    action(
                        s,
                        el().size(l.px(button), l.px(CHIP_HEIGHT))
                            .center()
                            .radius(l.px(CHIP_HEIGHT / 2.))
                            .fill(Color::srgb(PLATE)),
                        SearchFocus::ShowGroup,
                    )
                    .child(
                        l.text(
                            text("Show in guide", "Visa i guiden"),
                            SAIRA,
                            20.,
                            28.,
                            600.,
                        )
                        .color(ink(focused)),
                    ),
                ),
        );
        top = TITLE_HEIGHT;
    }
    let narrow = stacked(s.layout);
    let list = col()
        .absolute(0., l.px(top))
        .size(l.px(w), l.px((h - top).max(0.)))
        .key("search-results")
        .clip_soft(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(l.px(24.))
        .scroll_margin(l.px(HEADING_HEIGHT))
        // At the top, new results show from their first line.
        .scroll_anchor_off_top()
        .child(
            col()
                .key("search-lines")
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    state.lines().len(),
                    l.px(ROW_HEIGHT + ROW_GAP),
                    |s: &Guide, index| line_key(s, index),
                    move |s: &Guide, index| line(s, l, index),
                )
                .virtual_row_heights(move |s: &Guide, index| {
                    s.search
                        .flow
                        .state()
                        .lines()
                        .get(index)
                        .map(|line| l.px(line_height(*line, narrow)))
                })
                .on_visible_rows(|s: &mut Guide, lines| {
                    s.search_seen(lines);
                    false
                })
                .pb(l.px(page::GAP)),
        );
    let (list, marker) =
        page::scroll_marker(l, "search-results", list, top, 8., w + page::gutter(l) / 2.);
    area.child(list).child(marker)
}

fn line_key(s: &Guide, index: usize) -> Cow<'_, str> {
    let flow = &s.search.flow;
    let Some(line) = flow.state().lines().get(index) else {
        return "search-end".into();
    };
    flow.target(*line)
        .map_or_else(|| format!("search-line-{line:?}"), focus_key)
        .into()
}

fn line_height(line: SearchLine, narrow: bool) -> f32 {
    match line {
        SearchLine::NothingInOwnGroups => TITLE_HEIGHT,
        SearchLine::Section(_) | SearchLine::Group(_) => HEADING_HEIGHT,
        SearchLine::Fold => FOLD_HEIGHT,
        SearchLine::Row(_) if narrow => STACKED_ROW_HEIGHT + ROW_GAP,
        SearchLine::Row(_) => ROW_HEIGHT + ROW_GAP,
        SearchLine::GroupMore(_) => MORE_HEIGHT + ROW_GAP,
    }
}

fn line(s: &Guide, l: Layout, index: usize) -> El {
    let state = s.search.flow.state();
    let Some(line) = state.lines().get(index) else {
        return el();
    };
    match *line {
        SearchLine::NothingInOwnGroups => el()
            .w_full()
            .h(l.px(TITLE_HEIGHT))
            .center_y()
            .px(l.px(16.))
            .child(title(
                l,
                text("Nothing in your groups", "Inget i dina grupper"),
                hidden_tally(
                    state.hidden_count(),
                    state.hidden_groups().len(),
                    l.language,
                ),
            )),
        SearchLine::Section(section) => heading(l, section_title(section), None),
        SearchLine::Fold => col()
            .w_full()
            .h(l.px(FOLD_HEIGHT))
            .child(
                el().w_full()
                    .h(l.px(22.))
                    .items_end()
                    .child(el().w_full().h(l.px(2.)).fill(Color::srgba(FAINT))),
            )
            .child(
                el().w_full()
                    .h(l.px(FOLD_HEIGHT - 22.))
                    .items_end()
                    .px(l.px(16.))
                    .pb(l.px(6.))
                    .child(l.text(
                        say!(
                            l.language,
                            "{} more in hidden groups",
                            "{} till i dolda grupper",
                            state.hidden_count()
                        ),
                        SAIRA_NOTICE,
                        24.,
                        32.,
                        650.,
                    )),
            ),
        SearchLine::Group(id) => state.hidden_group(id).map_or_else(el, |group| {
            heading(
                l,
                group_name(group.name(), l.language).to_owned(),
                Some(group.count),
            )
        }),
        SearchLine::Row(index) => {
            el().w_full()
                .pb(l.px(ROW_GAP))
                .child(result(s, l, &state.rows()[index]))
        }
        SearchLine::GroupMore(id) => state.hidden_group(id).map_or_else(el, |group| {
            let target = SearchFocus::GroupMore(id);
            let focused = shown_focus(s) == Some(target);
            el().w_full().pb(l.px(ROW_GAP)).child(
                action(
                    s,
                    row()
                        .w_full()
                        .h(l.px(MORE_HEIGHT))
                        .center_y()
                        .px(l.px(16.))
                        .radius(l.px(8.)),
                    target,
                )
                .child(
                    l.text(
                        say!(
                            l.language,
                            "All {} in {}",
                            "Alla {} i {}",
                            group.count,
                            group_name(group.name(), l.language)
                        ),
                        SAIRA,
                        19.,
                        26.,
                        600.,
                    )
                    .color(if focused {
                        ink(true)
                    } else {
                        Color::srgb(ACCENT)
                    })
                    .shrink()
                    .truncate(),
                ),
            )
        }),
    }
}

const fn section_title(section: GuideSearchSection) -> Text {
    match section {
        GuideSearchSection::Channels => text("Channels", "Kanaler"),
        GuideSearchSection::OnNow => text("On now", "Just nu"),
        GuideSearchSection::Later => text("Later", "Senare"),
        GuideSearchSection::GroupChannels => text(
            "Channels in matching groups",
            "Kanaler i grupper som matchar",
        ),
    }
}

fn hidden_tally(count: usize, groups: usize, language: Language) -> String {
    let matches = if count == 1 {
        text("match", "träff")
    } else {
        text("matches", "träffar")
    };
    let hidden = if groups == 1 {
        text("hidden group", "dold grupp")
    } else {
        text("hidden groups", "dolda grupper")
    };
    let (matches, hidden) = (matches.get(language), hidden.get(language));
    say!(
        language,
        "{count} {matches} in {groups} {hidden}",
        "{count} {matches} i {groups} {hidden}"
    )
}

fn result(s: &Guide, l: Layout, hit: &SearchRow) -> El {
    let target = SearchFocus::Row(hit.id());
    let focused = shown_focus(s) == Some(target);
    let narrow = stacked(s.layout);
    let height = if narrow {
        STACKED_ROW_HEIGHT
    } else {
        ROW_HEIGHT
    };
    let now = s.now.to_utc();
    let programme = hit
        .programme()
        .filter(|programme| programme.ends_at() > now);
    let on_now = programme.filter(|programme| programme.starts_at() <= now);
    let marker = s
        .marker
        .as_ref()
        .filter(|marker| hit.channel().id() == &marker.channel);
    let (base, elapsed) = marker.map_or((CELL, CELL_ELAPSED), |m| (m.base, m.elapsed));
    let mut item = action(
        s,
        el().w_full()
            .h(l.px(height))
            .center_y()
            .radius(l.px(8.))
            .clip_rounded(l.px(8.))
            .pl(l.px(12.))
            .pr(l.px(20.))
            .gap(l.px(16.))
            .fill(Color::srgb(base)),
        target,
    );
    if let Some(programme) = on_now {
        item = item.child(
            el().absolute(0., 0.)
                .w_frac(elapsed_fraction(programme, now) as f32)
                .h_full()
                .fill(Color::srgb(if focused { ACCENT_ELAPSED } else { elapsed })),
        );
    }
    if let Some(marker) = marker {
        item = item.child(l.rect(0., 0., 5., height).fill(Color::srgb(marker.edge)));
    }
    let icon = hit
        .channel()
        .icon()
        .and_then(|location| s.icons.get(location));
    let number = hit.channel().number();
    let programme_text = programme.map(programme_title);
    let mut lead = row().center_y().gap(l.px(12.)).shrink();
    let mut detail = row().center_y().gap(l.px(12.)).shrink();
    let strong = |text: &str| {
        l.text(text.to_owned(), SAIRA_TITLE, 26., 30., 650.)
            .color(ink(focused))
            .shrink()
            .truncate()
    };
    let quiet = |text: &str| {
        l.text(text.to_owned(), SAIRA, 18., 24., 400.)
            .color(supporting(focused))
            .shrink()
            .truncate()
    };
    if hit.matches_programme() {
        lead = lead.child(strong(
            programme_text
                .as_deref()
                .unwrap_or(text("Just ended", "Slutade nyss").get(l.language)),
        ));
        detail = detail.child(quiet(hit.channel_title()));
    } else {
        lead = lead
            .child(strong(hit.channel_title()))
            .children(quality_tags(l, hit.variants(), hit.channel(), focused));
        detail = detail.children(programme_text.as_deref().map(quiet));
    }
    let mut time = programme.map(|programme| {
        l.text(when(programme, s.now, l.language), SAIRA, 18., 24., 400.)
            .color(supporting(focused))
    });
    if narrow {
        detail = detail.child(el().grow(1.)).children(time.take());
    }
    let mut item = item
        .child(plate(l, Plate::Search, number, focused, icon))
        .child(
            col()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .gap(l.px(4.))
                .child(lead.w_full())
                .child(detail.w_full()),
        );
    if !narrow && !hit.is_hidden() {
        item = item.child(quiet(group_name(hit.channel().group(), l.language)).max_w(l.px(240.)));
    }
    item.children((!narrow).then(|| el().w(l.px(156.)).justify_end().children(time)))
}

/// How long a Programme that is on has left, or when a later one starts.
fn when(programme: &GuideProgramme, now: DateTime<FixedOffset>, language: Language) -> String {
    let starts_at = programme.starts_at();
    if starts_at <= now {
        return minutes_left_label(minutes_left(programme.ends_at(), now.to_utc()), language);
    }
    let time = clock_time(starts_at);
    let start = starts_at.with_timezone(&Local).fixed_offset();
    match Day::of(start, now) {
        Day::Today => time,
        day if start - now < TimeDelta::days(6) => {
            format!("{} {time}", day.name().get(language))
        }
        _ => format!("{} {time}", short_date(&start, language)),
    }
}

fn notice(s: &Guide, l: Layout, width: f32, height: f32) -> El {
    let status = s.search.flow.state().status();
    let (heading, detail) = match status {
        SearchStatus::Idle if s.search.flow.recent().is_empty() => (
            text("Search every group", "Sök i alla grupper"),
            Some(text(
                "Find channels and programmes, including those in hidden groups.",
                "Hitta kanaler och program, även i dolda grupper.",
            )),
        ),
        SearchStatus::Idle | SearchStatus::Ready => return el(),
        SearchStatus::Invalid => (
            text("That search is too long", "Sökningen är för lång"),
            Some(text(
                "Shorten it and try again.",
                "Korta den och försök igen.",
            )),
        ),
        SearchStatus::Unavailable => (
            text("Search is not ready", "Sökningen är inte klar"),
            Some(text(
                "It starts once the channels have loaded.",
                "Den startar när kanalerna är hämtade.",
            )),
        ),
        SearchStatus::Loading => (text("Searching…", "Söker…"), None),
        SearchStatus::Empty => (
            text("Nothing matches that search", "Inga träffar"),
            Some(text(
                "No channel or upcoming programme in any group has those words.",
                "Ingen kanal och inget kommande program i någon grupp har de orden.",
            )),
        ),
        SearchStatus::Failed => (
            text(
                "Search is not available right now",
                "Det går inte att söka just nu",
            ),
            None,
        ),
        SearchStatus::ReconcileGeneration => (
            text(
                "The channels changed while you searched",
                "Kanalerna ändrades medan du sökte",
            ),
            None,
        ),
    };
    let compact = height < 300.;
    let mut notice = col()
        .key("search-notice")
        .absolute(0., 0.)
        .w(l.px(width))
        .radius(l.px(page::RADIUS))
        .linear_gradient(
            1.9,
            [(0., Color::srgb(CELL_ELAPSED)), (1., Color::srgb(CELL))],
        )
        .px(l.px(24.))
        .py(l.px(if compact { 10. } else { 28. }))
        .gap(l.px(8.))
        .child(
            row()
                .w_full()
                .gap(l.px(14.))
                .center_y()
                .child(l.icon(&icons::SEARCH, 30., Color::srgb(ACCENT)))
                .child(l.text(heading, SAIRA_TITLE, 36., 44., 700.).shrink().wrap()),
        );
    if let Some(detail) = detail {
        notice = notice.child(
            l.text(detail, SAIRA, 22., 30., 500.)
                .color(Color::srgba(DIM))
                .w_full()
                .wrap(),
        );
    }
    let retry = match status {
        SearchStatus::Failed => TRY_AGAIN,
        SearchStatus::ReconcileGeneration => text("Search again", "Sök igen"),
        _ => return notice,
    };
    let focused = shown_focus(s) == Some(SearchFocus::Retry);
    notice.child(
        el().pt(l.px(8.)).child(
            action(
                s,
                el().size(l.px(180.), l.px(CHIP_HEIGHT))
                    .center()
                    .radius(l.px(CHIP_HEIGHT / 2.))
                    .fill(Color::srgb(PLATE)),
                SearchFocus::Retry,
            )
            .child(l.text(retry, SAIRA, 19., 26., 600.).color(ink(focused))),
        ),
    )
}
