use ferro_core::{ColumnMeta, QueryEvent};
use tokio::sync::mpsc;

/// Envía un evento al canal de la UI; devuelve `false` si la UI cerró el canal.
pub(crate) async fn send_event(
    tx: &mpsc::Sender<Result<QueryEvent, ferro_core::DbError>>,
    event: QueryEvent,
) -> bool {
    tx.send(Ok(event)).await.is_ok()
}

/// Escapa comillas simples para literales SQL.
pub(crate) fn quote_sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Codifica un componente de URI (usuario/contraseña).
pub(crate) fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

pub(crate) fn text_column(name: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.to_string(),
        type_name: String::new(),
    }
}
