//! Remove purged conversations from Antigravity's `conversation_summaries.db`,
//! the index behind its conversation list and search.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params_from_iter};

pub const DB_FILE: &str = "conversation_summaries.db";

/// Tables keyed by conversation ID and the columns that reference one. The
/// summaries table is required; the others are cleaned when present.
const TABLES: &[(&str, &[&str], bool)] = &[
    ("conversation_summaries", &["conversation_id"], true),
    (
        "conversation_parents",
        &["conversation_id", "parent_id"],
        false,
    ),
    ("conversations_fts", &["conversation_id"], false),
];

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("unexpected schema: {0}")]
    Schema(String),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

/// Tables present in this database, after checking they have the expected
/// ID columns.
fn checked_tables(
    conn: &Connection,
) -> Result<Vec<(&'static str, &'static [&'static str])>, IndexError> {
    let mut present = Vec::new();
    for &(table, columns, required) in TABLES {
        let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
        let actual: HashSet<String> = stmt
            .query_map([table], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        if actual.is_empty() {
            if required {
                return Err(IndexError::Schema(format!("missing table {table}")));
            }
            continue;
        }
        if let Some(col) = columns.iter().find(|c| !actual.contains(**c)) {
            return Err(IndexError::Schema(format!("{table} has no {col} column")));
        }
        present.push((table, columns));
    }
    Ok(present)
}

/// IDs from `ids` that still have rows in the index.
pub fn indexed_ids(db: &Path, ids: &HashSet<&str>) -> Result<HashSet<String>, IndexError> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let mut found = HashSet::new();
    for (table, columns) in checked_tables(&conn)? {
        for col in columns {
            let mut stmt = conn.prepare(&format!("SELECT DISTINCT {col} FROM {table}"))?;
            let rows = stmt.query_map([], |row| row.get::<_, Option<String>>(0))?;
            for id in rows {
                if let Some(id) = id?.filter(|id| ids.contains(id.as_str())) {
                    found.insert(id);
                }
            }
        }
    }
    Ok(found)
}

/// Delete every row referencing `ids` in one transaction.
pub fn delete_ids(db: &Path, ids: &[&str]) -> Result<(), IndexError> {
    let mut conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let tables = checked_tables(&conn)?;
    let tx = conn.transaction()?;
    for chunk in ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        for (table, columns) in &tables {
            for col in *columns {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE {col} IN ({placeholders})"),
                    params_from_iter(chunk),
                )?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_db(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text PRIMARY KEY, title text);
             CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL) WITHOUT ROWID;
             CREATE VIRTUAL TABLE conversations_fts USING fts5(conversation_id UNINDEXED, title);
             INSERT INTO conversation_summaries VALUES ('target', 't'), ('keep', 'k');
             INSERT INTO conversation_parents VALUES ('child', 'target'), ('keep', 'other');
             INSERT INTO conversations_fts VALUES ('target', 'hello'), ('keep', 'world');",
        )
        .unwrap();
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn deletes_rows_for_target_ids_only() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join(DB_FILE);
        create_db(&db);

        let ids: HashSet<&str> = ["target", "missing"].into();
        assert_eq!(
            indexed_ids(&db, &ids).unwrap(),
            HashSet::from(["target".to_string()])
        );

        delete_ids(&db, &["target"]).unwrap();

        let conn = Connection::open(&db).unwrap();
        assert_eq!(
            count(&conn, "SELECT count(*) FROM conversation_summaries"),
            1
        );
        assert_eq!(count(&conn, "SELECT count(*) FROM conversation_parents"), 1);
        assert_eq!(count(&conn, "SELECT count(*) FROM conversations_fts"), 1);
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM conversations_fts WHERE conversations_fts MATCH 'world'"
            ),
            1
        );
        assert!(indexed_ids(&db, &ids).unwrap().is_empty());
    }

    #[test]
    fn mismatched_schema_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join(DB_FILE);
        Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE conversation_summaries (id text);")
            .unwrap();

        let err = delete_ids(&db, &["target"]).unwrap_err();
        assert!(matches!(err, IndexError::Schema(_)), "{err}");
        let err = indexed_ids(&db, &HashSet::from(["target"])).unwrap_err();
        assert!(matches!(err, IndexError::Schema(_)), "{err}");
    }
}
