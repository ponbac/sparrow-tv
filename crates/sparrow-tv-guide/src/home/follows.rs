//! Follows as Home reads them: which Event cards are followed, and the
//! Follow rows of an Event's sheet.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt::{self, Debug, Formatter},
};

use sparrow_core::{FollowState, FollowSubject, FollowTarget, Follows};

use super::entries::EventCard;

/// Follows as published, in the form Home matches cards against: built
/// once per publication.
#[derive(Clone, Debug, Default)]
pub enum HomeFollows {
    /// Not read yet: nothing is followed, and the sheet's rows wait.
    #[default]
    Loading,
    Ready(Followed),
    /// The file could not be read: nothing is followed and the sheet says
    /// so.
    Off,
}

impl HomeFollows {
    pub fn ready(follows: &Follows) -> Self {
        Self::Ready(Followed::new(follows))
    }

    /// The Follows cards are matched against: none while loading, off or
    /// following nothing.
    fn matching(&self) -> Option<&Followed> {
        match self {
            Self::Ready(followed) if !followed.is_empty() => Some(followed),
            Self::Ready(_) | Self::Loading | Self::Off => None,
        }
    }

    /// Whether anything is followed, so a card can be.
    pub(crate) fn following(&self) -> bool {
        self.matching().is_some()
    }

    /// Whether Home would rank and mark the same with `other`.
    pub(crate) fn ranks_like(&self, other: &Self) -> bool {
        self.matching() == other.matching()
    }

    /// Whether an Event is followed: with sides, when either side's key is
    /// a team Follow's; without, when a phrase Follow's key is a whole-word
    /// run of its title's key. Nothing else is read: no Service Label, no
    /// Channel Group, and a phrase never matches a side. With nothing
    /// followed, nothing is screened.
    pub(crate) fn follows_event(&self, title: &str, sides: Option<(&str, &str)>) -> bool {
        let Some(followed) = self.matching() else {
            return false;
        };
        let key = |text: &str| FollowSubject::screen(text).map(|subject| subject.key().to_owned());
        match sides {
            Some((home, away)) => [home, away]
                .into_iter()
                .filter_map(key)
                .any(|side| followed.teams.contains(&side)),
            None => key(title).is_some_and(|title| followed.phrases_in(&title).next().is_some()),
        }
    }
}

/// The active team and phrase Follows by key. `Debug` shows counts only.
#[derive(Clone, PartialEq)]
pub struct Followed {
    teams: HashSet<String>,
    /// Each phrase key under its first word, so a title is searched word by
    /// word rather than phrase by phrase. A set, so the same Follows compare
    /// equal whatever order their records were made in.
    phrases: HashMap<String, BTreeSet<String>>,
}

impl Followed {
    fn new(follows: &Follows) -> Self {
        let mut phrases: HashMap<String, BTreeSet<String>> = HashMap::new();
        for phrase in follows.active_phrases() {
            let first = phrase.split(' ').next().unwrap_or(phrase);
            phrases
                .entry(first.to_owned())
                .or_default()
                .insert(phrase.to_owned());
        }
        Self {
            teams: follows.active_teams().map(str::to_owned).collect(),
            phrases,
        }
    }

    fn is_empty(&self) -> bool {
        self.teams.is_empty() && self.phrases.is_empty()
    }

    /// The phrase keys that are a whole-word run of `title`, a title's key:
    /// "cup final" is in "grand cup final night", not in "cup finals" or
    /// "supercup final".
    fn phrases_in<'a>(&'a self, title: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        let starts = std::iter::once(0).chain(title.match_indices(' ').map(|(at, _)| at + 1));
        starts.flat_map(move |start| {
            let rest = &title[start..];
            let first = rest.split(' ').next().unwrap_or(rest);
            self.phrases
                .get(first)
                .into_iter()
                .flatten()
                .filter(move |phrase| {
                    rest.strip_prefix(phrase.as_str())
                        .is_some_and(|after| after.is_empty() || after.starts_with(' '))
                })
                .map(String::as_str)
        })
    }
}

impl Debug for Followed {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Followed")
            .field("teams", &self.teams.len())
            .field(
                "phrases",
                &self.phrases.values().map(BTreeSet::len).sum::<usize>(),
            )
            .finish()
    }
}

/// A press on a Follow row, captured whole at Activate: the target and the
/// state wanted, so it finishes as it was pressed whatever happens to the
/// sheet or the card after. `Debug` shows no text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FollowPress {
    pub target: FollowTarget,
    pub want: FollowState,
}

/// What a Follow row names: a side, as the card shows it, or the Event's
/// title, which is the sheet's heading and is not repeated. `Debug` shows
/// which, never the side.
#[derive(Clone, Eq, PartialEq)]
pub enum FollowLabel {
    Side(String),
    Title,
}

impl Debug for FollowLabel {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Side(_) => "Side",
            Self::Title => "Title",
        })
    }
}

/// Where a Follow row stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FollowRowState {
    /// Follows are still loading: dimmed, and it takes no focus.
    Loading,
    /// The side or title cannot be followed: dimmed, and it takes no focus.
    CannotFollow,
    Follow(FollowTarget),
    Following(FollowTarget),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FollowRow {
    pub label: FollowLabel,
    pub state: FollowRowState,
}

impl FollowRow {
    pub fn focusable(&self) -> bool {
        matches!(
            self.state,
            FollowRowState::Follow(_) | FollowRowState::Following(_)
        )
    }

    pub(crate) fn press(&self) -> Option<FollowPress> {
        match &self.state {
            FollowRowState::Follow(target) => Some(FollowPress {
                target: target.clone(),
                want: FollowState::Active,
            }),
            FollowRowState::Following(target) => Some(FollowPress {
                target: target.clone(),
                want: FollowState::Removed,
            }),
            FollowRowState::Loading | FollowRowState::CannotFollow => None,
        }
    }
}

/// A line under a title's row: a phrase other than the title follows it.
/// It never names the phrase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FollowNote {
    /// The title itself is not followed.
    MatchesAnother,
    /// The title is followed too.
    AlsoMatchesAnother,
}

/// The Follow part of an Event's sheet, from the newest Follows published.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SheetFollows {
    Rows {
        rows: Vec<FollowRow>,
        note: Option<FollowNote>,
    },
    /// Follows could not be read: no rows, one line that says so.
    Off,
}

impl SheetFollows {
    /// The rows: home then away, or the title. Two sides with one key give
    /// one row.
    pub(crate) fn of(card: &EventCard, follows: &HomeFollows) -> Self {
        let followed = match follows {
            HomeFollows::Off => return Self::Off,
            HomeFollows::Loading => None,
            HomeFollows::Ready(followed) => Some(followed),
        };
        let row = |label: FollowLabel,
                   subject: Option<&FollowSubject>,
                   followed_key: &dyn Fn(&str) -> bool| {
            let state = match subject.and_then(|subject| Some((subject, subject.followable()?))) {
                None => FollowRowState::CannotFollow,
                Some(_) if followed.is_none() => FollowRowState::Loading,
                Some((subject, text)) => {
                    let target = match label {
                        FollowLabel::Side(_) => FollowTarget::Team(text),
                        FollowLabel::Title => FollowTarget::Phrase(text),
                    };
                    if followed_key(subject.key()) {
                        FollowRowState::Following(target)
                    } else {
                        FollowRowState::Follow(target)
                    }
                }
            };
            FollowRow { label, state }
        };
        match card.sides() {
            Some((home, away)) => {
                let team =
                    |key: &str| followed.is_some_and(|followed| followed.teams.contains(key));
                let (home_subject, away_subject) =
                    (FollowSubject::screen(home), FollowSubject::screen(away));
                let one = matches!((&home_subject, &away_subject), (Some(h), Some(a)) if h.key() == a.key());
                let side = |name: &str, subject: Option<&FollowSubject>| {
                    row(FollowLabel::Side(name.to_owned()), subject, &team)
                };
                let followable = |subject: &Option<FollowSubject>| {
                    subject
                        .as_ref()
                        .and_then(FollowSubject::followable)
                        .is_some()
                };
                let rows = if !one {
                    vec![
                        side(home, home_subject.as_ref()),
                        side(away, away_subject.as_ref()),
                    ]
                } else if followable(&away_subject) && !followable(&home_subject) {
                    // One key: the row takes the spelling that can be
                    // followed, so the Follow can be removed here too.
                    vec![side(away, away_subject.as_ref())]
                } else {
                    vec![side(home, home_subject.as_ref())]
                };
                Self::Rows { rows, note: None }
            }
            None => {
                let subject = FollowSubject::screen(card.title());
                let own = |key: &str| {
                    followed.is_some_and(|followed| {
                        followed.phrases_in(key).any(|phrase| phrase == key)
                    })
                };
                let title = row(FollowLabel::Title, subject.as_ref(), &own);
                let others = (subject.as_ref().zip(followed)).is_some_and(|(subject, followed)| {
                    followed
                        .phrases_in(subject.key())
                        .any(|phrase| phrase != subject.key())
                });
                let note = others.then_some(match title.state {
                    FollowRowState::Following(_) => FollowNote::AlsoMatchesAnother,
                    _ => FollowNote::MatchesAnother,
                });
                Self::Rows {
                    rows: vec![title],
                    note,
                }
            }
        }
    }

    pub fn rows(&self) -> &[FollowRow] {
        match self {
            Self::Rows { rows, .. } => rows,
            Self::Off => &[],
        }
    }

    pub fn note(&self) -> Option<FollowNote> {
        match self {
            Self::Rows { note, .. } => *note,
            Self::Off => None,
        }
    }
}
