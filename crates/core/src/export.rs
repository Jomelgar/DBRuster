use std::collections::HashMap;

use serde_json::Value as Json;

use crate::{ColumnMeta, Value};

/// Escapa un campo CSV según RFC 4180.
pub fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        let escaped = text.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        text.to_string()
    }
}

/// Exporta filas a CSV con cabecera.
pub fn to_csv(columns: &[ColumnMeta], rows: &[Vec<Value>]) -> String {
    let mut out = String::new();
    let header: Vec<String> = columns.iter().map(|c| csv_field(&c.name)).collect();
    out.push_str(&header.join(","));
    out.push('\n');
    for row in rows {
        let mut line = String::new();
        for (idx, value) in row.iter().enumerate() {
            if idx > 0 {
                line.push(',');
            }
            let text = match value {
                Value::Null => String::new(),
                other => other.display(),
            };
            line.push_str(&csv_field(&text));
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Exporta filas a un arreglo JSON de objetos.
pub fn to_json(columns: &[ColumnMeta], rows: &[Vec<Value>]) -> String {
    let mut keys: Vec<String> = Vec::with_capacity(columns.len());
    let mut seen: HashMap<String, usize> = HashMap::new();
    for col in columns {
        let base = if col.name.is_empty() {
            "columna".to_string()
        } else {
            col.name.clone()
        };
        let count = seen.entry(base.clone()).or_insert(0);
        *count += 1;
        let key = if *count == 1 {
            base
        } else {
            format!("{base}_{}", count)
        };
        keys.push(key);
    }

    let mut array = Vec::with_capacity(rows.len());
    for row in rows {
        let mut obj = serde_json::Map::new();
        for (idx, key) in keys.iter().enumerate() {
            let value = row.get(idx).cloned().unwrap_or(Value::Null);
            obj.insert(key.clone(), value.to_json());
        }
        array.push(Json::Object(obj));
    }
    serde_json::to_string_pretty(&Json::Array(array)).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(names: &[&str]) -> Vec<ColumnMeta> {
        names
            .iter()
            .map(|n| ColumnMeta {
                name: n.to_string(),
                type_name: String::new(),
            })
            .collect()
    }

    #[test]
    fn csv_quotes_commas_and_quotes() {
        let columns = cols(&["id", "nota"]);
        let rows = vec![
            vec![Value::Int(1), Value::Text("hola, \"mundo\"".into())],
            vec![Value::Int(2), Value::Null],
        ];
        let csv = to_csv(&columns, &rows);
        assert_eq!(csv, "id,nota\n1,\"hola, \"\"mundo\"\"\"\n2,\n");
    }

    #[test]
    fn json_renames_duplicate_columns() {
        let columns = cols(&["id", "id"]);
        let rows = vec![vec![Value::Int(1), Value::Int(2)]];
        let json: Json = serde_json::from_str(&to_json(&columns, &rows)).unwrap();
        assert_eq!(json[0]["id"], 1);
        assert_eq!(json[0]["id_2"], 2);
    }
}
