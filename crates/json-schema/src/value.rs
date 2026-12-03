//! What validating needs of JSON values beyond `serde_json`: equality under
//! which `1` and `1.0` are the same number, the type names a schema uses,
//! and a value shown briefly in a message.

use serde_json::{Number, Value};

pub(crate) const NULL: u8 = 1;
pub(crate) const BOOLEAN: u8 = 2;
pub(crate) const INTEGER: u8 = 4;
pub(crate) const NUMBER: u8 = 8;
pub(crate) const STRING: u8 = 16;
pub(crate) const ARRAY: u8 = 32;
pub(crate) const OBJECT: u8 = 64;

const NAMES: [(&str, u8); 7] = [
    ("null", NULL),
    ("boolean", BOOLEAN),
    ("integer", INTEGER),
    ("number", NUMBER),
    ("string", STRING),
    ("array", ARRAY),
    ("object", OBJECT),
];

pub(crate) fn type_named(name: &str) -> Option<u8> {
    NAMES.iter().find(|(n, _)| *n == name).map(|(_, bit)| *bit)
}

pub(crate) fn type_names(types: u8) -> Vec<&'static str> {
    NAMES
        .iter()
        .filter(|(_, bit)| types & bit != 0)
        .map(|(n, _)| *n)
        .collect()
}

pub(crate) fn is_integer(n: &Number) -> bool {
    n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
}

pub(crate) fn type_of(value: &Value) -> u8 {
    match value {
        Value::Null => NULL,
        Value::Bool(_) => BOOLEAN,
        Value::Number(n) if is_integer(n) => INTEGER | NUMBER,
        Value::Number(_) => NUMBER,
        Value::String(_) => STRING,
        Value::Array(_) => ARRAY,
        Value::Object(_) => OBJECT,
    }
}

/// `n` as an exact integer, when it is one: from either integer form, or a
/// float with no fraction (every float that size is a whole number exactly).
pub(crate) fn exact_integer(n: &Number) -> Option<i128> {
    n.as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
        .or_else(|| {
            let f = n.as_f64()?;
            (f.fract() == 0.0 && f.abs() < 1.0e38).then_some(f as i128)
        })
}

fn numbers_equal(a: &Number, b: &Number) -> bool {
    match (exact_integer(a), exact_integer(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a.as_f64() == b.as_f64(),
    }
}

/// Comparing costs a unit per this many bytes of strings, or nodes, gone over.
pub(crate) const BYTES_PER_UNIT: u64 = 64;

/// Whether `a` and `b` are the same JSON value, and the bytes and nodes the
/// comparison went over to find out, added to `work`.
pub(crate) fn equal(a: &Value, b: &Value, work: &mut u64) -> bool {
    *work += 1;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => numbers_equal(x, y),
        (Value::String(x), Value::String(y)) => {
            *work += x.len().min(y.len()) as u64;
            x == y
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| equal(a, b, work))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, a)| {
                    *work += k.len() as u64;
                    y.get(k).is_some_and(|b| equal(a, b, work))
                })
        }
        _ => a == b,
    }
}

const SHOWN: usize = 120;

/// As much of `value` as fits in `left` characters (each node counting
/// one), long strings and collections cut short; `cut` says whether anything
/// was. Only that much of the value is ever read, so showing a huge value
/// costs no more than showing a small one.
fn abridged(value: &Value, left: &mut usize, cut: &mut bool) -> Value {
    if *left == 0 {
        *cut = true;
        return Value::Null;
    }
    *left -= 1;
    match value {
        Value::String(s) => Value::String(shortened(s, left, cut)),
        Value::Array(items) => Value::Array(abridged_items(items.iter(), left, cut)),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if *left == 0 {
                    *cut = true;
                    break;
                }
                let key = shortened(k, left, cut);
                out.insert(key, abridged(v, left, cut));
            }
            Value::Object(out)
        }
        _ => value.clone(),
    }
}

/// The start of `s` that fits in `left` characters, which it uses up.
fn shortened(s: &str, left: &mut usize, cut: &mut bool) -> String {
    let end = s.char_indices().nth(*left).map_or(s.len(), |(i, _)| i);
    *cut |= end < s.len();
    *left = left.saturating_sub(s[..end].chars().count());
    s[..end].to_string()
}

fn abridged_items<'v>(
    items: impl Iterator<Item = &'v Value>,
    left: &mut usize,
    cut: &mut bool,
) -> Vec<Value> {
    let mut out = Vec::new();
    for item in items {
        if *left == 0 {
            *cut = true;
            break;
        }
        out.push(abridged(item, left, cut));
    }
    out
}

fn shown(value: Value, cut: bool) -> String {
    let text = value.to_string();
    match text.char_indices().nth(SHOWN) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None if cut => format!("{text}…"),
        None => text,
    }
}

/// `value` as compact JSON, cut short past [`SHOWN`] characters.
pub(crate) fn show(value: &Value) -> String {
    let (mut left, mut cut) = (SHOWN, false);
    let value = abridged(value, &mut left, &mut cut);
    shown(value, cut)
}

/// `values` as a compact JSON array, cut short past [`SHOWN`] characters.
pub(crate) fn show_list(values: &[Value]) -> String {
    let (mut left, mut cut) = (SHOWN, false);
    let values = abridged_items(values.iter(), &mut left, &mut cut);
    shown(Value::Array(values), cut)
}

/// A text equal for exactly the values [`equal`] calls equal.
pub(crate) fn canonical(value: &Value, out: &mut String) {
    use std::fmt::Write;
    match value {
        Value::Null => out.push('n'),
        Value::Bool(b) => out.push(if *b { 't' } else { 'f' }),
        Value::Number(n) => {
            let _ = match exact_integer(n) {
                Some(i) => write!(out, "i{i}"),
                None => write!(out, "f{:?}", n.as_f64().unwrap_or(f64::NAN)),
            };
        }
        Value::String(s) => {
            out.push('s');
            out.push_str(&Value::String(s.clone()).to_string());
        }
        Value::Array(items) => {
            out.push('[');
            for item in items {
                canonical(item, out);
                out.push(',');
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for k in keys {
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                canonical(&map[k.as_str()], out);
                out.push(',');
            }
            out.push('}');
        }
    }
}

/// `name` as one JSON Pointer reference token.
pub(crate) fn escape(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}
