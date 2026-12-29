use base64::Engine;
use serde_json::{Number, Value as Json};

/// Valor de una celda, independiente del motor.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    /// Números decimales como texto para no perder precisión.
    Decimal(String),
    Text(String),
    Bytes(Vec<u8>),
    Json(Json),
    Array(Vec<Value>),
    /// Fechas/horas ya formateadas por el driver.
    Timestamp(String),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Representación para la grilla, CSV y texto plano.
    pub fn display(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::UInt(u) => u.to_string(),
            Value::Float(f) => {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{f:.1}")
                } else {
                    format!("{f}")
                }
            }
            Value::Decimal(s) | Value::Text(s) | Value::Timestamp(s) => s.clone(),
            Value::Bytes(b) => format!("<{} bytes>", b.len()),
            Value::Json(j) => match j {
                Json::String(s) => s.clone(),
                other => other.to_string(),
            },
            Value::Array(items) => {
                let inner: Vec<String> = items
                    .iter()
                    .map(|v| match v {
                        Value::Null => "NULL".to_string(),
                        Value::Text(s) => format!("{s:?}"),
                        other => other.display(),
                    })
                    .collect();
                format!("[{}]", inner.join(", "))
            }
        }
    }

    /// Representación para exportar a JSON.
    pub fn to_json(&self) -> Json {
        match self {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Int(i) => Json::Number(Number::from(*i)),
            Value::UInt(u) => Json::Number(Number::from(*u)),
            Value::Float(f) => Number::from_f64(*f)
                .map(Json::Number)
                .unwrap_or_else(|| Json::String(f.to_string())),
            Value::Decimal(s) => s
                .parse::<f64>()
                .ok()
                .and_then(Number::from_f64)
                .map(Json::Number)
                .unwrap_or_else(|| Json::String(s.clone())),
            Value::Text(s) => Json::String(s.clone()),
            Value::Bytes(b) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(b);
                let mut map = serde_json::Map::new();
                map.insert("$bytes".to_string(), Json::String(encoded));
                Json::Object(map)
            }
            Value::Json(j) => j.clone(),
            Value::Array(items) => Json::Array(items.iter().map(Value::to_json).collect()),
            Value::Timestamp(s) => Json::String(s.clone()),
        }
    }

    /// Texto para el portapapeles (NULL como "NULL" literal).
    pub fn clipboard_text(&self) -> String {
        match self {
            Value::Null => "NULL".to_string(),
            other => other.display(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_handles_every_variant() {
        assert_eq!(Value::Null.display(), "");
        assert_eq!(Value::Bool(true).display(), "true");
        assert_eq!(Value::Int(-4).display(), "-4");
        assert_eq!(Value::UInt(9).display(), "9");
        assert_eq!(Value::Float(1.5).display(), "1.5");
        assert_eq!(Value::Float(2.0).display(), "2.0");
        assert_eq!(Value::Decimal("12.30".into()).display(), "12.30");
        assert_eq!(Value::Text("hola".into()).display(), "hola");
        assert_eq!(Value::Bytes(vec![1, 2, 3]).display(), "<3 bytes>");
        assert_eq!(
            Value::Json(serde_json::json!({"a": 1})).display(),
            "{\"a\":1}"
        );
        assert_eq!(
            Value::Array(vec![Value::Int(1), Value::Null]).display(),
            "[1, NULL]"
        );
    }

    #[test]
    fn null_exports_as_json_null() {
        assert_eq!(Value::Null.to_json(), Json::Null);
        assert_eq!(Value::Bytes(vec![1]).to_json()["$bytes"], "AQ==");
    }
}
