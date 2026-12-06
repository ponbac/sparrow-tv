use std::{borrow::Cow, collections::HashMap, io::BufRead, sync::Arc};

use memchr::memchr2;
use unicode_normalization::UnicodeNormalization;
use url::Url;

use crate::{
    ParseFailure,
    domain::{
        ChannelGroupFilter, M3uFailureKind, SafeFailure, SnapshotOperation, SourceKind, StoreError,
        parse_channel_icon_url,
    },
};

const MAX_FAST_URL_SUFFIX_BYTES: usize = 16 * 1024;
const ABSENT_ICON: u32 = u32::MAX;

#[cfg(test)]
pub(crate) struct ParsedChannel {
    pub(crate) tvg_id: Arc<str>,
    pub(crate) name: Arc<str>,
    pub(crate) group: Arc<str>,
    /// Validated HTTP(S) playback location; parsed into `url::Url` lazily on tune.
    pub(crate) playback: Arc<str>,
    /// The `tvg-logo` location exactly as given, when it is a usable absolute
    /// HTTP(S) URL. Equal icons share one interned allocation.
    pub(crate) icon: Option<Arc<str>>,
}

#[derive(Clone, Copy)]
pub(crate) struct ParsedEntry {
    tvg_id_off: u32,
    tvg_id_len: u32,
    name_off: u32,
    name_len: u32,
    playback_off: u32,
    playback_len: u32,
    group_idx: u32,
    icon_idx: u32,
}

impl ParsedEntry {
    pub(crate) fn group_index(&self) -> usize {
        self.group_idx as usize
    }

    pub(crate) fn icon_index(&self) -> Option<usize> {
        (self.icon_idx != ABSENT_ICON).then_some(self.icon_idx as usize)
    }
}

/// Compact arena representation of a parsed M3U playlist.
///
/// Storing per-channel strings in contiguous UTF-8 arenas and deduplicating
/// groups and icons avoids hundreds of thousands of small heap allocations on
/// large playlists while keeping peak parse memory low.
pub(crate) struct ParsedPlaylist {
    entries: Vec<ParsedEntry>,
    groups: Vec<Arc<str>>,
    icons: Vec<Arc<str>>,
    tvg_ids: String,
    names: String,
    playbacks: String,
}

impl ParsedPlaylist {
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn entries(&self) -> &[ParsedEntry] {
        &self.entries
    }

    pub(crate) fn groups(&self) -> &[Arc<str>] {
        &self.groups
    }

    pub(crate) fn icons(&self) -> &[Arc<str>] {
        &self.icons
    }

    pub(crate) fn tvg_id(&self, entry: &ParsedEntry) -> &str {
        slice_str(&self.tvg_ids, entry.tvg_id_off, entry.tvg_id_len)
    }

    pub(crate) fn name(&self, entry: &ParsedEntry) -> &str {
        slice_str(&self.names, entry.name_off, entry.name_len)
    }

    pub(crate) fn playback(&self, entry: &ParsedEntry) -> &str {
        slice_str(&self.playbacks, entry.playback_off, entry.playback_len)
    }

    pub(crate) fn group(&self, entry: &ParsedEntry) -> &str {
        self.groups[entry.group_index()].as_ref()
    }

    #[cfg(test)]
    pub(crate) fn icon(&self, entry: &ParsedEntry) -> Option<&str> {
        entry.icon_index().map(|idx| self.icons[idx].as_ref())
    }

    #[cfg(test)]
    pub(crate) fn from_channels(channels: Vec<ParsedChannel>) -> Self {
        let mut builder = PlaylistBuilder::new();
        for channel in channels {
            let group_idx = builder.intern_exact_group(channel.group);
            let icon_idx = channel
                .icon
                .map_or(ABSENT_ICON, |icon| builder.intern_exact_icon(icon));
            builder.push(
                &channel.tvg_id,
                &channel.name,
                &channel.playback,
                group_idx,
                icon_idx,
            );
        }
        builder.finish()
    }
}

fn slice_str(arena: &str, off: u32, len: u32) -> &str {
    let start = off as usize;
    &arena[start..start + len as usize]
}

fn push_arena(arena: &mut String, value: &str) -> (u32, u32) {
    if value.is_empty() {
        return (0, 0);
    }
    let off = u32::try_from(arena.len()).expect("bounded M3U arena offset fits in u32");
    let len = u32::try_from(value.len()).expect("bounded M3U field length fits in u32");
    arena.push_str(value);
    (off, len)
}

struct PlaylistBuilder {
    entries: Vec<ParsedEntry>,
    groups: Vec<Arc<str>>,
    group_map: HashMap<Arc<str>, u32>,
    icons: Vec<Arc<str>>,
    icon_map: HashMap<Arc<str>, u32>,
    tvg_ids: String,
    names: String,
    playbacks: String,
}

impl PlaylistBuilder {
    fn new() -> Self {
        let empty: Arc<str> = Arc::from("");
        let mut group_map = HashMap::new();
        group_map.insert(Arc::clone(&empty), 0);
        Self {
            entries: Vec::new(),
            groups: vec![empty],
            group_map,
            icons: Vec::new(),
            icon_map: HashMap::new(),
            tvg_ids: String::new(),
            names: String::new(),
            playbacks: String::new(),
        }
    }

    fn intern_group(&mut self, normalized_group: Cow<'_, str>) -> u32 {
        if let Some(&idx) = self.group_map.get(normalized_group.as_ref()) {
            return idx;
        }
        if let Ok(filter) = ChannelGroupFilter::parse(normalized_group.into_owned()) {
            let group: Arc<str> = Arc::from(filter.as_str());
            let idx = u32::try_from(self.groups.len()).expect("group count fits in u32");
            self.groups.push(Arc::clone(&group));
            self.group_map.insert(group, idx);
            idx
        } else {
            0
        }
    }

    fn intern_icon(&mut self, icon_urls: &mut IconUrlCache, logo: &str) -> u32 {
        if logo.is_empty() {
            return ABSENT_ICON;
        }
        if let Some(&idx) = self.icon_map.get(logo) {
            return idx;
        }
        if !icon_urls.is_valid(logo) {
            return ABSENT_ICON;
        }
        let icon: Arc<str> = Arc::from(logo);
        let idx = u32::try_from(self.icons.len()).expect("icon count fits in u32");
        self.icons.push(Arc::clone(&icon));
        self.icon_map.insert(icon, idx);
        idx
    }

    #[cfg(test)]
    fn intern_exact_group(&mut self, group: Arc<str>) -> u32 {
        if let Some(&idx) = self.group_map.get(group.as_ref()) {
            return idx;
        }
        let idx = u32::try_from(self.groups.len()).expect("group count fits in u32");
        self.groups.push(Arc::clone(&group));
        self.group_map.insert(group, idx);
        idx
    }

    #[cfg(test)]
    fn intern_exact_icon(&mut self, icon: Arc<str>) -> u32 {
        if let Some(&idx) = self.icon_map.get(icon.as_ref()) {
            return idx;
        }
        let idx = u32::try_from(self.icons.len()).expect("icon count fits in u32");
        self.icons.push(Arc::clone(&icon));
        self.icon_map.insert(icon, idx);
        idx
    }

    fn push(&mut self, tvg_id: &str, name: &str, playback: &str, group_idx: u32, icon_idx: u32) {
        let (tvg_id_off, tvg_id_len) = push_arena(&mut self.tvg_ids, tvg_id);
        let (name_off, name_len) = push_arena(&mut self.names, name);
        let (playback_off, playback_len) = push_arena(&mut self.playbacks, playback);
        self.entries.push(ParsedEntry {
            tvg_id_off,
            tvg_id_len,
            name_off,
            name_len,
            playback_off,
            playback_len,
            group_idx,
            icon_idx,
        });
    }

    fn finish(self) -> ParsedPlaylist {
        ParsedPlaylist {
            entries: self.entries,
            groups: self.groups,
            icons: self.icons,
            tvg_ids: self.tvg_ids,
            names: self.names,
            playbacks: self.playbacks,
        }
    }
}

#[derive(Clone, Copy, Default)]
enum FieldSpan {
    #[default]
    Absent,
    Line(usize, usize),
    Scratch(usize, usize),
}

impl FieldSpan {
    fn resolve<'a>(self, line: &'a str, scratch: &'a str) -> Option<&'a str> {
        match self {
            Self::Absent => None,
            Self::Line(start, end) => Some(&line[start..end]),
            Self::Scratch(start, end) => Some(&scratch[start..end]),
        }
    }
}

struct PendingEntry {
    number: u32,
    tvg_id: FieldSpan,
    tvg_name: FieldSpan,
    display_name: (usize, usize),
    group_title: FieldSpan,
    tvg_logo: FieldSpan,
}

#[derive(Clone, Copy)]
enum KnownAttribute {
    TvgId,
    TvgName,
    GroupTitle,
    TvgLogo,
}

#[derive(Default)]
struct PlaybackUrlCache {
    /// Canonical `http(s)://<authority>/` prefix previously confirmed verbatim
    /// by `Url::parse`.
    last_prefix: Option<String>,
}

enum ValidatedPlayback<'a> {
    Borrowed { canonical: &'a str, path: &'a str },
    Parsed(Url),
}

impl<'a> ValidatedPlayback<'a> {
    fn as_str(&self) -> &str {
        match self {
            Self::Borrowed { canonical, .. } => canonical,
            Self::Parsed(url) => url.as_str(),
        }
    }

    fn path(&self) -> &str {
        match self {
            Self::Borrowed { path, .. } => path,
            Self::Parsed(url) => url.path(),
        }
    }
}

impl PlaybackUrlCache {
    fn validate<'a>(
        &mut self,
        location: &'a str,
        entry: u32,
    ) -> Result<ValidatedPlayback<'a>, SafeFailure> {
        if location.is_ascii()
            && let Some(prefix) = self.last_prefix.as_deref()
            && let Some(suffix) = location.strip_prefix(prefix)
            && is_canonical_ascii_url_suffix(suffix)
        {
            // Include the trailing `/` from `prefix` so `path` matches `Url::path()`.
            let path_start = prefix.len() - 1;
            let path = match memchr::memchr(b'?', suffix.as_bytes()) {
                Some(query_start) => &location[path_start..prefix.len() + query_start],
                None => &location[path_start..],
            };
            return Ok(ValidatedPlayback::Borrowed {
                canonical: location,
                path,
            });
        }

        let playback = parse_playback(location, entry)?;
        if location.is_ascii()
            && playback.as_str() == location
            && let Some(prefix) = canonical_ascii_authority_prefix(location, true)
            && self.last_prefix.as_deref() != Some(prefix)
        {
            self.last_prefix = Some(prefix.to_owned());
        }
        Ok(ValidatedPlayback::Parsed(playback))
    }
}

#[derive(Default)]
struct IconUrlCache {
    /// Canonical `http(s)://<host[:port]>/` prefix (no userinfo) previously
    /// confirmed verbatim by `parse_channel_icon_url`.
    last_prefix: Option<String>,
}

impl IconUrlCache {
    fn is_valid(&mut self, logo: &str) -> bool {
        if logo.is_ascii()
            && let Some(prefix) = self.last_prefix.as_deref()
            && let Some(suffix) = logo.strip_prefix(prefix)
            && is_canonical_ascii_url_suffix(suffix)
        {
            // A cached prefix has scheme http(s), non-empty ASCII host without
            // `@`, and trailing `/`; a canonical ASCII suffix has no whitespace
            // or control bytes, so `has_channel_icon_shape(logo)` holds.
            return true;
        }
        let Some(url) = parse_channel_icon_url(logo) else {
            return false;
        };
        if logo.is_ascii()
            && url.as_str() == logo
            && let Some(prefix) = canonical_ascii_authority_prefix(logo, false)
            && self.last_prefix.as_deref() != Some(prefix)
        {
            self.last_prefix = Some(prefix.to_owned());
        }
        true
    }
}

#[cfg(test)]
pub(crate) fn parse(reader: &mut dyn BufRead) -> Result<ParsedPlaylist, SafeFailure> {
    match parse_cancellable(reader, &|| false) {
        Ok(playlist) => Ok(playlist),
        Err(ParseFailure::Failed(failure)) => Err(failure),
        Err(ParseFailure::Cancelled) => unreachable!("uncancellable parse cannot cancel"),
    }
}

pub(crate) fn parse_cancellable(
    reader: &mut dyn BufRead,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<ParsedPlaylist, ParseFailure> {
    let mut playlist = PlaylistBuilder::new();
    let mut playback_urls = PlaybackUrlCache::default();
    let mut icon_urls = IconUrlCache::default();
    let mut pending: Option<PendingEntry> = None;
    let mut pending_extinf_line = Vec::new();
    let mut pending_scratch = String::new();
    let mut completed_entries = 0;
    let mut header_seen = false;
    let mut first_line = true;
    let mut line_bytes = Vec::new();
    let mut lines_read = 0_u64;

    loop {
        if lines_read & 511 == 0 && is_cancelled() {
            return Err(ParseFailure::Cancelled);
        }
        lines_read = lines_read.wrapping_add(1);
        line_bytes.clear();
        let bytes_read =
            reader
                .read_until(b'\n', &mut line_bytes)
                .map_err(|_| SafeFailure::Snapshot {
                    kind: SourceKind::M3u,
                    operation: SnapshotOperation::ReadStage,
                    reason: StoreError::Unavailable,
                })?;
        if bytes_read == 0 {
            break;
        }

        let encoded_line = if first_line {
            first_line = false;
            line_bytes
                .strip_prefix(&[0xef, 0xbb, 0xbf])
                .unwrap_or(&line_bytes)
        } else {
            &line_bytes
        };
        let line = std::str::from_utf8(encoded_line)
            .map_err(|_| SafeFailure::InvalidEncoding {
                kind: SourceKind::M3u,
            })?
            .trim();

        if !header_seen {
            if line.is_empty() {
                continue;
            }
            if !is_header(line) {
                return Err(invalid_format(None, M3uFailureKind::MissingHeader).into());
            }
            header_seen = true;
            continue;
        }

        if line.is_empty() {
            continue;
        }

        if is_extinf_directive(line) {
            if let Some(pending) = pending.as_ref() {
                return Err(
                    invalid_format(Some(pending.number), M3uFailureKind::IncompleteEntry).into(),
                );
            }

            let entry = next_entry_number(completed_entries);
            let metadata = line
                .strip_prefix("#EXTINF:")
                .ok_or_else(|| invalid_format(Some(entry), M3uFailureKind::MalformedMetadata))?;
            let metadata_start = metadata.as_ptr() as usize - line_bytes.as_ptr() as usize;
            let metadata_len = metadata.len();
            pending_scratch.clear();
            let parsed_entry =
                parse_metadata(metadata, metadata_start, entry, &mut pending_scratch)?;
            debug_assert!(metadata_start + metadata_len <= line_bytes.len());
            std::mem::swap(&mut pending_extinf_line, &mut line_bytes);
            pending = Some(parsed_entry);
            continue;
        }

        if line.starts_with('#') {
            continue;
        }

        let entry = pending.take().ok_or_else(|| {
            invalid_format(
                Some(next_entry_number(completed_entries)),
                M3uFailureKind::UnexpectedLocation,
            )
        })?;
        let playback = playback_urls.validate(line, entry.number)?;
        completed_entries += 1;
        if is_non_live_path(playback.path()) {
            continue;
        }

        let extinf_str =
            std::str::from_utf8(&pending_extinf_line).expect("validated UTF-8 EXTINF line");
        let raw_group = entry
            .group_title
            .resolve(extinf_str, &pending_scratch)
            .unwrap_or("");
        let normalized_group = normalize_presentation_cow(raw_group);
        if is_non_live_group(normalized_group.as_ref()) {
            continue;
        }
        let group_idx = playlist.intern_group(normalized_group);

        let raw_display = &extinf_str[entry.display_name.0..entry.display_name.1];
        let normalized_display = normalize_presentation_cow(raw_display);
        let name = if normalized_display.is_empty() {
            let raw_tvg_name = entry
                .tvg_name
                .resolve(extinf_str, &pending_scratch)
                .unwrap_or("");
            normalize_presentation_cow(raw_tvg_name)
        } else {
            normalized_display
        };

        let tvg_id = entry
            .tvg_id
            .resolve(extinf_str, &pending_scratch)
            .map(str::trim)
            .unwrap_or("");

        let icon_idx = entry
            .tvg_logo
            .resolve(extinf_str, &pending_scratch)
            .map(str::trim)
            .map_or(ABSENT_ICON, |logo| {
                playlist.intern_icon(&mut icon_urls, logo)
            });

        playlist.push(
            tvg_id,
            name.as_ref(),
            playback.as_str(),
            group_idx,
            icon_idx,
        );
    }

    if !header_seen {
        return Err(invalid_format(None, M3uFailureKind::MissingHeader).into());
    }
    if let Some(pending) = pending {
        return Err(invalid_format(Some(pending.number), M3uFailureKind::IncompleteEntry).into());
    }
    let playlist = playlist.finish();
    if playlist.len() == 0 {
        return Err(SafeFailure::NoPlayableChannels.into());
    }

    Ok(playlist)
}

const fn is_ascii_ws(byte: u8) -> bool {
    // Match `char::is_whitespace()` for all ASCII bytes: 0x09..=0x0D and 0x20.
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn is_header(line: &str) -> bool {
    line.strip_prefix("#EXTM3U").is_some_and(|attributes| {
        attributes.is_empty() || attributes.chars().next().is_some_and(char::is_whitespace)
    })
}

fn is_extinf_directive(line: &str) -> bool {
    line.strip_prefix("#EXTINF").is_some_and(|remainder| {
        remainder.is_empty()
            || remainder.starts_with(':')
            || remainder.chars().next().is_some_and(char::is_whitespace)
    })
}

fn next_entry_number(completed_entries: usize) -> u32 {
    u32::try_from(completed_entries)
        .unwrap_or(u32::MAX - 1)
        .saturating_add(1)
}

fn parse_metadata(
    metadata: &str,
    metadata_offset: usize,
    entry: u32,
    scratch: &mut String,
) -> Result<PendingEntry, SafeFailure> {
    let separator = find_title_separator(metadata, entry)?;
    let metadata_fields = metadata[..separator].trim();
    let fields_start_rel = metadata_fields.as_ptr() as usize - metadata.as_ptr() as usize;

    let duration_end = find_first_whitespace(metadata_fields);
    let duration = &metadata_fields[..duration_end];
    if duration.is_empty() || duration.parse::<i64>().is_err() {
        return Err(invalid_format(
            Some(entry),
            M3uFailureKind::MalformedMetadata,
        ));
    }

    let mut pending = PendingEntry {
        number: entry,
        tvg_id: FieldSpan::Absent,
        tvg_name: FieldSpan::Absent,
        display_name: (
            metadata_offset + separator + 1,
            metadata_offset + metadata.len(),
        ),
        group_title: FieldSpan::Absent,
        tvg_logo: FieldSpan::Absent,
    };
    parse_attributes(
        &metadata_fields[duration_end..],
        metadata_offset + fields_start_rel + duration_end,
        entry,
        scratch,
        &mut pending,
    )?;

    let display_name = &metadata[separator + 1..];
    if !has_non_whitespace_presentation(display_name) {
        let has_tvg_name = match pending.tvg_name {
            FieldSpan::Absent => false,
            FieldSpan::Line(start, end) => has_non_whitespace_presentation(
                &metadata[start - metadata_offset..end - metadata_offset],
            ),
            FieldSpan::Scratch(start, end) => has_non_whitespace_presentation(&scratch[start..end]),
        };
        if !has_tvg_name {
            return Err(invalid_format(Some(entry), M3uFailureKind::EmptyName));
        }
    }

    Ok(pending)
}

fn has_non_whitespace_presentation(value: &str) -> bool {
    if value.is_ascii() {
        value.bytes().any(|byte| !is_ascii_ws(byte))
    } else {
        value.nfkc().any(|character| !character.is_whitespace())
    }
}

fn find_first_whitespace(input: &str) -> usize {
    let bytes = input.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte < 0x80 {
            if is_ascii_ws(byte) {
                return index;
            }
            index += 1;
        } else {
            let Some(character) = input[index..].chars().next() else {
                break;
            };
            if character.is_whitespace() {
                return index;
            }
            index += character.len_utf8();
        }
    }
    bytes.len()
}

fn find_title_separator(metadata: &str, entry: u32) -> Result<usize, SafeFailure> {
    let bytes = metadata.as_bytes();
    let mut quoted = false;
    let mut index = 0;

    while index < bytes.len() {
        if quoted {
            let Some(offset) = memchr2(b'"', b'\\', &bytes[index..]) else {
                return Err(invalid_format(
                    Some(entry),
                    M3uFailureKind::UnterminatedQuote,
                ));
            };
            let pos = index + offset;
            if bytes[pos] == b'\\' {
                if pos + 1 >= bytes.len() {
                    return Err(invalid_format(
                        Some(entry),
                        M3uFailureKind::UnterminatedQuote,
                    ));
                }
                let next = bytes[pos + 1];
                index = if next < 0x80 {
                    pos + 2
                } else {
                    let escaped_len = metadata[pos + 1..].chars().next().map_or(0, char::len_utf8);
                    pos + 1 + escaped_len
                };
            } else {
                if is_quoted_value_terminator(metadata, pos + 1, true) {
                    quoted = false;
                }
                index = pos + 1;
            }
        } else {
            let Some(offset) = memchr2(b'"', b',', &bytes[index..]) else {
                return Err(invalid_format(
                    Some(entry),
                    M3uFailureKind::MalformedMetadata,
                ));
            };
            let pos = index + offset;
            if bytes[pos] == b',' {
                return Ok(pos);
            }
            quoted = true;
            index = pos + 1;
        }
    }

    Err(invalid_format(
        Some(entry),
        if quoted {
            M3uFailureKind::UnterminatedQuote
        } else {
            M3uFailureKind::MalformedMetadata
        },
    ))
}

fn parse_attributes(
    attributes: &str,
    base_offset: usize,
    entry: u32,
    scratch: &mut String,
    pending: &mut PendingEntry,
) -> Result<(), SafeFailure> {
    let bytes = attributes.as_bytes();
    let mut cursor = 0;

    while skip_whitespace(attributes, &mut cursor) {
        let key_start = cursor;
        while cursor < bytes.len() {
            let byte = bytes[cursor];
            if byte < 0x80 {
                if byte == b'=' || is_ascii_ws(byte) {
                    break;
                }
                cursor += 1;
            } else {
                let Some(character) = attributes[cursor..].chars().next() else {
                    break;
                };
                if character.is_whitespace() {
                    break;
                }
                cursor += character.len_utf8();
            }
        }
        let key_end = cursor;
        skip_whitespace(attributes, &mut cursor);

        if key_start == key_end || bytes.get(cursor) != Some(&b'=') {
            return Err(invalid_format(
                Some(entry),
                M3uFailureKind::MalformedMetadata,
            ));
        }
        cursor += 1;
        skip_whitespace(attributes, &mut cursor);

        let key = &attributes[key_start..key_end];
        let known = match_known_attribute(key);

        let span = match bytes.get(cursor) {
            Some(&b'"') => {
                cursor += 1;
                parse_quoted_value(
                    attributes,
                    base_offset,
                    &mut cursor,
                    entry,
                    known.is_some(),
                    scratch,
                )?
            }
            Some(_) => {
                let value_start = cursor;
                while cursor < bytes.len() {
                    let byte = bytes[cursor];
                    if byte < 0x80 {
                        if is_ascii_ws(byte) {
                            break;
                        }
                        cursor += 1;
                    } else {
                        let Some(character) = attributes[cursor..].chars().next() else {
                            break;
                        };
                        if character.is_whitespace() {
                            break;
                        }
                        cursor += character.len_utf8();
                    }
                }
                if known.is_some() {
                    FieldSpan::Line(base_offset + value_start, base_offset + cursor)
                } else {
                    FieldSpan::Absent
                }
            }
            None => {
                return Err(invalid_format(
                    Some(entry),
                    M3uFailureKind::MalformedMetadata,
                ));
            }
        };

        if let Some(known) = known {
            match known {
                KnownAttribute::TvgId => pending.tvg_id = span,
                KnownAttribute::TvgName => pending.tvg_name = span,
                KnownAttribute::GroupTitle => pending.group_title = span,
                KnownAttribute::TvgLogo => pending.tvg_logo = span,
            }
        }
    }

    Ok(())
}

fn parse_quoted_value(
    attributes: &str,
    base_offset: usize,
    cursor: &mut usize,
    entry: u32,
    retain: bool,
    scratch: &mut String,
) -> Result<FieldSpan, SafeFailure> {
    let bytes = attributes.as_bytes();
    let value_start = *cursor;

    // Fast path: no backslash escapes and no embedded unescaped quotes.
    if let Some(offset) = memchr2(b'"', b'\\', &bytes[value_start..]) {
        let pos = value_start + offset;
        if bytes[pos] == b'"' && is_quoted_value_terminator(attributes, pos + 1, false) {
            *cursor = pos + 1;
            return Ok(if retain {
                FieldSpan::Line(base_offset + value_start, base_offset + pos)
            } else {
                FieldSpan::Absent
            });
        }
    } else {
        return Err(invalid_format(
            Some(entry),
            M3uFailureKind::UnterminatedQuote,
        ));
    }

    let scratch_start = scratch.len();
    loop {
        let Some(offset) = memchr2(b'"', b'\\', &bytes[*cursor..]) else {
            return Err(invalid_format(
                Some(entry),
                M3uFailureKind::UnterminatedQuote,
            ));
        };
        let pos = *cursor + offset;
        if retain && pos > *cursor {
            scratch.push_str(&attributes[*cursor..pos]);
        }
        *cursor = pos + 1;

        match bytes[pos] {
            b'"' => {
                if is_quoted_value_terminator(attributes, *cursor, false) {
                    return Ok(if retain {
                        FieldSpan::Scratch(scratch_start, scratch.len())
                    } else {
                        FieldSpan::Absent
                    });
                }
                if retain {
                    scratch.push('"');
                }
            }
            b'\\' => match bytes.get(*cursor) {
                Some(&next @ (b'"' | b'\\')) => {
                    if retain {
                        scratch.push(next as char);
                    }
                    *cursor += 1;
                }
                _ => {
                    if retain {
                        scratch.push('\\');
                    }
                }
            },
            _ => unreachable!("memchr2 only matches '\"' or '\\\\'"),
        }
    }
}

/// Provider feeds sometimes place an unescaped quoted phrase inside a quoted
/// attribute value. A quote closes the value only when what follows is the
/// metadata separator, the end of the attribute list, or another `key=value`
/// attribute. Other quotes remain presentation text.
fn is_quoted_value_terminator(input: &str, after_quote: usize, comma_terminates: bool) -> bool {
    let bytes = input.as_bytes();
    let Some(&next) = bytes.get(after_quote) else {
        return true;
    };
    if comma_terminates && next == b',' {
        return true;
    }
    if next < 0x80 {
        if !is_ascii_ws(next) {
            return false;
        }
    } else if !input[after_quote..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        return false;
    }

    let mut cursor = after_quote;
    skip_whitespace(input, &mut cursor);
    let Some(&next) = bytes.get(cursor) else {
        return true;
    };
    if comma_terminates && next == b',' {
        return true;
    }

    let key_start = cursor;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte < 0x80 {
            if byte == b'=' || is_ascii_ws(byte) || byte == b',' {
                break;
            }
            cursor += 1;
        } else {
            let Some(character) = input[cursor..].chars().next() else {
                break;
            };
            if character.is_whitespace() {
                break;
            }
            cursor += character.len_utf8();
        }
    }
    let key_end = cursor;
    skip_whitespace(input, &mut cursor);
    key_start < key_end && bytes.get(cursor) == Some(&b'=')
}

fn skip_whitespace(input: &str, cursor: &mut usize) -> bool {
    let bytes = input.as_bytes();
    while *cursor < bytes.len() {
        let byte = bytes[*cursor];
        if byte < 0x80 {
            if !is_ascii_ws(byte) {
                break;
            }
            *cursor += 1;
        } else {
            let Some(character) = input[*cursor..].chars().next() else {
                break;
            };
            if !character.is_whitespace() {
                break;
            }
            *cursor += character.len_utf8();
        }
    }
    *cursor < bytes.len()
}

fn match_known_attribute(key: &str) -> Option<KnownAttribute> {
    if key.eq_ignore_ascii_case("tvg-id") {
        Some(KnownAttribute::TvgId)
    } else if key.eq_ignore_ascii_case("tvg-name") {
        Some(KnownAttribute::TvgName)
    } else if key.eq_ignore_ascii_case("group-title") {
        Some(KnownAttribute::GroupTitle)
    } else if key.eq_ignore_ascii_case("tvg-logo") {
        Some(KnownAttribute::TvgLogo)
    } else {
        None
    }
}

fn is_already_normalized_ascii(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return true;
    }
    if is_ascii_ws(bytes[0]) || is_ascii_ws(bytes[bytes.len() - 1]) {
        return false;
    }
    let mut prev_space = false;
    for &byte in bytes {
        if byte == b' ' {
            if prev_space {
                return false;
            }
            prev_space = true;
        } else if is_ascii_ws(byte) {
            return false;
        } else {
            prev_space = false;
        }
    }
    true
}

fn normalize_presentation_cow(value: &str) -> Cow<'_, str> {
    if value.is_ascii() && is_already_normalized_ascii(value) {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(normalize_presentation(value))
    }
}

pub(crate) fn normalize_presentation(value: &str) -> String {
    if value.is_ascii() {
        let mut normalized = String::with_capacity(value.len());
        let mut whitespace_pending = false;
        for byte in value.bytes() {
            if is_ascii_ws(byte) {
                whitespace_pending = !normalized.is_empty();
            } else {
                if whitespace_pending {
                    normalized.push(' ');
                    whitespace_pending = false;
                }
                normalized.push(byte as char);
            }
        }
        return normalized;
    }

    let mut normalized = String::with_capacity(value.len());
    let mut whitespace_pending = false;

    for character in value.nfkc() {
        if character.is_whitespace() {
            whitespace_pending = !normalized.is_empty();
        } else {
            if whitespace_pending {
                normalized.push(' ');
                whitespace_pending = false;
            }
            normalized.push(character);
        }
    }

    normalized
}

fn canonical_ascii_authority_prefix(raw: &str, allow_userinfo: bool) -> Option<&str> {
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))?;
    let (authority, suffix) = rest.split_once('/')?;
    if authority.is_empty() {
        return None;
    }
    let valid_authority = authority.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
            || (allow_userinfo && byte == b'@')
    });
    valid_authority.then(|| &raw[..raw.len() - suffix.len()])
}

const fn is_safe_url_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'/' | b'-' | b'_' | b'.' | b'~' | b':' | b'@' | b'+' | b'=' | b'&'
        )
}

/// Strictly validates an ASCII path + optional query suffix following a
/// canonical `http(s)://<authority>/` prefix. Rejects `%` (percent-encoding,
/// e.g. `%2e%2e`), `\`, `#`, dot-segments (`/.`), and any byte `url::Url` can
/// rewrite so unfamiliar inputs always fall back to full `Url::parse`.
fn is_canonical_ascii_url_suffix(suffix: &str) -> bool {
    if suffix.len() > MAX_FAST_URL_SUFFIX_BYTES {
        return false;
    }
    let bytes = suffix.as_bytes();
    let (path, query) = match memchr::memchr(b'?', bytes) {
        Some(query_start) => (&bytes[..query_start], Some(&bytes[query_start + 1..])),
        None => (bytes, None),
    };
    if path.first() == Some(&b'.') {
        return false;
    }
    let mut prev_slash = false;
    for &byte in path {
        if (prev_slash && byte == b'.') || !is_safe_url_path_byte(byte) {
            return false;
        }
        prev_slash = byte == b'/';
    }
    query.is_none_or(|query| {
        query
            .iter()
            .all(|&byte| is_safe_url_path_byte(byte) || byte == b'?')
    })
}

fn parse_playback(location: &str, entry: u32) -> Result<Url, SafeFailure> {
    let playback = Url::parse(location)
        .map_err(|_| invalid_format(Some(entry), M3uFailureKind::UnsupportedPlaybackSource))?;
    if !matches!(playback.scheme(), "http" | "https") || !playback.has_host() {
        return Err(invalid_format(
            Some(entry),
            M3uFailureKind::UnsupportedPlaybackSource,
        ));
    }

    Ok(playback)
}

/// Only explicit non-live paths or file extensions exclude an entry here.
/// Plain movie/series group names and live stream formats are left alone.
fn is_non_live_path(path: &str) -> bool {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    if ["movie", "series", "vod", "vods", "timeshift"]
        .iter()
        .any(|segment| first.eq_ignore_ascii_case(segment))
    {
        return true;
    }

    let file = path.rsplit('/').next().unwrap_or("");
    if let Some((_, extension)) = file.rsplit_once('.')
        && [
            "mkv", "mp4", "avi", "mov", "m4v", "wmv", "webm", "mpg", "mpeg", "divx", "vob", "iso",
            "3gp", "ogv",
        ]
        .iter()
        .any(|container| extension.eq_ignore_ascii_case(container))
    {
        return true;
    }

    false
}

/// Only explicit bracketed/parenthesized VOD or series group tags exclude an
/// entry. Runs on the normalized group name so fullwidth tags still match.
fn is_non_live_group(group: &str) -> bool {
    if !group.contains(['(', '[']) {
        return false;
    }
    let group = group.to_ascii_lowercase();
    [
        "(vod)", "[vod]", "(serie)", "[serie]", "(series)", "[series]",
    ]
    .iter()
    .any(|tag| group.contains(tag))
}

fn invalid_format(entry: Option<u32>, reason: M3uFailureKind) -> SafeFailure {
    SafeFailure::InvalidFormat { entry, reason }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_playlists_keep_only_live_channels() {
        let mut playlist = String::from("#EXTM3U\n");
        let live = [
            ("/123", "Movies"),
            ("/live/123.ts", "Sky Movies"),
            ("/123.m3u8?next=/movie/file.mp4", "Series"),
            ("/live/series/123", "Drama (Series HD)"),
            ("/123.m2ts", "Live"),
            ("/123.mpegts", "Live"),
            ("/123.m3u", "Live"),
            ("/123.mpd", "Live"),
        ];
        let on_demand = [
            ("//MoViE/123.txt", "Movies"),
            ("/series/123", "Drama"),
            ("/vod/123.m3u8", "Drama"),
            ("/vods/123", "Drama"),
            ("/timeshift/123.ts", "Live"),
            ("/123.MKV?format=ts", "Movies"),
            ("/123.mp4#live", "Movies"),
            ("/123.avi", "Movies"),
            ("/123.ts", "Movies (VOD)"),
            ("/123", "Movies [Vod]"),
            ("/123", "Drama （SeRiE）"),
            ("/123", "Drama [Serie]"),
            ("/123", "Drama (Series)"),
            ("/123", "Drama [Series]"),
        ];
        for (index, (path, group)) in live.into_iter().chain(on_demand).enumerate() {
            use std::fmt::Write as _;
            writeln!(
                playlist,
                "#EXTINF:-1 group-title=\"{group}\",Entry {index}\nhttps://fixture.invalid{path}"
            )
            .expect("writing to a string succeeds");
        }

        let channels = parse(&mut playlist.as_bytes()).expect("playlist is valid");
        let retained: Vec<_> = channels
            .entries()
            .iter()
            .map(|entry| channels.group(entry))
            .collect();
        assert_eq!(retained, live.map(|(_, group)| group));
    }

    #[test]
    fn on_demand_only_playlists_have_no_playable_channels() {
        let playlist = b"#EXTM3U\n#EXTINF:-1,Episode\nhttps://fixture.invalid/series/123\n";
        assert_eq!(
            parse(&mut playlist.as_slice()).err(),
            Some(SafeFailure::NoPlayableChannels)
        );
    }

    #[test]
    fn malformed_entries_are_validated_and_numbered_in_playlist_order() {
        for (tail, reason) in [
            (
                "#EXTINF:invalid group-title=\"(VOD)\",Movie\nhttps://fixture.invalid/movie/2\n",
                M3uFailureKind::MalformedMetadata,
            ),
            (
                "#EXTINF:-1 group-title=\"(VOD)\",Movie\nftp://fixture.invalid/movie/2\n",
                M3uFailureKind::UnsupportedPlaybackSource,
            ),
            (
                "#EXTINF:-1 group-title=\"(VOD)\",Movie\n",
                M3uFailureKind::IncompleteEntry,
            ),
            (
                "https://fixture.invalid/movie/2\n",
                M3uFailureKind::UnexpectedLocation,
            ),
        ] {
            let playlist =
                format!("#EXTM3U\n#EXTINF:-1,Movie\nhttps://fixture.invalid/movie/1\n{tail}");
            assert_eq!(
                parse(&mut playlist.as_bytes()).err(),
                Some(SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason
                })
            );
        }
    }

    #[test]
    fn parser_and_catalog_match_base_06d94f96_golden_across_edge_cases() {
        use crate::{
            catalog::ChannelCatalog,
            domain::{
                ChannelQuery, PageLimit, PageRequest, SourceConfiguration, SourceConfigurationInput,
            },
        };

        let playlist = concat!(
            "\u{feff}#EXTM3U url-tvg=\"https://guide.invalid/epg.xml\"\n",
            "#EXTINF:-1 tvg-id=\"ch.1\" tvg-logo=\"https://cdn.invalid/logos/a.png\" group-title=\"News\" catchup=\"default\",Alpha HD\n",
            "http://stream.invalid:8080/live/101.ts?token=abc&fmt=ts\n",
            "#EXTINF:-1 tvg-id=\"ch.2\" tvg-logo=\"https://cdn.invalid/logos/a.png\" group-title=\"News\" tvg-chno=\"2\",Beta\n",
            "http://stream.invalid:8080/live/102.ts?token=xyz\n",
            "#EXTINF:-1 tvg-id=\"vod.dot\" tvg-logo=\"https://cdn.invalid/logos/b.png\" group-title=\"News\",Disguised Movie\n",
            "http://stream.invalid:8080/live/%2e%2e/movie/1\n",
            "#EXTINF:-1 group-title=\"News\",Dot Segment Movie\n",
            "http://stream.invalid:8080/live/../movie/2\n",
            "#EXTINF:-1 group-title=\"News\",Dot Segment Live\n",
            "http://stream.invalid:8080/live/./103.ts\n",
            "#EXTINF:-1 group-title=\"News\",Backslash Canonical\n",
            "http://stream.invalid:8080/live\\104.ts#frag\n",
            "#EXTINF:-1 group-title=\"News\",Default Port Uppercase\n",
            "HTTP://STREAM.INVALID:80/live/105.ts\n",
            "#EXTINF:-1 group-title=\"News\",IPv6 Source\n",
            "http://[::1]:8080/live/106.ts\n",
            "#EXTINF:-1 tvg-logo=\"https://user:pass@cdn.invalid/secret.png\" group-title=\"News\",Userinfo Stream\n",
            "https://user:pass@stream.invalid:443/live/107.ts\n",
            "#EXTINF:-1\x0btvg-id=\"\x0bch.vt\x0c\"\x0ctvg-logo=\"https://cdn.invalid/logos/c.png\"\x0bgroup-title=\"Sport\x0b\x0cLive\",Gamma\x0b\x0cHD\n",
            "http://stream.invalid:8080/live/108.ts\n",
            "#EXTINF:-1 tvg-name=\"Quoted \\\"Show\\\" \\\\ \\x\" group-title=\"Talk \"Prime\" TV\" extra=\"ignored \\\"quote\\\"\",   \x0b \n",
            "http://stream.invalid:8080/live/109.ts\n",
            "#EXTINF:-1\u{00a0}group-title=\"Drama （SeRiE）\",Fullwidth Excluded\n",
            "http://stream.invalid:8080/live/110.ts\n",
            "#EXTINF:-1\u{00a0}tvg-id=\"\u{00a0}svt.1\u{3000}\" group-title=\"Café\u{3000}TV\" tvg-logo=\"https://cdn.invalid/logos/d.png#frag\",Café\u{00a0}News\n",
            "http://stream.invalid:8080/live/111.ts\n",
            "#EXTINF:-1 tvg-name=\"Malmö \\é Live\" group-title=\"Nordic \\\"TV\\\"\",\u{3000}\u{00a0}\n",
            "http://stream.invalid:8080/live/111b.ts\n",
            "#EXTINF:-1 tvg-logo=\"https://cdn.invalid/logos/%2e%2e/icon.png\" group-title=\"News\",Percent Icon\n",
            "http://stream.invalid:8080/live/112.ts\n",
            "#EXTINF:-1 group-title=Films,Space Path\n",
            "http://stream.invalid:8080/live/space path.ts\n",
            "#EXTINF:-1 group-title=Films,Ignored MKV\n",
            "http://stream.invalid:8080/live/113.MKV?x=1\n",
            "#EXTINF:-1 group-title=Films,Kept TS\n",
            "http://stream.invalid:8080/live/114.ts\n",
        );

        let parsed = parse(&mut playlist.as_bytes()).expect("parser succeeds");
        let actual_fields: Vec<_> = parsed
            .entries()
            .iter()
            .map(|entry| {
                (
                    parsed.tvg_id(entry),
                    parsed.name(entry),
                    parsed.group(entry),
                    parsed.playback(entry),
                    parsed.icon(entry),
                )
            })
            .collect();
        let expected_fields = vec![
            (
                "ch.1",
                "Alpha HD",
                "News",
                "http://stream.invalid:8080/live/101.ts?token=abc&fmt=ts",
                Some("https://cdn.invalid/logos/a.png"),
            ),
            (
                "ch.2",
                "Beta",
                "News",
                "http://stream.invalid:8080/live/102.ts?token=xyz",
                Some("https://cdn.invalid/logos/a.png"),
            ),
            (
                "",
                "Dot Segment Live",
                "News",
                "http://stream.invalid:8080/live/103.ts",
                None,
            ),
            (
                "",
                "Backslash Canonical",
                "News",
                "http://stream.invalid:8080/live/104.ts#frag",
                None,
            ),
            (
                "",
                "Default Port Uppercase",
                "News",
                "http://stream.invalid/live/105.ts",
                None,
            ),
            (
                "",
                "IPv6 Source",
                "News",
                "http://[::1]:8080/live/106.ts",
                None,
            ),
            (
                "",
                "Userinfo Stream",
                "News",
                "https://user:pass@stream.invalid/live/107.ts",
                None,
            ),
            (
                "ch.vt",
                "Gamma HD",
                "Sport Live",
                "http://stream.invalid:8080/live/108.ts",
                Some("https://cdn.invalid/logos/c.png"),
            ),
            (
                "",
                "Quoted \"Show\" \\ \\x",
                "Talk \"Prime\" TV",
                "http://stream.invalid:8080/live/109.ts",
                None,
            ),
            (
                "svt.1",
                "Café News",
                "Café TV",
                "http://stream.invalid:8080/live/111.ts",
                Some("https://cdn.invalid/logos/d.png#frag"),
            ),
            (
                "",
                "Malmö \\é Live",
                "Nordic \"TV\"",
                "http://stream.invalid:8080/live/111b.ts",
                None,
            ),
            (
                "",
                "Percent Icon",
                "News",
                "http://stream.invalid:8080/live/112.ts",
                Some("https://cdn.invalid/logos/%2e%2e/icon.png"),
            ),
            (
                "",
                "Space Path",
                "Films",
                "http://stream.invalid:8080/live/space%20path.ts",
                None,
            ),
            (
                "",
                "Kept TS",
                "Films",
                "http://stream.invalid:8080/live/114.ts",
                None,
            ),
        ];
        assert_eq!(actual_fields, expected_fields);

        // Pin Channel Identifiers, numbers, and flat-catalog byte digest
        // recorded directly from base commit 06d94f96.
        let config = SourceConfiguration::parse(SourceConfigurationInput::new(
            "https://provider.fixture.invalid/diff.m3u",
            None::<String>,
        ))
        .expect("config parses");
        let generation =
            config.catalog_generation(&[7; 32], chrono::DateTime::<chrono::Utc>::UNIX_EPOCH, None);
        let catalog = ChannelCatalog::from_parsed(
            &config,
            &parsed,
            None,
            generation,
            chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
        );
        let page = catalog
            .channels_page(&ChannelQuery::all(PageRequest::first(
                PageLimit::new(50).expect("limit valid"),
            )))
            .expect("channels page");
        let actual_items: Vec<_> = page
            .items()
            .iter()
            .map(|item| (item.number(), item.id().as_str(), item.name(), item.group()))
            .collect();
        let expected_items = vec![
            (
                1,
                "ch1_c4ba991c63652927753b8282f15444ccea12a30ca34fb9d88b360b42d4808910",
                "Alpha HD",
                "News",
            ),
            (
                2,
                "ch1_e3f7b86b855f82418091c5c59976915779056336958607129904b3543b5e7a5e",
                "Beta",
                "News",
            ),
            (
                3,
                "ch1_206a6202ddec4582159a6e4e678519fabc7aaf7154e498a0feab657c46b2d86d",
                "Dot Segment Live",
                "News",
            ),
            (
                4,
                "ch1_cb9113f9078788056ca946a6bf8e51cdb750c2b9f6176ec5db36029efb5c7811",
                "Backslash Canonical",
                "News",
            ),
            (
                5,
                "ch1_2adcd2ea49c1bf20b9128f107749e36b7df7038b771db169493d3ae1a494d228",
                "Default Port Uppercase",
                "News",
            ),
            (
                6,
                "ch1_ea28a27faf41672198b75565d54b7d876198e18b8840f77e9e18146c55dd5589",
                "IPv6 Source",
                "News",
            ),
            (
                7,
                "ch1_b20db8937cc022812df16a30e8487897ef5226bf560bacfb8d37fe666f44e2f2",
                "Userinfo Stream",
                "News",
            ),
            (
                8,
                "ch1_72b6d6bf958b7429146724b260a57cdd09418cc95b6ddfadba3310dd314ce5e8",
                "Percent Icon",
                "News",
            ),
            (
                9,
                "ch1_d3ed0872941db283676a12c9ce8efa2c843afbc7cd75295bd19dae4c7c2d8724",
                "Gamma HD",
                "Sport Live",
            ),
            (
                10,
                "ch1_cd5124ea5294695352293d0bb7c6f610fccb065b271371f5b01b5b1a3425a402",
                "Quoted \"Show\" \\ \\x",
                "Talk \"Prime\" TV",
            ),
            (
                11,
                "ch1_ad8b1fb72d44f8b68f3e6b55b8f0559659934f68d582985db37269c1abf62c38",
                "Café News",
                "Café TV",
            ),
            (
                12,
                "ch1_0f5492a854355e0670d4ec44ee96ee923664c2aaf2943ffa21cca6a33af1632f",
                "Malmö \\é Live",
                "Nordic \"TV\"",
            ),
            (
                13,
                "ch1_39627a849e2112dd81ab5bd7991a30b2991ce95ee758d963fe3db1ae874adfbb",
                "Space Path",
                "Films",
            ),
            (
                14,
                "ch1_768ed5088b9d1e94fd0f8f5a61333ff2a25524c74528ff61dfc70019f0620365",
                "Kept TS",
                "Films",
            ),
        ];
        assert_eq!(actual_items, expected_items);
        // The flat bytes embed the catalog generation, which binds the M3U
        // acquisition time (the Unix epoch here) since ADR 0013.
        assert_eq!(
            blake3::hash(catalog.as_bytes()).to_hex().as_str(),
            "2a1ba1abdb2cabd4f8ddf6313c1224b87756f5566d26f049633315fe68b75e91"
        );
    }

    #[test]
    fn url_caches_match_uncached_parsers_across_canonical_and_fallback_inputs() {
        let mut playback_cache = PlaybackUrlCache::default();
        let playback_cases = [
            "http://stream.invalid:8080/live/101.ts?token=abc&fmt=ts",
            "http://stream.invalid:8080/live/102.ts?a=1?b=2",
            "http://stream.invalid:8080/live/%2e%2e/movie/1",
            "http://stream.invalid:8080/live/../movie/2",
            "http://stream.invalid:8080/live/./103.ts",
            "http://stream.invalid:8080/.hidden/103.ts",
            "http://stream.invalid:8080/live\\104.ts#frag",
            "http://stream.invalid:8080/live/space path.ts",
            "http://stream.invalid:8080/live/café.ts",
            "HTTP://STREAM.INVALID:80/live/105.ts",
            "http://[::1]:8080/live/106.ts",
            "https://user:pass@stream.invalid:443/live/107.ts",
            "http://bad host:8080/live/2.ts",
            "ftp://stream.invalid:8080/live/2.ts",
        ];
        for (idx, location) in playback_cases.into_iter().enumerate() {
            let entry = (idx + 1) as u32;
            let cached = playback_cache
                .validate(location, entry)
                .map(|url| (url.as_str().to_owned(), url.path().to_owned()));
            let reference = parse_playback(location, entry)
                .map(|url| (url.as_str().to_owned(), url.path().to_owned()));
            assert_eq!(cached, reference, "playback mismatch for {location:?}");
        }

        let mut icon_cache = IconUrlCache::default();
        let icon_cases = [
            "https://cdn.invalid/logos/a.png",
            "https://cdn.invalid/logos/b.png?v=2",
            "https://cdn.invalid/logos/%2e%2e/icon.png",
            "https://cdn.invalid/logos/d.png#frag",
            "https://cdn.invalid/logos/bad\x07.png",
            "https://cdn.invalid/logos/bad space.png",
            "https://cdn.invalid/logos/café.png",
            "https://user:pass@cdn.invalid/secret.png",
            "https://\\user:pass@cdn.invalid/secret.png",
            "ftp://cdn.invalid/logos/a.png",
            "not-a-url",
        ];
        for logo in icon_cases {
            assert_eq!(
                icon_cache.is_valid(logo),
                parse_channel_icon_url(logo).is_some(),
                "icon mismatch for {logo:?}"
            );
        }
    }

    #[test]
    fn unified_parser_reports_first_numbered_errors() {
        let valid_prefix =
            "#EXTM3U\n#EXTINF:-1 group-title=\"News\",One\nhttp://stream.invalid:8080/live/1.ts\n";
        let malformed_cases = [
            (
                "not a header\n".to_owned(),
                SafeFailure::InvalidFormat {
                    entry: None,
                    reason: M3uFailureKind::MissingHeader,
                },
            ),
            (
                format!(
                    "{valid_prefix}#EXTINF:-1\x0bgroup-title=\"unterminated,Two\nhttp://stream.invalid:8080/live/2.ts\n"
                ),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::UnterminatedQuote,
                },
            ),
            (
                format!(
                    "{valid_prefix}#EXTINF:-1\u{00a0}group-title=\"unterminated\\é\nhttp://stream.invalid:8080/live/2.ts\n"
                ),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::UnterminatedQuote,
                },
            ),
            (
                format!(
                    "{valid_prefix}#EXTINF:-1\x0b,  \x0b\x0c \nhttp://stream.invalid:8080/live/2.ts\n"
                ),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::EmptyName,
                },
            ),
            (
                format!(
                    "{valid_prefix}#EXTINF:-1\u{00a0},\u{3000}\u{00a0}\nhttp://stream.invalid:8080/live/2.ts\n"
                ),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::EmptyName,
                },
            ),
            (
                format!(
                    "{valid_prefix}#EXTINF:-1 extra=\"ok\" broken,Two\nhttp://stream.invalid:8080/live/2.ts\n"
                ),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::UnterminatedQuote,
                },
            ),
            (
                format!(
                    "{valid_prefix}#EXTINF:-1 broken,Two\nhttp://stream.invalid:8080/live/2.ts\n"
                ),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::MalformedMetadata,
                },
            ),
            (
                format!("{valid_prefix}#EXTINF:-1,Two\nhttp://bad host:8080/live/2.ts\n"),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::UnsupportedPlaybackSource,
                },
            ),
            (
                format!("{valid_prefix}#EXTINF:-1,Two\nftp://stream.invalid:8080/live/2.ts\n"),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::UnsupportedPlaybackSource,
                },
            ),
            (
                format!(
                    "{valid_prefix}#EXTINF:-1,Two\n#EXTINF:-1,Three\nhttp://stream.invalid:8080/live/3.ts\n"
                ),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::IncompleteEntry,
                },
            ),
            (
                format!("{valid_prefix}http://stream.invalid:8080/live/orphan.ts\n"),
                SafeFailure::InvalidFormat {
                    entry: Some(2),
                    reason: M3uFailureKind::UnexpectedLocation,
                },
            ),
        ];

        for (case, expected) in malformed_cases {
            assert_eq!(
                parse(&mut case.as_bytes()).err(),
                Some(expected),
                "unexpected error for case: {case:?}"
            );
        }
    }
}
