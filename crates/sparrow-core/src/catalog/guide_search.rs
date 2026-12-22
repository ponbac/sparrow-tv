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
    search::{MatchCategory, SearchMatcher},
};

/// How many rows of each hidden group the overview lists.
const HIDDEN_PREVIEW: usize = 4;
/// How many entries of one schedule are read between checks for cancellation.
const ENTRIES_PER_CHECK: usize = 256;

type Instant = (i64, u32);

/// Where a match was found, best first. A name counts as a title.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum MatchedField {
    Title,
    Description,
}

/// Orders the rows of one group, best first, and finds them again to project.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Key {
    section: GuideSearchSection,
    field: MatchedField,
    /// Only later matches have one. It orders them before match quality does.
    starts_at: Instant,
    category: MatchCategory,
    /// The first Channel of the matching family.
    family: u32,
    /// The schedule entry of a Programme match.
    entry: u32,
    /// The Quality Variants in the family that share the match, one bit each.
    copies: u8,
}

/// Counts every match of one bucket but keeps only its best rows.
struct Top {
    /// How many rows the scope lists from this bucket, however far it is paged.
    cap: usize,
    keep: usize,
    count: usize,
    /// Something other than a description matched.
    strong: bool,
    best: BinaryHeap<Key>,
}

impl Top {
    fn new(cap: usize, limit: usize) -> Self {
        Self {
            cap,
            keep: cap.min(limit),
            count: 0,
            strong: false,
            best: BinaryHeap::new(),
        }
    }

    fn record(&mut self, key: Key) {
        self.count += 1;
        self.strong |= key.field == MatchedField::Title;
        if self.best.len() < self.keep {
            self.best.push(key);
        } else if let Some(mut worst) = self.best.peek_mut()
            && key < *worst
        {
            *worst = key;
        }
    }

    fn listed(&self) -> usize {
        self.count.min(self.cap)
    }
}

/// One Programme over the Quality Variants that carry it.
struct ProgrammeHit {
    programme: u32,
    entry: u32,
    field: MatchedField,
    category: MatchCategory,
    copies: u8,
    /// When the first of the copies ends.
    ends_at: Instant,
}

struct Scan<'a, 'term> {
    flat: &'a FlatCatalog,
    matcher: SearchMatcher<'term>,
    now: DateTime<Utc>,
    changes_at: Option<Instant>,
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
        let mut name_category = None;
        let mut named = 0_u8;
        for (copy, channel) in family.clone().enumerate() {
            let span = &self.flat.channel_search_spans()[channel];
            let start = span.off.get() as usize;
            let field = &self.flat.channel_search_arena()[start..start + span.len.get() as usize];
            if let Some(category) = self.matcher.field_rank(field, self.is_cancelled)? {
                named |= 1 << copy;
                name_category =
                    Some(name_category.map_or(category, |best: MatchCategory| best.min(category)));
            }
        }
        let mut hits = self.find_programmes(family.clone())?;

        let channel_row = if let Some(category) = name_category {
            self.fold_into_channel(&mut hits, &family, named);
            Some((GuideSearchSection::Channels, category, named))
        } else if group_matches && hits.is_empty() {
            let copies = u8::MAX >> (8 - family.len());
            let section = GuideSearchSection::GroupChannels;
            Some((section, MatchCategory::Exact, copies))
        } else {
            None
        };
        if let Some((section, category, copies)) = channel_row {
            self.record_change(&family, copies);
            top.record(Key {
                section,
                field: MatchedField::Title,
                starts_at: Instant::default(),
                category,
                family: first,
                entry: 0,
                copies,
            });
        }
        for hit in hits {
            let starts_at = self.starts_at(hit.programme);
            let on_now = starts_at <= instant(self.now);
            self.note_change(if on_now { hit.ends_at } else { starts_at });
            let (section, starts_at) = if on_now {
                (GuideSearchSection::OnNow, Instant::default())
            } else {
                (GuideSearchSection::Later, starts_at)
            };
            top.record(Key {
                section,
                field: hit.field,
                starts_at,
                category: hit.category,
                family: first,
                entry: hit.entry,
                copies: hit.copies,
            });
        }
        Ok(())
    }

    /// The family's matching Programmes that have not ended, each once and in
    /// start order.
    fn find_programmes(&mut self, family: Range<usize>) -> Result<Vec<ProgrammeHit>, CoreError> {
        let mut hits: Vec<ProgrammeHit> = Vec::new();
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
                for hit in &mut hits {
                    if hit.copies & 1 << twin != 0 {
                        hit.copies |= 1 << copy;
                    }
                }
                continue;
            }
            for (read, index) in schedule.enumerate() {
                if read % ENTRIES_PER_CHECK == 0 && (self.is_cancelled)() {
                    return Err(CoreError::Cancelled);
                }
                let programme = entries[index].matched_prog_index.get();
                let ends_at = self.ends_at(programme);
                if ends_at <= now {
                    continue;
                }
                let Some((field, category)) = self.programme_rank(programme)? else {
                    continue;
                };
                let starts_at = self.starts_at(programme);
                let start_of = |hit: &ProgrammeHit| self.starts_at(hit.programme);
                let first = hits.partition_point(|hit| start_of(hit) < starts_at);
                let after = hits.partition_point(|hit| start_of(hit) <= starts_at);
                let same =
                    (first..after).find(|&hit| self.same_programme(hits[hit].programme, programme));
                if let Some(same) = same {
                    let hit = &mut hits[same];
                    hit.copies |= 1 << copy;
                    (hit.field, hit.category) = (hit.field, hit.category).min((field, category));
                    hit.ends_at = hit.ends_at.min(ends_at);
                } else {
                    hits.insert(
                        after,
                        ProgrammeHit {
                            programme,
                            entry: index as u32,
                            field,
                            category,
                            copies: 1 << copy,
                            ends_at,
                        },
                    );
                }
            }
        }
        Ok(hits)
    }

    /// Drops the match that the Channel's own row already shows as on now,
    /// whichever of its Quality Variants the viewer prefers. One without guide
    /// data shows what the others do.
    fn fold_into_channel(&self, hits: &mut Vec<ProgrammeHit>, family: &Range<usize>, named: u8) {
        let mut shown = None;
        for channel in copies(family.start, named) {
            let Some(entry) = self.programme_beside(channel) else {
                continue;
            };
            let programme = self.flat.schedule_entries()[entry].matched_prog_index.get();
            let on_now = self.starts_at(programme) <= instant(self.now);
            if !on_now || shown.is_some_and(|shown| !self.same_programme(shown, programme)) {
                return;
            }
            shown = Some(programme);
        }
        if let Some(shown) = shown {
            hits.retain(|hit| !self.same_programme(hit.programme, shown));
        }
    }

    fn programme_rank(
        &mut self,
        programme: u32,
    ) -> Result<Option<(MatchedField, MatchCategory)>, CoreError> {
        let flat = self.flat;
        let document = &flat.programme_search_spans()[programme as usize];
        let field =
            |offset: usize, length: usize| &flat.programme_search_arena()[offset..offset + length];
        let title = field(
            document.primary_off.get() as usize,
            document.primary_len.get() as usize,
        );
        if let Some(category) = self.matcher.field_rank(title, self.is_cancelled)? {
            return Ok(Some((MatchedField::Title, category)));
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
            .map(|category| (MatchedField::Description, category)))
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
        let (own_cap, hidden_cap) = match request.scope {
            GuideSearchScope::Overview => (usize::MAX, HIDDEN_PREVIEW),
            GuideSearchScope::Hidden => (0, usize::MAX),
            GuideSearchScope::Group(_) => (0, 0),
        };
        let mut scan = Scan {
            flat: &self.flat,
            matcher: SearchMatcher::new(&request.term),
            now: request.now,
            changes_at: None,
            is_cancelled,
        };
        let mut own = Top::new(own_cap, request.limit);
        let mut hidden = Vec::new();
        for (group_index, group) in self.flat.groups().iter().enumerate() {
            let id = GuideSearchGroupId(group_index as u32);
            let mut top = if !request.excluded.contains(self.flat.group_name(group_index)) {
                None
            } else if request.scope == GuideSearchScope::Group(id) {
                Some(Top::new(usize::MAX, request.limit))
            } else {
                Some(Top::new(hidden_cap, request.limit))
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
        let mut total = own.listed();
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
                total += top.listed();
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
                    // Copies can end the same Programme at different times, and
                    // one schedule can list it twice.
                    Some(matched) => scan
                        .remaining_schedule(channel)
                        .map(|entry| entries[entry].matched_prog_index.get())
                        .find(|&programme| {
                            scan.same_programme(programme, matched)
                                && scan.ends_at(programme) > instant(scan.now)
                        }),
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
