-- Sparrow Hub schema, version 1.
-- The Hub never stores Playback Sources, source locations, provider URLs or credentials.
-- Sport ids are not constrained here: the wire and row parsers own that set, and
-- SQLite cannot change a CHECK without rebuilding the table.
-- Nothing prunes these tables yet: enrichment rows are about 200 bytes and Follows a
-- small set, far inside D1 Free's 500 MB; Watch History grows with viewing.

-- One row per cache key: SHA-256 hex of the model's cache identity (model id and the
-- exact question) and the exact classifier input (see `cacheKeyOf`). A row
-- exists only for a completed classification; model errors are never cached as
-- answers. A key keeps the most confident answer ever stored for it (on equal
-- confidence the lower Sport id) and the latest classification time, which schedules
-- the retry of an answer below the threshold. Whether an answer is `ready` or
-- `unknown` is decided when answering, from `confidence` and the configured threshold.
CREATE TABLE event_enrichment (
  cache_key TEXT PRIMARY KEY NOT NULL CHECK (length(cache_key) = 64),
  sport TEXT NOT NULL,
  confidence REAL NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
  last_classified_at TEXT NOT NULL
) STRICT;

-- Consecutive model failures per cache key since its last answer; drives the backoff
-- that keeps a failing input from taking the classification budget on every request.
CREATE TABLE enrichment_failure (
  cache_key TEXT PRIMARY KEY NOT NULL CHECK (length(cache_key) = 64),
  failures INTEGER NOT NULL CHECK (failures >= 1),
  last_failed_at TEXT NOT NULL
) STRICT;

-- Follows: one row per (kind, Channel Group, normalized value). The higher `revision`
-- wins; on an equal revision `removed` wins. `channel_group` is the exact Channel
-- Group of a channel Follow, where '' is the real "no group" value; other kinds have
-- no group and store '', which cannot collide because `kind` is part of the key.
CREATE TABLE follows (
  kind TEXT NOT NULL CHECK (kind IN ('team', 'phrase', 'sport', 'channel')),
  channel_group TEXT NOT NULL CHECK (kind = 'channel' OR channel_group = ''),
  value_key TEXT NOT NULL CHECK (length(value_key) >= 1),
  value TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('active', 'removed')),
  revision INTEGER NOT NULL CHECK (revision >= 0),
  updated_at TEXT NOT NULL,
  PRIMARY KEY (kind, channel_group, value_key)
) STRICT;

-- This database's generation, random per creation. History cursors carry it, so a
-- cursor from before the database was recreated is refused rather than reused.
CREATE TABLE hub_generation (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  generation TEXT NOT NULL CHECK (length(generation) = 16)
) STRICT;
INSERT INTO hub_generation (id, generation) VALUES (1, lower(hex(randomblob(8))));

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
  subject_sport TEXT,
  subject_starts_at TEXT,
  CHECK (subject_title IS NOT NULL OR (
    subject_home IS NULL AND subject_away IS NULL AND subject_label IS NULL
    AND subject_sport IS NULL AND subject_starts_at IS NULL
  ))
) STRICT;
