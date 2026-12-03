//! `agix.json.validate`: JSON Schema through the engine's validator
//! (`agix-json-schema`, the subset in `docs/json_schema.md`), formats
//! checked, every reference outside the schema refused rather than fetched,
//! and validating bounded: the validator is native code, which no script
//! time limit interrupts, so a schema whose cost explodes stops with
//! `json.too_complex` instead of holding the thread.

use ::json_schema::{Options, Schema, SchemaError, MAX_APPLICATIONS, MAX_DEPTH};
use serde_json::{json, Value};

use crate::Failure;

pub(crate) fn validate(schema: &Value, value: &Value) -> Result<Value, Failure> {
    let options = Options::default().validate_formats(true);
    let compiled = Schema::compile_with(schema, &options).map_err(|e| match e {
        SchemaError::ExternalRef { .. } => Failure::new("json.external_ref", e.to_string()),
        _ => Failure::new("json.schema", format!("the schema is not valid: {e}")),
    })?;
    let errors = compiled.validate(value).map_err(|_| {
        Failure::new(
            "json.too_complex",
            format!(
                "validating this would apply the schema's parts more than {} times or nest them \
                 deeper than {MAX_DEPTH}; a recursive schema with branches that recurse on the \
                 same part of the value grows this exponentially",
                group(MAX_APPLICATIONS)
            ),
        )
    })?;
    let errors: Vec<Value> = errors
        .iter()
        .map(|e| {
            json!({
                "instancePath": e.instance_path,
                "schemaPath": e.schema_path,
                "message": e.message,
            })
        })
        .collect();
    Ok(json!({ "valid": errors.is_empty(), "errors": errors }))
}

fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
