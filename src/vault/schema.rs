use anyhow::{Result, ensure};
use rusqlite::Connection;

/// The full current schema, run on new databases.
const SCHEMA: &str = include_str!("schema.sql");
/// Upgrade steps for existing databases: `MIGRATIONS[n]` moves a database from
/// schema version `n + 1` to `n + 2`. Append a step (and update `SCHEMA`) to
/// change the schema; never edit a shipped one.
const MIGRATIONS: &[&str] = &[
    // v2: Devin hook state.
    "CREATE TABLE devin_hook_state (
        session_id TEXT PRIMARY KEY,
        worked INTEGER NOT NULL DEFAULT 0 CHECK(worked IN (0, 1)),
        reviewed INTEGER NOT NULL DEFAULT 0 CHECK(reviewed IN (0, 1))
    );",
    // v3: search entries addressed by rowid, one outcome per revision, project
    // and day, legacy drafts retired, and hook state dated for pruning.
    "ALTER TABLE skills ADD COLUMN fts_rowid INTEGER;
    DELETE FROM skills_fts;
    INSERT INTO skills_fts (rowid, id, description, tags, content)
        SELECT s.rowid, c.id, c.description, c.tags, c.content
        FROM current_skills c JOIN skills s ON s.id = c.id;
    UPDATE skills SET fts_rowid = rowid WHERE id IN (SELECT id FROM current_skills);

    DELETE FROM outcomes WHERE rowid NOT IN (
        SELECT MAX(rowid) FROM outcomes
        GROUP BY id, version, COALESCE(project, ''), substr(created_at, 1, 10)
    );
    CREATE UNIQUE INDEX outcomes_once_per_day
        ON outcomes(id, version, COALESCE(project, ''), substr(created_at, 1, 10));

    UPDATE revisions SET status = 'superseded',
        reviewed_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
        review_note = 'legacy draft retired by schema v3'
    WHERE status = 'draft';

    -- ADD COLUMN can't take a non-constant default, so rebuild the hook tables.
    CREATE TABLE hook_state_v3 (
        session_id TEXT PRIMARY KEY,
        transcript_offset INTEGER NOT NULL,
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
    );
    INSERT INTO hook_state_v3 (session_id, transcript_offset)
        SELECT session_id, transcript_offset FROM hook_state;
    DROP TABLE hook_state;
    ALTER TABLE hook_state_v3 RENAME TO hook_state;
    CREATE TABLE devin_hook_state_v3 (
        session_id TEXT PRIMARY KEY,
        worked INTEGER NOT NULL DEFAULT 0 CHECK(worked IN (0, 1)),
        reviewed INTEGER NOT NULL DEFAULT 0 CHECK(reviewed IN (0, 1)),
        updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
    );
    INSERT INTO devin_hook_state_v3 (session_id, worked, reviewed)
        SELECT session_id, worked, reviewed FROM devin_hook_state;
    DROP TABLE devin_hook_state;
    ALTER TABLE devin_hook_state_v3 RENAME TO devin_hook_state;
    CREATE TRIGGER hook_state_touch AFTER UPDATE OF transcript_offset ON hook_state
    BEGIN
        UPDATE hook_state SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE session_id = NEW.session_id;
    END;
    CREATE TRIGGER devin_hook_state_touch AFTER UPDATE OF worked, reviewed ON devin_hook_state
    BEGIN
        UPDATE devin_hook_state SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE session_id = NEW.session_id;
    END;",
    // v4: the current view carries the preceding version's helped/failed
    // counts, and successful get_skill loads are recorded.
    "CREATE TABLE loads (
        id TEXT NOT NULL,
        version INTEGER NOT NULL,
        project TEXT,
        created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
        FOREIGN KEY (id, version) REFERENCES revisions(id, version)
    );
    CREATE UNIQUE INDEX loads_once_per_day
        ON loads(id, version, COALESCE(project, ''), substr(created_at, 1, 10));

    DROP VIEW current_skills;
    CREATE VIEW current_skills AS
    SELECT r.id, r.version, r.description, r.tags, r.content, s.scope, s.deprecated,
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
        AND r.version = (SELECT MAX(p.version) FROM revisions p WHERE p.id = r.id AND p.status = 'published');",
    // v5: revisions publish immediately, so the draft and rejected statuses are
    // gone; any left over become superseded, keeping their note behind a
    // `legacy <status>` prefix. A CHECK can't be altered, so the table is
    // rebuilt (`migrate` runs this with foreign keys off) and the view reading
    // it is recreated unchanged. The search index moves to the porter tokenizer:
    // a tokenizer can't be altered either, so skills_fts is recreated and
    // repopulated the way v3 did.
    "DROP VIEW current_skills;
    CREATE TABLE revisions_v5 (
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
        PRIMARY KEY (id, version)
    );
    INSERT INTO revisions_v5 (rowid, id, version, description, tags, content, evidence,
            expected_version, status, created_at, reviewed_at, review_note)
        SELECT rowid, id, version, description, tags, content, evidence, expected_version,
            CASE WHEN status IN ('draft', 'rejected') THEN 'superseded' ELSE status END,
            created_at, reviewed_at,
            CASE WHEN status IN ('draft', 'rejected')
                THEN 'legacy ' || status || COALESCE(': ' || review_note, '')
                ELSE review_note END
        FROM revisions;
    DROP TABLE revisions;
    ALTER TABLE revisions_v5 RENAME TO revisions;

    CREATE VIEW current_skills AS
    SELECT r.id, r.version, r.description, r.tags, r.content, s.scope, s.deprecated,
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

    DROP TABLE skills_fts;
    CREATE VIRTUAL TABLE skills_fts USING fts5(
        id, description, tags, content,
        tokenize = 'porter unicode61 remove_diacritics 2'
    );
    INSERT INTO skills_fts (rowid, id, description, tags, content)
        SELECT s.rowid, c.id, c.description, c.tags, c.content
        FROM current_skills c JOIN skills s ON s.id = c.id;
    UPDATE skills SET fts_rowid = NULL;
    UPDATE skills SET fts_rowid = rowid WHERE id IN (SELECT id FROM current_skills);",
    // v6: agents share the vault with skills. `kind` is fixed at first
    // publication, an agent revision's tier/tools/skills live in `meta`, and
    // `agent_models` maps tiers to each client's models on this machine.
    "ALTER TABLE skills ADD COLUMN kind TEXT NOT NULL DEFAULT 'skill' CHECK(kind IN ('skill', 'agent'));
    ALTER TABLE revisions ADD COLUMN meta TEXT;
    DROP VIEW current_skills;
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
    CREATE TABLE agent_models (
        client TEXT NOT NULL,
        tier TEXT NOT NULL CHECK(tier IN ('high', 'mid', 'low')),
        model TEXT NOT NULL,
        effort TEXT,
        PRIMARY KEY (client, tier)
    );",
    // v7: the version each client reported at its last setup.
    "CREATE TABLE client_versions (
        client TEXT PRIMARY KEY,
        version TEXT NOT NULL,
        detected_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
    );",
    // v8: local usage telemetry.
    "CREATE TABLE events (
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
    CREATE TABLE vault_meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );",
    // v9: `client_models` replaces `agent_models`: several models per client and tier,
    // ranked by `priority` (lower is preferred); old rows keep priority 0. `effort` is ''
    // when none. The provider of an OpenCode row is its `provider/model` prefix.
    "CREATE TABLE client_models (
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
    INSERT INTO client_models (client, provider, model, tier, effort, priority)
        SELECT client,
            CASE WHEN client = 'opencode' THEN substr(model, 1, instr(model, '/') - 1) ELSE 'anthropic' END,
            model, tier, COALESCE(effort, ''), 0
        FROM agent_models ORDER BY client, tier;
    DROP TABLE agent_models;",
    // v10: permanent usage totals, daily (`event_counts`) and over all time
    // (`event_totals`), backfilled from the events still kept and then maintained by the
    // `events_count` trigger.
    "CREATE TABLE event_counts (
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
    INSERT INTO event_counts (day, kind, client, project, subject, version, detail, n)
    SELECT substr(e.at, 1, 10), e.kind, COALESCE(e.client, ''), COALESCE(e.project, ''),
        COALESCE(e.subject, ''), COALESCE(e.version, 0),
        substr(CASE e.kind
                WHEN 'search' THEN CASE WHEN json_extract(e.data, '$.total') = 0 THEN 'empty' ELSE '' END
                WHEN 'delegation' THEN COALESCE(json_extract(e.data, '$.model'), '')
                WHEN 'outcome' THEN COALESCE(json_extract(e.data, '$.result'), '')
                WHEN 'mcp_error' THEN COALESCE(json_extract(e.data, '$.tool'), '') || ':' || COALESCE(json_extract(e.data, '$.class'), '')
                WHEN 'hook_error' THEN COALESCE(json_extract(e.data, '$.hook'), '') || ':' || COALESCE(json_extract(e.data, '$.class'), '')
                ELSE '' END, 1, 64), COUNT(*)
    FROM events e
    WHERE true GROUP BY 1, 2, 3, 4, 5, 6, 7;
    INSERT INTO event_totals (kind, subject, version, detail, n, first_at, last_at)
    SELECT e.kind, COALESCE(e.subject, ''), COALESCE(e.version, 0),
        substr(CASE e.kind
                WHEN 'search' THEN CASE WHEN json_extract(e.data, '$.total') = 0 THEN 'empty' ELSE '' END
                WHEN 'delegation' THEN COALESCE(json_extract(e.data, '$.model'), '')
                WHEN 'outcome' THEN COALESCE(json_extract(e.data, '$.result'), '')
                WHEN 'mcp_error' THEN COALESCE(json_extract(e.data, '$.tool'), '') || ':' || COALESCE(json_extract(e.data, '$.class'), '')
                WHEN 'hook_error' THEN COALESCE(json_extract(e.data, '$.hook'), '') || ':' || COALESCE(json_extract(e.data, '$.class'), '')
                ELSE '' END, 1, 64), COUNT(*), MIN(e.at), MAX(e.at)
    FROM events e
    WHERE true GROUP BY 1, 2, 3, 4;
    INSERT INTO event_counts (day, kind, client, project, subject, version, detail, n)
    SELECT substr(e.at, 1, 10), 'search_result', COALESCE(e.client, ''), COALESCE(e.project, ''),
        j.value, 0,
        '', COUNT(*)
    FROM events e, json_each(e.data, '$.ids') j
    WHERE e.kind = 'search' AND json_type(e.data, '$.ids') = 'array' AND j.type = 'text' GROUP BY 1, 2, 3, 4, 5, 6, 7;
    INSERT INTO event_totals (kind, subject, version, detail, n, first_at, last_at)
    SELECT 'search_result', j.value, 0,
        '', COUNT(*), MIN(e.at), MAX(e.at)
    FROM events e, json_each(e.data, '$.ids') j
    WHERE e.kind = 'search' AND json_type(e.data, '$.ids') = 'array' AND j.type = 'text' GROUP BY 1, 2, 3, 4;
    INSERT INTO event_counts (day, kind, client, project, subject, version, detail, n)
    SELECT substr(e.at, 1, 10), 'suggested', COALESCE(e.client, ''), COALESCE(e.project, ''),
        json_extract(j.value, '$.id'), COALESCE(json_extract(j.value, '$.version'), 0),
        '', COUNT(*)
    FROM events e, json_each(e.data, '$.suggested') j
    WHERE e.kind = 'suggest' AND json_type(e.data, '$.suggested') = 'array'
          AND j.type = 'object' AND json_type(j.value, '$.id') = 'text' GROUP BY 1, 2, 3, 4, 5, 6, 7;
    INSERT INTO event_totals (kind, subject, version, detail, n, first_at, last_at)
    SELECT 'suggested', json_extract(j.value, '$.id'), COALESCE(json_extract(j.value, '$.version'), 0),
        '', COUNT(*), MIN(e.at), MAX(e.at)
    FROM events e, json_each(e.data, '$.suggested') j
    WHERE e.kind = 'suggest' AND json_type(e.data, '$.suggested') = 'array'
          AND j.type = 'object' AND json_type(j.value, '$.id') = 'text' GROUP BY 1, 2, 3, 4;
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
    END;",
    // v11: System 1's item vectors, written by its daemon and dropped with their revision.
    "CREATE TABLE vectors (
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
    -- Search events no longer hold the query (v0.7.x stored a scrubbed one); `migrate` turns
    -- on secure_delete so the removed text is overwritten, not left in free pages.
    UPDATE events SET data = json_remove(data, '$.query')
        WHERE json_valid(data) AND json_type(data, '$.query') IS NOT NULL;",
];
const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64 + 1;
/// `PRAGMA application_id` of a Skillvolution vault ("SKV1"), so another
/// program's database is refused instead of migrated.
const APPLICATION_ID: i64 = 0x534B_5631;

/// The schema version this build expects, for `doctor` to compare against a
/// database's `PRAGMA user_version` without opening (and so migrating) it.
pub(crate) fn schema_version() -> i64 {
    SCHEMA_VERSION
}

/// The `PRAGMA application_id` a Skillvolution vault carries, for `doctor` to
/// tell a foreign database apart from an unmigrated one (which carries 0).
pub(crate) fn application_id() -> i64 {
    APPLICATION_ID
}

pub(super) fn migrate(conn: &Connection) -> Result<()> {
    // Checked outside a transaction first: an up-to-date vault, the common case,
    // must open without the write lock or it would queue behind every writer.
    if schema_stamp(conn)? == (SCHEMA_VERSION, APPLICATION_ID) {
        return Ok(());
    }
    // A step that rebuilds a referenced table (v5's revisions) must run with
    // foreign keys off, and the pragma is a no-op inside a transaction, so it
    // is switched off around the migration transaction; foreign_key_check
    // verifies the result before commit.
    conn.pragma_update(None, "foreign_keys", false)?;
    // A step that removes stored text (v11's queries) must not leave it in free pages.
    let secure_delete: i64 = conn.pragma_query_value(None, "secure_delete", |row| row.get(0))?;
    conn.pragma_update(None, "secure_delete", true)?;
    let migrated = migrate_locked(conn);
    conn.pragma_update(None, "secure_delete", secure_delete)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrated
}

fn migrate_locked(conn: &Connection) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    // Re-read under the lock: another process may have migrated meanwhile.
    let (version, application_id) = schema_stamp(&tx)?;
    ensure!(
        (0..=SCHEMA_VERSION).contains(&version),
        "unsupported database schema version {version}; upgrade skillvolution"
    );
    // Vaults from before the application id was stamped carry 0.
    ensure!(
        application_id == APPLICATION_ID || application_id == 0,
        "not a skillvolution database (application_id {application_id:#x}); choose another path"
    );
    if version == 0 {
        let count = |sql| tx.query_row(sql, [], |row| row.get::<_, i64>(0));
        ensure!(
            count("SELECT COUNT(*) FROM sqlite_master WHERE name = 'revisions'")? == 0,
            "database uses the pre-1 schema; move it aside and create a new one"
        );
        ensure!(
            count("SELECT COUNT(*) FROM sqlite_master")? == 0,
            "not a skillvolution database (it already holds other tables); choose another path"
        );
        tx.execute_batch(SCHEMA)?;
    } else {
        let count_violations = || {
            tx.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get::<_, i64>(0)
            })
        };
        let before = count_violations()?;
        for migration in &MIGRATIONS[version as usize - 1..] {
            tx.execute_batch(migration)?;
        }
        let violations = count_violations()?;
        ensure!(
            violations <= before,
            "schema migration added {} broken foreign key references; database left unchanged",
            violations - before
        );
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.commit()?;
    Ok(())
}

/// The database's `(user_version, application_id)`.
fn schema_stamp(conn: &Connection) -> Result<(i64, i64)> {
    let read = |name| conn.pragma_query_value(None, name, |row| row.get(0));
    Ok((read("user_version")?, read("application_id")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_protocol_schema_constant_matches_the_vault() {
        assert_eq!(
            skillvolution_system1::protocol::VAULT_SCHEMA_VERSION,
            schema_version()
        );
    }
}
