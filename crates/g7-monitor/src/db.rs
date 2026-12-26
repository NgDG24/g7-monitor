//! SQLite history: schema creation, idempotent migrations and query helpers.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

/// Columns added after the first public release. Each one is applied with a
/// plain `ALTER TABLE ... ADD COLUMN` so an existing database keeps its rows.
const SAMPLE_MIGRATIONS: &[(&str, &str)] = &[
    ("net_rx_mbps", "ALTER TABLE samples ADD COLUMN net_rx_mbps REAL"),
    ("net_tx_mbps", "ALTER TABLE samples ADD COLUMN net_tx_mbps REAL"),
];

/// Open (or create) the history database and tune it for a long-running writer.
pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
    Ok(conn)
}

/// In-memory database used by the tests.
#[allow(dead_code)] // used by the unit tests
pub fn open_memory() -> Connection {
    let conn = Connection::open_in_memory().expect("in-memory sqlite");
    conn.busy_timeout(Duration::from_secs(5)).ok();
    conn
}

/// Create the schema when missing and add any column the database predates.
///
/// Returns the list of applied migrations (empty on an up-to-date database).
pub fn migrate(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS samples (
             ts INTEGER PRIMARY KEY,
             cpu_pct REAL, ram_pct REAL, cpu_temp REAL, gpu_temp REAL,
             psys_w REAL, wall_w REAL
         );
         CREATE INDEX IF NOT EXISTS idx_samples_ts ON samples(ts);
         CREATE TABLE IF NOT EXISTS energy_daily (
             day TEXT PRIMARY KEY,
             kwh REAL NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS settings (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );",
    )?;

    let mut applied = Vec::new();
    for (column, sql) in SAMPLE_MIGRATIONS {
        if !has_column(conn, "samples", column)? {
            conn.execute(sql, [])?;
            applied.push(format!("samples.{column}"));
        }
    }
    Ok(applied)
}

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = st.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Columns of a table, in definition order (used by the tests and diagnostics).
#[allow(dead_code)] // used by the unit tests
pub fn columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = st.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(row.get::<_, String>(1)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_schema_has_network_columns() {
        let conn = open_memory();
        let applied = migrate(&conn).unwrap();
        assert_eq!(applied, vec!["samples.net_rx_mbps", "samples.net_tx_mbps"]);
        let cols = columns(&conn, "samples").unwrap();
        for want in ["ts", "wall_w", "net_rx_mbps", "net_tx_mbps"] {
            assert!(cols.contains(&want.to_string()), "missing {want}: {cols:?}");
        }
    }

    #[test]
    fn migration_is_idempotent_and_keeps_rows() {
        let conn = open_memory();
        // simulate a database created by the previous release
        conn.execute_batch(
            "CREATE TABLE samples (
                 ts INTEGER PRIMARY KEY,
                 cpu_pct REAL, ram_pct REAL, cpu_temp REAL, gpu_temp REAL,
                 psys_w REAL, wall_w REAL
             );",
        )
        .unwrap();
        conn.execute("INSERT INTO samples(ts, wall_w) VALUES(1, 42.0)", [])
            .unwrap();

        let applied = migrate(&conn).unwrap();
        assert_eq!(applied.len(), 2);
        assert!(migrate(&conn).unwrap().is_empty(), "second run is a no-op");

        let (ts, wall): (i64, f64) = conn
            .query_row("SELECT ts, wall_w FROM samples", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((ts, wall), (1, 42.0));
    }

    #[test]
    fn settings_and_energy_tables_exist_after_migration() {
        let conn = open_memory();
        migrate(&conn).unwrap();
        assert!(columns(&conn, "settings").unwrap().contains(&"value".to_string()));
        assert!(columns(&conn, "energy_daily").unwrap().contains(&"kwh".to_string()));
    }
}
