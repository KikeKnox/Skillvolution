//! Read access to the local usage telemetry: the aggregate `UsageReport` behind
//! `telemetry summary` and the MCP `usage_report` tool, the raw `events` listing, and the
//! lifetime totals from `event_totals` and `event_counts` behind `telemetry history`.
//! Read-only: nothing here writes to the vault.

use super::{Vault, events::MAX_SUBJECT_CHARS, outcomes::UNREPORTED_LOAD};
use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, ToSql, params};
use serde::Serialize;
use serde_json::Value;
use std::fmt::Write;

/// Default window of `telemetry summary` and `usage_report`.
pub const DEFAULT_SINCE: &str = "30d";
/// How many rows each ranked list of the report keeps.
const TOP: i64 = 10;
/// Label for events that lack the grouped field (no model known, no client known).
const UNKNOWN: &str = "unknown";

/// A name and how many times it occurred.
#[derive(Debug, Serialize, PartialEq)]
pub struct Count {
    pub name: String,
    pub count: i64,
}

/// A skill version loaded in a project and day that never reported an outcome for it.
#[derive(Debug, Serialize, PartialEq)]
pub struct UnreportedSkill {
    pub id: String,
    pub version: i64,
    pub unreported: i64,
    pub loaded: i64,
}

#[derive(Debug, Serialize)]
pub struct Usage {
    pub sessions_by_client: Vec<Count>,
    pub loads_by_client: Vec<Count>,
    pub delegations_by_agent: Vec<Count>,
    pub delegations_by_model: Vec<Count>,
    pub delegations_by_client: Vec<Count>,
}

/// An error kind (`mcp_error` or `hook_error`), what raised it (tool or hook) and its class.
#[derive(Debug, Serialize, PartialEq)]
pub struct ErrorCount {
    pub kind: String,
    pub source: String,
    pub class: String,
    pub count: i64,
}

/// The aggregate telemetry summary. Its JSON form is the documented, stable output of
/// `skillvolution telemetry summary --json` and of the MCP `usage_report` tool.
#[derive(Debug, Serialize)]
pub struct UsageReport {
    /// UTC start of the window (`YYYY-MM-DDTHH:MM:SSZ`).
    pub since: String,
    /// Events recorded in the window.
    pub events: i64,
    /// Most frequent search queries that returned nothing.
    pub searches_without_results: Vec<Count>,
    /// Total searches in the window, and how many of them returned nothing.
    pub searches: i64,
    pub searches_empty: i64,
    /// Skill versions loaded with `get_skill` and never reported (same rule as
    /// `outcomes --unreported`, limited to loads inside the window).
    pub loaded_without_report: Vec<UnreportedSkill>,
    pub usage: Usage,
    pub errors: Vec<ErrorCount>,
}

/// One row of the `events` table, with `data` parsed.
#[derive(Debug, Serialize)]
pub struct EventRecord {
    pub at: String,
    pub kind: String,
    pub client: Option<String>,
    pub client_version: Option<String>,
    pub project: Option<String>,
    pub session: Option<String>,
    pub subject: Option<String>,
    pub version: Option<i64>,
    pub data: Value,
}

fn counts(conn: &Connection, sql: &str, args: &[&dyn ToSql]) -> Result<Vec<Count>> {
    let mut statement = conn.prepare(sql)?;
    Ok(statement
        .query_map(args, |row| {
            Ok(Count {
                name: row.get(0)?,
                count: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

impl Vault {
    /// The UTC timestamp a `--since` value stands for: `YYYY-MM-DD` (that day, 00:00Z)
    /// or `Nd` (N days ago).
    pub fn since_cutoff(&self, since: &str) -> Result<String> {
        let since = since.trim();
        let cutoff: Option<String> = if let Some(days) = since.strip_suffix('d')
            && !days.is_empty()
            && days.len() <= 5
            && days.bytes().all(|b| b.is_ascii_digit())
        {
            self.conn.query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?1)",
                [format!("-{days} days")],
                |row| row.get(0),
            )?
        } else if since.len() == 10 && since.bytes().filter(|b| *b == b'-').count() == 2 {
            self.conn.query_row(
                "SELECT strftime('%Y-%m-%dT00:00:00Z', ?1)",
                [since],
                |row| row.get(0),
            )?
        } else {
            None
        };
        match cutoff {
            Some(cutoff) => Ok(cutoff),
            None => bail!("invalid --since {since:?}: use YYYY-MM-DD or a number of days like 30d"),
        }
    }

    /// The usage summary since `since` (see `since_cutoff`) over all projects.
    pub fn usage_report(&self, since: &str) -> Result<UsageReport> {
        let cutoff = self.since_cutoff(since)?;
        let conn = &self.conn;
        let at: &dyn ToSql = &cutoff;
        let events = conn.query_row("SELECT COUNT(*) FROM events WHERE at >= ?1", [at], |row| {
            row.get(0)
        })?;
        let (searches, searches_empty) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(json_extract(data, '$.total') = 0), 0)
             FROM events WHERE kind = 'search' AND at >= ?1",
            [at],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let searches_without_results = counts(
            conn,
            "SELECT json_extract(data, '$.query'), COUNT(*) AS n FROM events
             WHERE kind = 'search' AND at >= ?1 AND json_extract(data, '$.total') = 0
               AND json_extract(data, '$.query') IS NOT NULL
             GROUP BY 1 ORDER BY n DESC, 1 LIMIT ?2",
            &[at, &TOP],
        )?;
        let loaded_without_report = {
            let mut statement = conn.prepare(&format!(
                "SELECT l.id, l.version, COUNT(*) AS unreported,
                     (SELECT COUNT(*) FROM loads x WHERE x.id = l.id AND x.version = l.version
                        AND x.created_at >= ?1)
                 FROM loads l
                 WHERE l.created_at >= ?1 AND {UNREPORTED_LOAD}
                 GROUP BY l.id, l.version ORDER BY unreported DESC, l.id LIMIT ?2"
            ))?;
            statement
                .query_map(params![cutoff, TOP], |row| {
                    Ok(UnreportedSkill {
                        id: row.get(0)?,
                        version: row.get(1)?,
                        unreported: row.get(2)?,
                        loaded: row.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let by = |expr: &str, kind: &str| -> Result<Vec<Count>> {
            counts(
                conn,
                &format!(
                    "SELECT COALESCE({expr}, '{UNKNOWN}'), COUNT(*) AS n FROM events
                     WHERE kind = '{kind}' AND at >= ?1 GROUP BY 1 ORDER BY n DESC, 1 LIMIT ?2"
                ),
                &[at, &TOP],
            )
        };
        let usage = Usage {
            sessions_by_client: by("client", "session_start")?,
            loads_by_client: by("client", "load")?,
            delegations_by_agent: by("subject", "delegation")?,
            delegations_by_model: by("json_extract(data, '$.model')", "delegation")?,
            delegations_by_client: by("client", "delegation")?,
        };
        let errors = {
            let mut statement = conn.prepare(
                "SELECT kind,
                     COALESCE(json_extract(data, '$.tool'), json_extract(data, '$.hook'), ?3),
                     COALESCE(json_extract(data, '$.class'), ?3), COUNT(*) AS n
                 FROM events WHERE kind IN ('mcp_error', 'hook_error') AND at >= ?1
                 GROUP BY 1, 2, 3 ORDER BY n DESC, 1, 2, 3 LIMIT ?2",
            )?;
            statement
                .query_map(params![cutoff, TOP, UNKNOWN], |row| {
                    Ok(ErrorCount {
                        kind: row.get(0)?,
                        source: row.get(1)?,
                        class: row.get(2)?,
                        count: row.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        Ok(UsageReport {
            since: cutoff,
            events,
            searches_without_results,
            searches,
            searches_empty,
            loaded_without_report,
            usage,
            errors,
        })
    }

    /// Raw events, newest first, optionally of one `kind` and since `since`.
    pub fn list_events(
        &self,
        kind: Option<&str>,
        since: Option<&str>,
        limit: i64,
    ) -> Result<Vec<EventRecord>> {
        if limit < 1 {
            bail!("invalid --limit {limit}: must be at least 1");
        }
        let cutoff = match since {
            Some(since) => self.since_cutoff(since)?,
            None => String::new(),
        };
        let mut statement = self.conn.prepare(
            "SELECT at, kind, client, client_version, project, session, subject, version, data
             FROM events WHERE (?1 IS NULL OR kind = ?1) AND at >= ?2
             ORDER BY at DESC, id DESC LIMIT ?3",
        )?;
        Ok(statement
            .query_map(params![kind, cutoff, limit], |row| {
                let data: String = row.get(8)?;
                Ok(EventRecord {
                    at: row.get(0)?,
                    kind: row.get(1)?,
                    client: row.get(2)?,
                    client_version: row.get(3)?,
                    project: row.get(4)?,
                    session: row.get(5)?,
                    subject: row.get(6)?,
                    version: row.get(7)?,
                    data: serde_json::from_str(&data).unwrap_or(Value::Null),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

impl UsageReport {
    /// The readable form: one short section per list, empty sections omitted.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Usage since {} ({} events)", self.since, self.events);
        let _ = writeln!(
            out,
            "\nSearches: {}, without results: {}",
            self.searches, self.searches_empty
        );
        section(
            &mut out,
            "Top queries without results",
            &self.searches_without_results,
        );
        if !self.loaded_without_report.is_empty() {
            let _ = writeln!(out, "\nSkills loaded without report:");
            for s in &self.loaded_without_report {
                let _ = writeln!(
                    out,
                    "  {} v{}: {} of {} loads",
                    s.id, s.version, s.unreported, s.loaded
                );
            }
        }
        section(
            &mut out,
            "Sessions by client",
            &self.usage.sessions_by_client,
        );
        section(
            &mut out,
            "Skill loads by client",
            &self.usage.loads_by_client,
        );
        section(
            &mut out,
            "Delegations by agent",
            &self.usage.delegations_by_agent,
        );
        section(
            &mut out,
            "Delegations by model",
            &self.usage.delegations_by_model,
        );
        section(
            &mut out,
            "Delegations by client",
            &self.usage.delegations_by_client,
        );
        if !self.errors.is_empty() {
            let _ = writeln!(out, "\nErrors:");
            for e in &self.errors {
                let _ = writeln!(out, "  {} {} {}: {}", e.kind, e.source, e.class, e.count);
            }
        }
        out
    }
}

/// `1 project`, `3 projects`.
fn projects(n: i64) -> String {
    if n == 1 {
        "1 project".to_owned()
    } else {
        format!("{n} projects")
    }
}

fn section(out: &mut String, title: &str, rows: &[Count]) {
    if rows.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n{title}:");
    for row in rows {
        let _ = writeln!(out, "  {}: {}", row.name, row.count);
    }
}

impl EventRecord {
    /// One line: time, kind, client, subject, then the data as compact JSON.
    pub fn render(&self) -> String {
        let mut line = format!("{} {}", self.at, self.kind);
        if let Some(client) = &self.client {
            let _ = write!(line, " [{client}]");
        }
        if let Some(subject) = &self.subject {
            let _ = write!(line, " {subject}");
            if let Some(version) = self.version {
                let _ = write!(line, " v{version}");
            }
        }
        if self.data.as_object().is_none_or(|data| !data.is_empty()) {
            let _ = write!(line, " {}", self.data);
        }
        line
    }
}

/// Kinds derived from search and suggest events (one row per returned or suggested id);
/// they are not events of their own and never count as such.
const DERIVED_KINDS: &str = "('search_result', 'suggested')";
/// Kinds that are a use of a skill (`load`) or an agent (`delegation`).
const USE_KINDS: &str = "('load', 'delegation')";

/// Lifetime totals over every project. Totals come from `event_totals` and the client and
/// project breakdowns from the daily `event_counts`; both are permanent and outlive the
/// 180-day event retention. Its JSON form is the documented output of
/// `telemetry history --json` and of `usage_report` with `history`.
#[derive(Debug, Serialize)]
pub struct History {
    /// First and last recorded event (`YYYY-MM-DDTHH:MM:SSZ`), if any.
    pub first_at: Option<String>,
    pub last_at: Option<String>,
    pub events: i64,
    /// Distinct projects with any event.
    pub projects: i64,
    pub events_by_kind: Vec<Count>,
    pub sessions_by_client: Vec<Count>,
    pub searches: i64,
    pub searches_empty: i64,
    pub loads_by_skill: Vec<Count>,
    pub delegations_by_agent: Vec<Count>,
    pub delegations_by_model: Vec<Count>,
    /// `mcp_error`/`hook_error` as `kind tool-or-hook:class`.
    pub errors: Vec<Count>,
}

/// One version of a skill or agent: when it was published and how often it was used.
#[derive(Debug, Serialize, PartialEq)]
pub struct VersionDate {
    pub version: i64,
    pub created_at: String,
    /// `published` or `superseded`.
    pub status: String,
    /// Loads (skill) or delegations (agent) of this version.
    pub uses: i64,
}

/// Outcome reports, from the permanent `outcomes` table (at most one per version,
/// project and day, the same rows the ranking uses).
#[derive(Debug, Serialize, PartialEq, Default)]
pub struct OutcomeTotals {
    pub helped: i64,
    pub failed: i64,
    pub not_applicable: i64,
}

/// The lifetime history of one skill or agent. Its JSON form is the documented output of
/// `telemetry history ID --json` and of `usage_report` with `id`.
#[derive(Debug, Serialize)]
pub struct SubjectHistory {
    pub id: String,
    /// `skill` or `agent`; null when the id is no longer in the vault.
    pub kind: Option<String>,
    /// When its first version was published.
    pub created_at: Option<String>,
    pub versions: Vec<VersionDate>,
    /// First and last time it was loaded (skill) or delegated to (agent).
    pub first_used: Option<String>,
    pub last_used: Option<String>,
    /// Loads or delegations, over every version.
    pub uses: i64,
    /// Distinct projects that loaded it or delegated to it.
    pub projects: i64,
    /// Every recorded kind about it: load, delegation, suggested, search_result,
    /// outcome, publish, agent_install, ...
    pub counts: Vec<Count>,
    pub uses_by_client: Vec<Count>,
    pub outcomes: OutcomeTotals,
}

impl Vault {
    /// Lifetime totals over every project (see `History`).
    pub fn usage_history(&self) -> Result<History> {
        let conn = &self.conn;
        let real = format!("kind NOT IN {DERIVED_KINDS}");
        let (first_at, last_at, events) = conn.query_row(
            &format!(
                "SELECT MIN(first_at), MAX(last_at), COALESCE(SUM(n), 0)
                 FROM event_totals WHERE {real}"
            ),
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let projects = conn.query_row(
            "SELECT COUNT(DISTINCT project) FROM event_counts WHERE project <> ''",
            [],
            |row| row.get(0),
        )?;
        let (searches, searches_empty) = conn.query_row(
            "SELECT COALESCE(SUM(n), 0), COALESCE(SUM(CASE WHEN detail = 'empty' THEN n END), 0)
             FROM event_totals WHERE kind = 'search'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let top = |table: &str, name: &str, filter: &str| -> Result<Vec<Count>> {
            counts(
                conn,
                &format!(
                    "SELECT {name}, SUM(n) AS total FROM {table} WHERE {filter}
                     GROUP BY 1 ORDER BY total DESC, 1 LIMIT ?1"
                ),
                &[&TOP],
            )
        };
        let or_unknown = |column: &str| format!("COALESCE(NULLIF({column}, ''), '{UNKNOWN}')");
        let totals = "event_totals";
        Ok(History {
            first_at,
            last_at,
            events,
            projects,
            events_by_kind: top(totals, "kind", &real)?,
            sessions_by_client: top(
                "event_counts",
                &or_unknown("client"),
                "kind = 'session_start'",
            )?,
            searches,
            searches_empty,
            loads_by_skill: top(totals, "subject", "kind = 'load' AND subject <> ''")?,
            delegations_by_agent: top(totals, "subject", "kind = 'delegation' AND subject <> ''")?,
            delegations_by_model: top(totals, &or_unknown("detail"), "kind = 'delegation'")?,
            errors: top(
                totals,
                "kind || ' ' || detail",
                "kind IN ('mcp_error', 'hook_error')",
            )?,
        })
    }

    /// The lifetime history of skill or agent `id` (see `SubjectHistory`). Any subject an
    /// event can carry is accepted, not just vault ids: the client's built-in agents
    /// (`Explore`, `general-purpose`) are recorded as delegations too.
    pub fn subject_history(&self, id: &str) -> Result<SubjectHistory> {
        ensure!(
            !id.is_empty()
                && id.chars().count() <= MAX_SUBJECT_CHARS
                && !id.chars().any(char::is_control),
            "subject must be 1..{MAX_SUBJECT_CHARS} characters with no control characters"
        );
        let conn = &self.conn;
        let kind: Option<String> = conn
            .query_row("SELECT kind FROM skills WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        let versions = conn
            .prepare(&format!(
                "SELECT r.version, r.created_at, r.status,
                     (SELECT COALESCE(SUM(t.n), 0) FROM event_totals t
                      WHERE t.subject = r.id AND t.version = r.version AND t.kind IN {USE_KINDS})
                 FROM revisions r WHERE r.id = ?1 ORDER BY r.version"
            ))?
            .query_map([id], |row| {
                Ok(VersionDate {
                    version: row.get(0)?,
                    created_at: row.get(1)?,
                    status: row.get(2)?,
                    uses: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let (first_used, last_used, uses) = conn.query_row(
            &format!(
                "SELECT MIN(first_at), MAX(last_at), COALESCE(SUM(n), 0)
                 FROM event_totals WHERE subject = ?1 AND kind IN {USE_KINDS}"
            ),
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let projects = conn.query_row(
            &format!(
                "SELECT COUNT(DISTINCT project) FROM event_counts
                 WHERE subject = ?1 AND kind IN {USE_KINDS} AND project <> ''"
            ),
            [id],
            |row| row.get(0),
        )?;
        let counts_by = |table: &str, name: &str, filter: &str| -> Result<Vec<Count>> {
            counts(
                conn,
                &format!(
                    "SELECT {name}, SUM(n) AS total FROM {table}
                     WHERE subject = ?1 AND {filter} GROUP BY 1 ORDER BY total DESC, 1"
                ),
                &[&id],
            )
        };
        let counts = counts_by("event_totals", "kind", "true")?;
        if kind.is_none() && counts.is_empty() {
            bail!("no skill, agent or recorded usage with id {id:?}");
        }
        let uses_by_client = counts_by(
            "event_counts",
            &format!("COALESCE(NULLIF(client, ''), '{UNKNOWN}')"),
            &format!("kind IN {USE_KINDS}"),
        )?;
        let mut outcomes = OutcomeTotals::default();
        let mut statement =
            conn.prepare("SELECT result, COUNT(*) FROM outcomes WHERE id = ?1 GROUP BY result")?;
        let rows = statement.query_map([id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (result, count) = row?;
            match result.as_str() {
                "helped" => outcomes.helped = count,
                "failed" => outcomes.failed = count,
                _ => outcomes.not_applicable += count,
            }
        }
        Ok(SubjectHistory {
            id: id.to_owned(),
            kind,
            created_at: versions.first().map(|v| v.created_at.clone()),
            versions,
            first_used,
            last_used,
            uses,
            projects,
            counts,
            uses_by_client,
            outcomes,
        })
    }
}

impl History {
    /// The readable form: totals, then one short section per list, empty ones omitted.
    pub fn render(&self) -> String {
        let mut out = String::new();
        match (&self.first_at, &self.last_at) {
            (Some(first), Some(last)) => {
                let _ = writeln!(
                    out,
                    "Lifetime usage, {first} to {last}: {} events in {}",
                    self.events,
                    projects(self.projects)
                );
            }
            _ => {
                let _ = writeln!(out, "No usage recorded yet.");
                return out;
            }
        }
        let _ = writeln!(
            out,
            "\nSearches: {}, without results: {}",
            self.searches, self.searches_empty
        );
        section(&mut out, "Events by kind", &self.events_by_kind);
        section(&mut out, "Sessions by client", &self.sessions_by_client);
        section(&mut out, "Most loaded skills", &self.loads_by_skill);
        section(&mut out, "Delegations by agent", &self.delegations_by_agent);
        section(&mut out, "Delegations by model", &self.delegations_by_model);
        section(&mut out, "Errors", &self.errors);
        out
    }
}

impl SubjectHistory {
    /// The readable form: what it is and when it was created, its use, then the lists.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let what = self.kind.as_deref().unwrap_or("no longer in the vault");
        let _ = writeln!(out, "{} ({what})", self.id);
        if let Some(created) = &self.created_at {
            let _ = writeln!(out, "Created: {created}");
        }
        if !self.versions.is_empty() {
            let _ = writeln!(out, "\nVersions:");
            for v in &self.versions {
                let _ = writeln!(
                    out,
                    "  v{}: {} ({}), {} use{}",
                    v.version,
                    v.created_at,
                    v.status,
                    v.uses,
                    if v.uses == 1 { "" } else { "s" }
                );
            }
        }
        let uses = if self.kind.as_deref() == Some("agent") {
            "Delegations"
        } else {
            "Uses"
        };
        match (&self.first_used, &self.last_used) {
            (Some(first), Some(last)) => {
                let _ = writeln!(
                    out,
                    "\n{uses}: {} in {}, {first} to {last}",
                    self.uses,
                    projects(self.projects)
                );
            }
            _ => {
                let _ = writeln!(out, "\n{uses}: none recorded");
            }
        }
        let o = &self.outcomes;
        let _ = writeln!(
            out,
            "Outcomes: helped {}, failed {}, not applicable {}",
            o.helped, o.failed, o.not_applicable
        );
        section(&mut out, "Recorded events", &self.counts);
        section(&mut out, "Uses by client", &self.uses_by_client);
        out
    }
}
