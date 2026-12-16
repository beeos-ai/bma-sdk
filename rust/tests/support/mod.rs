//! Helpers of the generated contract tests.

use std::sync::OnceLock;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Fields the contract's examples carry and its schemas do not declare, by
/// operation: the typed value cannot keep them. Fixed in the contract, an
/// entry is stale and fails, so the list only shrinks.
fn undeclared(operation: &str) -> Vec<String> {
    static UNDECLARED: OnceLock<serde_json::Map<String, Value>> = OnceLock::new();
    let all = UNDECLARED.get_or_init(|| {
        serde_json::from_str(include_str!("../fixtures/undeclared.json")).expect("undeclared.json")
    });
    all.get(operation)
        .and_then(Value::as_array)
        .map(|paths| {
            paths
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn examples() -> &'static serde_json::Map<String, Value> {
    static EXAMPLES: OnceLock<serde_json::Map<String, Value>> = OnceLock::new();
    EXAMPLES.get_or_init(|| {
        let text = include_str!("../fixtures/examples.json");
        serde_json::from_str(text).expect("examples.json")
    })
}

/// The example of `operation` parses into `T`, and writing it back keeps every
/// field of the example (a field the type does not declare would be lost).
pub fn check<T: DeserializeOwned + Serialize>(operation: &str) {
    let example = examples()
        .get(operation)
        .unwrap_or_else(|| panic!("no example for {operation}"));
    let parsed: T = serde_path_to_error::deserialize(example)
        .unwrap_or_else(|err| panic!("{operation}: {} at {}", err.inner(), err.path()));
    let written = serde_json::to_value(&parsed).expect("serialize");
    compare(operation, example, &written);
}

fn compare(operation: &str, example: &Value, written: &Value) {
    let mut lost = Vec::new();
    missing(example, written, String::new(), &mut lost);
    let allowed = undeclared(operation);
    assert_eq!(
        lost, allowed,
        "{operation}: fields lost by the typed value (left) differ from undeclared.json (right)"
    );
}

/// Every path of `example` that `written` does not keep.
fn missing(example: &Value, written: &Value, path: String, lost: &mut Vec<String>) {
    match (example, written) {
        (Value::Object(e), Value::Object(w)) => {
            for (key, value) in e {
                match w.get(key) {
                    Some(other) => missing(value, other, format!("{path}.{key}"), lost),
                    None if value.is_null() => {}
                    None => lost.push(format!("{path}.{key}")),
                }
            }
        }
        (Value::Array(e), Value::Array(w)) if e.len() == w.len() => {
            for (i, (a, b)) in e.iter().zip(w).enumerate() {
                missing(a, b, format!("{path}[{i}]"), lost);
            }
        }
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => {}
        (a, b) if a == b => {}
        _ => lost.push(if path.is_empty() {
            "the value".into()
        } else {
            path
        }),
    }
}

/// `check` for a list example: its `data` items and `next_page`.
pub fn check_page<T: DeserializeOwned + Serialize>(operation: &str) {
    let example = examples()
        .get(operation)
        .unwrap_or_else(|| panic!("no example for {operation}"));
    let parsed: bma_sdk::Page<T> = serde_path_to_error::deserialize(example)
        .unwrap_or_else(|err| panic!("{operation}: {} at {}", err.inner(), err.path()));
    let written = serde_json::to_value(&parsed).expect("serialize");
    let page = serde_json::json!({"data": example["data"], "next_page": example.get("next_page")});
    compare(operation, &page, &written);
}
