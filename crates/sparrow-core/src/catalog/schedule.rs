use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};

use crate::identity;

use super::flat::UNMATCHED_PROG_BIT;

pub(super) struct ScheduleBuildChannel<'a> {
    pub(super) tvg_id: &'a str,
    pub(super) name_order: &'a str,
}

pub(super) trait GuideSource {
    fn channel_count(&self) -> usize;
    fn channel_id(&self, index: usize) -> &str;
    fn channel_display_name_count(&self, index: usize) -> usize;
    fn channel_display_name(&self, channel_index: usize, name_index: usize) -> &str;
    fn programme_count(&self) -> usize;
    fn programme_guide_channel_id(&self, index: usize) -> &str;
    fn programme_title(&self, index: usize) -> &str;
    fn programme_description(&self, index: usize) -> Option<&str>;
    fn programme_starts_at(&self, index: usize) -> DateTime<Utc>;
    fn programme_ends_at(&self, index: usize) -> DateTime<Utc>;
}

#[derive(Clone, Copy)]
pub(super) struct BuiltScheduleEntry {
    pub(super) channel_index: u32,
    pub(super) matched_prog_index: u32,
}

pub(super) struct BuiltProgrammes {
    pub(super) channel_schedules: Vec<(u32, u32)>,
    pub(super) schedule_entries: Vec<BuiltScheduleEntry>,
    pub(super) schedule_overlap: Vec<u32>,
    pub(super) matched_source_indices: Vec<u32>,
    pub(super) unmatched_source_indices: Vec<u32>,
    pub(super) guide_prog_order: Vec<u32>,
}

pub(super) fn build_programmes<G: GuideSource>(
    channels: &[ScheduleBuildChannel<'_>],
    channels_by_id: &[u32],
    guide: Option<&G>,
) -> BuiltProgrammes {
    let mut channel_schedules = vec![(0_u32, 0_u32); channels.len()];
    let Some(guide) = guide else {
        return BuiltProgrammes {
            channel_schedules,
            schedule_entries: Vec::new(),
            schedule_overlap: Vec::new(),
            matched_source_indices: Vec::new(),
            unmatched_source_indices: Vec::new(),
            guide_prog_order: Vec::new(),
        };
    };

    let (run_index_by_guide_id, run_index_by_channel) = match_channels(channels, guide);
    let mut programmes_by_run = vec![Vec::new(); run_index_by_guide_id.len()];

    let total_progs = guide.programme_count();
    let mut matched_source_indices = Vec::new();
    let mut unmatched_source_indices = Vec::new();
    let mut guide_prog_order = Vec::with_capacity(total_progs);

    for source_index in 0..total_progs {
        let source_u32 = u32::try_from(source_index)
            .expect("the bounded EPG payload cannot contain more than u32::MAX Programmes");
        if let Some(&run_index) =
            run_index_by_guide_id.get(guide.programme_guide_channel_id(source_index))
        {
            let matched_idx = u32::try_from(matched_source_indices.len())
                .expect("matched Programme count fits in u32");
            assert!(
                matched_idx < UNMATCHED_PROG_BIT,
                "matched Programme count must fit in 31 bits"
            );
            matched_source_indices.push(source_u32);
            guide_prog_order.push(matched_idx);
            programmes_by_run[run_index].push(matched_idx);
        } else {
            let unmatched_idx = u32::try_from(unmatched_source_indices.len())
                .expect("unmatched Programme count fits in u32");
            assert!(
                unmatched_idx < UNMATCHED_PROG_BIT,
                "unmatched Programme count must fit in 31 bits"
            );
            unmatched_source_indices.push(source_u32);
            guide_prog_order.push(UNMATCHED_PROG_BIT | unmatched_idx);
        }
    }
    drop(run_index_by_guide_id);

    let mut sort_buffer = Vec::new();
    let runs: Vec<ScheduleRun> = programmes_by_run
        .into_iter()
        .map(|programmes| {
            ScheduleRun::sorted(programmes, &matched_source_indices, guide, &mut sort_buffer)
        })
        .collect();

    let entry_count = run_index_by_channel
        .iter()
        .flatten()
        .map(|&run_index| runs[run_index].programmes.len())
        .sum();
    let mut schedule_entries = Vec::with_capacity(entry_count);
    let mut schedule_overlap = Vec::with_capacity(entry_count);
    // Lay the schedules out in ChannelId order (empty schedules get (cursor, cursor)).
    for &channel_index in channels_by_id {
        let start = schedule_entries.len();
        if let Some(run_index) = run_index_by_channel[channel_index as usize] {
            let run = &runs[run_index];
            schedule_entries.extend(run.programmes.iter().map(|&matched_prog_index| {
                BuiltScheduleEntry {
                    channel_index,
                    matched_prog_index,
                }
            }));
            schedule_overlap.extend_from_slice(&run.overlap);
        }
        channel_schedules[channel_index as usize] = (
            u32::try_from(start).expect("catalogued Programme range fits in u32"),
            u32::try_from(schedule_entries.len()).expect("catalogued Programme range fits in u32"),
        );
    }

    BuiltProgrammes {
        channel_schedules,
        schedule_entries,
        schedule_overlap,
        matched_source_indices,
        unmatched_source_indices,
        guide_prog_order,
    }
}

/// The schedule of one guide id. Every Channel matched to that id gets a copy.
struct ScheduleRun {
    /// Matched Programme indices in schedule order.
    programmes: Vec<u32>,
    /// Per position in `programmes`, the latest-ending Programme so far.
    overlap: Vec<u32>,
}

impl ScheduleRun {
    /// `buffer` only lends its allocation from one run to the next.
    fn sorted<G: GuideSource>(
        mut programmes: Vec<u32>,
        matched_source_indices: &[u32],
        guide: &G,
        buffer: &mut Vec<(DateTime<Utc>, DateTime<Utc>, u32)>,
    ) -> Self {
        let source_index = |programme: u32| matched_source_indices[programme as usize] as usize;
        buffer.clear();
        buffer.extend(programmes.iter().map(|&programme| {
            let source = source_index(programme);
            (
                guide.programme_starts_at(source),
                guide.programme_ends_at(source),
                programme,
            )
        }));
        // Matched indices ascend in Source order, so the index itself is the last tie-break.
        let tie_break = |programme: u32| {
            let source = source_index(programme);
            (
                guide.programme_title(source),
                guide.programme_description(source),
                programme,
            )
        };
        buffer.sort_unstable_by(|left, right| {
            (left.0, left.1)
                .cmp(&(right.0, right.1))
                .then_with(|| tie_break(left.2).cmp(&tie_break(right.2)))
        });

        programmes.clear();
        let mut overlap = Vec::with_capacity(buffer.len());
        if let Some(&(_, mut latest_end, mut latest)) = buffer.first() {
            for &(_, ends_at, programme) in buffer.iter() {
                if ends_at > latest_end {
                    (latest_end, latest) = (ends_at, programme);
                }
                programmes.push(programme);
                overlap.push(latest);
            }
        }
        Self {
            programmes,
            overlap,
        }
    }
}

/// Gives each guide id that Channels use a run index, and each Channel the run index of its guide id.
fn match_channels<'g, G: GuideSource>(
    channels: &[ScheduleBuildChannel<'_>],
    guide: &'g G,
) -> (HashMap<&'g str, usize>, Vec<Option<usize>>) {
    let guide_channel_count = guide.channel_count();
    let mut guide_ids: HashSet<&str> = HashSet::with_capacity(guide_channel_count);
    let mut guide_names: HashMap<String, Option<&str>> = HashMap::new();
    for ch_idx in 0..guide_channel_count {
        let id = guide.channel_id(ch_idx);
        guide_ids.insert(id);
        for name_idx in 0..guide.channel_display_name_count(ch_idx) {
            let normalized =
                identity::normalize_identity_field(guide.channel_display_name(ch_idx, name_idx));
            if normalized.is_empty() {
                continue;
            }
            guide_names
                .entry(normalized)
                .and_modify(|candidate| {
                    if *candidate != Some(id) {
                        *candidate = None;
                    }
                })
                .or_insert(Some(id));
        }
    }

    let mut m3u_name_counts = HashMap::<&str, usize>::with_capacity(channels.len());
    for channel in channels {
        *m3u_name_counts.entry(channel.name_order).or_default() += 1;
    }

    let mut run_index_by_guide_id = HashMap::new();
    let run_index_by_channel = channels
        .iter()
        .map(|channel| {
            let exact_id = channel.tvg_id.trim();
            let guide_id = if exact_id.is_empty() {
                (m3u_name_counts.get(channel.name_order) == Some(&1))
                    .then(|| guide_names.get(channel.name_order).copied().flatten())
                    .flatten()
            } else {
                guide_ids.get(exact_id).copied()
            }?;
            let next_index = run_index_by_guide_id.len();
            Some(*run_index_by_guide_id.entry(guide_id).or_insert(next_index))
        })
        .collect();
    (run_index_by_guide_id, run_index_by_channel)
}
