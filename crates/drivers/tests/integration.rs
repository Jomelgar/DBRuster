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

use ferro_core::{Connection, ConnectionConfig, DriverKind, QueryEvent, QuerySummary, Value};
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
