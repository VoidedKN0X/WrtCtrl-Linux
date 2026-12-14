// SPDX-License-Identifier: GPL-3.0-only
//! Lenient readers for API answers (Json.kt). Every field is optional: a missing or oddly typed field
//! reads as None (or empty), never as a crash, so newer or older server versions keep working.

use serde_json::Value;

static NULL: Value = Value::Null;

pub trait J {
    /// A non-empty string (numbers and booleans as text too).
    fn s(&self, key: &str) -> Option<String>;
    /// A whole number (also from a decimal or a numeric string).
    fn i(&self, key: &str) -> Option<i64>;
    fn f(&self, key: &str) -> Option<f64>;
    /// The object at `key`, or Null.
    fn o(&self, key: &str) -> &Value;
    /// The array at `key`, or empty.
    fn a(&self, key: &str) -> &[Value];
    /// This value's elements when it's an array (or empty).
    fn items(&self) -> &[Value];
    /// The text at `key`, or "" (JsonExt.kt str).
    fn st(&self, key: &str) -> String {
        self.s(key).unwrap_or_default()
    }
    /// A whole number, or `default`.
    fn int(&self, key: &str, default: i64) -> i64 {
        self.i(key).unwrap_or(default)
    }
    /// true / false, 1 / 0, "1" / "0", "on" / "off", "yes" / "no", "enabled" / "disabled"; else `default`.
    fn flag(&self, key: &str, default: bool) -> bool;
    /// A uci option that may be a single value or a list.
    fn strs(&self, key: &str) -> Vec<String>;
}

fn as_s(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn as_i(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| s.trim().parse::<f64>().ok().map(|f| f as i64)),
        _ => None,
    }
}

fn as_f(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

impl J for Value {
    fn s(&self, key: &str) -> Option<String> {
        self.get(key).and_then(as_s)
    }
    fn i(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(as_i)
    }
    fn f(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(as_f)
    }
    fn o(&self, key: &str) -> &Value {
        match self.get(key) {
            Some(v @ Value::Object(_)) => v,
            _ => &NULL,
        }
    }
    fn a(&self, key: &str) -> &[Value] {
        match self.get(key) {
            Some(Value::Array(a)) => a,
            _ => &[],
        }
    }
    fn items(&self) -> &[Value] {
        match self {
            Value::Array(a) => a,
            _ => &[],
        }
    }
    fn flag(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(default),
            Some(Value::String(s)) => match s.trim().to_lowercase().as_str() {
                "1" | "true" | "on" | "yes" | "enabled" => true,
                "0" | "false" | "off" | "no" | "disabled" => false,
                _ => default,
            },
            _ => default,
        }
    }
    fn strs(&self, key: &str) -> Vec<String> {
        match self.get(key) {
            Some(Value::Array(a)) => a.iter().filter_map(as_s).collect(),
            Some(v) => as_s(v).into_iter().collect(),
            None => vec![],
        }
    }
}

