use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ferro_core::{
    CancelHandle, Capabilities, ColumnMeta, Connection, ConnectionConfig, DbError, DbResult,
    DriverKind, ObjectKind, ObjectNode, QueryEvent, QuerySummary, Value,
};
use rusqlite::{Connection as SqliteConn, InterruptHandle, types::ValueRef};
use tokio::sync::mpsc;

use crate::util::text_column;

const BATCH_SIZE: usize = 500;

pub struct SqliteConnection {
    path: String,
    conn: Arc<Mutex<SqliteConn>>,
    interrupt: Arc<InterruptHandle>,
}

pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn Connection>> {
    let path = cfg.database.trim().to_string();
    if path.is_empty() {
        return Err(DbError::new("Falta la ruta del archivo SQLite"));
    }
    let path_for_task = path.clone();
    let opened = tokio::task::spawn_blocking(move || -> Result<_, rusqlite::Error> {
        let conn = SqliteConn::open(&path_for_task)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let interrupt = Arc::new(conn.get_interrupt_handle());
        Ok((conn, interrupt))
    })
    .await
    .map_err(|e| DbError::new(format!("No se pudo abrir SQLite: {e}")))?;

    let (conn, interrupt) =
        opened.map_err(|e| DbError::new(format!("No se pudo abrir {path}: {e}")))?;
    Ok(Arc::new(SqliteConnection {
        path,
        conn: Arc::new(Mutex::new(conn)),
        interrupt,
    }))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn value_from_ref(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Int(i),
        ValueRef::Real(f) => Value::Float(f),
        ValueRef::Text(bytes) => Value::Text(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => Value::Bytes(bytes.to_vec()),
    }
}

fn table_preview(name: &str) -> String {
    format!("SELECT * FROM {};", quote_ident(name))
}

fn kind_from_path(path: &str) -> (&str, Vec<&str>) {
    let mut parts = path.split('\u{1f}');
    let head = parts.next().unwrap_or("");
    (head, parts.collect())
}

#[async_trait]
impl Connection for SqliteConnection {
    fn kind(&self) -> DriverKind {
        DriverKind::Sqlite
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::sql()
    }

    fn server_info(&self) -> String {
        let file = std::path::Path::new(&self.path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.clone());
        format!("SQLite {} · {}", rusqlite::version(), file)
    }

    async fn ping(&self) -> Result<(), DbError> {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| DbError::new("conexión bloqueada"))?;
            guard
                .query_row("SELECT 1", [], |_| Ok(()))
                .map_err(|e| DbError::new(e.to_string()))
        })
        .await
        .map_err(|e| DbError::new(e.to_string()))?
    }

    async fn children(&self, parent: Option<&ObjectNode>) -> Result<Vec<ObjectNode>, DbError> {
        let conn = self.conn.clone();
        let path = parent.map(|p| p.path.clone());
        tokio::task::spawn_blocking(move || -> Result<Vec<ObjectNode>, DbError> {
            let guard = conn
                .lock()
                .map_err(|_| DbError::new("conexión bloqueada"))?;
            let Some(path) = path else {
                let mut stmt = guard
                    .prepare(
                        "SELECT name, type FROM sqlite_master \
                         WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
                         ORDER BY name",
                    )
                    .map_err(|e| DbError::new(e.to_string()))?;
                let rows = stmt
                    .query_map([], |row| {
                        let name: String = row.get(0)?;
                        let kind: String = row.get(1)?;
                        Ok((name, kind))
                    })
                    .map_err(|e| DbError::new(e.to_string()))?;
                let mut nodes = Vec::new();
                for row in rows {
                    let (name, kind) = row.map_err(|e| DbError::new(e.to_string()))?;
                    let is_view = kind == "view";
                    nodes.push(ObjectNode {
                        path: format!("table\u{1f}{name}"),
                        preview: Some(table_preview(&name)),
                        detail: Some(if is_view { "vista" } else { "tabla" }.to_string()),
                        name,
                        kind: if is_view {
                            ObjectKind::View
                        } else {
                            ObjectKind::Table
                        },
                        expandable: true,
                    });
                }
                return Ok(nodes);
            };

            let (head, rest) = kind_from_path(&path);
            if head == "table" {
                let table = rest.first().copied().unwrap_or("");
                let mut stmt = guard
                    .prepare(&format!("PRAGMA table_info({})", quote_ident(table)))
                    .map_err(|e| DbError::new(e.to_string()))?;
                let rows = stmt
                    .query_map([], |row| {
                        let name: String = row.get(1)?;
                        let ty: String = row.get(2)?;
                        let notnull: i64 = row.get(3)?;
                        let pk: i64 = row.get(5)?;
                        Ok((name, ty, notnull, pk))
                    })
                    .map_err(|e| DbError::new(e.to_string()))?;
                let mut nodes = Vec::new();
                for row in rows {
                    let (name, ty, notnull, pk) = row.map_err(|e| DbError::new(e.to_string()))?;
                    let mut detail = if ty.is_empty() { "ANY".to_string() } else { ty };
                    if pk > 0 {
                        detail.push_str(" · PK");
                    }
                    if notnull != 0 && pk == 0 {
                        detail.push_str(" · NOT NULL");
                    }
                    nodes.push(ObjectNode {
                        path: format!("column\u{1f}{table}\u{1f}{name}"),
                        name,
                        kind: ObjectKind::Column,
                        expandable: false,
                        detail: Some(detail),
                        preview: None,
                    });
                }
                return Ok(nodes);
            }
            Ok(Vec::new())
        })
        .await
        .map_err(|e| DbError::new(e.to_string()))?
    }

    async fn query(
        &self,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        let conn = self.conn.clone();
        let sql = sql.to_string();
        tokio::task::spawn_blocking(move || -> Result<QuerySummary, DbError> {
            let guard = conn
                .lock()
                .map_err(|_| DbError::new("conexión bloqueada"))?;
            let trimmed = sql.trim();
            if trimmed.is_empty() {
                return Err(DbError::new("La consulta está vacía"));
            }

            let prepared = guard.prepare(trimmed);
            match prepared {
                Ok(mut stmt) => {
                    let column_count = stmt.column_count();
                    if column_count > 0 {
                        let names: Vec<String> =
                            stmt.column_names().map(|s| s.to_string()).collect();
                        let columns: Vec<ColumnMeta> =
                            names.iter().map(|n| text_column(n)).collect();
                        if tx.blocking_send(Ok(QueryEvent::Columns(columns))).is_err() {
                            return Ok(QuerySummary::default());
                        }
                        let mut rows = stmt.query([]).map_err(|e| DbError::new(e.to_string()))?;
                        let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
                        let mut total = 0u64;
                        loop {
                            let has_row = rows.next().map_err(|e| DbError::new(e.to_string()))?;
                            let Some(row) = has_row else { break };
                            let mut values = Vec::with_capacity(column_count);
                            for idx in 0..column_count {
                                let value_ref =
                                    row.get_ref(idx).map_err(|e| DbError::new(e.to_string()))?;
                                values.push(value_from_ref(value_ref));
                            }
                            batch.push(values);
                            total += 1;
                            if batch.len() >= BATCH_SIZE {
                                let chunk = std::mem::take(&mut batch);
                                if tx.blocking_send(Ok(QueryEvent::Rows(chunk))).is_err() {
                                    return Ok(QuerySummary {
                                        rows_affected: None,
                                        message: Some(format!("Cancelado tras {total} filas")),
                                    });
                                }
                            }
                        }
                        if !batch.is_empty() {
                            let _ = tx.blocking_send(Ok(QueryEvent::Rows(batch)));
                        }
                        Ok(QuerySummary {
                            rows_affected: None,
                            message: None,
                        })
                    } else {
                        drop(stmt);
                        let before = guard.total_changes();
                        let affected = guard
                            .execute(trimmed, [])
                            .map_err(|e| DbError::new(e.to_string()))?;
                        let _ = affected;
                        let delta = guard.total_changes().saturating_sub(before);
                        if tx.blocking_send(Ok(QueryEvent::Affected(delta))).is_err() {
                            return Ok(QuerySummary::default());
                        }
                        Ok(QuerySummary {
                            rows_affected: Some(delta),
                            message: Some("Sentencia ejecutada".to_string()),
                        })
                    }
                }
                Err(err)
                    if err.to_string().contains("more than one statement") || is_multiple(&err) =>
                {
                    let before = guard.total_changes();
                    guard
                        .execute_batch(trimmed)
                        .map_err(|e| DbError::new(e.to_string()))?;
                    let delta = guard.total_changes().saturating_sub(before);
                    let _ = tx.blocking_send(Ok(QueryEvent::Affected(delta)));
                    Ok(QuerySummary {
                        rows_affected: Some(delta),
                        message: Some("Sentencias ejecutadas".to_string()),
                    })
                }
                Err(err) => Err(DbError::new(err.to_string())),
            }
        })
        .await
        .map_err(|e| DbError::new(e.to_string()))?
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(Arc::new(SqliteCancel {
            interrupt: self.interrupt.clone(),
        }))
    }
}

fn is_multiple(err: &rusqlite::Error) -> bool {
    matches!(err, rusqlite::Error::MultipleStatement)
}

struct SqliteCancel {
    interrupt: Arc<InterruptHandle>,
}

#[async_trait]
impl CancelHandle for SqliteCancel {
    async fn cancel(&self) {
        self.interrupt.interrupt();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    async fn run_query(
        conn: &Arc<dyn Connection>,
        sql: &str,
    ) -> (Vec<ColumnMeta>, Vec<Vec<Value>>, QuerySummary) {
        let (tx, mut rx) = mpsc::channel(16);
        let handle = tokio::spawn({
            let conn = conn.clone();
            let sql = sql.to_string();
            async move { conn.query(&sql, tx).await }
        });
        let mut columns = Vec::new();
        let mut rows = Vec::new();
        let mut affected = None;
        while let Some(event) = rx.recv().await {
            match event.unwrap() {
                QueryEvent::Columns(cols) => columns = cols,
                QueryEvent::Rows(batch) => rows.extend(batch),
                QueryEvent::Affected(n) => affected = Some(n),
                QueryEvent::Notice(_) => {}
            }
        }
        let summary = handle
            .await
            .unwrap()
            .unwrap_or_else(|err| panic!("la consulta falló: {}", err.message));
        if let Some(n) = affected {
            return (
                columns,
                rows,
                QuerySummary {
                    rows_affected: Some(n),
                    message: summary.message,
                },
            );
        }
        (columns, rows, summary)
    }

    #[tokio::test]
    async fn sqlite_end_to_end() {
        let file = NamedTempFile::new().unwrap();
        let mut cfg = ConnectionConfig::new("test", DriverKind::Sqlite);
        cfg.database = file.path().to_string_lossy().into_owned();
        let conn = connect(&cfg).await.unwrap();
        assert!(conn.server_info().contains("SQLite"));

        let (_, _, summary) = run_query(
            &conn,
            "CREATE TABLE usuarios (id INTEGER PRIMARY KEY, nombre TEXT NOT NULL, nota REAL);",
        )
        .await;
        assert!(summary.message.is_some());

        let (_, _, _) = run_query(
            &conn,
            "INSERT INTO usuarios (nombre, nota) VALUES ('Ana', 9.5), ('Luis', NULL);",
        )
        .await;

        let (columns, rows, _) =
            run_query(&conn, "SELECT id, nombre, nota FROM usuarios ORDER BY id").await;
        assert_eq!(
            columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["id", "nombre", "nota"]
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][1], Value::Text("Ana".into()));
        assert_eq!(rows[1][2], Value::Null);

        let roots = conn.children(None).await.unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].name, "usuarios");
        assert!(roots[0].preview.as_ref().unwrap().contains("SELECT * FROM"));

        let cols = conn.children(Some(&roots[0])).await.unwrap();
        assert_eq!(cols.len(), 3);
        assert!(cols[0].detail.as_ref().unwrap().contains("PK"));

        conn.ping().await.unwrap();
    }

    #[tokio::test]
    async fn sqlite_returns_error_for_bad_sql() {
        let file = NamedTempFile::new().unwrap();
        let mut cfg = ConnectionConfig::new("test", DriverKind::Sqlite);
        cfg.database = file.path().to_string_lossy().into_owned();
        let conn = connect(&cfg).await.unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let result = conn.query("SELECT * FROM tabla_inexistente", tx).await;
        let mut got_error = result.is_err();
        while let Some(event) = rx.recv().await {
            if event.is_err() {
                got_error = true;
            }
        }
        assert!(got_error);
    }
}
