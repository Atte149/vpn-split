use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json;
use thiserror::Error;

use crate::model::{AppRule, LearnedRule, Route, RuleKind, RuleSource, Server};

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ServerMeta {
    pub id: String,
    pub display_name: String,
    pub uri: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LearningEvent {
    pub key: String,
    pub route: Option<Route>,
    pub outcome: String,
    pub error_class: Option<String>,
    pub destination: Option<String>,
    pub process: Option<String>,
    pub ts: i64,
}

pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        set_private_mode(path);
        for suffix in ["-wal", "-shm"] {
            let mut side = path.as_os_str().to_os_string();
            side.push(suffix);
            set_private_mode(Path::new(&side));
        }
        Ok(store)
    }

    pub fn open_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS destinations (
                key TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                route TEXT NOT NULL,
                source TEXT NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0,
                confidence REAL NOT NULL DEFAULT 0,
                last_error TEXT,
                last_error_at INTEGER,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                key TEXT NOT NULL,
                route TEXT NOT NULL,
                outcome TEXT NOT NULL,
                error_class TEXT,
                destination TEXT,
                process TEXT,
                ts INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS apps (
                id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                process_names TEXT NOT NULL,
                process_path_regex TEXT NOT NULL,
                enabled INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS servers (
                id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                uri TEXT NOT NULL,
                enabled INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS events_ts ON events(ts);
            CREATE INDEX IF NOT EXISTS events_key_ts ON events(key, ts);
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            "#,
        )?;
        Ok(())
    }

    pub fn upsert_destination(&self, rule: &LearnedRule) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute(
            r#"
            INSERT INTO destinations
                (key, kind, route, source, pinned, confidence, last_error, last_error_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(key) DO UPDATE SET
                kind=excluded.kind,
                route=excluded.route,
                source=excluded.source,
                pinned=excluded.pinned,
                confidence=excluded.confidence,
                last_error=excluded.last_error,
                last_error_at=excluded.last_error_at,
                updated_at=excluded.updated_at
            "#,
            params![
                rule.key,
                kind_str(rule.kind),
                route_str(rule.route),
                source_str(rule.source),
                rule.pinned as i64,
                rule.confidence,
                rule.last_error,
                rule.last_error_at,
                rule.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_destination(&self, key: &str) -> Result<Option<LearnedRule>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let row = conn
            .query_row(
                r#"SELECT key, kind, route, source, pinned, confidence, last_error, last_error_at, updated_at
                   FROM destinations WHERE key = ?1"#,
                params![key],
                row_to_rule,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_destinations(&self) -> Result<Vec<LearnedRule>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let mut stmt = conn.prepare(
            r#"SELECT key, kind, route, source, pinned, confidence, last_error, last_error_at, updated_at
               FROM destinations ORDER BY key"#,
        )?;
        let rows = stmt.query_map([], row_to_rule)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_destination(&self, key: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute("DELETE FROM destinations WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn set_pinned(&self, key: &str, pinned: bool) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute(
            "UPDATE destinations SET pinned = ?2 WHERE key = ?1",
            params![key, pinned as i64],
        )?;
        Ok(())
    }

    /// Persist a learned route, but never overwrite a manual rule. Returns
    /// `false` when the rule was protected (manual or pinned).
    pub fn apply_learned(&self, rule: &LearnedRule) -> Result<bool, StoreError> {
        {
            let conn = self.conn.lock().expect("store mutex");
            let existing: Option<(String, i64)> = conn
                .query_row(
                    "SELECT source, pinned FROM destinations WHERE key = ?1",
                    params![rule.key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((source, pinned)) = existing {
                if source == "manual" || pinned != 0 {
                    return Ok(false);
                }
            }
        }
        self.upsert_destination(rule)?;
        Ok(true)
    }

    /// Delete every automatically learned rule. Manual rules are preserved.
    pub fn reset_learned(&self) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let deleted = conn.execute("DELETE FROM destinations WHERE source = 'learned'", [])?;
        Ok(deleted)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_learning_event(
        &self,
        key: &str,
        route: Route,
        outcome: &str,
        error_class: Option<&str>,
        destination: Option<&str>,
        process: Option<&str>,
        ts: i64,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute(
            r#"INSERT INTO events (key, route, outcome, error_class, destination, process, ts)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"#,
            params![
                key,
                route_str(route),
                outcome,
                error_class,
                destination,
                process,
                ts
            ],
        )?;
        Ok(())
    }

    pub fn list_events(
        &self,
        key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LearningEvent>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let limit = limit.clamp(1, 1000) as i64;
        let mut out = Vec::new();
        if let Some(key) = key {
            let mut stmt = conn.prepare(
                r#"SELECT key, route, outcome, error_class, destination, process, ts
                   FROM events WHERE key = ?1 ORDER BY ts DESC, id DESC LIMIT ?2"#,
            )?;
            let rows = stmt.query_map(params![key, limit], row_to_event)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                r#"SELECT key, route, outcome, error_class, destination, process, ts
                   FROM events ORDER BY ts DESC, id DESC LIMIT ?1"#,
            )?;
            let rows = stmt.query_map(params![limit], row_to_event)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Failures from the recent window, used to rebuild the policy on start.
    pub fn recent_failures(&self, since: i64) -> Result<Vec<(String, i64)>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let mut stmt = conn.prepare(
            "SELECT key, ts FROM events WHERE outcome = 'failure' AND ts >= ?1 ORDER BY ts",
        )?;
        let rows = stmt.query_map(params![since], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(StoreError::from)
    }

    /// Switches from the flap window, used to rebuild anti-flap on start.
    pub fn recent_switches(&self, since: i64) -> Result<Vec<(String, i64)>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let mut stmt = conn.prepare(
            "SELECT key, ts FROM events WHERE outcome = 'switch' AND ts >= ?1 ORDER BY ts",
        )?;
        let rows = stmt.query_map(params![since], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(StoreError::from)
    }

    /// Recent cooldown triggers (`freeze` or fallback switch to `direct`).
    pub fn recent_freezes(&self, since: i64) -> Result<Vec<(String, i64)>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let mut stmt = conn.prepare(
            r#"SELECT key, ts FROM events
               WHERE (outcome = 'freeze' OR (outcome = 'switch' AND route = 'direct'))
                 AND ts >= ?1
               ORDER BY ts"#,
        )?;
        let rows = stmt.query_map(params![since], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(StoreError::from)
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let value = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn list_apps(&self) -> Result<Vec<AppRule>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let mut stmt = conn.prepare(
            "SELECT id, display_name, process_names, process_path_regex, enabled FROM apps ORDER BY display_name",
        )?;
        let rows = stmt.query_map([], |row| {
            let process_names: String = row.get(2)?;
            let process_path_regex: String = row.get(3)?;
            Ok(AppRule {
                id: row.get(0)?,
                display_name: row.get(1)?,
                process_names: serde_json::from_str(&process_names).unwrap_or_default(),
                process_path_regex: serde_json::from_str(&process_path_regex).unwrap_or_default(),
                enabled: row.get::<_, i64>(4)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_app(&self, app: &AppRule) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute(
            r#"INSERT INTO apps (id, display_name, process_names, process_path_regex, enabled)
               VALUES (?1, ?2, ?3, ?4, ?5)
               ON CONFLICT(id) DO UPDATE SET
                 display_name=excluded.display_name,
                 process_names=excluded.process_names,
                 process_path_regex=excluded.process_path_regex,
                 enabled=excluded.enabled"#,
            params![
                app.id,
                app.display_name,
                serde_json::to_string(&app.process_names)?,
                serde_json::to_string(&app.process_path_regex)?,
                app.enabled as i64,
            ],
        )?;
        Ok(())
    }

    pub fn set_app_enabled(&self, id: &str, enabled: bool) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute(
            "UPDATE apps SET enabled = ?2 WHERE id = ?1",
            params![id, enabled as i64],
        )?;
        Ok(())
    }

    pub fn delete_app(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute("DELETE FROM apps WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn upsert_server(&self, server: &Server) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let uri = format!("{}://{}:{}", server.protocol, server.host, server.port);
        conn.execute(
            r#"INSERT INTO servers (id, display_name, uri, enabled)
               VALUES (?1, ?2, ?3, 1)
               ON CONFLICT(id) DO UPDATE SET
                 display_name=excluded.display_name,
                 uri=excluded.uri,
                 enabled=excluded.enabled"#,
            params![server.id, server.display_name, uri],
        )?;
        Ok(())
    }

    pub fn list_servers(&self) -> Result<Vec<ServerMeta>, StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        let mut stmt =
            conn.prepare("SELECT id, display_name, uri FROM servers ORDER BY display_name")?;
        let rows = stmt.query_map([], |row| {
            Ok(ServerMeta {
                id: row.get(0)?,
                display_name: row.get(1)?,
                uri: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_server(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute("DELETE FROM servers WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn clear_servers(&self) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("store mutex");
        conn.execute("DELETE FROM servers", [])?;
        Ok(())
    }
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearningEvent> {
    let route: String = row.get(1)?;
    Ok(LearningEvent {
        key: row.get(0)?,
        route: Some(route_from_str(&route)),
        outcome: row.get(2)?,
        error_class: row.get(3)?,
        destination: row.get(4)?,
        process: row.get(5)?,
        ts: row.get(6)?,
    })
}

fn set_private_mode(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn row_to_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearnedRule> {
    Ok(LearnedRule {
        key: row.get(0)?,
        kind: kind_from_str(&row.get::<_, String>(1)?),
        route: route_from_str(&row.get::<_, String>(2)?),
        source: source_from_str(&row.get::<_, String>(3)?),
        pinned: row.get::<_, i64>(4)? != 0,
        confidence: row.get(5)?,
        last_error: row.get(6)?,
        last_error_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn route_str(route: Route) -> &'static str {
    match route {
        Route::Direct => "direct",
        Route::Proxy => "proxy",
        Route::Block => "block",
    }
}

fn route_from_str(value: &str) -> Route {
    match value {
        "direct" => Route::Direct,
        "block" => Route::Block,
        _ => Route::Proxy,
    }
}

fn kind_str(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Domain => "domain",
        RuleKind::Ip => "ip",
    }
}

fn kind_from_str(value: &str) -> RuleKind {
    match value {
        "ip" => RuleKind::Ip,
        _ => RuleKind::Domain,
    }
}

fn source_str(source: RuleSource) -> &'static str {
    match source {
        RuleSource::Manual => "manual",
        RuleSource::Learned => "learned",
        RuleSource::GeoSite => "geosite",
        RuleSource::Default => "default",
    }
}

fn source_from_str(value: &str) -> RuleSource {
    match value {
        "manual" => RuleSource::Manual,
        "geosite" => RuleSource::GeoSite,
        "default" => RuleSource::Default,
        _ => RuleSource::Learned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(key: &str, route: Route) -> LearnedRule {
        LearnedRule {
            key: key.into(),
            kind: RuleKind::Domain,
            route,
            source: RuleSource::Learned,
            pinned: false,
            confidence: 0.8,
            last_error: None,
            last_error_at: None,
            updated_at: 0,
        }
    }

    #[test]
    fn destination_roundtrip() {
        let store = SqliteStore::open_memory().unwrap();
        store
            .upsert_destination(&rule("example.com", Route::Proxy))
            .unwrap();
        let got = store.get_destination("example.com").unwrap().unwrap();
        assert_eq!(got.route, Route::Proxy);
        assert_eq!(got.kind, RuleKind::Domain);
        assert_eq!(store.list_destinations().unwrap().len(), 1);
        store.delete_destination("example.com").unwrap();
        assert!(store.list_destinations().unwrap().is_empty());
    }

    #[test]
    fn app_roundtrip() {
        let store = SqliteStore::open_memory().unwrap();
        store.upsert_app(&AppRule::flatpak_telegram()).unwrap();
        let apps = store.list_apps().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].display_name, "Telegram");
        assert!(apps[0].process_names.contains(&"Telegram".to_string()));
    }

    #[test]
    fn learned_does_not_overwrite_manual() {
        let store = SqliteStore::open_memory().unwrap();
        let mut manual = rule("chatgpt.com", Route::Proxy);
        manual.source = RuleSource::Manual;
        manual.pinned = true;
        store.upsert_destination(&manual).unwrap();
        let learned = rule("chatgpt.com", Route::Direct);
        assert!(!store.apply_learned(&learned).unwrap());
        assert_eq!(
            store.get_destination("chatgpt.com").unwrap().unwrap().route,
            Route::Proxy
        );
    }

    #[test]
    fn reset_learned_keeps_manual() {
        let store = SqliteStore::open_memory().unwrap();
        let mut manual = rule("chatgpt.com", Route::Proxy);
        manual.source = RuleSource::Manual;
        manual.pinned = true;
        store.upsert_destination(&manual).unwrap();
        store
            .upsert_destination(&rule("example.com", Route::Direct))
            .unwrap();
        assert_eq!(store.reset_learned().unwrap(), 1);
        let rules = store.list_destinations().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].key, "chatgpt.com");
    }

    #[test]
    fn events_roundtrip() {
        let store = SqliteStore::open_memory().unwrap();
        store
            .record_learning_event(
                "example.com",
                Route::Proxy,
                "failure",
                Some("Timeout"),
                Some("1.2.3.4:443"),
                Some("curl"),
                10,
            )
            .unwrap();
        let events = store.list_events(Some("example.com"), 10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].outcome, "failure");
        assert_eq!(store.recent_failures(0).unwrap().len(), 1);
    }

    #[test]
    fn pin_toggle() {
        let store = SqliteStore::open_memory().unwrap();
        store
            .upsert_destination(&rule("example.com", Route::Direct))
            .unwrap();
        store.set_pinned("example.com", true).unwrap();
        assert!(
            store
                .get_destination("example.com")
                .unwrap()
                .unwrap()
                .pinned
        );
    }
}
