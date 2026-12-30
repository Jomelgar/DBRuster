//! Prueba de integración de creación de tablas contra un motor real.
//!
//! Se activa con variables de entorno; sin ellas, se omite (pasa sin hacer nada).
//! Ejemplo (PostgreSQL):
//! ```bash
//! DBRUSTER_TEST_ENGINE=postgres DBRUSTER_HOST=localhost DBRUSTER_PORT=5544 \
//! DBRUSTER_USER=test DBRUSTER_PASSWORD=test DBRUSTER_DB=testdb \
//! cargo test -p ferro-drivers --test integration -- --nocapture
//! ```

use std::sync::Arc;

use ferro_core::{
    Connection, ConnectionConfig, DriverKind, ObjectKind, QueryEvent, QuerySummary, Value,
};
use tokio::sync::mpsc;

async fn run(
    conn: &Arc<dyn Connection>,
    sql: &str,
) -> Result<(Vec<String>, Vec<Vec<Value>>, QuerySummary), String> {
    let (tx, mut rx) = mpsc::channel(16);
    let conn = conn.clone();
    let sql = sql.to_string();
    let handle = tokio::spawn(async move { conn.query(&sql, tx).await });

    let mut cols = Vec::new();
    let mut rows = Vec::new();
    let mut error = None;
    while let Some(event) = rx.recv().await {
        match event {
            Ok(QueryEvent::Columns(columns)) => {
                cols = columns.into_iter().map(|c| c.name).collect();
            }
            Ok(QueryEvent::Rows(batch)) => rows.extend(batch),
            Ok(QueryEvent::Affected(_) | QueryEvent::Notice(_)) => {}
            Err(err) => error = Some(err.message),
        }
    }
    let summary = handle
        .await
        .map_err(|e| format!("tarea cancelada: {e}"))?
        .map_err(|e| e.message)?;
    if let Some(err) = error {
        return Err(err);
    }
    Ok((cols, rows, summary))
}

#[tokio::test]
async fn create_table_end_to_end() {
    let Ok(engine) = std::env::var("DBRUSTER_TEST_ENGINE") else {
        eprintln!("DBRUSTER_TEST_ENGINE no definida; se omite la prueba de integración");
        return;
    };

    let kind = match engine.as_str() {
        "postgres" => DriverKind::Postgres,
        "mysql" | "mariadb" => DriverKind::MySql,
        "sqlite" => DriverKind::Sqlite,
        "sqlserver" => DriverKind::SqlServer,
        other => panic!("motor de prueba desconocido: {other}"),
    };

    let mut cfg = ConnectionConfig::new("probe", kind);
    cfg.host = std::env::var("DBRUSTER_HOST").unwrap_or_else(|_| "localhost".to_string());
    cfg.port = std::env::var("DBRUSTER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| kind.default_port());
    cfg.user = std::env::var("DBRUSTER_USER").unwrap_or_default();
    cfg.password = std::env::var("DBRUSTER_PASSWORD").unwrap_or_default();
    cfg.database = std::env::var("DBRUSTER_DB").unwrap_or_default();

    let _tempdir;
    if kind == DriverKind::Sqlite && cfg.database.is_empty() {
        _tempdir = tempfile::tempdir().expect("dir temporal");
        cfg.database = _tempdir
            .path()
            .join("probe.db")
            .to_string_lossy()
            .into_owned();
    }

    let conn = ferro_drivers::connect(&cfg)
        .await
        .expect("no se pudo conectar");

    let _ = run(&conn, "DROP TABLE IF EXISTS dbruster_probe").await;
    run(
        &conn,
        "CREATE TABLE dbruster_probe (id INT PRIMARY KEY, name TEXT NOT NULL)",
    )
    .await
    .expect("CREATE TABLE falló");
    run(
        &conn,
        "INSERT INTO dbruster_probe (id, name) VALUES (1, 'hola'), (2, 'mundo')",
    )
    .await
    .expect("INSERT falló");

    let (cols, rows, _) = run(&conn, "SELECT id, name FROM dbruster_probe ORDER BY id")
        .await
        .expect("SELECT falló");
    assert_eq!(cols, vec!["id".to_string(), "name".to_string()]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][1].display(), "hola");
    assert_eq!(rows[1][1].display(), "mundo");

    let _ = run(&conn, "DROP TABLE dbruster_probe").await;
    println!("OK: CREATE/INSERT/SELECT/DROP funcionan en {engine}");
}

async fn env_config() -> Option<ConnectionConfig> {
    let engine = std::env::var("DBRUSTER_TEST_ENGINE").ok()?;
    if engine != "postgres" {
        return None;
    }
    let mut cfg = ConnectionConfig::new("probe", DriverKind::Postgres);
    cfg.host = std::env::var("DBRUSTER_HOST").unwrap_or_else(|_| "localhost".to_string());
    cfg.port = std::env::var("DBRUSTER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(5432);
    cfg.user = std::env::var("DBRUSTER_USER").unwrap_or_default();
    cfg.password = std::env::var("DBRUSTER_PASSWORD").unwrap_or_default();
    cfg.database = std::env::var("DBRUSTER_DB").unwrap_or_default();
    Some(cfg)
}

#[tokio::test]
async fn postgres_tree_lists_extended_objects_and_databases() {
    let Some(cfg) = env_config().await else {
        eprintln!("DBRUSTER_TEST_ENGINE no es postgres; se omite la prueba del árbol");
        return;
    };
    let conn = ferro_drivers::connect(&cfg)
        .await
        .expect("no se pudo conectar a PostgreSQL");
    let schema = "dbruster_tree_probe";
    let _ = run(&conn, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE")).await;
    run(
        &conn,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE TYPE {schema}.estado AS ENUM ('a', 'b'); \
             CREATE DOMAIN {schema}.codigo AS text; \
             CREATE TABLE {schema}.items (id serial PRIMARY KEY, nombre text NOT NULL, estado {schema}.estado, codigo {schema}.codigo); \
             CREATE INDEX idx_items_nombre ON {schema}.items (nombre); \
             CREATE VIEW {schema}.vista_items AS SELECT id, nombre FROM {schema}.items; \
             CREATE FUNCTION {schema}.fn_sumar(a int, b int) RETURNS int LANGUAGE sql AS $$ SELECT a + b $$; \
             CREATE FUNCTION {schema}.fn_trigger_items() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END; $$; \
             CREATE TRIGGER trg_items BEFORE INSERT ON {schema}.items FOR EACH ROW EXECUTE FUNCTION {schema}.fn_trigger_items();"
        ),
    )
    .await
    .expect("no se pudieron crear los objetos de prueba");

    let root = conn.children(None).await.expect("root children");
    let schema_node = root
        .iter()
        .find(|node| node.kind == ObjectKind::Schema && node.name == schema)
        .cloned()
        .expect("esquema de prueba en el árbol");
    let folders = conn
        .children(Some(&schema_node))
        .await
        .expect("schema children");
    let folder = |name: &str| {
        folders
            .iter()
            .find(|node| node.kind == ObjectKind::Folder && node.name == name)
            .cloned()
            .unwrap_or_else(|| panic!("falta carpeta {name}"))
    };

    let tables = conn.children(Some(&folder("Tablas"))).await.unwrap();
    let items = tables
        .iter()
        .find(|node| node.kind == ObjectKind::Table && node.name == "items")
        .cloned()
        .expect("tabla items");
    let columns = conn.children(Some(&items)).await.unwrap();
    assert!(columns.iter().any(|node| node.kind == ObjectKind::Column && node.name == "id"));
    let table_def = conn.definition(&items).await.unwrap();
    assert!(table_def.contains("CREATE TABLE"), "{table_def}");
    assert!(table_def.contains("idx_items_nombre"), "{table_def}");
    assert!(table_def.contains("trg_items"), "{table_def}");

    let views = conn.children(Some(&folder("Vistas"))).await.unwrap();
    let view = views
        .iter()
        .find(|node| node.kind == ObjectKind::View && node.name == "vista_items")
        .cloned()
        .expect("vista de prueba");
    let view_def = conn.definition(&view).await.unwrap();
    assert!(view_def.contains("CREATE VIEW"), "{view_def}");
    assert!(view_def.contains("SELECT"), "{view_def}");

    let functions = conn.children(Some(&folder("Funciones"))).await.unwrap();
    let function = functions
        .iter()
        .find(|node| node.kind == ObjectKind::Function && node.name == "fn_sumar")
        .cloned()
        .expect("función de prueba");
    assert!(function
        .detail
        .as_deref()
        .is_some_and(|detail| detail.contains("función")));
    let function_def = conn.definition(&function).await.unwrap();
    assert!(function_def.contains("FUNCTION"), "{function_def}");

    let sequences = conn.children(Some(&folder("Secuencias"))).await.unwrap();
    let sequence = sequences
        .iter()
        .find(|node| node.kind == ObjectKind::Sequence)
        .cloned()
        .expect("secuencia de prueba");
    let sequence_def = conn.definition(&sequence).await.unwrap();
    assert!(sequence_def.contains("CREATE SEQUENCE"), "{sequence_def}");

    let indexes = conn.children(Some(&folder("Índices"))).await.unwrap();
    let index = indexes
        .iter()
        .find(|node| node.kind == ObjectKind::Index && node.name == "idx_items_nombre")
        .cloned()
        .expect("índice de prueba");
    let index_def = conn.definition(&index).await.unwrap();
    assert!(index_def.contains("CREATE INDEX"), "{index_def}");

    let triggers = conn.children(Some(&folder("Triggers"))).await.unwrap();
    let trigger = triggers
        .iter()
        .find(|node| node.kind == ObjectKind::Trigger && node.name == "trg_items")
        .cloned()
        .expect("trigger de prueba");
    let trigger_def = conn.definition(&trigger).await.unwrap();
    assert!(trigger_def.contains("CREATE TRIGGER"), "{trigger_def}");

    let types = conn.children(Some(&folder("Tipos"))).await.unwrap();
    let enum_type = types
        .iter()
        .find(|node| node.kind == ObjectKind::Type && node.name == "estado")
        .cloned()
        .expect("tipo enum de prueba");
    assert_eq!(enum_type.kind, ObjectKind::Type);
    let enum_def = conn.definition(&enum_type).await.unwrap();
    assert!(enum_def.contains("AS ENUM"), "{enum_def}");
    let domain = types
        .iter()
        .find(|node| node.kind == ObjectKind::Type && node.name == "codigo")
        .cloned()
        .expect("dominio de prueba");
    let domain_def = conn.definition(&domain).await.unwrap();
    assert!(domain_def.contains("CREATE DOMAIN"), "{domain_def}");

    let mut all_cfg = cfg.clone();
    all_cfg.show_all_databases = true;
    let all_conn = ferro_drivers::connect(&all_cfg)
        .await
        .expect("conexión con todas las bases");
    let databases = all_conn.children(None).await.unwrap();
    assert!(databases.iter().any(|node| node.kind == ObjectKind::Database && node.name == cfg.database));
    let other = databases
        .iter()
        .find(|node| node.kind == ObjectKind::Database && node.name != cfg.database)
        .cloned()
        .expect("otra base de datos del servidor");
    let other_schemas = all_conn.children(Some(&other)).await.unwrap();
    assert!(other_schemas.iter().all(|node| node.kind == ObjectKind::Schema));
    assert!(!other_schemas.is_empty(), "la otra base debería exponer esquemas");

    let (tx, mut rx) = mpsc::channel(16);
    let other_name = other.name.clone();
    let query_conn = all_conn.clone();
    let handle = tokio::spawn(async move {
        query_conn
            .query_in(Some(&other_name), "SELECT current_database()", tx)
            .await
    });
    let mut rows = Vec::new();
    while let Some(event) = rx.recv().await {
        if let Ok(QueryEvent::Rows(batch)) = event {
            rows.extend(batch);
        }
    }
    handle.await.unwrap().expect("consulta en otra base");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0].display(), other.name);

    let _ = run(&conn, &format!("DROP SCHEMA {schema} CASCADE")).await;
}
