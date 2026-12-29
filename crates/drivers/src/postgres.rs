use std::sync::Arc;

use async_trait::async_trait;
use ferro_core::{
    CancelHandle, Capabilities, ColumnMeta, Connection, ConnectionConfig, DbError, DbResult,
    DriverKind, ObjectKind, ObjectNode, QueryEvent, QuerySummary, Value,
};
use tokio::sync::mpsc;
use tokio_postgres::{CancelToken, Client, NoTls, SimpleQueryMessage};

use crate::util::{send_event, text_column};

const BATCH_SIZE: usize = 500;

pub struct PostgresConnection {
    client: Client,
    cancel: CancelToken,
    info: String,
}

#[allow(deprecated)]
fn make_tls() -> DbResult<postgres_rustls::MakeTlsConnector> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| DbError::new(format!("TLS (rustls): {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    Ok(postgres_rustls::MakeTlsConnector::new(connector))
}

pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn Connection>> {
    let mut config = tokio_postgres::Config::new();
    config
        .host(&cfg.host)
        .port(if cfg.port == 0 { 5432 } else { cfg.port })
        .user(&cfg.user)
        .application_name("DbRuster");
    if !cfg.database.is_empty() {
        config.dbname(&cfg.database);
    }
    if !cfg.password.is_empty() {
        config.password(&cfg.password);
    }

    let tls = make_tls()?;
    let (client, connection) = config
        .connect(tls)
        .await
        .map_err(|e| DbError::new(format!("PostgreSQL: {e}")))?;
    tokio::spawn(async move {
        if let Err(err) = connection.await {
            eprintln!("dbruster: conexión PostgreSQL terminó: {err}");
        }
    });

    let mut info = "PostgreSQL".to_string();
    if let Ok(messages) = client.simple_query("SELECT version()").await {
        for message in messages {
            if let SimpleQueryMessage::Row(row) = message
                && let Some(version) = row.get(0)
            {
                info = version.to_string();
                break;
            }
        }
    }

    let cancel = client.cancel_token();
    Ok(Arc::new(PostgresConnection {
        client,
        cancel,
        info,
    }))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn kind_from_path(path: &str) -> (&str, Vec<&str>) {
    let mut parts = path.split('\u{1f}');
    let head = parts.next().unwrap_or("");
    (head, parts.collect())
}

fn table_preview(schema: &str, name: &str) -> String {
    format!(
        "SELECT * FROM {}.{};",
        quote_ident(schema),
        quote_ident(name)
    )
}

struct PgCancel(CancelToken);

#[async_trait]
impl CancelHandle for PgCancel {
    async fn cancel(&self) {
        let _ = self.0.cancel_query(NoTls).await;
    }
}

#[async_trait]
impl Connection for PostgresConnection {
    fn kind(&self) -> DriverKind {
        DriverKind::Postgres
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::sql()
    }

    fn server_info(&self) -> String {
        self.info.clone()
    }

    async fn ping(&self) -> Result<(), DbError> {
        self.client
            .simple_query("SELECT 1")
            .await
            .map(|_| ())
            .map_err(|e| DbError::new(e.to_string()))
    }

    async fn children(&self, parent: Option<&ObjectNode>) -> Result<Vec<ObjectNode>, DbError> {
        let Some(parent) = parent else {
            let rows = self
                .client
                .query(
                    "SELECT nspname FROM pg_namespace \
                     WHERE nspname NOT IN ('pg_catalog', 'information_schema') \
                       AND nspname NOT LIKE 'pg_toast%' AND nspname NOT LIKE 'pg_temp%' \
                     ORDER BY nspname",
                    &[],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            return Ok(rows
                .into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    ObjectNode {
                        path: format!("schema\u{1f}{name}"),
                        name,
                        kind: ObjectKind::Schema,
                        expandable: true,
                        detail: None,
                        preview: None,
                    }
                })
                .collect());
        };

        let (head, rest) = kind_from_path(&parent.path);
        match head {
            "schema" => {
                let schema = rest.first().copied().unwrap_or("public");
                let rows = self
                    .client
                    .query(
                        "SELECT c.relname, c.relkind::text \
                         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
                         ORDER BY c.relname",
                        &[&schema],
                    )
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?;
                Ok(rows
                    .into_iter()
                    .map(|row| {
                        let name: String = row.get(0);
                        let relkind: String = row.get(1);
                        let is_view = matches!(relkind.as_str(), "v" | "m");
                        ObjectNode {
                            path: format!("table\u{1f}{schema}\u{1f}{name}"),
                            preview: Some(table_preview(schema, &name)),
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
                let schema = rest.first().copied().unwrap_or("public");
                let table = rest.get(1).copied().unwrap_or("");
                let rows = self
                    .client
                    .query(
                        "SELECT column_name, data_type, is_nullable \
                         FROM information_schema.columns \
                         WHERE table_schema = $1 AND table_name = $2 \
                         ORDER BY ordinal_position",
                        &[&schema, &table],
                    )
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?;
                Ok(rows
                    .into_iter()
                    .map(|row| {
                        let name: String = row.get(0);
                        let data_type: String = row.get(1);
                        let nullable: String = row.get(2);
                        let detail = if nullable == "NO" {
                            format!("{data_type} · NOT NULL")
                        } else {
                            data_type
                        };
                        ObjectNode {
                            path: format!("column\u{1f}{schema}\u{1f}{table}\u{1f}{name}"),
                            name,
                            kind: ObjectKind::Column,
                            expandable: false,
                            detail: Some(detail),
                            preview: None,
                        }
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
        let messages = self
            .client
            .simple_query(sql)
            .await
            .map_err(|e| DbError::new(e.to_string()))?;

        let mut columns_sent = false;
        let mut had_rows = false;
        let mut last_affected: Option<u64> = None;
        let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
        let mut total_rows: usize = 0;

        for message in messages {
            match message {
                SimpleQueryMessage::RowDescription(cols) => {
                    if !columns_sent {
                        let meta: Vec<ColumnMeta> =
                            cols.iter().map(|c| text_column(c.name())).collect();
                        if !send_event(&tx, QueryEvent::Columns(meta)).await {
                            return Ok(QuerySummary::default());
                        }
                        columns_sent = true;
                    }
                }
                SimpleQueryMessage::Row(row) => {
                    had_rows = true;
                    let mut values = Vec::with_capacity(row.len());
                    for idx in 0..row.len() {
                        values.push(match row.get(idx) {
                            None => Value::Null,
                            Some(text) => Value::Text(text.to_string()),
                        });
                    }
                    batch.push(values);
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
                SimpleQueryMessage::CommandComplete(n) => {
                    last_affected = Some(n);
                }
                _ => {}
            }
        }
        if !batch.is_empty() {
            let _ = send_event(&tx, QueryEvent::Rows(batch)).await;
        }
        if !columns_sent && !had_rows {
            let affected = last_affected.unwrap_or(0);
            if !send_event(&tx, QueryEvent::Affected(affected)).await {
                return Ok(QuerySummary::default());
            }
            return Ok(QuerySummary {
                rows_affected: Some(affected),
                message: Some("Sentencia ejecutada".to_string()),
            });
        }
        Ok(QuerySummary {
            rows_affected: None,
            message: None,
        })
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(Arc::new(PgCancel(self.cancel.clone())))
    }
}
