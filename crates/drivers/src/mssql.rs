use std::sync::Arc;

use async_trait::async_trait;
use ferro_core::{
    Capabilities, ColumnMeta, Connection, ConnectionConfig, DbError, DbResult, DriverKind,
    ObjectKind, ObjectNode, QueryEvent, QuerySummary, Value,
};
use futures_util::TryStreamExt;
use tiberius::{AuthMethod, Client, ColumnData, Config, QueryItem, Row};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::util::{quote_sql_string, send_event, text_column};

const BATCH_SIZE: usize = 500;

type MsClient = Client<Compat<TcpStream>>;

pub struct MsSqlConnection {
    client: Mutex<MsClient>,
    info: String,
}

pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn Connection>> {
    let mut config = Config::new();
    config.host(if cfg.host.is_empty() {
        "localhost".to_string()
    } else {
        cfg.host.clone()
    });
    config.port(if cfg.port == 0 { 1433 } else { cfg.port });
    if !cfg.database.is_empty() {
        config.database(cfg.database.clone());
    }
    config.authentication(AuthMethod::sql_server(&cfg.user, &cfg.password));
    config.trust_cert();
    config.application_name("DbRuster");

    let tcp = TcpStream::connect(config.get_addr()).await.map_err(|e| {
        DbError::new(format!(
            "SQL Server: no se pudo conectar a {}: {e}",
            config.get_addr()
        ))
    })?;
    tcp.set_nodelay(true)
        .map_err(|e| DbError::new(e.to_string()))?;

    let mut client = Client::connect(config, tcp.compat_write())
        .await
        .map_err(|e| DbError::new(format!("SQL Server: {e}")))?;

    let mut info = "SQL Server".to_string();
    if let Ok(result) = client.simple_query("SELECT @@VERSION").await
        && let Ok(rows) = result.into_first_result().await
        && let Some(row) = rows.first()
        && let Some(version) = row.get::<&str, usize>(0)
    {
        info = version
            .lines()
            .next()
            .unwrap_or("SQL Server")
            .trim()
            .to_string();
    }

    Ok(Arc::new(MsSqlConnection {
        client: Mutex::new(client),
        info,
    }))
}

fn quote_ident(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

fn kind_from_path(path: &str) -> (&str, Vec<&str>) {
    let mut parts = path.split('\u{1f}');
    let head = parts.next().unwrap_or("");
    (head, parts.collect())
}

fn value_from_cell(row: &Row, idx: usize, data: &ColumnData<'static>) -> Value {
    match data {
        ColumnData::U8(None)
        | ColumnData::I16(None)
        | ColumnData::I32(None)
        | ColumnData::I64(None)
        | ColumnData::F32(None)
        | ColumnData::F64(None)
        | ColumnData::Bit(None)
        | ColumnData::String(None)
        | ColumnData::Guid(None)
        | ColumnData::Binary(None)
        | ColumnData::Numeric(None)
        | ColumnData::Xml(None)
        | ColumnData::DateTime(None)
        | ColumnData::SmallDateTime(None) => Value::Null,
        ColumnData::U8(Some(v)) => Value::Int(i64::from(*v)),
        ColumnData::I16(Some(v)) => Value::Int(i64::from(*v)),
        ColumnData::I32(Some(v)) => Value::Int(i64::from(*v)),
        ColumnData::I64(Some(v)) => Value::Int(*v),
        ColumnData::F32(Some(v)) => Value::Float(f64::from(*v)),
        ColumnData::F64(Some(v)) => Value::Float(*v),
        ColumnData::Bit(Some(v)) => Value::Bool(*v),
        ColumnData::String(Some(v)) => Value::Text(v.to_string()),
        ColumnData::Guid(Some(v)) => Value::Text(v.to_string()),
        ColumnData::Binary(Some(v)) => Value::Bytes(v.to_vec()),
        ColumnData::Numeric(Some(v)) => Value::Decimal(format!("{}", f64::from(*v))),
        ColumnData::Xml(Some(v)) => Value::Text(format!("{v:?}")),
        ColumnData::DateTime(Some(_)) | ColumnData::SmallDateTime(Some(_)) => {
            if let Ok(Some(dt)) = row.try_get::<chrono::NaiveDateTime, usize>(idx) {
                Value::Timestamp(dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string())
            } else {
                Value::Text(format!("{data:?}"))
            }
        }
        _ => {
            if let Ok(Some(dt)) = row.try_get::<chrono::NaiveDateTime, usize>(idx) {
                return Value::Timestamp(dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string());
            }
            if let Ok(Some(d)) = row.try_get::<chrono::NaiveDate, usize>(idx) {
                return Value::Timestamp(d.format("%Y-%m-%d").to_string());
            }
            if let Ok(Some(t)) = row.try_get::<chrono::NaiveTime, usize>(idx) {
                return Value::Timestamp(t.format("%H:%M:%S%.6f").to_string());
            }
            Value::Text(format!("{data:?}"))
        }
    }
}

fn row_values(row: &Row) -> Vec<Value> {
    row.cells()
        .enumerate()
        .map(|(idx, (_, data))| value_from_cell(row, idx, data))
        .collect()
}

async fn run_simple(
    client: &mut MsClient,
    sql: &str,
) -> DbResult<(Vec<ColumnMeta>, Vec<Vec<Value>>)> {
    let mut stream = client
        .simple_query(sql)
        .await
        .map_err(|e| DbError::new(e.to_string()))?;
    let mut columns: Vec<ColumnMeta> = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    while let Some(item) = stream
        .try_next()
        .await
        .map_err(|e| DbError::new(e.to_string()))?
    {
        match item {
            QueryItem::Metadata(meta) => {
                if meta.result_index() == 0 && columns.is_empty() {
                    columns = meta
                        .columns()
                        .iter()
                        .map(|col| text_column(col.name()))
                        .collect();
                }
            }
            QueryItem::Row(row) => {
                if row.result_index() == 0 {
                    rows.push(row_values(&row));
                }
            }
        }
    }
    Ok((columns, rows))
}

fn first_keyword(sql: &str) -> String {
    sql.split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase()
}

#[async_trait]
impl Connection for MsSqlConnection {
    fn kind(&self) -> DriverKind {
        DriverKind::SqlServer
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::sql()
    }

    fn server_info(&self) -> String {
        self.info.clone()
    }

    async fn ping(&self) -> Result<(), DbError> {
        let mut client = self.client.lock().await;
        run_simple(&mut client, "SELECT 1").await.map(|_| ())
    }

    async fn children(&self, parent: Option<&ObjectNode>) -> Result<Vec<ObjectNode>, DbError> {
        let mut client = self.client.lock().await;
        let Some(parent) = parent else {
            let (_, rows) = run_simple(
                &mut client,
                "SELECT name FROM sys.databases WHERE database_id > 4 ORDER BY name",
            )
            .await?;
            return Ok(rows
                .into_iter()
                .map(|row| {
                    let name = row
                        .first()
                        .map(Value::display)
                        .unwrap_or_else(|| "(sin nombre)".to_string());
                    ObjectNode {
                        path: format!("db\u{1f}{name}"),
                        name,
                        kind: ObjectKind::Database,
                        expandable: true,
                        detail: Some("base de datos".to_string()),
                        preview: None,
                    }
                })
                .collect());
        };

        let (head, rest) = kind_from_path(&parent.path);
        match head {
            "db" => {
                let db = rest.first().copied().unwrap_or("");
                let sql = format!(
                    "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE \
                     FROM {}.INFORMATION_SCHEMA.TABLES ORDER BY TABLE_SCHEMA, TABLE_NAME",
                    quote_ident(db)
                );
                let (_, rows) = run_simple(&mut client, &sql).await?;
                Ok(rows
                    .into_iter()
                    .filter_map(|row| {
                        if row.len() < 3 {
                            return None;
                        }
                        let schema = row[0].display();
                        let name = row[1].display();
                        let table_type = row[2].display();
                        let is_view = table_type.contains("VIEW");
                        Some(ObjectNode {
                            path: format!("table\u{1f}{db}\u{1f}{schema}\u{1f}{name}"),
                            preview: Some(format!(
                                "SELECT * FROM {}.{}.{};",
                                quote_ident(db),
                                quote_ident(&schema),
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
                        })
                    })
                    .collect())
            }
            "table" => {
                let db = rest.first().copied().unwrap_or("");
                let schema = rest.get(1).copied().unwrap_or("dbo");
                let table = rest.get(2).copied().unwrap_or("");
                let sql = format!(
                    "SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE \
                     FROM {}.INFORMATION_SCHEMA.COLUMNS \
                     WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} ORDER BY ORDINAL_POSITION",
                    quote_ident(db),
                    quote_sql_string(schema),
                    quote_sql_string(table)
                );
                let (_, rows) = run_simple(&mut client, &sql).await?;
                Ok(rows
                    .into_iter()
                    .filter_map(|row| {
                        if row.len() < 3 {
                            return None;
                        }
                        let name = row[0].display();
                        let data_type = row[1].display();
                        let nullable = row[2].display();
                        let detail = if nullable.eq_ignore_ascii_case("NO") {
                            format!("{data_type} · NOT NULL")
                        } else {
                            data_type
                        };
                        Some(ObjectNode {
                            path: format!(
                                "column\u{1f}{db}\u{1f}{schema}\u{1f}{table}\u{1f}{name}"
                            ),
                            name,
                            kind: ObjectKind::Column,
                            expandable: false,
                            detail: Some(detail),
                            preview: None,
                        })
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
        let mut client = self.client.lock().await;
        let mut stream = client
            .simple_query(sql)
            .await
            .map_err(|e| DbError::new(e.to_string()))?;

        let mut columns_sent = false;
        let mut had_rows = false;
        let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
        let mut total_rows = 0usize;

        while let Some(item) = stream
            .try_next()
            .await
            .map_err(|e| DbError::new(e.to_string()))?
        {
            match item {
                QueryItem::Metadata(meta) => {
                    if meta.result_index() == 0 && !columns_sent {
                        let cols: Vec<ColumnMeta> = meta
                            .columns()
                            .iter()
                            .map(|col| text_column(col.name()))
                            .collect();
                        if !send_event(&tx, QueryEvent::Columns(cols)).await {
                            return Ok(QuerySummary::default());
                        }
                        columns_sent = true;
                    }
                }
                QueryItem::Row(row) => {
                    if row.result_index() != 0 {
                        continue;
                    }
                    had_rows = true;
                    batch.push(row_values(&row));
                    total_rows += 1;
                    if batch.len() >= BATCH_SIZE {
                        let chunk = std::mem::take(&mut batch);
                        if !send_event(&tx, QueryEvent::Rows(chunk)).await {
                            return Ok(QuerySummary {
                                rows_affected: None,
                                message: Some(format!("Cancelado tras {total_rows} filas")),
                            });
                        }
                    }
                }
            }
        }
        if !batch.is_empty() {
            let _ = send_event(&tx, QueryEvent::Rows(batch)).await;
        }
        let keyword = first_keyword(sql);
        if !columns_sent && !had_rows {
            let _ = send_event(&tx, QueryEvent::Affected(0)).await;
            let message = if keyword.is_empty() {
                "Sentencia ejecutada".to_string()
            } else {
                format!("{keyword} ejecutado")
            };
            return Ok(QuerySummary {
                rows_affected: Some(0),
                message: Some(message),
            });
        }
        Ok(QuerySummary {
            rows_affected: None,
            message: None,
        })
    }
}
