CREATE TABLE skills (
    id TEXT PRIMARY KEY,
    scope TEXT,
    deprecated INTEGER NOT NULL DEFAULT 0 CHECK(deprecated IN (0, 1)),
    -- rowid of this skill's skills_fts entry, so republishing replaces it by
    -- rowid instead of scanning the whole index for the id.
    fts_rowid INTEGER,
    -- 'agent' entries are subagent definitions generated as native files, never
    -- served as skills; fixed at first publication, like scope.
    kind TEXT NOT NULL DEFAULT 'skill' CHECK(kind IN ('skill', 'agent'))
);

CREATE TABLE revisions (
    id TEXT NOT NULL REFERENCES skills(id),
    version INTEGER NOT NULL CHECK(version > 0),
    description TEXT NOT NULL,
    tags TEXT NOT NULL,
    content TEXT NOT NULL,
    evidence TEXT NOT NULL,
    expected_version INTEGER NOT NULL CHECK(expected_version >= 0),
    status TEXT NOT NULL DEFAULT 'published' CHECK(status IN ('published', 'superseded')),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    reviewed_at TEXT,
    review_note TEXT,
    -- Agent revisions: JSON {role, tier, effort?, tools?, skills?}; NULL for skills.
    meta TEXT,
    PRIMARY KEY (id, version)
);

CREATE TABLE outcomes (
    id TEXT NOT NULL,
    version INTEGER NOT NULL,
    result TEXT NOT NULL CHECK(result IN ('helped', 'failed', 'not_applicable')),
    note TEXT NOT NULL,
    project TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    FOREIGN KEY (id, version) REFERENCES revisions(id, version)
);

CREATE INDEX outcomes_by_revision ON outcomes(id, version, result);

-- One report per revision, project and UTC day, so a chatty session can't
-- inflate a skill's score. COALESCE because NULLs never collide in an index.
CREATE UNIQUE INDEX outcomes_once_per_day
    ON outcomes(id, version, COALESCE(project, ''), substr(created_at, 1, 10));

-- Successful get_skill calls, one per revision, project and UTC day (same
-- shape as outcomes_once_per_day), so `outcomes --unreported` can find loads
-- that never got a report. Local telemetry: not exported or imported.
CREATE TABLE loads (
    id TEXT NOT NULL,
    version INTEGER NOT NULL,
    project TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    FOREIGN KEY (id, version) REFERENCES revisions(id, version)
);

CREATE UNIQUE INDEX loads_once_per_day
    ON loads(id, version, COALESCE(project, ''), substr(created_at, 1, 10));

CREATE TABLE hook_state (
    session_id TEXT PRIMARY KEY,
    transcript_offset INTEGER NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- Devin hook payloads carry no transcript path, so worked/reviewed flags are
-- tracked per session instead of scanning the transcript like the Claude hook.
CREATE TABLE devin_hook_state (
    session_id TEXT PRIMARY KEY,
    worked INTEGER NOT NULL DEFAULT 0 CHECK(worked IN (0, 1)),
    reviewed INTEGER NOT NULL DEFAULT 0 CHECK(reviewed IN (0, 1)),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- updated_at dates the last write so abandoned sessions can be pruned; the
-- triggers keep it current without every upsert having to remember it.
CREATE TRIGGER hook_state_touch AFTER UPDATE OF transcript_offset ON hook_state
BEGIN
    UPDATE hook_state SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE session_id = NEW.session_id;
END;

CREATE TRIGGER devin_hook_state_touch AFTER UPDATE OF worked, reviewed ON devin_hook_state
BEGIN
    UPDATE devin_hook_state SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE session_id = NEW.session_id;
END;

-- porter stems English words ("restarts", "restarting" -> "restart") on both the
-- indexed text and the query, so inflections match each other.
CREATE VIRTUAL TABLE skills_fts USING fts5(
    id, description, tags, content,
    tokenize = 'porter unicode61 remove_diacritics 2'
);

-- prior_helped/prior_failed are the counts of the immediately preceding
-- published version, so search can carry part of a skill's track record
-- across a republish instead of resetting it to zero.
CREATE VIEW current_skills AS
SELECT r.id, r.version, r.description, r.tags, r.content, s.scope, s.deprecated, s.kind, r.meta,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.version = r.version AND o.result = 'helped') AS helped,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.version = r.version AND o.result = 'failed') AS failed,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.version = r.version AND o.result = 'not_applicable') AS not_applicable,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.result = 'helped'
        AND o.version = (SELECT MAX(p.version) FROM revisions p
            WHERE p.id = r.id AND p.status = 'published' AND p.version < r.version)) AS prior_helped,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.result = 'failed'
        AND o.version = (SELECT MAX(p.version) FROM revisions p
            WHERE p.id = r.id AND p.status = 'published' AND p.version < r.version)) AS prior_failed
FROM skills s
JOIN revisions r ON r.id = s.id
WHERE r.status = 'published'
    AND r.version = (SELECT MAX(p.version) FROM revisions p WHERE p.id = r.id AND p.status = 'published');

-- The models each client's tiers map to, ranked: file generation uses the enabled row
-- with the lowest `priority` (ties by insertion order). `effort` is '' when none; an
-- OpenCode provider is the `provider/` prefix of its model; `provider` is '' when
-- unknown (a bare model from `set`, or pre-v9 data). Machine-local configuration
-- (model availability depends on the machine): not exported or imported.
CREATE TABLE client_models (
    id INTEGER PRIMARY KEY,
    client TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    tier TEXT NOT NULL CHECK(tier IN ('high', 'mid', 'low')),
    effort TEXT NOT NULL DEFAULT '',
    priority INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
    UNIQUE (client, tier, provider, model, effort)
);

-- The version each client reported when setup last ran, so hooks can pick version-
-- dependent behavior without running the client's CLI. Machine-local: not exported or
-- imported.
CREATE TABLE client_versions (
    client TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    detected_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- Local usage telemetry: what was searched, suggested, loaded, delegated to, and where
-- hooks or the MCP server failed. Never prompt text, file contents, or absolute paths;
-- nothing leaves the machine. Machine-local: not exported or imported. Rows older than
-- 180 days are deleted when the vault is opened; `event_counts` and `event_totals` keep
-- their totals.
CREATE TABLE events (
    id INTEGER PRIMARY KEY,
    at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    client TEXT,
    client_version TEXT,
    project TEXT,
    session TEXT,
    kind TEXT NOT NULL,
    subject TEXT,
    version INTEGER,
    data TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(data))
);

CREATE INDEX events_at ON events(at);
CREATE INDEX events_kind_at ON events(kind, at);

-- Permanent usage totals, kept by the `events_count` trigger in the same transaction as
-- each event and never pruned, so lifetime usage survives the 180-day event retention.
-- `event_counts` holds one row per UTC day, kind, client, project, subject, version and
-- detail; `event_totals` one row per kind, subject, version and detail over all time, with
-- the exact first and last time. `detail` is a short label from the event's data (search:
-- 'empty' when nothing was found; delegation: the model; outcome: the result;
-- mcp_error/hook_error: 'tool-or-hook:class'). Each search also adds a `search_result` row
-- per returned id and each suggestion a `suggested` row per suggested skill. Counts and
-- ids only: never query text or other free text. Absent fields are '' (version 0).
-- Machine-local: not exported or imported.
CREATE TABLE event_counts (
    day TEXT NOT NULL,
    kind TEXT NOT NULL,
    client TEXT NOT NULL DEFAULT '',
    project TEXT NOT NULL DEFAULT '',
    subject TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 0,
    detail TEXT NOT NULL DEFAULT '',
    n INTEGER NOT NULL CHECK(n > 0),
    PRIMARY KEY (day, kind, client, project, subject, version, detail)
) WITHOUT ROWID;
CREATE INDEX event_counts_subject ON event_counts(subject, kind);
CREATE TABLE event_totals (
    kind TEXT NOT NULL,
    subject TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 0,
    detail TEXT NOT NULL DEFAULT '',
    n INTEGER NOT NULL CHECK(n > 0),
    first_at TEXT NOT NULL,
    last_at TEXT NOT NULL,
    PRIMARY KEY (kind, subject, version, detail)
) WITHOUT ROWID;
CREATE INDEX event_totals_subject ON event_totals(subject, kind);

CREATE TRIGGER events_count AFTER INSERT ON events
BEGIN
    INSERT INTO event_counts (day, kind, client, project, subject, version, detail, n)
    SELECT substr(NEW.at, 1, 10), NEW.kind, COALESCE(NEW.client, ''), COALESCE(NEW.project, ''),
        COALESCE(NEW.subject, ''), COALESCE(NEW.version, 0),
        substr(CASE NEW.kind
            WHEN 'search' THEN CASE WHEN json_extract(NEW.data, '$.total') = 0 THEN 'empty' ELSE '' END
            WHEN 'delegation' THEN COALESCE(json_extract(NEW.data, '$.model'), '')
            WHEN 'outcome' THEN COALESCE(json_extract(NEW.data, '$.result'), '')
            WHEN 'mcp_error' THEN COALESCE(json_extract(NEW.data, '$.tool'), '') || ':' || COALESCE(json_extract(NEW.data, '$.class'), '')
            WHEN 'hook_error' THEN COALESCE(json_extract(NEW.data, '$.hook'), '') || ':' || COALESCE(json_extract(NEW.data, '$.class'), '')
            ELSE '' END, 1, 64), 1
    WHERE true
    ON CONFLICT (day, kind, client, project, subject, version, detail) DO UPDATE SET n = n + excluded.n;
    INSERT INTO event_totals (kind, subject, version, detail, n, first_at, last_at)
    SELECT NEW.kind, COALESCE(NEW.subject, ''), COALESCE(NEW.version, 0),
        substr(CASE NEW.kind
            WHEN 'search' THEN CASE WHEN json_extract(NEW.data, '$.total') = 0 THEN 'empty' ELSE '' END
            WHEN 'delegation' THEN COALESCE(json_extract(NEW.data, '$.model'), '')
            WHEN 'outcome' THEN COALESCE(json_extract(NEW.data, '$.result'), '')
            WHEN 'mcp_error' THEN COALESCE(json_extract(NEW.data, '$.tool'), '') || ':' || COALESCE(json_extract(NEW.data, '$.class'), '')
            WHEN 'hook_error' THEN COALESCE(json_extract(NEW.data, '$.hook'), '') || ':' || COALESCE(json_extract(NEW.data, '$.class'), '')
            ELSE '' END, 1, 64), 1, NEW.at, NEW.at
    WHERE true
    ON CONFLICT (kind, subject, version, detail) DO UPDATE SET
        n = n + excluded.n,
        first_at = min(first_at, excluded.first_at),
        last_at = max(last_at, excluded.last_at);
    INSERT INTO event_counts (day, kind, client, project, subject, version, detail, n)
    SELECT substr(NEW.at, 1, 10), 'search_result', COALESCE(NEW.client, ''), COALESCE(NEW.project, ''),
        j.value, 0,
        '', 1
    FROM json_each(NEW.data, '$.ids') j
    WHERE NEW.kind = 'search' AND json_type(NEW.data, '$.ids') = 'array' AND j.type = 'text'
    ON CONFLICT (day, kind, client, project, subject, version, detail) DO UPDATE SET n = n + excluded.n;
    INSERT INTO event_totals (kind, subject, version, detail, n, first_at, last_at)
    SELECT 'search_result', j.value, 0,
        '', 1, NEW.at, NEW.at
    FROM json_each(NEW.data, '$.ids') j
    WHERE NEW.kind = 'search' AND json_type(NEW.data, '$.ids') = 'array' AND j.type = 'text'
    ON CONFLICT (kind, subject, version, detail) DO UPDATE SET
        n = n + excluded.n,
        first_at = min(first_at, excluded.first_at),
        last_at = max(last_at, excluded.last_at);
    INSERT INTO event_counts (day, kind, client, project, subject, version, detail, n)
    SELECT substr(NEW.at, 1, 10), 'suggested', COALESCE(NEW.client, ''), COALESCE(NEW.project, ''),
        json_extract(j.value, '$.id'), COALESCE(json_extract(j.value, '$.version'), 0),
        '', 1
    FROM json_each(NEW.data, '$.suggested') j
    WHERE NEW.kind = 'suggest' AND json_type(NEW.data, '$.suggested') = 'array'
          AND j.type = 'object' AND json_type(j.value, '$.id') = 'text'
    ON CONFLICT (day, kind, client, project, subject, version, detail) DO UPDATE SET n = n + excluded.n;
    INSERT INTO event_totals (kind, subject, version, detail, n, first_at, last_at)
    SELECT 'suggested', json_extract(j.value, '$.id'), COALESCE(json_extract(j.value, '$.version'), 0),
        '', 1, NEW.at, NEW.at
    FROM json_each(NEW.data, '$.suggested') j
    WHERE NEW.kind = 'suggest' AND json_type(NEW.data, '$.suggested') = 'array'
          AND j.type = 'object' AND json_type(j.value, '$.id') = 'text'
    ON CONFLICT (kind, subject, version, detail) DO UPDATE SET
        n = n + excluded.n,
        first_at = min(first_at, excluded.first_at),
        last_at = max(last_at, excluded.last_at);
END;

-- Machine-local housekeeping state (e.g. the day events were last pruned). Not exported
-- or imported.
CREATE TABLE vault_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- System 1's item vectors, one per text slot of a revision (see `protocol::item_texts`),
-- written only by the daemon. Machine-local: not exported or imported. Rows go with their
-- revision.
CREATE TABLE vectors (
    id TEXT NOT NULL,
    version INTEGER NOT NULL,
    slot INTEGER NOT NULL CHECK(slot IN (0, 1)),
    model TEXT NOT NULL,
    text_version INTEGER NOT NULL,
    dim INTEGER NOT NULL,
    vector BLOB NOT NULL,
    PRIMARY KEY (id, version, slot, model, text_version),
    FOREIGN KEY (id, version) REFERENCES revisions(id, version) ON DELETE CASCADE
);
