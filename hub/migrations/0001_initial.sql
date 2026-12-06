-- Sparrow Hub schema, version 1.
-- The Hub never stores Playback Sources, source locations, provider URLs or credentials.

-- One row per cache key: SHA-256 hex of the model id, the prompt version and the exact
-- classifier input sent to the model (see README "Cache key"). A row exists only for a
-- completed classification; model errors are never cached as answers. `ready` is
-- final; `unknown` is a hit for 24 hours and may then be replaced.
CREATE TABLE event_enrichment (
  cache_key TEXT PRIMARY KEY NOT NULL CHECK (length(cache_key) = 64),
  state TEXT NOT NULL CHECK (state IN ('ready', 'unknown')),
  sport TEXT NOT NULL CHECK (sport IN (
    'football', 'ice_hockey', 'handball', 'basketball', 'floorball', 'bandy',
    'tennis', 'motorsport', 'winter', 'combat', 'golf', 'cue_darts',
    'equestrian', 'american', 'volleyball', 'athletics', 'esports',
    'other_sport', 'not_sport'
  )),
  confidence REAL NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
  model TEXT NOT NULL,
  prompt_version INTEGER NOT NULL CHECK (prompt_version >= 1),
  classified_at TEXT NOT NULL
) STRICT;

-- Consecutive model failures per cache key since its last answer; drives the backoff
-- that keeps a failing input from taking the classification budget on every request.
CREATE TABLE enrichment_failure (
  cache_key TEXT PRIMARY KEY NOT NULL CHECK (length(cache_key) = 64),
  failures INTEGER NOT NULL CHECK (failures >= 1),
  last_failed_at TEXT NOT NULL
) STRICT;

-- Follows: one row per (kind, Channel Group, normalized value). The higher `revision`
-- wins; on an equal revision `removed` wins. `group_key` is '' for kinds without a group.
CREATE TABLE follows (
  kind TEXT NOT NULL CHECK (kind IN ('team', 'phrase', 'sport', 'channel')),
  group_key TEXT NOT NULL,
  value_key TEXT NOT NULL CHECK (length(value_key) >= 1),
  group_name TEXT,
  value TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('active', 'removed')),
  revision INTEGER NOT NULL CHECK (revision >= 0),
  updated_at TEXT NOT NULL,
  CHECK ((kind = 'channel') = (group_name IS NOT NULL)),
  CHECK (group_key = coalesce(group_name, '')),
  PRIMARY KEY (kind, group_key, value_key)
) STRICT;

-- Watch History in insertion order. `seq` backs the opaque cursor, so a record
-- uploaded late is still read by a device whose cursor is ahead in time.
CREATE TABLE watch_history (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE CHECK (length(id) = 36),
  device_id TEXT NOT NULL,
  started_at TEXT NOT NULL,
  ended_at TEXT NOT NULL CHECK (ended_at >= started_at),
  watched_seconds INTEGER NOT NULL CHECK (watched_seconds >= 0),
  channel_name TEXT NOT NULL,
  group_name TEXT NOT NULL,
  subject_title TEXT,
  subject_home TEXT,
  subject_away TEXT,
  subject_label TEXT,
  subject_sport TEXT CHECK (subject_sport IS NULL OR subject_sport IN (
    'football', 'ice_hockey', 'handball', 'basketball', 'floorball', 'bandy',
    'tennis', 'motorsport', 'winter', 'combat', 'golf', 'cue_darts',
    'equestrian', 'american', 'volleyball', 'athletics', 'esports',
    'other_sport', 'not_sport'
  )),
  subject_starts_at TEXT,
  received_at TEXT NOT NULL,
  CHECK (subject_title IS NOT NULL OR (
    subject_home IS NULL AND subject_away IS NULL AND subject_label IS NULL
    AND subject_sport IS NULL AND subject_starts_at IS NULL
  ))
) STRICT;
