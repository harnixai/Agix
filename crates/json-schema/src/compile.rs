//! A schema document compiled into nodes: each subschema once, at its JSON
//! Pointer in the document, with `$ref` resolved to the node it names.
//! Validating keywords outside the subset, and references that leave the
//! document, are refused here.

use std::collections::HashMap;
use std::fmt;

use regex::Regex;
use serde_json::{Map, Value};

use crate::format::Format;
use crate::value::{self, escape};
use crate::Options;

/// JSON Schema keywords that validate and that the subset does not
/// implement. Any other keyword it does not know is an annotation.
const UNSUPPORTED: &[&str] = &[
    "unevaluatedProperties",
    "unevaluatedItems",
    "dependentSchemas",
    "$dynamicRef",
    "$dynamicAnchor",
    "$recursiveRef",
    "$recursiveAnchor",
];

const MAX_NESTING: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    /// A validating keyword the subset does not implement.
    Unsupported { keyword: String, at: String },
    /// A `$ref` to something outside the schema; nothing is fetched or read.
    ExternalRef { reference: String, at: String },
    /// Not a schema: a keyword's value is of the wrong kind, a pattern does
    /// not compile, a reference leads nowhere.
    Invalid { at: String, problem: String },
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let place = |at: &str| {
            if at.is_empty() {
                "/".to_string()
            } else {
                at.to_string()
            }
        };
        match self {
            Self::Unsupported { keyword, at } => write!(
                f,
                "`{keyword}` at {} is not supported: the engine validates a subset of JSON \
                 Schema (docs/json_schema.md)",
                place(at)
            ),
            Self::ExternalRef { reference, at } => write!(
                f,
                "$ref to {reference} at {}: only references inside the schema are resolved; \
                 nothing is fetched or read",
                place(at)
            ),
            Self::Invalid { at, problem } => write!(f, "at {}: {problem}", place(at)),
        }
    }
}

impl std::error::Error for SchemaError {}

#[derive(Debug)]
pub(crate) struct Node {
    /// Where the subschema is in the document, as a JSON Pointer.
    pub path: String,
    pub kind: Kind,
}

#[derive(Debug)]
pub(crate) enum Kind {
    Always,
    Never,
    Rules(Box<Rules>),
}

#[derive(Debug, Default)]
pub(crate) struct Rules {
    pub types: Option<u8>,
    pub enumeration: Option<Vec<Value>>,
    pub constant: Option<Value>,

    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub minimum_exclusive: bool,
    pub maximum_exclusive: bool,
    pub exclusive_minimum: Option<f64>,
    pub exclusive_maximum: Option<f64>,
    pub multiple_of: Option<f64>,

    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub pattern: Option<(Regex, String)>,
    pub format: Option<Format>,

    pub prefix_items: Vec<usize>,
    pub items: Option<usize>,
    pub contains: Option<usize>,
    pub min_contains: Option<u64>,
    pub max_contains: Option<u64>,
    pub min_items: Option<u64>,
    pub max_items: Option<u64>,
    pub unique_items: bool,

    pub properties: Vec<(String, usize)>,
    pub pattern_properties: Vec<(Regex, String, usize)>,
    pub additional_properties: Option<usize>,
    pub property_names: Option<usize>,
    pub required: Vec<String>,
    pub dependent_required: Vec<(String, Vec<String>)>,
    pub min_properties: Option<u64>,
    pub max_properties: Option<u64>,

    pub all_of: Vec<usize>,
    pub any_of: Vec<usize>,
    pub one_of: Vec<usize>,
    pub not: Option<usize>,
    pub if_: Option<usize>,
    pub then_: Option<usize>,
    pub else_: Option<usize>,
    pub reference: Option<usize>,
}

pub(crate) fn compile(root: &Value, options: &Options) -> Result<(Vec<Node>, usize), SchemaError> {
    let mut c = Compiler {
        formats: options.formats,
        nodes: Vec::new(),
        at_pointer: HashMap::new(),
        anchors: HashMap::new(),
        ids: HashMap::new(),
        references: Vec::new(),
        pending: Vec::new(),
    };
    c.index(root, String::new(), 0);
    let top = c.node(root, String::new(), 0)?;
    loop {
        if let Some((index, value, path, depth)) = c.pending.pop() {
            c.build(index, value, path, depth)?;
            continue;
        }
        let Some((node, reference, at)) = c.references.pop() else {
            break;
        };
        let pointer = c.target(&reference, &at)?;
        let target = root.pointer(&pointer).ok_or_else(|| SchemaError::Invalid {
            at: at.clone(),
            problem: format!("$ref `{reference}` points at nothing in the schema"),
        })?;
        let resolved = c.node(target, pointer, 0)?;
        if let Kind::Rules(rules) = &mut c.nodes[node].kind {
            rules.reference = Some(resolved);
        }
    }
    Ok((c.nodes, top))
}

struct Compiler<'s> {
    formats: bool,
    nodes: Vec<Node>,
    at_pointer: HashMap<String, usize>,
    anchors: HashMap<String, String>,
    ids: HashMap<String, String>,
    references: Vec<(usize, String, String)>,
    /// Subschemas given a node but not yet compiled; working through these
    /// rather than recursing keeps a deeply nested schema off the stack.
    pending: Vec<(usize, &'s Value, String, usize)>,
}

fn invalid(at: &str, keyword: &str, problem: &str) -> SchemaError {
    SchemaError::Invalid {
        at: format!("{at}/{}", escape(keyword)),
        problem: format!("`{keyword}` {problem}"),
    }
}

fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

impl<'s> Compiler<'s> {
    fn index(&mut self, value: &'s Value, pointer: String, depth: usize) {
        if depth > MAX_NESTING {
            return;
        }
        match value {
            Value::Object(map) => {
                if let Some(anchor) = map.get("$anchor").and_then(Value::as_str) {
                    self.anchors.insert(anchor.to_string(), pointer.clone());
                }
                match map.get("$id").and_then(Value::as_str) {
                    Some(name) if name.starts_with('#') => {
                        self.anchors.insert(name[1..].to_string(), pointer.clone());
                    }
                    Some(id) => {
                        let id = id.trim_end_matches('#');
                        self.ids.insert(id.to_string(), pointer.clone());
                    }
                    None => {}
                }
                for (k, v) in map {
                    self.index(v, format!("{pointer}/{}", escape(k)), depth + 1);
                }
            }
            Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    self.index(v, format!("{pointer}/{i}"), depth + 1);
                }
            }
            _ => {}
        }
    }

    /// The JSON Pointer, in the document, that `reference` names.
    /// The pointer of the innermost `$id` resource holding `at`, against
    /// which a reference written there resolves; the document for none.
    fn resource_of(&self, at: &str) -> String {
        self.ids
            .values()
            .filter(|p| at == p.as_str() || at.starts_with(&format!("{p}/")))
            .max_by_key(|p| p.len())
            .cloned()
            .unwrap_or_default()
    }

    fn target(&self, reference: &str, at: &str) -> Result<String, SchemaError> {
        let (uri, fragment) = reference.split_once('#').unwrap_or((reference, ""));
        let base = if uri.is_empty() {
            self.resource_of(at)
        } else {
            let suffix = format!("/{uri}");
            self.ids
                .iter()
                .find(|(id, _)| id.as_str() == uri || id.ends_with(&suffix))
                .map(|(_, pointer)| pointer.clone())
                .ok_or_else(|| SchemaError::ExternalRef {
                    reference: reference.to_string(),
                    at: at.to_string(),
                })?
        };
        let bad = |problem: &str| SchemaError::Invalid {
            at: at.to_string(),
            problem: format!("$ref `{reference}` {problem}"),
        };
        if fragment.is_empty() {
            Ok(base)
        } else if fragment.starts_with('/') {
            let decoded = percent_decoded(fragment).ok_or_else(|| bad("is not percent-encoded"))?;
            Ok(format!("{base}{decoded}"))
        } else {
            self.anchors
                .get(fragment)
                .cloned()
                .ok_or_else(|| bad("names no `$anchor` in the schema"))
        }
    }

    fn child(
        &mut self,
        value: &'s Value,
        at: &str,
        keyword: &str,
        depth: usize,
    ) -> Result<usize, SchemaError> {
        self.node(value, format!("{at}/{}", escape(keyword)), depth + 1)
    }

    fn children(
        &mut self,
        value: &'s Value,
        at: &str,
        keyword: &str,
        depth: usize,
    ) -> Result<Vec<usize>, SchemaError> {
        let items = value
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| invalid(at, keyword, "must be a non-empty array of schemas"))?;
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            out.push(self.node(item, format!("{at}/{}/{i}", escape(keyword)), depth + 1)?);
        }
        Ok(out)
    }

    fn named_children(
        &mut self,
        value: &'s Value,
        at: &str,
        keyword: &str,
        depth: usize,
    ) -> Result<Vec<(String, usize)>, SchemaError> {
        let map = value
            .as_object()
            .ok_or_else(|| invalid(at, keyword, "must be an object of schemas"))?;
        let mut out = Vec::with_capacity(map.len());
        for (name, sub) in map {
            let path = format!("{at}/{}/{}", escape(keyword), escape(name));
            out.push((name.clone(), self.node(sub, path, depth + 1)?));
        }
        Ok(out)
    }

    fn node(&mut self, value: &'s Value, path: String, depth: usize) -> Result<usize, SchemaError> {
        if let Some(&found) = self.at_pointer.get(&path) {
            return Ok(found);
        }
        if depth > MAX_NESTING {
            return Err(SchemaError::Invalid {
                at: path,
                problem: format!("schemas nest deeper than {MAX_NESTING}"),
            });
        }
        let index = self.nodes.len();
        self.nodes.push(Node {
            path: path.clone(),
            kind: Kind::Always,
        });
        self.at_pointer.insert(path.clone(), index);
        self.pending.push((index, value, path, depth));
        Ok(index)
    }

    fn build(
        &mut self,
        index: usize,
        value: &'s Value,
        path: String,
        depth: usize,
    ) -> Result<(), SchemaError> {
        let kind = match value {
            Value::Bool(true) => Kind::Always,
            Value::Bool(false) => Kind::Never,
            Value::Object(map) => Kind::Rules(Box::new(self.rules(map, &path, depth, index)?)),
            _ => {
                return Err(SchemaError::Invalid {
                    at: path,
                    problem: "a schema is an object or a boolean".into(),
                })
            }
        };
        self.nodes[index].kind = kind;
        Ok(())
    }

    fn rules(
        &mut self,
        map: &'s Map<String, Value>,
        at: &str,
        depth: usize,
        index: usize,
    ) -> Result<Rules, SchemaError> {
        let mut r = Rules::default();
        for (keyword, v) in map {
            let k = keyword.as_str();
            if UNSUPPORTED.contains(&k) {
                return Err(SchemaError::Unsupported {
                    keyword: k.to_string(),
                    at: at.to_string(),
                });
            }
            if !self.assertion(&mut r, k, v, at)? {
                self.applicator(&mut r, k, v, at, depth, index)?;
            }
        }
        if let Some(Value::Array(_)) = map.get("items") {
            if let Some(additional) = map.get("additionalItems") {
                r.items = Some(self.child(additional, at, "additionalItems", depth)?);
            }
        }
        Ok(r)
    }

    /// Reads `k` when it is a keyword that checks the value itself; `false`
    /// for any other.
    fn assertion(&self, r: &mut Rules, k: &str, v: &Value, at: &str) -> Result<bool, SchemaError> {
        match k {
            "type" => r.types = Some(types(v).ok_or_else(|| invalid(at, k, "names no JSON type"))?),
            "enum" => {
                r.enumeration = Some(
                    v.as_array()
                        .cloned()
                        .ok_or_else(|| invalid(at, k, "must be an array"))?,
                )
            }
            "const" => r.constant = Some(v.clone()),
            "minimum" => r.minimum = Some(number(v, at, k)?),
            "maximum" => r.maximum = Some(number(v, at, k)?),
            "exclusiveMinimum" => match v {
                Value::Bool(b) => r.minimum_exclusive = *b,
                _ => r.exclusive_minimum = Some(number(v, at, k)?),
            },
            "exclusiveMaximum" => match v {
                Value::Bool(b) => r.maximum_exclusive = *b,
                _ => r.exclusive_maximum = Some(number(v, at, k)?),
            },
            "multipleOf" => {
                let m = number(v, at, k)?;
                if m <= 0.0 {
                    return Err(invalid(at, k, "must be greater than 0"));
                }
                r.multiple_of = Some(m);
            }
            "minLength" => r.min_length = Some(count(v, at, k)?),
            "maxLength" => r.max_length = Some(count(v, at, k)?),
            "minItems" => r.min_items = Some(count(v, at, k)?),
            "maxItems" => r.max_items = Some(count(v, at, k)?),
            "minProperties" => r.min_properties = Some(count(v, at, k)?),
            "maxProperties" => r.max_properties = Some(count(v, at, k)?),
            "minContains" => r.min_contains = Some(count(v, at, k)?),
            "maxContains" => r.max_contains = Some(count(v, at, k)?),
            "pattern" => r.pattern = Some(regex(v, at, k)?),
            "format" => {
                let name = v
                    .as_str()
                    .ok_or_else(|| invalid(at, k, "must be a string"))?;
                r.format = Format::named(name).filter(|_| self.formats);
            }
            "uniqueItems" => {
                r.unique_items = v
                    .as_bool()
                    .ok_or_else(|| invalid(at, k, "must be a boolean"))?
            }
            "required" => {
                r.required =
                    names(v).ok_or_else(|| invalid(at, k, "must be an array of strings"))?
            }
            "dependentRequired" | "dependencies" => {
                let map = v
                    .as_object()
                    .ok_or_else(|| invalid(at, k, "must be an object"))?;
                for (name, needs) in map {
                    if k == "dependencies" && !needs.is_array() {
                        return Err(SchemaError::Unsupported {
                            keyword: "dependencies (with a schema)".into(),
                            at: at.to_string(),
                        });
                    }
                    let needs = names(needs)
                        .ok_or_else(|| invalid(at, k, "must map names to arrays of names"))?;
                    r.dependent_required.push((name.clone(), needs));
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Reads `k` when it is a keyword that applies subschemas; any other
    /// keyword is an annotation and is left alone.
    fn applicator(
        &mut self,
        r: &mut Rules,
        k: &str,
        v: &'s Value,
        at: &str,
        depth: usize,
        index: usize,
    ) -> Result<(), SchemaError> {
        match k {
            "items" if v.is_array() => r.prefix_items = self.children(v, at, k, depth)?,
            "items" => r.items = Some(self.child(v, at, k, depth)?),
            "prefixItems" => r.prefix_items = self.children(v, at, k, depth)?,
            "contains" => r.contains = Some(self.child(v, at, k, depth)?),
            "properties" => r.properties = self.named_children(v, at, k, depth)?,
            "patternProperties" => {
                for (name, node) in self.named_children(v, at, k, depth)? {
                    let (re, text) = regex(&Value::String(name), at, k)?;
                    r.pattern_properties.push((re, text, node));
                }
            }
            "additionalProperties" => r.additional_properties = Some(self.child(v, at, k, depth)?),
            "propertyNames" => r.property_names = Some(self.child(v, at, k, depth)?),
            "allOf" => r.all_of = self.children(v, at, k, depth)?,
            "anyOf" => r.any_of = self.children(v, at, k, depth)?,
            "oneOf" => r.one_of = self.children(v, at, k, depth)?,
            "not" => r.not = Some(self.child(v, at, k, depth)?),
            "if" => r.if_ = Some(self.child(v, at, k, depth)?),
            "then" => r.then_ = Some(self.child(v, at, k, depth)?),
            "else" => r.else_ = Some(self.child(v, at, k, depth)?),
            "$ref" => {
                let reference = v
                    .as_str()
                    .ok_or_else(|| invalid(at, k, "must be a string"))?;
                self.references
                    .push((index, reference.to_string(), at.to_string()));
            }
            "$defs" | "definitions" => {
                self.named_children(v, at, k, depth)?;
            }
            _ => {}
        }
        Ok(())
    }
}

fn number(v: &Value, at: &str, k: &str) -> Result<f64, SchemaError> {
    v.as_f64().ok_or_else(|| invalid(at, k, "must be a number"))
}

fn count(v: &Value, at: &str, k: &str) -> Result<u64, SchemaError> {
    v.as_u64()
        .or_else(|| {
            v.as_f64()
                .filter(|f| *f >= 0.0 && f.fract() == 0.0)
                .map(|f| f as u64)
        })
        .ok_or_else(|| invalid(at, k, "must be a non-negative integer"))
}

fn regex(p: &Value, at: &str, k: &str) -> Result<(Regex, String), SchemaError> {
    let text = p
        .as_str()
        .ok_or_else(|| invalid(at, k, "must be a string"))?;
    crate::pattern::compile(text)
        .map(|re| (re, text.to_string()))
        .map_err(|e| invalid(at, k, &format!("`{text}` is not a supported pattern: {e}")))
}

fn types(v: &Value) -> Option<u8> {
    match v {
        Value::String(name) => value::type_named(name),
        Value::Array(names) if !names.is_empty() => names
            .iter()
            .try_fold(0, |all, n| Some(all | value::type_named(n.as_str()?)?)),
        _ => None,
    }
}

fn names(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|n| n.as_str().map(str::to_string))
        .collect()
}
