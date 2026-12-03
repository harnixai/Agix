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

/// Takes bytes until it has enough to show, then refuses the rest, which
/// stops the serializer: showing a huge value costs no more than a small one.
struct Enough(Vec<u8>);

impl std::io::Write for Enough {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let room = (SHOWN * 4).saturating_sub(self.0.len());
        if room == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        let taken = bytes.len().min(room);
        self.0.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `value` as compact JSON, cut short past [`SHOWN`] characters.
pub(crate) fn show<T: serde::Serialize + ?Sized>(value: &T) -> String {
    let mut out = Enough(Vec::new());
    let complete = serde_json::to_writer(&mut out, value).is_ok();
    let text = String::from_utf8_lossy(&out.0);
    match text.char_indices().nth(SHOWN) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None if complete => text.into_owned(),
        None => format!("{text}…"),
    }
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
