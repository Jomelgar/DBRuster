use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ferro_core::{
    CancelHandle, Capabilities, ColumnMeta, Connection, ConnectionConfig, DbError, DbResult,
    DriverKind, ObjectKind, ObjectNode, QueryEvent, QuerySummary, Value,
};
use tokio::sync::{mpsc, Mutex};
use tokio_postgres::{CancelToken, Client, NoTls, SimpleQueryMessage};

use crate::util::{send_event, text_column};

const BATCH_SIZE: usize = 500;
const SEP: char = '\u{1f}';

const SCHEMA_FOLDERS: &[(&str, &str)] = &[
    ("tables", "Tablas"),
    ("views", "Vistas"),
    ("functions", "Funciones"),
    ("sequences", "Secuencias"),
    ("indexes", "Índices"),
    ("triggers", "Triggers"),
    ("types", "Tipos"),
];

pub struct PostgresConnection {
    cfg: ConnectionConfig,
    client: Arc<Client>,
    cancel: CancelToken,
    info: String,
    current_db: String,
    extra_clients: Mutex<HashMap<String, Arc<Client>>>,
    schema_clients: Mutex<HashMap<String, Arc<Client>>>,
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

fn pg_config(cfg: &ConnectionConfig, database: Option<&str>) -> tokio_postgres::Config {
    let mut config = tokio_postgres::Config::new();
    config
        .host(&cfg.host)
        .port(if cfg.port == 0 { 5432 } else { cfg.port })
        .user(&cfg.user)
        .application_name("DbRuster");
    let database = database
        .filter(|name| !name.trim().is_empty())
        .or_else(|| (!cfg.database.trim().is_empty()).then_some(cfg.database.as_str()));
    if let Some(database) = database {
        config.dbname(database);
    }
    if !cfg.password.is_empty() {
        config.password(&cfg.password);
    }
    config
}

async fn connect_client(
    cfg: &ConnectionConfig,
    database: Option<&str>,
) -> DbResult<Arc<Client>> {
    let config = pg_config(cfg, database);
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
    Ok(Arc::new(client))
}

pub async fn connect(cfg: &ConnectionConfig) -> DbResult<Arc<dyn Connection>> {
    let client = connect_client(cfg, None).await?;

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
    let current_db = match client.query_one("SELECT current_database()", &[]).await {
        Ok(row) => row.get::<_, String>(0),
        Err(_) => {
            if cfg.database.trim().is_empty() {
                cfg.user.clone()
            } else {
                cfg.database.clone()
            }
        }
    };

    let cancel = client.cancel_token();
    Ok(Arc::new(PostgresConnection {
        cfg: cfg.clone(),
        client,
        cancel,
        info,
        current_db,
        extra_clients: Mutex::new(HashMap::new()),
        schema_clients: Mutex::new(HashMap::new()),
    }))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn kind_from_path(path: &str) -> (&str, Vec<&str>) {
    let mut parts = path.split(SEP);
    let head = parts.next().unwrap_or("");
    (head, parts.collect())
}

fn object_path(head: &str, db: Option<&str>, tail: &[&str]) -> String {
    let mut parts = Vec::with_capacity(tail.len() + 2);
    parts.push(head);
    if let Some(db) = db {
        parts.push(db);
    }
    parts.extend_from_slice(tail);
    parts.join(&SEP.to_string())
}

fn parse_schema(rest: &[&str], current_db: &str) -> (String, String, Option<String>) {
    if rest.len() >= 2 {
        (
            rest[0].to_string(),
            rest[1].to_string(),
            Some(rest[0].to_string()),
        )
    } else {
        (
            current_db.to_string(),
            rest.first().copied().unwrap_or("public").to_string(),
            None,
        )
    }
}

fn parse_named(rest: &[&str], current_db: &str) -> (String, String, String, Option<String>) {
    if rest.len() >= 3 {
        (
            rest[0].to_string(),
            rest[1].to_string(),
            rest[2].to_string(),
            Some(rest[0].to_string()),
        )
    } else {
        (
            current_db.to_string(),
            rest.first().copied().unwrap_or("public").to_string(),
            rest.get(1).copied().unwrap_or("").to_string(),
            None,
        )
    }
}

fn parse_folder(
    rest: &[&str],
    current_db: &str,
) -> (String, String, String, Option<String>) {
    if rest.len() >= 3 {
        (
            rest[0].to_string(),
            rest[1].to_string(),
            rest[2].to_string(),
            Some(rest[0].to_string()),
        )
    } else {
        (
            current_db.to_string(),
            rest.first().copied().unwrap_or("public").to_string(),
            rest.get(1).copied().unwrap_or("").to_string(),
            None,
        )
    }
}

fn parse_quad(
    rest: &[&str],
    current_db: &str,
) -> (String, String, String, String, Option<String>) {
    if rest.len() >= 4 {
        (
            rest[0].to_string(),
            rest[1].to_string(),
            rest[2].to_string(),
            rest[3].to_string(),
            Some(rest[0].to_string()),
        )
    } else {
        (
            current_db.to_string(),
            rest.first().copied().unwrap_or("public").to_string(),
            rest.get(1).copied().unwrap_or("").to_string(),
            rest.get(2).copied().unwrap_or("").to_string(),
            None,
        )
    }
}

fn table_preview(schema: &str, name: &str) -> String {
    format!(
        "SELECT * FROM {}.{};",
        quote_ident(schema),
        quote_ident(name)
    )
}

async fn list_schemas(client: &Client, db: Option<&str>) -> DbResult<Vec<ObjectNode>> {
    let rows = client
        .query(
            "SELECT nspname FROM pg_namespace \
             WHERE nspname NOT IN ('pg_catalog', 'information_schema') \
               AND nspname NOT LIKE 'pg_toast%' AND nspname NOT LIKE 'pg_temp%' \
             ORDER BY nspname",
            &[],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let name: String = row.get(0);
            ObjectNode {
                path: object_path("schema", db, &[&name]),
                name,
                kind: ObjectKind::Schema,
                expandable: true,
                detail: Some("esquema".to_string()),
                preview: None,
            }
        })
        .collect())
}

fn list_schema_folders(db: Option<&str>, schema: &str) -> Vec<ObjectNode> {
    SCHEMA_FOLDERS
        .iter()
        .map(|(category, label)| ObjectNode {
            path: object_path("folder", db, &[schema, category]),
            name: (*label).to_string(),
            kind: ObjectKind::Folder,
            expandable: true,
            detail: None,
            preview: None,
        })
        .collect()
}

async fn list_columns(
    client: &Client,
    db: Option<&str>,
    schema: &str,
    table: &str,
) -> DbResult<Vec<ObjectNode>> {
    let rows = client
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
                path: object_path("column", db, &[schema, table, &name]),
                name,
                kind: ObjectKind::Column,
                expandable: false,
                detail: Some(detail),
                preview: None,
            }
        })
        .collect())
}

async fn list_folder_children(
    client: &Client,
    db: Option<&str>,
    schema: &str,
    category: &str,
) -> DbResult<Vec<ObjectNode>> {
    let rows = match category {
        "tables" => {
            let rows = client
                .query(
                    "SELECT c.relname, c.relkind::text \
                     FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'f') \
                     ORDER BY c.relname",
                    &[&schema],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            rows.into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    let relkind: String = row.get(1);
                    let detail = match relkind.as_str() {
                        "p" => "tabla particionada",
                        "f" => "tabla externa",
                        _ => "tabla",
                    };
                    ObjectNode {
                        path: object_path("table", db, &[schema, &name]),
                        preview: Some(table_preview(schema, &name)),
                        detail: Some(detail.to_string()),
                        name,
                        kind: ObjectKind::Table,
                        expandable: true,
                    }
                })
                .collect()
        }
        "views" => {
            let rows = client
                .query(
                    "SELECT c.relname, c.relkind::text \
                     FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = $1 AND c.relkind IN ('v', 'm') \
                     ORDER BY c.relname",
                    &[&schema],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            rows.into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    let relkind: String = row.get(1);
                    ObjectNode {
                        path: object_path("table", db, &[schema, &name]),
                        preview: Some(table_preview(schema, &name)),
                        detail: Some(
                            if relkind == "m" {
                                "vista materializada"
                            } else {
                                "vista"
                            }
                            .to_string(),
                        ),
                        name,
                        kind: ObjectKind::View,
                        expandable: true,
                    }
                })
                .collect()
        }
        "functions" => {
            let rows = client
                .query(
                    "SELECT p.proname, \
                            pg_get_function_identity_arguments(p.oid), \
                            pg_get_function_result(p.oid), \
                            p.prokind::text, \
                            p.oid::text \
                     FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                     WHERE n.nspname = $1 AND p.prokind IN ('f', 'p', 'a', 'w') \
                       AND NOT EXISTS ( \
                           SELECT 1 FROM pg_depend d \
                           WHERE d.objid = p.oid AND d.deptype = 'e' \
                       ) \
                     ORDER BY p.proname, p.oid",
                    &[&schema],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            rows.into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    let args: String = row.get(1);
                    let result: Option<String> = row.get(2);
                    let prokind: String = row.get(3);
                    let oid: String = row.get(4);
                    let role = match prokind.as_str() {
                        "p" => "procedimiento",
                        "a" => "agregado",
                        "w" => "window",
                        _ => "función",
                    };
                    let detail = match result.filter(|value| !value.is_empty()) {
                        Some(result) => format!("{role}({args}) → {result}"),
                        None => format!("{role}({args})"),
                    };
                    ObjectNode {
                        path: object_path("function", db, &[schema, &name, &oid]),
                        preview: None,
                        detail: Some(detail),
                        name,
                        kind: ObjectKind::Function,
                        expandable: false,
                    }
                })
                .collect()
        }
        "sequences" => {
            let rows = client
                .query(
                    "SELECT c.relname, format_type(s.seqtypid, NULL) \
                     FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                     LEFT JOIN pg_sequence s ON s.seqrelid = c.oid \
                     WHERE n.nspname = $1 AND c.relkind = 'S' \
                     ORDER BY c.relname",
                    &[&schema],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            rows.into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    let data_type: Option<String> = row.get(1);
                    ObjectNode {
                        path: object_path("sequence", db, &[schema, &name]),
                        preview: None,
                        detail: Some(format!(
                            "secuencia · {}",
                            data_type.unwrap_or_else(|| "bigint".to_string())
                        )),
                        name,
                        kind: ObjectKind::Sequence,
                        expandable: false,
                    }
                })
                .collect()
        }
        "indexes" => {
            let rows = client
                .query(
                    "SELECT ic.relname, tc.relname, ix.indisprimary, ix.indisunique \
                     FROM pg_index ix \
                     JOIN pg_class ic ON ic.oid = ix.indexrelid \
                     JOIN pg_class tc ON tc.oid = ix.indrelid \
                     JOIN pg_namespace n ON n.oid = ic.relnamespace \
                     WHERE n.nspname = $1 \
                     ORDER BY tc.relname, ic.relname",
                    &[&schema],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            rows.into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    let table: String = row.get(1);
                    let primary: bool = row.get(2);
                    let unique: bool = row.get(3);
                    let kind = if primary {
                        "clave primaria"
                    } else if unique {
                        "índice único"
                    } else {
                        "índice"
                    };
                    ObjectNode {
                        path: object_path("index", db, &[schema, &table, &name]),
                        preview: None,
                        detail: Some(format!("ON {table} · {kind}")),
                        name,
                        kind: ObjectKind::Index,
                        expandable: false,
                    }
                })
                .collect()
        }
        "triggers" => {
            let rows = client
                .query(
                    "SELECT t.tgname, c.relname \
                     FROM pg_trigger t \
                     JOIN pg_class c ON c.oid = t.tgrelid \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = $1 AND NOT t.tgisinternal \
                     ORDER BY c.relname, t.tgname",
                    &[&schema],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            rows.into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    let table: String = row.get(1);
                    ObjectNode {
                        path: object_path("trigger", db, &[schema, &table, &name]),
                        preview: None,
                        detail: Some(format!("ON {table}")),
                        name,
                        kind: ObjectKind::Trigger,
                        expandable: false,
                    }
                })
                .collect()
        }
        "types" => {
            let rows = client
                .query(
                    "SELECT t.typname, t.typtype::text \
                     FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace \
                     LEFT JOIN pg_class c ON c.oid = t.typrelid \
                     WHERE n.nspname = $1 AND ( \
                         t.typtype IN ('e', 'd', 'r', 'm') \
                         OR (t.typtype = 'c' AND c.relkind = 'c') \
                     ) \
                     ORDER BY t.typname",
                    &[&schema],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            rows.into_iter()
                .map(|row| {
                    let name: String = row.get(0);
                    let typtype: String = row.get(1);
                    let detail = match typtype.as_str() {
                        "e" => "enum",
                        "d" => "dominio",
                        "c" => "compuesto",
                        "r" => "rango",
                        "m" => "multirango",
                        _ => "tipo",
                    };
                    ObjectNode {
                        path: object_path("type", db, &[schema, &name]),
                        preview: None,
                        detail: Some(detail.to_string()),
                        name,
                        kind: ObjectKind::Type,
                        expandable: false,
                    }
                })
                .collect()
        }
        _ => return Ok(Vec::new()),
    };
    Ok(rows)
}

fn qualified_name(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

fn with_semicolon(text: &str) -> String {
    let trimmed = text.trim_end();
    if trimmed.ends_with(';') {
        trimmed.to_string()
    } else {
        format!("{trimmed};")
    }
}

async fn build_table_definition(client: &Client, schema: &str, table: &str) -> DbResult<String> {
    let meta = client
        .query_opt(
            "SELECT c.relkind::text, \
                    CASE WHEN c.relkind = 'p' THEN pg_get_partkeydef(c.oid) ELSE NULL END \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2",
            &[&schema, &table],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?
        .ok_or_else(|| DbError::new(format!("No se encontró la tabla {schema}.{table}")))?;
    let relkind: String = meta.get(0);
    let partkey: Option<String> = meta.get(1);

    let columns = client
        .query(
            "SELECT a.attname, format_type(a.atttypid, a.atttypmod), a.attnotnull, \
                    pg_get_expr(d.adbin, d.adrelid), a.attidentity::text, a.attgenerated::text \
             FROM pg_attribute a \
             JOIN pg_class c ON c.oid = a.attrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
             WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped \
             ORDER BY a.attnum",
            &[&schema, &table],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?;

    let mut lines = Vec::new();
    for row in columns {
        let name: String = row.get(0);
        let data_type: String = row.get(1);
        let not_null: bool = row.get(2);
        let default_expr: Option<String> = row.get(3);
        let identity: String = row.get(4);
        let generated: String = row.get(5);
        let mut line = format!("  {} {}", quote_ident(&name), data_type);
        if !generated.is_empty() {
            if let Some(expr) = default_expr {
                line.push_str(&format!(" GENERATED ALWAYS AS ({expr}) STORED"));
            }
            if not_null {
                line.push_str(" NOT NULL");
            }
        } else if !identity.is_empty() {
            if identity == "a" {
                line.push_str(" GENERATED ALWAYS AS IDENTITY");
            } else {
                line.push_str(" GENERATED BY DEFAULT AS IDENTITY");
            }
        } else {
            if let Some(expr) = default_expr {
                line.push_str(&format!(" DEFAULT {expr}"));
            }
            if not_null {
                line.push_str(" NOT NULL");
            }
        }
        lines.push(line);
    }

    let constraints = client
        .query(
            "SELECT c.conname, pg_get_constraintdef(c.oid) \
             FROM pg_constraint c \
             JOIN pg_class t ON t.oid = c.conrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             WHERE n.nspname = $1 AND t.relname = $2 \
             ORDER BY c.conname",
            &[&schema, &table],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?;
    for row in constraints {
        let name: String = row.get(0);
        let definition: String = row.get(1);
        lines.push(format!("  CONSTRAINT {} {}", quote_ident(&name), definition));
    }
    if lines.is_empty() {
        return Err(DbError::new("La tabla no tiene columnas para mostrar"));
    }

    let mut ddl = format!(
        "CREATE {} {} (\n{}\n)",
        if relkind == "f" { "FOREIGN TABLE" } else { "TABLE" },
        qualified_name(schema, table),
        lines.join(",\n")
    );
    if let Some(partkey) = partkey.filter(|value| !value.is_empty()) {
        ddl.push_str(&format!(" PARTITION BY {partkey}"));
    }
    ddl.push(';');

    let indexes = client
        .query(
            "SELECT pg_get_indexdef(i.indexrelid) \
             FROM pg_index i \
             JOIN pg_class t ON t.oid = i.indrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             WHERE n.nspname = $1 AND t.relname = $2 \
               AND NOT EXISTS ( \
                   SELECT 1 FROM pg_constraint c WHERE c.conindid = i.indexrelid \
               ) \
             ORDER BY 1",
            &[&schema, &table],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?;
    for row in indexes {
        let definition: String = row.get(0);
        ddl.push_str("\n\n");
        ddl.push_str(&with_semicolon(&definition));
    }

    let triggers = client
        .query(
            "SELECT pg_get_triggerdef(t.oid) \
             FROM pg_trigger t \
             JOIN pg_class c ON c.oid = t.tgrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2 AND NOT t.tgisinternal \
             ORDER BY t.tgname",
            &[&schema, &table],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?;
    for row in triggers {
        let definition: String = row.get(0);
        ddl.push_str("\n\n");
        ddl.push_str(&with_semicolon(&definition));
    }
    Ok(ddl)
}

async fn build_view_definition(client: &Client, schema: &str, view: &str) -> DbResult<String> {
    let row = client
        .query_opt(
            "SELECT c.relkind::text, pg_get_viewdef(c.oid, true) \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2",
            &[&schema, &view],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?
        .ok_or_else(|| DbError::new(format!("No se encontró la vista {schema}.{view}")))?;
    let relkind: String = row.get(0);
    let query: String = row.get(1);
    Ok(format!(
        "CREATE {} {} AS\n{};",
        if relkind == "m" {
            "MATERIALIZED VIEW"
        } else {
            "VIEW"
        },
        qualified_name(schema, view),
        query.trim().trim_end_matches(';')
    ))
}

async fn build_function_definition(client: &Client, oid: &str) -> DbResult<String> {
    let row = client
        .query_opt("SELECT pg_get_functiondef($1::text::oid)", &[&oid])
        .await
        .map_err(|e| DbError::new(e.to_string()))?
        .ok_or_else(|| DbError::new("No se encontró la función"))?;
    let definition: String = row.get(0);
    Ok(with_semicolon(&definition))
}

async fn build_sequence_definition(client: &Client, schema: &str, name: &str) -> DbResult<String> {
    let row = client
        .query_opt(
            "SELECT format_type(s.seqtypid, NULL), s.seqstart, s.seqincrement, \
                    s.seqmin, s.seqmax, s.seqcache, s.seqcycle \
             FROM pg_sequence s \
             JOIN pg_class c ON c.oid = s.seqrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2",
            &[&schema, &name],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?
        .ok_or_else(|| DbError::new(format!("No se encontró la secuencia {schema}.{name}")))?;
    let data_type: Option<String> = row.get(0);
    let start: i64 = row.get(1);
    let increment: i64 = row.get(2);
    let min: i64 = row.get(3);
    let max: i64 = row.get(4);
    let cache: i64 = row.get(5);
    let cycle: bool = row.get(6);
    let mut definition = format!(
        "CREATE SEQUENCE {} AS {} INCREMENT BY {} MINVALUE {} MAXVALUE {} START WITH {} CACHE {}",
        qualified_name(schema, name),
        data_type.unwrap_or_else(|| "bigint".to_string()),
        increment,
        min,
        max,
        start,
        cache
    );
    if cycle {
        definition.push_str(" CYCLE");
    }
    definition.push(';');
    Ok(definition)
}

async fn build_type_definition(client: &Client, schema: &str, name: &str) -> DbResult<String> {
    let row = client
        .query_opt(
            "SELECT t.typtype::text, t.oid::text, format_type(t.typbasetype, t.typtypmod), \
                    t.typnotnull, t.typdefault \
             FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace \
             WHERE n.nspname = $1 AND t.typname = $2",
            &[&schema, &name],
        )
        .await
        .map_err(|e| DbError::new(e.to_string()))?
        .ok_or_else(|| DbError::new(format!("No se encontró el tipo {schema}.{name}")))?;
    let typtype: String = row.get(0);
    let oid: String = row.get(1);
    let base: Option<String> = row.get(2);
    let not_null: bool = row.get(3);
    let default: Option<String> = row.get(4);
    match typtype.as_str() {
        "e" => {
            let labels = client
                .query(
                    "SELECT enumlabel FROM pg_enum \
                     WHERE enumtypid = $1::text::oid ORDER BY enumsortorder",
                    &[&oid],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            let values: Vec<String> = labels
                .into_iter()
                .map(|row| {
                    let label: String = row.get(0);
                    format!("'{}'", label.replace('\'', "''"))
                })
                .collect();
            Ok(format!(
                "CREATE TYPE {} AS ENUM ({});",
                qualified_name(schema, name),
                values.join(", ")
            ))
        }
        "d" => {
            let mut definition = format!(
                "CREATE DOMAIN {} AS {}",
                qualified_name(schema, name),
                base.unwrap_or_else(|| "text".to_string())
            );
            if let Some(default) = default.filter(|value| !value.trim().is_empty()) {
                definition.push_str(&format!(" DEFAULT {default}"));
            }
            if not_null {
                definition.push_str(" NOT NULL");
            }
            definition.push(';');
            Ok(definition)
        }
        "c" => {
            let attributes = client
                .query(
                    "SELECT a.attname, format_type(a.atttypid, a.atttypmod) \
                     FROM pg_attribute a \
                     JOIN pg_class c ON c.oid = a.attrelid \
                     JOIN pg_type t ON t.typrelid = c.oid \
                     JOIN pg_namespace n ON n.oid = t.typnamespace \
                     WHERE n.nspname = $1 AND t.typname = $2 \
                       AND a.attnum > 0 AND NOT a.attisdropped \
                     ORDER BY a.attnum",
                    &[&schema, &name],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            let fields: Vec<String> = attributes
                .into_iter()
                .map(|row| {
                    let field: String = row.get(0);
                    let data_type: String = row.get(1);
                    format!("{} {}", quote_ident(&field), data_type)
                })
                .collect();
            Ok(format!(
                "CREATE TYPE {} AS ({});",
                qualified_name(schema, name),
                fields.join(", ")
            ))
        }
        "r" | "m" => {
            let subtype = client
                .query_opt(
                    "SELECT format_type(r.rngsubtype, NULL) FROM pg_range r \
                     WHERE r.rngtypid = $1::text::oid",
                    &[&oid],
                )
                .await
                .map_err(|e| DbError::new(e.to_string()))?;
            let subtype: Option<String> = subtype.and_then(|row| row.get(0));
            Ok(format!(
                "CREATE TYPE {} AS RANGE (SUBTYPE = {});",
                qualified_name(schema, name),
                subtype.unwrap_or_else(|| "text".to_string())
            ))
        }
        _ => Err(DbError::new(format!(
            "La definición del tipo {schema}.{name} no está soportada"
        ))),
    }
}

struct PgCancel(CancelToken);

#[async_trait]
impl CancelHandle for PgCancel {
    async fn cancel(&self) {
        let _ = self.0.cancel_query(NoTls).await;
    }
}

async fn execute_query(
    client: &Client,
    sql: &str,
    tx: mpsc::Sender<Result<QueryEvent, DbError>>,
) -> Result<QuerySummary, DbError> {
    if sql.trim().is_empty() {
        return Err(DbError::new("La consulta está vacía"));
    }
    let messages = client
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
            if self.cfg.show_all_databases {
                let rows = self
                    .client
                    .query(
                        "SELECT datname FROM pg_database \
                         WHERE datistemplate = false AND datallowconn \
                         ORDER BY datname",
                        &[],
                    )
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?;
                return Ok(rows
                    .into_iter()
                    .map(|row| {
                        let name: String = row.get(0);
                        let is_current = name == self.current_db;
                        ObjectNode {
                            path: object_path("database", None, &[&name]),
                            name,
                            kind: ObjectKind::Database,
                            expandable: true,
                            detail: Some(
                                if is_current {
                                    "actual"
                                } else {
                                    "base de datos"
                                }
                                .to_string(),
                            ),
                            preview: None,
                        }
                    })
                    .collect());
            }
            return list_schemas(&self.client, None).await;
        };

        let (head, rest) = kind_from_path(&parent.path);
        match head {
            "database" => {
                let db = rest.first().copied().unwrap_or("");
                if db.is_empty() {
                    return Ok(Vec::new());
                }
                let client = self.client_for_db(db).await?;
                list_schemas(&client, Some(db)).await
            }
            "schema" => {
                let (_db, schema, db_opt) = parse_schema(&rest, &self.current_db);
                Ok(list_schema_folders(db_opt.as_deref(), &schema))
            }
            "folder" => {
                let (db, schema, category, db_opt) = parse_folder(&rest, &self.current_db);
                let client = self.client_for_db(&db).await?;
                list_folder_children(&client, db_opt.as_deref(), &schema, &category).await
            }
            "table" => {
                let (db, schema, table, db_opt) = parse_named(&rest, &self.current_db);
                let client = self.client_for_db(&db).await?;
                list_columns(&client, db_opt.as_deref(), &schema, &table).await
            }
            _ => Ok(Vec::new()),
        }
    }

    async fn query(
        &self,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        execute_query(&self.client, sql, tx).await
    }

    async fn query_in(
        &self,
        database: Option<&str>,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        let database = database.filter(|name| !name.trim().is_empty());
        let client = match database {
            Some(name) if name != self.current_db => self.client_for_db(name).await?,
            _ => self.client.clone(),
        };
        execute_query(&client, sql, tx).await
    }

    async fn schemas(&self, database: Option<&str>) -> Result<Vec<String>, DbError> {
        let db = database
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.current_db);
        let client = self.client_for_db(db).await?;
        let rows = client
            .query(
                "SELECT nspname FROM pg_namespace \
                 WHERE nspname NOT IN ('pg_catalog', 'information_schema') \
                   AND nspname NOT LIKE 'pg_toast%' AND nspname NOT LIKE 'pg_temp%' \
                 ORDER BY nspname",
                &[],
            )
            .await
            .map_err(|e| DbError::new(e.to_string()))?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }

    async fn databases(&self) -> Result<Vec<String>, DbError> {
        let rows = self
            .client
            .query(
                "SELECT datname FROM pg_database \
                 WHERE datistemplate = false AND datallowconn \
                 ORDER BY datname",
                &[],
            )
            .await
            .map_err(|e| DbError::new(e.to_string()))?;
        Ok(rows.into_iter().map(|row| row.get(0)).collect())
    }

    async fn query_in_schema(
        &self,
        database: Option<&str>,
        schema: Option<&str>,
        sql: &str,
        tx: mpsc::Sender<Result<QueryEvent, DbError>>,
    ) -> Result<QuerySummary, DbError> {
        if let Some(schema) = schema.filter(|name| !name.trim().is_empty()) {
            let db = database
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(&self.current_db);
            let client = self.client_for_schema(db, schema).await?;
            return execute_query(&client, sql, tx).await;
        }
        self.query_in(database, sql, tx).await
    }

    async fn definition(&self, node: &ObjectNode) -> Result<String, DbError> {
        let (head, rest) = kind_from_path(&node.path);
        match head {
            "table" => {
                let (db, schema, name, db_opt) = parse_named(&rest, &self.current_db);
                let _ = db_opt;
                let client = self.client_for_db(&db).await?;
                if node.kind == ObjectKind::View {
                    build_view_definition(&client, &schema, &name).await
                } else {
                    build_table_definition(&client, &schema, &name).await
                }
            }
            "function" => {
                let (db, _schema, _name, oid, _db_opt) = parse_quad(&rest, &self.current_db);
                let client = self.client_for_db(&db).await?;
                build_function_definition(&client, &oid).await
            }
            "trigger" => {
                let (db, schema, table, trigger, _db_opt) = parse_quad(&rest, &self.current_db);
                let client = self.client_for_db(&db).await?;
                let row = client
                    .query_opt(
                        "SELECT pg_get_triggerdef(t.oid)                          FROM pg_trigger t                          JOIN pg_class c ON c.oid = t.tgrelid                          JOIN pg_namespace n ON n.oid = c.relnamespace                          WHERE n.nspname = $1 AND c.relname = $2 AND t.tgname = $3",
                        &[&schema, &table, &trigger],
                    )
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?
                    .ok_or_else(|| DbError::new("No se encontró el trigger"))?;
                let definition: String = row.get(0);
                Ok(with_semicolon(&definition))
            }
            "index" => {
                let (db, schema, table, index, _db_opt) = parse_quad(&rest, &self.current_db);
                let client = self.client_for_db(&db).await?;
                let row = client
                    .query_opt(
                        "SELECT pg_get_indexdef(i.indexrelid)                          FROM pg_index i                          JOIN pg_class ic ON ic.oid = i.indexrelid                          JOIN pg_class tc ON tc.oid = i.indrelid                          JOIN pg_namespace n ON n.oid = ic.relnamespace                          WHERE n.nspname = $1 AND tc.relname = $2 AND ic.relname = $3",
                        &[&schema, &table, &index],
                    )
                    .await
                    .map_err(|e| DbError::new(e.to_string()))?
                    .ok_or_else(|| DbError::new("No se encontró el índice"))?;
                let definition: String = row.get(0);
                Ok(with_semicolon(&definition))
            }
            "sequence" => {
                let (db, schema, name, _db_opt) = parse_named(&rest, &self.current_db);
                let client = self.client_for_db(&db).await?;
                build_sequence_definition(&client, &schema, &name).await
            }
            "type" => {
                let (db, schema, name, _db_opt) = parse_named(&rest, &self.current_db);
                let client = self.client_for_db(&db).await?;
                build_type_definition(&client, &schema, &name).await
            }
            _ => Err(DbError::new(
                "La definición no está disponible para este objeto",
            )),
        }
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(Arc::new(PgCancel(self.cancel.clone())))
    }
}

impl PostgresConnection {
    async fn client_for_db(&self, db: &str) -> DbResult<Arc<Client>> {
        if db.is_empty() || db == self.current_db {
            return Ok(self.client.clone());
        }
        {
            let clients = self.extra_clients.lock().await;
            if let Some(client) = clients.get(db) {
                return Ok(client.clone());
            }
        }
        let client = connect_client(&self.cfg, Some(db)).await?;
        let mut clients = self.extra_clients.lock().await;
        Ok(clients
            .entry(db.to_string())
            .or_insert(client)
            .clone())
    }

    async fn client_for_schema(&self, db: &str, schema: &str) -> DbResult<Arc<Client>> {
        let key = format!("{db}{SEP}{schema}");
        {
            let clients = self.schema_clients.lock().await;
            if let Some(client) = clients.get(&key) {
                return Ok(client.clone());
            }
        }
        let client = connect_client(&self.cfg, Some(db)).await?;
        let statement = format!(
            "SET search_path TO {}, public",
            quote_ident(schema)
        );
        client
            .simple_query(&statement)
            .await
            .map_err(|e| DbError::new(e.to_string()))?;
        let mut clients = self.schema_clients.lock().await;
        Ok(clients.entry(key).or_insert(client).clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_include_optional_database() {
        assert_eq!(
            object_path("table", Some("appdb"), &["public", "users"]),
            "table\u{1f}appdb\u{1f}public\u{1f}users"
        );
        assert_eq!(
            object_path("table", None, &["public", "users"]),
            "table\u{1f}public\u{1f}users"
        );
    }

    #[test]
    fn parses_legacy_and_database_paths() {
        assert_eq!(
            parse_named(&["public", "users"], "postgres"),
            (
                "postgres".to_string(),
                "public".to_string(),
                "users".to_string(),
                None
            )
        );
        assert_eq!(
            parse_named(&["other", "public", "users"], "postgres"),
            (
                "other".to_string(),
                "public".to_string(),
                "users".to_string(),
                Some("other".to_string())
            )
        );
        assert_eq!(
            parse_quad(&["public", "users", "id"], "postgres"),
            (
                "postgres".to_string(),
                "public".to_string(),
                "users".to_string(),
                "id".to_string(),
                None
            )
        );
        assert_eq!(
            parse_quad(&["other", "public", "users", "id"], "postgres"),
            (
                "other".to_string(),
                "public".to_string(),
                "users".to_string(),
                "id".to_string(),
                Some("other".to_string())
            )
        );
    }
}
