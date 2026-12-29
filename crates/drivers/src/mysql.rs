use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use ferro_core::{
    CancelHandle, Capabilities, ColumnMeta, Connection, ConnectionConfig, DbError, DbResult,
    DriverKind, ObjectKind, ObjectNode, QueryEvent, QuerySummary, Value,
};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Opts, OptsBuilder};
use tokio::sync::{Mutex, mpsc};

use crate::util::{quote_sql_string, send_event};

const BATCH_SIZE: usize = 500;

pub struct MySqlConnection {
    opts: Opts,
    conn: Mutex<Conn>,
    thread_id: AtomicU32,
    info: String,
}

fn build_opts(cfg: &ConnectionConfig) -> Opts {
    let mut builder = OptsBuilder::default()
        .ip_or_hostname(if cfg.host.is_empty() {
            "localhost".to_string()
        } else {
            cfg.host.clone()
        })
        .tcp_port(if cfg.port == 0 { 3306 } else { cfg.port })
        .prefer_socket(false);
    if !cfg.user.is_empty() {
        builder = builder.user(Some(cfg.user.clone()));
    }
    if !cfg.password.is_empty() {
        builder = builder.pass(Some(cfg.password.clone()));
    }
    if !cfg.database.is_empty() {
        builder = builder.db_name(Some(cfg.database.clone()));
    }
    builder.into()
}

pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn Connection>> {
    let opts = build_opts(cfg);
    let mut conn = Conn::new(opts.clone())
        .await
        .map_err(|e| DbError::new(format!("MySQL: {e}")))?;
    let thread_id = conn.id();
    let mut info = "MySQL".to_string();
    if let Ok(Some(version)) = conn.query_first::<String, _>("SELECT VERSION()").await {
        info = format!("MySQL/MariaDB {version}");
    }
    Ok(Arc::new(MySqlConnection {
        opts,
        conn: Mutex::new(conn),
        thread_id: AtomicU32::new(thread_id),
        info,
    }))
}

fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

fn kind_from_path(path: &str) -> (&str, Vec<&str>) {
    let mut parts = path.split('\u{1f}');
    let head = parts.next().unwrap_or("");
    (head, parts.collect())
}

fn value_from_mysql(value: &mysql_async::Value) -> Value {
    match value {
        mysql_async::Value::NULL => Value::Null,
        mysql_async::Value::Bytes(bytes) => {
            Value::Text(String::from_utf8_lossy(bytes).into_owned())
        }
        mysql_async::Value::Int(i) => Value::Int(*i),
        mysql_async::Value::UInt(u) => Value::UInt(*u),
        mysql_async::Value::Float(f) => Value::Float(*f as f64),
        mysql_async::Value::Double(d) => Value::Float(*d),
        mysql_async::Value::Date(y, m, d, h, mi, s, us) => Value::Timestamp(format!(
            "{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{us:06}"
        )),
        mysql_async::Value::Time(neg, days, h, mi, s, us) => {
            let sign = if *neg { "-" } else { "" };
            let hours = *days * 24 + u32::from(*h);
            Value::Timestamp(format!("{sign}{hours:02}:{mi:02}:{s:02}.{us:06}"))
        }
    }
}

struct MySqlCancel {
    opts: Opts,
    thread_id: Arc<AtomicU32>,
}

#[async_trait]
impl CancelHandle for MySqlCancel {
    async fn cancel(&self) {
        let id = self.thread_id.load(Ordering::Relaxed);
        if id == 0 {
            return;
        }
        if let Ok(mut conn) = Conn::new(self.opts.clone()).await {
            let _ = conn.query_drop(format!("KILL QUERY {id}")).await;
        }
    }
}

#[async_trait]
impl Connection for MySqlConnection {
    fn kind(&self) -> DriverKind {
        DriverKind::MySql
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::sql()
    }

    fn server_info(&self) -> String {
        self.info.clone()
    }

    async fn ping(&self) -> Result<(), DbError> {
        let mut conn = self.conn.lock().await;
        conn.query_drop("SELECT 1")
            .await
            .map_err(|e| DbError::new(e.to_string()))
    }

    async fn children(&self, parent: Option<&ObjectNode>) -> Result<Vec<ObjectNode>, DbError> {
        let mut conn = self.conn.lock().await;
        let Some(parent) = parent else {
            let rows: Vec<(String,)> = conn
                .query(
                    "SELECT schema_name FROM information_schema.schemata \
                     WHERE schema_name NOT IN ('information_schema', 'performance_schema', 'mysql', 'sys') \
                     ORDER BY schema_name",
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            return Ok(rows
                .into_iter()
                .map(|(name,)| ObjectNode {
                    path: format!("db\u{1f}{name}"),
                    name,
                    kind: ObjectKind::Database,
                    expandable: true,
                    detail: Some("base de datos".to_string()),
                    preview: None,
                })
                .collect());
        };

        let (head, rest) = kind_from_path(&parent.path);
        match head {
            "db" => {
                let db = rest.first().copied().unwrap_or("");
                let sql = format!(
                    "SELECT table_name, table_type FROM information_schema.tables \
                     WHERE table_schema = {} ORDER BY table_name",
                    quote_sql_string(db)
                );
                let rows: Vec<(String, String)> = conn
                    .query(&sql)
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?;
                Ok(rows
                    .into_iter()
                    .map(|(name, table_type)| {
                        let is_view = table_type.contains("VIEW");
                        ObjectNode {
                            path: format!("table\u{1f}{db}\u{1f}{name}"),
                            preview: Some(format!(
                                "SELECT * FROM {}.{};",
                                quote_ident(db),
                                quote_ident(&name)
                            )),
                            detail: Some(if is_view { "vista" } else { "tabla" }.to_string()),
                            name,
                            kind: if is_view {
                                ObjectKind::View
                            } else {
                                ObjectKind::Table
                            },
                            expandable: true,
                        }
                    })
                    .collect())
            }
            "table" => {
                let db = rest.first().copied().unwrap_or("");
                let table = rest.get(1).copied().unwrap_or("");
                let sql = format!(
                    "SELECT column_name, column_type FROM information_schema.columns \
                     WHERE table_schema = {} AND table_name = {} ORDER BY ordinal_position",
                    quote_sql_string(db),
                    quote_sql_string(table)
                );
                let rows: Vec<(String, String)> = conn
                    .query(&sql)
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?;
                Ok(rows
                    .into_iter()
                    .map(|(name, column_type)| ObjectNode {
                        path: format!("column\u{1f}{db}\u{1f}{table}\u{1f}{name}"),
                        name,
                        kind: ObjectKind::Column,
                        expandable: false,
                        detail: Some(column_type),
                        preview: None,
                    })
                    .collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    async fn query(
        &self,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        if sql.trim().is_empty() {
            return Err(DbError::new("La consulta está vacía"));
        }
        let mut conn = self.conn.lock().await;
        let mut result = conn
            .query_iter(sql)
            .await
            .map_err(|e| DbError::new(e.to_string()))?;

        let columns = result.columns();
        let has_columns = columns.is_some();
        if let Some(cols) = columns {
            let meta: Vec<ColumnMeta> = cols
                .iter()
                .map(|col| ColumnMeta {
                    name: col.name_str().to_string(),
                    type_name: format!("{:?}", col.column_type()),
                })
                .collect();
            if !send_event(&tx, QueryEvent::Columns(meta)).await {
                let _ = result.drop_result().await;
                return Ok(QuerySummary::default());
            }
        }

        let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
        let mut total_rows = 0usize;
        loop {
            let next = result
                .next()
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            let Some(row) = next else { break };
            let mut values = Vec::with_capacity(row.len());
            for idx in 0..row.len() {
                values.push(row.as_ref(idx).map(value_from_mysql).unwrap_or(Value::Null));
            }
            batch.push(values);
            total_rows += 1;
            if batch.len() >= BATCH_SIZE {
                let chunk = std::mem::take(&mut batch);
                if !send_event(&tx, QueryEvent::Rows(chunk)).await {
                    let _ = result.drop_result().await;
                    return Ok(QuerySummary {
                        rows_affected: None,
                        message: Some(format!("Cancelado tras {total_rows} filas")),
                    });
                }
            }
        }
        if !batch.is_empty() {
            let _ = send_event(&tx, QueryEvent::Rows(batch)).await;
        }
        let affected = result.affected_rows();
        let info = result.info().to_string();
        drop(result);

        if has_columns {
            return Ok(QuerySummary {
                rows_affected: None,
                message: if info.is_empty() { None } else { Some(info) },
            });
        }
        if !send_event(&tx, QueryEvent::Affected(affected)).await {
            return Ok(QuerySummary::default());
        }
        Ok(QuerySummary {
            rows_affected: Some(affected),
            message: Some(if info.is_empty() {
                "Sentencia ejecutada".to_string()
            } else {
                info
            }),
        })
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(Arc::new(MySqlCancel {
            opts: self.opts.clone(),
            thread_id: Arc::new(AtomicU32::new(self.thread_id.load(Ordering::Relaxed))),
        }))
    }
}
