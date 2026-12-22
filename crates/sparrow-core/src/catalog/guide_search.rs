//! Guide search: one ranked list over Channels and Programmes that counts the
//! viewer's own groups and every hidden group exactly.

use std::{cmp::Reverse, collections::BinaryHeap, ops::Range};

use chrono::{DateTime, Utc};

use crate::domain::{
    CoreError, GuideProgramme, GuideSearchCopy, GuideSearchGroup, GuideSearchGroupId,
    GuideSearchRequest, GuideSearchResults, GuideSearchRow, GuideSearchRowId, GuideSearchScope,
    GuideSearchSection, PageTextArena, SharedText,
};

use super::{
    ChannelCatalog,
    flat::{ABSENT_U32, FlatCatalog},
    search::SearchMatcher,
};

/// How many rows of each hidden group the overview lists.
const HIDDEN_PREVIEW: usize = 4;
/// Ranks below this come from the title or name, the rest from a description.
const DESCRIPTION_RANK: u8 = 4;

type Instant = (i64, u32);

/// Orders the rows of one group, best first, and finds them again to project.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Key {
    section: GuideSearchSection,
    rank: u8,
    starts_at: Instant,
    /// The first Channel of the matching family.
    family: u32,
    /// The schedule entry of a Programme match.
    entry: u32,
    /// The Quality Variants in the family that share the match, one bit each.
    copies: u8,
}

/// Counts every match of one bucket but keeps only its best `keep` rows.
struct Top {
    keep: usize,
    count: usize,
    /// Something other than a description matched.
    strong: bool,
    best: BinaryHeap<Key>,
}

impl Top {
    fn new(keep: usize) -> Self {
        Self {
            keep,
            count: 0,
            strong: false,
            best: BinaryHeap::new(),
        }
    }

    fn record(&mut self, key: Key, strong: bool) {
        self.count += 1;
        self.strong |= strong;
        if self.best.len() < self.keep {
            self.best.push(key);
        } else if let Some(mut worst) = self.best.peek_mut()
            && key < *worst
        {
            *worst = key;
        }
    }
}

struct ProgrammeHit {
    programme: u32,
    entry: u32,
    rank: u8,
    copies: u8,
}

struct Scan<'a, 'term> {
    flat: &'a FlatCatalog,
    matcher: SearchMatcher<'term>,
    now: DateTime<Utc>,
    changes_at: Option<Instant>,
    hits: Vec<ProgrammeHit>,
    is_cancelled: &'a dyn Fn() -> bool,
}

impl Scan<'_, '_> {
    fn family(
        &mut self,
        family: Range<usize>,
        group_matches: bool,
        top: &mut Top,
    ) -> Result<(), CoreError> {
        let first = family.start as u32;
        let mut name_rank = None;
        let mut named = 0_u8;
        for (copy, channel) in family.clone().enumerate() {
            let span = &self.flat.channel_search_spans()[channel];
            let start = span.off.get() as usize;
            let field = &self.flat.channel_search_arena()[start..start + span.len.get() as usize];
            if let Some(rank) = self.matcher.field_rank(field, self.is_cancelled)? {
                named |= 1 << copy;
                name_rank = Some(name_rank.map_or(rank as u8, |best: u8| best.min(rank as u8)));
            }
        }
        self.find_programmes(family.clone())?;

        if let Some(rank) = name_rank {
            self.fold_into_channel(&family, named);
            self.record_change(&family, named);
            top.record(
                Key {
                    section: GuideSearchSection::Channels,
                    rank,
                    starts_at: Instant::default(),
                    family: first,
                    entry: 0,
                    copies: named,
                },
                true,
            );
        } else if group_matches && self.hits.is_empty() {
            let copies = u8::MAX >> (8 - family.len());
            self.record_change(&family, copies);
            top.record(
                Key {
                    section: GuideSearchSection::GroupChannels,
                    rank: 0,
                    starts_at: Instant::default(),
                    family: first,
                    entry: 0,
                    copies,
                },
                true,
            );
        }
        for hit in std::mem::take(&mut self.hits) {
            let strong = hit.rank < DESCRIPTION_RANK;
            let on_now = self.starts_at(hit.programme) <= instant(self.now);
            let change = if on_now {
                self.ends_at(hit.programme)
            } else {
                self.starts_at(hit.programme)
            };
            self.note_change(change);
            top.record(
                if on_now {
                    Key {
                        section: GuideSearchSection::OnNow,
                        rank: hit.rank,
                        starts_at: Instant::default(),
                        family: first,
                        entry: hit.entry,
                        copies: hit.copies,
                    }
                } else {
                    // Start time orders later matches better than match quality does.
                    Key {
                        section: GuideSearchSection::Later,
                        rank: u8::from(!strong),
                        starts_at: self.starts_at(hit.programme),
                        family: first,
                        entry: hit.entry,
                        copies: hit.copies,
                    }
                },
                strong,
            );
        }
        Ok(())
    }

    /// Finds the family's matching Programmes that have not ended, each once.
    fn find_programmes(&mut self, family: Range<usize>) -> Result<(), CoreError> {
        self.hits.clear();
        let entries = self.flat.schedule_entries();
        let now = instant(self.now);
        for (copy, channel) in family.clone().enumerate() {
            let schedule = self.remaining_schedule(channel);
            // Quality Variants usually share a schedule, so match its text once.
            let twin = (family.start..channel).position(|earlier| {
                let earlier = self.remaining_schedule(earlier);
                earlier.len() == schedule.len()
                    && entries[earlier]
                        .iter()
                        .map(|entry| entry.matched_prog_index)
                        .eq(entries[schedule.clone()]
                            .iter()
                            .map(|entry| entry.matched_prog_index))
            });
            if let Some(twin) = twin {
                for hit in &mut self.hits {
                    if hit.copies & 1 << twin != 0 {
                        hit.copies |= 1 << copy;
                    }
                }
                continue;
            }
            for index in schedule {
                let programme = entries[index].matched_prog_index.get();
                if self.ends_at(programme) <= now {
                    continue;
                }
                let Some(rank) = self.programme_rank(programme)? else {
                    continue;
                };
                let same = self
                    .hits
                    .iter()
                    .position(|hit| self.same_programme(hit.programme, programme));
                if let Some(same) = same {
                    let hit = &mut self.hits[same];
                    hit.copies |= 1 << copy;
                    hit.rank = hit.rank.min(rank);
                } else {
                    self.hits.push(ProgrammeHit {
                        programme,
                        entry: index as u32,
                        rank,
                        copies: 1 << copy,
                    });
                }
            }
        }
        Ok(())
    }

    /// Drops the match that the Channel's own row already shows as on now,
    /// whichever of its Quality Variants the viewer prefers.
    fn fold_into_channel(&mut self, family: &Range<usize>, named: u8) {
        let mut shown = None;
        for channel in copies(family.start, named) {
            let Some(programme) = self
                .programme_beside(channel)
                .map(|entry| self.flat.schedule_entries()[entry].matched_prog_index.get())
                .filter(|programme| self.starts_at(*programme) <= instant(self.now))
            else {
                continue;
            };
            match shown {
                None => shown = Some(programme),
                Some(first) if self.same_programme(first, programme) => {}
                Some(_) => return,
            }
        }
        if let Some(shown) = shown
            && let Some(index) = self
                .hits
                .iter()
                .position(|hit| self.same_programme(hit.programme, shown))
        {
            self.hits.remove(index);
        }
    }

    fn programme_rank(&mut self, programme: u32) -> Result<Option<u8>, CoreError> {
        let flat = self.flat;
        let document = &flat.programme_search_spans()[programme as usize];
        let field =
            |offset: usize, length: usize| &flat.programme_search_arena()[offset..offset + length];
        let title = field(
            document.primary_off.get() as usize,
            document.primary_len.get() as usize,
        );
        if let Some(rank) = self.matcher.field_rank(title, self.is_cancelled)? {
            return Ok(Some(rank as u8));
        }
        if document.secondary_off.get() == ABSENT_U32 {
            return Ok(None);
        }
        let description = field(
            document.secondary_off.get() as usize,
            document.secondary_len.get() as usize,
        );
        Ok(self
            .matcher
            .field_rank(description, self.is_cancelled)?
            .map(|rank| DESCRIPTION_RANK + rank as u8))
    }

    fn record_change(&mut self, family: &Range<usize>, named: u8) {
        for channel in copies(family.start, named) {
            if let Some(entry) = self.programme_beside(channel) {
                let programme = self.flat.schedule_entries()[entry].matched_prog_index.get();
                let starts_at = self.starts_at(programme);
                self.note_change(if starts_at > instant(self.now) {
                    starts_at
                } else {
                    self.ends_at(programme)
                });
            }
        }
    }

    fn note_change(&mut self, at: Instant) {
        self.changes_at = Some(self.changes_at.map_or(at, |earliest| earliest.min(at)));
    }

    /// The schedule from the first Programme that can still be on. Shorter
    /// Programmes in it may have ended.
    fn remaining_schedule(&self, channel: usize) -> Range<usize> {
        let schedule = self.flat.channel_schedule_range(channel);
        self.flat.first_possible_overlap(&schedule, self.now)..schedule.end
    }

    /// The schedule entry a Channel row shows: what is on now, or else next.
    fn programme_beside(&self, channel: usize) -> Option<usize> {
        let now = instant(self.now);
        self.remaining_schedule(channel).find(|&entry| {
            self.ends_at(self.flat.schedule_entries()[entry].matched_prog_index.get()) > now
        })
    }

    fn same_programme(&self, left: u32, right: u32) -> bool {
        left == right
            || self.starts_at(left) == self.starts_at(right)
                && self.flat.matched_programme_title(left as usize)
                    == self.flat.matched_programme_title(right as usize)
    }

    fn starts_at(&self, programme: u32) -> Instant {
        let programme = &self.flat.matched_programmes_hot()[programme as usize];
        (
            programme.starts_at_secs.get(),
            programme.starts_at_nanos.get(),
        )
    }

    fn ends_at(&self, programme: u32) -> Instant {
        let programme = &self.flat.matched_programmes_hot()[programme as usize];
        (programme.ends_at_secs.get(), programme.ends_at_nanos.get())
    }
}

fn instant(at: DateTime<Utc>) -> Instant {
    (at.timestamp(), at.timestamp_subsec_nanos())
}

fn copies(first: usize, mask: u8) -> impl Iterator<Item = usize> {
    (0..8)
        .filter(move |copy| mask & 1 << copy != 0)
        .map(move |copy| first + copy)
}

impl ChannelCatalog {
    pub(crate) fn guide_search(
        &self,
        request: &GuideSearchRequest,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<GuideSearchResults, CoreError> {
        let (own_rows, hidden_rows) = match request.scope {
            GuideSearchScope::Overview => (request.limit, HIDDEN_PREVIEW),
            GuideSearchScope::Hidden => (0, request.limit),
            GuideSearchScope::Group(_) => (0, 0),
        };
        let mut scan = Scan {
            flat: &self.flat,
            matcher: SearchMatcher::new(&request.term),
            now: request.now,
            changes_at: None,
            hits: Vec::new(),
            is_cancelled,
        };
        let mut own = Top::new(own_rows);
        let mut hidden = Vec::new();
        for (group_index, group) in self.flat.groups().iter().enumerate() {
            let id = GuideSearchGroupId(group_index as u32);
            let mut top = if !request.excluded.contains(self.flat.group_name(group_index)) {
                None
            } else if request.scope == GuideSearchScope::Group(id) {
                Some(Top::new(request.limit))
            } else {
                Some(Top::new(hidden_rows))
            };
            let group_matches = scan
                .matcher
                .field_rank(self.flat.group_search_name_bytes(group_index), is_cancelled)?
                .is_some();
            let mut channel = group.channel_start.get() as usize;
            while channel < group.channel_end.get() as usize {
                let family = self.flat.channel_family_range(channel);
                channel = family.end;
                scan.family(family, group_matches, top.as_mut().unwrap_or(&mut own))?;
            }
            if let Some(top) = top.filter(|top| top.count > 0) {
                hidden.push((id, top));
            }
        }
        hidden.sort_by_key(|(_, top)| (!top.strong, Reverse(top.count)));

        let mut names = PageTextArena::with_capacity(hidden.len() * 24);
        let slots: Vec<_> = hidden
            .iter()
            .map(|(id, _)| names.push_str(self.flat.group_name(id.0 as usize)))
            .collect();
        let names = names.finish();
        let own_count = own.count;
        let mut total = if own_rows == 0 { 0 } else { own.count };
        let mut keys: Vec<_> = own
            .best
            .into_sorted_vec()
            .into_iter()
            .map(|key| (key, false))
            .collect();
        let hidden = hidden
            .into_iter()
            .zip(slots)
            .map(|((id, top), slot)| {
                total += match request.scope {
                    GuideSearchScope::Overview => top.count.min(HIDDEN_PREVIEW),
                    GuideSearchScope::Hidden => top.count,
                    GuideSearchScope::Group(wanted) => {
                        if id == wanted {
                            top.count
                        } else {
                            0
                        }
                    }
                };
                keys.extend(
                    top.best
                        .into_sorted_vec()
                        .into_iter()
                        .map(|key| (key, true)),
                );
                GuideSearchGroup {
                    id,
                    name: names.resolve(slot),
                    count: top.count,
                }
            })
            .collect();
        keys.truncate(request.limit);
        let rows = keys
            .into_iter()
            .map(|(key, hidden)| {
                if is_cancelled() {
                    return Err(CoreError::Cancelled);
                }
                Ok(self.project_guide_search_row(&scan, &key, hidden))
            })
            .collect::<Result<_, _>>()?;
        Ok(GuideSearchResults {
            generation: self.generation(),
            own: own_count,
            hidden,
            total,
            rows,
            changes_at: scan
                .changes_at
                .and_then(|(seconds, nanos)| DateTime::from_timestamp(seconds, nanos)),
        })
    }

    fn project_guide_search_row(&self, scan: &Scan, key: &Key, hidden: bool) -> GuideSearchRow {
        let family = key.family as usize;
        let channels: Vec<_> = copies(family, key.copies).collect();
        let entries = self.flat.schedule_entries();
        let matched = matches!(
            key.section,
            GuideSearchSection::OnNow | GuideSearchSection::Later
        )
        .then(|| entries[key.entry as usize].matched_prog_index.get());
        let copies = self
            .project_channels_indices(&channels)
            .iter()
            .zip(&channels)
            .map(|(summary, &channel)| {
                let programme = match matched {
                    // Copies can end the same Programme at different times.
                    Some(matched) => scan
                        .remaining_schedule(channel)
                        .map(|entry| entries[entry].matched_prog_index.get())
                        .find(|&programme| scan.same_programme(programme, matched)),
                    None => scan
                        .programme_beside(channel)
                        .map(|entry| entries[entry].matched_prog_index.get()),
                };
                GuideSearchCopy {
                    channel: summary.clone(),
                    programme: programme.map(|index| self.project_guide_programme(index as usize)),
                }
            })
            .collect();
        GuideSearchRow {
            id: if matched.is_some() {
                GuideSearchRowId::Programme(key.entry)
            } else {
                GuideSearchRowId::Channel(self.flat.channels_hot()[family].number.get())
            },
            section: key.section,
            group: GuideSearchGroupId(self.flat.channels_hot()[family].group_index.get()),
            hidden,
            copies,
        }
    }

    fn project_guide_programme(&self, index: usize) -> GuideProgramme {
        let (title, truncated) = self
            .flat
            .matched_programme_title_bounded(index, GuideProgramme::MAX_TITLE_BYTES);
        GuideProgramme::from_bounded(
            SharedText::from_owned(title.to_owned()),
            truncated,
            self.flat.matched_programme_starts_at(index),
            self.flat.matched_programme_ends_at(index),
        )
    }
}
