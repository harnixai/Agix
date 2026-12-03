//! JSON Schema validation over the subset the engine supports
//! (`docs/json_schema.md`), for the schemas hosts, plugins and MCP servers
//! hand in: host tool inputs, structured output, elicitation forms, plugin
//! functions and scripts' `agix.json.validate`.
//!
//! A schema that uses a validating keyword outside the subset is refused
//! when it is compiled, never half-checked; keywords the specification does
//! not define are annotations, as the specification has it. References
//! resolve only inside the schema. Validating is bounded: past
//! [`MAX_APPLICATIONS`] subschema applications or [`MAX_DEPTH`] nested ones
//! it stops with [`TooComplex`].

mod compile;
mod format;
mod pattern;
mod validate;
mod value;

use serde_json::Value;

pub use compile::SchemaError;
pub use validate::{TooComplex, ValidationError};

/// How many times validating one value may apply a subschema to a part of it.
pub const MAX_APPLICATIONS: u64 = 1_000_000;

/// How deeply subschema applications may nest.
pub const MAX_DEPTH: usize = 512;

/// The most errors one validation reports.
pub const MAX_ERRORS: usize = 100;

/// How a schema is compiled.
#[derive(Clone, Debug, Default)]
pub struct Options {
    formats: bool,
}

impl Options {
    /// Check `format` for the formats the subset names; otherwise, and for
    /// every other format, it is an annotation.
    pub fn validate_formats(mut self, on: bool) -> Self {
        self.formats = on;
        self
    }
}

/// A compiled schema.
#[derive(Debug)]
pub struct Schema {
    nodes: Vec<compile::Node>,
    root: usize,
}

impl Schema {
    pub fn compile(schema: &Value) -> Result<Self, SchemaError> {
        Self::compile_with(schema, &Options::default())
    }

    pub fn compile_with(schema: &Value, options: &Options) -> Result<Self, SchemaError> {
        let (nodes, root) = compile::compile(schema, options)?;
        Ok(Self { nodes, root })
    }

    /// Whether `value` is valid; a value too costly to check is not.
    pub fn is_valid(&self, value: &Value) -> bool {
        validate::run(self, value, false).is_ok_and(|errors| errors.is_empty())
    }

    /// What is wrong with `value`, at most [`MAX_ERRORS`]; a value too
    /// costly to check gets one error saying so.
    pub fn errors(&self, value: &Value) -> Vec<ValidationError> {
        self.validate(value).unwrap_or_else(|e| {
            vec![ValidationError {
                instance_path: String::new(),
                schema_path: String::new(),
                message: e.to_string(),
            }]
        })
    }

    /// What is wrong with `value`, at most [`MAX_ERRORS`].
    pub fn validate(&self, value: &Value) -> Result<Vec<ValidationError>, TooComplex> {
        validate::run(self, value, true)
    }
}

/// Each error as one line: the value's location, when not the root, then
/// what is wrong there.
pub fn describe(errors: &[ValidationError]) -> Vec<String> {
    errors
        .iter()
        .map(|e| match e.instance_path.as_str() {
            "" => e.message.clone(),
            at => format!("{at}: {}", e.message),
        })
        .collect()
}
