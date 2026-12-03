//! Applying compiled nodes to a value: every error collected, or stopping
//! at the first when only validity is asked, within the budget of
//! applications and nesting the crate documents.

use std::fmt;

use serde_json::{Map, Value};

use crate::compile::{Kind, Node, Rules};
use crate::value::{self, escape, show};
use crate::{Schema, MAX_APPLICATIONS, MAX_DEPTH, MAX_ERRORS};

/// How many bytes of a string one step of the budget scans.
const SCANNED_PER_STEP: u64 = 64;

/// One thing wrong with a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    /// Where in the value, as a JSON Pointer; empty for the value itself.
    pub instance_path: String,
    /// The keyword that refused it, as a JSON Pointer into the schema.
    pub schema_path: String,
    pub message: String,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Validating would apply the schema's parts more than
/// [`MAX_APPLICATIONS`] times, or nest them deeper than [`MAX_DEPTH`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooComplex;

impl fmt::Display for TooComplex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "validating this value would apply the schema's parts more than {MAX_APPLICATIONS} \
             times or nest them deeper than {MAX_DEPTH}"
        )
    }
}

impl std::error::Error for TooComplex {}

pub(crate) fn run(
    schema: &Schema,
    value: &Value,
    collect: bool,
) -> Result<Vec<ValidationError>, TooComplex> {
    let mut run = Run {
        nodes: &schema.nodes,
        left: MAX_APPLICATIONS,
        collect,
        errors: Vec::new(),
    };
    let valid = run.apply(schema.root, value, &Loc::ROOT, 0)?;
    if !valid && run.errors.is_empty() {
        run.errors.push(ValidationError {
            instance_path: String::new(),
            schema_path: String::new(),
            message: format!("{} is not valid", show(value)),
        });
    }
    Ok(run.errors)
}

enum Seg<'a> {
    Root,
    Key(&'a str),
    Index(usize),
}

struct Loc<'a> {
    parent: Option<&'a Loc<'a>>,
    seg: Seg<'a>,
}

impl<'a> Loc<'a> {
    const ROOT: Loc<'static> = Loc {
        parent: None,
        seg: Seg::Root,
    };

    fn key(&'a self, k: &'a str) -> Loc<'a> {
        Loc {
            parent: Some(self),
            seg: Seg::Key(k),
        }
    }

    fn index(&'a self, i: usize) -> Loc<'a> {
        Loc {
            parent: Some(self),
            seg: Seg::Index(i),
        }
    }

    fn pointer(&self) -> String {
        let mut segs = Vec::new();
        let mut at = Some(self);
        while let Some(loc) = at {
            match loc.seg {
                Seg::Root => {}
                Seg::Key(k) => segs.push(escape(k)),
                Seg::Index(i) => segs.push(i.to_string()),
            }
            at = loc.parent;
        }
        segs.iter().rev().map(|s| format!("/{s}")).collect()
    }
}

struct Run<'n> {
    nodes: &'n [Node],
    left: u64,
    collect: bool,
    errors: Vec<ValidationError>,
}

type Step = Result<bool, TooComplex>;

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn quoted(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

impl<'n> Run<'n> {
    fn spend(&mut self, n: u64) -> Result<(), TooComplex> {
        self.left = self.left.checked_sub(n).ok_or(TooComplex)?;
        Ok(())
    }

    fn fail(&mut self, node: &Node, keyword: &str, at: &Loc, message: String) {
        if self.collect && self.errors.len() < MAX_ERRORS {
            let schema_path = match keyword {
                "" => node.path.clone(),
                k => format!("{}/{}", node.path, escape(k)),
            };
            self.errors.push(ValidationError {
                instance_path: at.pointer(),
                schema_path,
                message,
            });
        }
    }

    /// Whether `value` is valid under `node`, collecting nothing.
    fn quietly(&mut self, node: usize, value: &Value, at: &Loc, depth: usize) -> Step {
        let collect = std::mem::replace(&mut self.collect, false);
        let valid = self.apply(node, value, at, depth);
        self.collect = collect;
        valid
    }

    fn apply(&mut self, index: usize, value: &Value, at: &Loc, depth: usize) -> Step {
        if depth > MAX_DEPTH {
            return Err(TooComplex);
        }
        self.spend(1)?;
        let nodes = self.nodes;
        let node = &nodes[index];
        match &node.kind {
            Kind::Always => Ok(true),
            Kind::Never => {
                self.fail(
                    node,
                    "",
                    at,
                    format!("False schema does not allow {}", show(value)),
                );
                Ok(false)
            }
            Kind::Rules(rules) => self.rules(node, rules, value, at, depth + 1),
        }
    }

    fn rules(&mut self, node: &Node, r: &Rules, value: &Value, at: &Loc, depth: usize) -> Step {
        let mut valid = self.assertions(node, r, value, at)?;
        if !valid && !self.collect {
            return Ok(false);
        }
        valid &= match value {
            Value::Number(n) => self.number(node, r, n, value, at),
            Value::String(s) => self.string(node, r, s, value, at)?,
            Value::Array(items) => self.array(node, r, items, value, at, depth)?,
            Value::Object(map) => {
                let counted = self.object_counts(node, r, map, value, at);
                (counted || self.collect)
                    && self.object_members(node, r, map, at, depth)?
                    && counted
            }
            _ => true,
        };
        if !valid && !self.collect {
            return Ok(false);
        }
        Ok(self.combinators(node, r, value, at, depth)? && valid)
    }

    /// Fails each `(keyword, message)` in `failures`; whether there were none.
    fn report(&mut self, node: &Node, at: &Loc, failures: Vec<(&str, String)>) -> bool {
        let valid = failures.is_empty();
        for (keyword, message) in failures {
            self.fail(node, keyword, at, message);
        }
        valid
    }

    fn assertions(&mut self, node: &Node, r: &Rules, value: &Value, at: &Loc) -> Step {
        let mut failures = Vec::new();
        if let Some(types) = r.types.filter(|t| value::type_of(value) & t == 0) {
            let names = value::type_names(types);
            let expected = match names.as_slice() {
                [one] => format!("type \"{one}\""),
                many => format!("types {}", quoted(many)),
            };
            failures.push(("type", format!("{} is not of {expected}", show(value))));
        }
        if let Some(options) = &r.enumeration {
            let mut work = 0;
            let found = options.iter().any(|o| value::equal(o, value, &mut work));
            self.spend(work / value::BYTES_PER_UNIT)?;
            if !found {
                let listed = value::show_list(options);
                failures.push(("enum", format!("{} is not one of {listed}", show(value))));
            }
        }
        let mut work = 0;
        let differs = r
            .constant
            .as_ref()
            .filter(|c| !value::equal(c, value, &mut work));
        self.spend(work / value::BYTES_PER_UNIT)?;
        if let Some(constant) = differs {
            failures.push(("const", format!("{} was expected", show(constant))));
        }
        Ok(self.report(node, at, failures))
    }

    fn combinators(
        &mut self,
        node: &Node,
        r: &Rules,
        value: &Value,
        at: &Loc,
        depth: usize,
    ) -> Step {
        let mut valid = true;
        for &sub in &r.all_of {
            valid &= self.apply(sub, value, at, depth)?;
            if !valid && !self.collect {
                return Ok(false);
            }
        }
        let shown = || show(value);
        let mut failures = Vec::new();
        if !r.any_of.is_empty() && self.passing(&r.any_of, 1, value, at, depth)? == 0 {
            let message = format!(
                "{} is not valid under any of the schemas listed in the 'anyOf' keyword",
                shown()
            );
            failures.push(("anyOf", message));
        }
        if !r.one_of.is_empty() {
            match self.passing(&r.one_of, 2, value, at, depth)? {
                0 => failures.push(("oneOf", format!("{} is not valid under any of the schemas listed in the 'oneOf' keyword", shown()))),
                1 => {}
                _ => failures.push(("oneOf", format!("{} is valid under more than one of the schemas listed in the 'oneOf' keyword", shown()))),
            }
        }
        if let Some(sub) = r.not {
            if self.quietly(sub, value, at, depth)? {
                failures.push((
                    "not",
                    format!(
                        "{} is not allowed here: it matches the 'not' schema",
                        shown()
                    ),
                ));
            }
        }
        valid &= self.report(node, at, failures);
        if !valid && !self.collect {
            return Ok(false);
        }
        if let Some(condition) = r.if_ {
            let branch = if self.quietly(condition, value, at, depth)? {
                r.then_
            } else {
                r.else_
            };
            if let Some(sub) = branch {
                valid &= self.apply(sub, value, at, depth)?;
            }
        }
        if let Some(target) = r.reference.filter(|_| valid || self.collect) {
            valid &= self.apply(target, value, at, depth)?;
        }
        Ok(valid)
    }

    /// How many of `subs` `value` is valid under, counting no further than `enough`.
    fn passing(
        &mut self,
        subs: &[usize],
        enough: usize,
        value: &Value,
        at: &Loc,
        depth: usize,
    ) -> Result<usize, TooComplex> {
        let mut passing = 0;
        for &sub in subs {
            if self.quietly(sub, value, at, depth)? {
                passing += 1;
                if passing == enough {
                    break;
                }
            }
        }
        Ok(passing)
    }

    fn number(
        &mut self,
        node: &Node,
        r: &Rules,
        n: &serde_json::Number,
        value: &Value,
        at: &Loc,
    ) -> bool {
        let Some(x) = n.as_f64() else {
            return true;
        };
        let shown = show(value);
        let low = |m: f64, exclusive: bool| {
            if exclusive {
                (x > m, "less than or equal to")
            } else {
                (x >= m, "less than")
            }
        };
        let high = |m: f64, exclusive: bool| {
            if exclusive {
                (x < m, "greater than or equal to")
            } else {
                (x <= m, "greater than")
            }
        };
        let bounds = [
            (
                r.minimum,
                "minimum",
                low(r.minimum.unwrap_or(0.0), r.minimum_exclusive),
                "minimum",
            ),
            (
                r.exclusive_minimum,
                "exclusiveMinimum",
                low(r.exclusive_minimum.unwrap_or(0.0), true),
                "minimum",
            ),
            (
                r.maximum,
                "maximum",
                high(r.maximum.unwrap_or(0.0), r.maximum_exclusive),
                "maximum",
            ),
            (
                r.exclusive_maximum,
                "exclusiveMaximum",
                high(r.exclusive_maximum.unwrap_or(0.0), true),
                "maximum",
            ),
        ];
        let mut failures = Vec::new();
        for (bound, keyword, (ok, how), side) in bounds {
            if let Some(m) = bound.filter(|_| !ok) {
                failures.push((keyword, format!("{shown} is {how} the {side} of {m}")));
            }
        }
        if let Some(m) = r.multiple_of.filter(|m| !multiple(n, x, *m)) {
            failures.push(("multipleOf", format!("{shown} is not a multiple of {m}")));
        }
        self.report(node, at, failures)
    }

    fn string(&mut self, node: &Node, r: &Rules, s: &str, value: &Value, at: &Loc) -> Step {
        let scans = [
            r.min_length.is_some() || r.max_length.is_some(),
            r.pattern.is_some(),
            r.format.is_some(),
        ];
        let scanned = scans.iter().filter(|s| **s).count() as u64;
        self.spend(scanned * (s.len() as u64 / SCANNED_PER_STEP))?;
        let mut failures = Vec::new();
        if r.min_length.is_some() || r.max_length.is_some() {
            let len = s.chars().count() as u64;
            if let Some(min) = r.min_length.filter(|min| len < *min) {
                let chars = plural(min, "character", "characters");
                failures.push((
                    "minLength",
                    format!("{} is shorter than {chars}", show(value)),
                ));
            }
            if let Some(max) = r.max_length.filter(|max| len > *max) {
                let chars = plural(max, "character", "characters");
                failures.push((
                    "maxLength",
                    format!("{} is longer than {chars}", show(value)),
                ));
            }
        }
        if let Some((_, text)) = r.pattern.as_ref().filter(|(re, _)| !re.is_match(s)) {
            failures.push((
                "pattern",
                format!("{} does not match \"{text}\"", show(value)),
            ));
        }
        if let Some(format) = r.format.filter(|f| !f.accepts(s)) {
            failures.push((
                "format",
                format!("{} is not a \"{}\"", show(value), format.name()),
            ));
        }
        Ok(self.report(node, at, failures))
    }

    fn array(
        &mut self,
        node: &Node,
        r: &Rules,
        items: &[Value],
        value: &Value,
        at: &Loc,
        depth: usize,
    ) -> Step {
        let len = items.len() as u64;
        let mut failures = Vec::new();
        if let Some(min) = r.min_items.filter(|min| len < *min) {
            failures.push((
                "minItems",
                format!(
                    "{} has less than {}",
                    show(value),
                    plural(min, "item", "items")
                ),
            ));
        }
        if let Some(max) = r.max_items.filter(|max| len > *max) {
            failures.push((
                "maxItems",
                format!(
                    "{} has more than {}",
                    show(value),
                    plural(max, "item", "items")
                ),
            ));
        }
        if r.unique_items && items.len() > 1 {
            self.spend(len)?;
            let mut seen = std::collections::HashSet::with_capacity(items.len());
            let mut bytes = 0;
            let repeated = !items.iter().all(|item| {
                let mut key = String::new();
                value::canonical(item, &mut key);
                bytes += key.len() as u64;
                seen.insert(key)
            });
            self.spend(bytes / value::BYTES_PER_UNIT)?;
            if repeated {
                failures.push((
                    "uniqueItems",
                    format!("{} has non-unique elements", show(value)),
                ));
            }
        }
        let mut valid = self.report(node, at, failures);
        for (i, item) in items.iter().enumerate() {
            if !valid && !self.collect {
                return Ok(false);
            }
            let sub = match r.prefix_items.get(i) {
                Some(&sub) => Some(sub),
                None => r.items,
            };
            if let Some(sub) = sub {
                valid &= self.apply(sub, item, &at.index(i), depth)?;
            }
        }
        if let Some(sub) = r.contains.filter(|_| valid || self.collect) {
            valid &= self.contains(node, r, sub, items, value, at, depth)?;
        }
        Ok(valid)
    }

    #[allow(clippy::too_many_arguments)]
    fn contains(
        &mut self,
        node: &Node,
        r: &Rules,
        sub: usize,
        items: &[Value],
        value: &Value,
        at: &Loc,
        depth: usize,
    ) -> Step {
        let mut matched = 0u64;
        for (i, item) in items.iter().enumerate() {
            if self.quietly(sub, item, &at.index(i), depth)? {
                matched += 1;
            }
        }
        let mut failures = Vec::new();
        let min = r.min_contains.unwrap_or(1);
        if matched < min {
            let (keyword, message) = match r.min_contains {
                None => (
                    "contains",
                    format!("None of {} are valid under the given schema", show(value)),
                ),
                Some(_) => (
                    "minContains",
                    format!("{} contains fewer than {min} matching items", show(value)),
                ),
            };
            failures.push((keyword, message));
        }
        if let Some(max) = r.max_contains.filter(|max| matched > *max) {
            failures.push((
                "maxContains",
                format!("{} contains more than {max} matching items", show(value)),
            ));
        }
        Ok(self.report(node, at, failures))
    }

    fn object_counts(
        &mut self,
        node: &Node,
        r: &Rules,
        map: &Map<String, Value>,
        value: &Value,
        at: &Loc,
    ) -> bool {
        let len = map.len() as u64;
        let mut failures = Vec::new();
        if let Some(min) = r.min_properties.filter(|min| len < *min) {
            let props = plural(min, "property", "properties");
            failures.push((
                "minProperties",
                format!("{} has less than {props}", show(value)),
            ));
        }
        if let Some(max) = r.max_properties.filter(|max| len > *max) {
            let props = plural(max, "property", "properties");
            failures.push((
                "maxProperties",
                format!("{} has more than {props}", show(value)),
            ));
        }
        for name in r.required.iter().filter(|n| !map.contains_key(*n)) {
            failures.push(("required", format!("\"{name}\" is a required property")));
        }
        for (name, needs) in r
            .dependent_required
            .iter()
            .filter(|(n, _)| map.contains_key(n))
        {
            for need in needs.iter().filter(|n| !map.contains_key(*n)) {
                let message =
                    format!("\"{need}\" is a required property when \"{name}\" is present");
                failures.push(("dependentRequired", message));
            }
        }
        self.report(node, at, failures)
    }

    fn object_members(
        &mut self,
        node: &Node,
        r: &Rules,
        map: &Map<String, Value>,
        at: &Loc,
        depth: usize,
    ) -> Step {
        let mut valid = true;
        let mut unexpected = Vec::new();
        for (name, item) in map {
            if !valid && !self.collect {
                return Ok(false);
            }
            let here = at.key(name);
            let per_pattern = 1 + name.len() as u64 / SCANNED_PER_STEP;
            self.spend(r.pattern_properties.len() as u64 * per_pattern)?;
            let named = r
                .properties
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, sub)| *sub);
            let patterned: Vec<usize> = r
                .pattern_properties
                .iter()
                .filter(|(re, _, _)| re.is_match(name))
                .map(|(_, _, sub)| *sub)
                .collect();
            for sub in named.into_iter().chain(patterned.iter().copied()) {
                valid &= self.apply(sub, item, &here, depth)?;
            }
            match r
                .additional_properties
                .filter(|_| named.is_none() && patterned.is_empty())
            {
                Some(sub) if matches!(self.nodes[sub].kind, Kind::Never) => {
                    unexpected.push(name.as_str());
                    valid = false;
                }
                Some(sub) => valid &= self.apply(sub, item, &here, depth)?,
                None => {}
            }
            if let Some(sub) = r.property_names {
                self.spend(name.len() as u64 / SCANNED_PER_STEP)?;
                valid &= self.apply(sub, &Value::String(name.clone()), at, depth)?;
            }
        }
        if !unexpected.is_empty() {
            let listed: Vec<String> = unexpected.iter().map(|n| format!("'{n}'")).collect();
            let verb = if unexpected.len() == 1 { "was" } else { "were" };
            let message = format!(
                "Additional properties are not allowed ({} {verb} unexpected)",
                listed.join(", ")
            );
            self.fail(node, "additionalProperties", at, message);
        }
        Ok(valid)
    }
}

/// Whether `x` (the number `n`) is a multiple of `m`: exactly when both are
/// whole numbers, and otherwise whether a whole multiple of `m` lands on `x`
/// to within the rounding of the larger of the two.
fn multiple(n: &serde_json::Number, x: f64, m: f64) -> bool {
    if m.fract() == 0.0 && m.abs() < 1.0e38 {
        match value::exact_integer(n) {
            Some(i) => return i % (m as i128) == 0,
            None if x.fract() != 0.0 => return false,
            None => {}
        }
    }
    let q = (x / m).round();
    q.is_finite() && (q * m - x).abs() <= f64::EPSILON * x.abs().max(m.abs())
}
