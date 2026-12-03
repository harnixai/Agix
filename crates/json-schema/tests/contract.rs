//! What the subset promises past agreeing with `jsonschema`: refusals at
//! compile time, the shape of errors, and the bounds on validating.

use json_schema::{describe, Schema, SchemaError, TooComplex, MAX_ERRORS};
use serde_json::{json, Value};

#[test]
fn a_validating_keyword_outside_the_subset_is_refused_by_name() {
    for keyword in [
        "unevaluatedProperties",
        "unevaluatedItems",
        "dependentSchemas",
        "$dynamicRef",
        "$recursiveRef",
    ] {
        let schema = json!({"properties": {"a": {keyword: false}}});
        match Schema::compile(&schema) {
            Err(SchemaError::Unsupported { keyword: k, at }) => {
                assert_eq!(k, keyword);
                assert_eq!(at, "/properties/a");
            }
            other => panic!("{keyword}: {other:?}"),
        }
    }
    let draft7 = json!({"dependencies": {"a": {"required": ["b"]}}});
    assert!(matches!(
        Schema::compile(&draft7),
        Err(SchemaError::Unsupported { .. })
    ));
    let listed = Schema::compile(&json!({"dependencies": {"a": ["b"]}})).unwrap();
    assert!(!listed.is_valid(&json!({"a": 1})));
    assert!(listed.is_valid(&json!({"a": 1, "b": 2})));
}

#[test]
fn a_reference_leaving_the_schema_is_refused_and_nothing_is_fetched() {
    for reference in [
        "https://example.com/s.json",
        "other.json#/x",
        "file:///etc/passwd",
    ] {
        let refused = Schema::compile(&json!({"$ref": reference})).unwrap_err();
        assert!(
            matches!(refused, SchemaError::ExternalRef { .. }),
            "{refused}"
        );
        assert!(
            refused.to_string().contains("nothing is fetched"),
            "{refused}"
        );
    }
    let by_id = json!({
        "$id": "https://example.com/root.json",
        "$defs": {"s": {"$id": "https://example.com/s.json", "type": "string"}},
        "properties": {"a": {"$ref": "https://example.com/s.json"}, "b": {"$ref": "s.json"}}
    });
    let schema = Schema::compile(&by_id).unwrap();
    assert!(schema.is_valid(&json!({"a": "x", "b": "y"})));
    assert!(!schema.is_valid(&json!({"a": 1})));
}

#[test]
fn a_malformed_schema_is_refused_where_it_is_wrong() {
    for (schema, at) in [
        (json!({"type": "text"}), "/type"),
        (
            json!({"properties": {"a": {"minLength": -1}}}),
            "/properties/a/minLength",
        ),
        (json!({"required": "a"}), "/required"),
        (json!({"anyOf": []}), "/anyOf"),
        (json!({"pattern": "("}), "/pattern"),
        (json!({"pattern": "a(?=b)"}), "/pattern"),
        (json!({"items": 3}), "/items"),
        (json!({"$ref": "#/$defs/missing"}), ""),
        (json!({"$ref": "#nowhere"}), ""),
    ] {
        match Schema::compile(&schema) {
            Err(SchemaError::Invalid { at: found, .. }) => assert_eq!(found, at, "{schema}"),
            other => panic!("{schema}: {other:?}"),
        }
    }
}

#[test]
fn errors_name_where_in_the_value_and_which_keyword() {
    let schema = Schema::compile(&json!({
        "type": "object",
        "properties": {
            "name": {"type": "string", "minLength": 2},
            "tags": {"type": "array", "items": {"enum": ["a", "b"]}}
        },
        "required": ["name", "id"],
        "additionalProperties": false
    }))
    .unwrap();
    let errors = schema.errors(&json!({"name": "x", "tags": ["a", "c"], "extra": 1}));
    let seen: Vec<(&str, &str)> = errors
        .iter()
        .map(|e| (e.instance_path.as_str(), e.schema_path.as_str()))
        .collect();
    assert!(seen.contains(&("", "/required")), "{seen:?}");
    assert!(
        seen.contains(&("/name", "/properties/name/minLength")),
        "{seen:?}"
    );
    assert!(
        seen.contains(&("/tags/1", "/properties/tags/items/enum")),
        "{seen:?}"
    );
    assert!(seen.contains(&("", "/additionalProperties")), "{seen:?}");
    let lines = describe(&errors);
    assert!(
        lines.contains(&"\"id\" is a required property".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"/name: \"x\" is shorter than 2 characters".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(
            &"Additional properties are not allowed ('extra' was unexpected)".to_string()
        ),
        "{lines:?}"
    );
}

#[test]
fn a_long_value_is_cut_short_in_a_message() {
    let schema = Schema::compile(&json!({"type": "integer"})).unwrap();
    let message = &schema.errors(&json!("x".repeat(5000)))[0].message;
    assert!(message.len() < 300, "{message}");
    assert!(message.contains('…'));
}

#[test]
fn errors_stop_at_the_cap() {
    let schema = Schema::compile(&json!({"items": {"type": "string"}})).unwrap();
    let many: Value = (0..1000).collect::<Vec<i32>>().into();
    assert_eq!(schema.errors(&many).len(), MAX_ERRORS);
}

#[test]
fn a_reference_cycle_that_never_descends_is_too_complex_not_a_crash() {
    for schema in [
        json!({"$ref": "#"}),
        json!({"$defs": {"a": {"$ref": "#/$defs/b"}, "b": {"allOf": [{"$ref": "#/$defs/a"}]}}, "$ref": "#/$defs/a"}),
    ] {
        let compiled = Schema::compile(&schema).unwrap();
        assert_eq!(compiled.validate(&json!(1)), Err(TooComplex), "{schema}");
        assert!(!compiled.is_valid(&json!(1)));
        assert_eq!(compiled.errors(&json!(1)).len(), 1);
    }
}

#[test]
fn branches_that_multiply_are_stopped_by_the_budget() {
    let branch = |needs: &str| {
        json!({"type": "object", "properties": {"a": {"$ref": "#/$defs/t"}},
               "allOf": [{"required": [needs]}]})
    };
    let schema = Schema::compile(&json!({
        "$defs": {"t": {"anyOf": [branch("z"), branch("y"), {"properties": {"a": {"$ref": "#/$defs/t"}}}]}},
        "$ref": "#/$defs/t"
    }))
    .unwrap();
    let mut value = json!({});
    for _ in 0..40 {
        value = json!({"a": value});
    }
    assert_eq!(schema.validate(&value), Err(TooComplex));
}

#[test]
fn a_deep_schema_is_refused_rather_than_overflowing() {
    let mut schema = json!({"type": "string"});
    for _ in 0..1000 {
        schema = json!({"not": schema});
    }
    assert!(matches!(
        Schema::compile(&schema),
        Err(SchemaError::Invalid { .. })
    ));
}

#[test]
fn draft_4_boolean_bounds_and_legacy_tuples_are_read() {
    let schema = Schema::compile(&json!({"minimum": 1, "exclusiveMinimum": true})).unwrap();
    assert!(!schema.is_valid(&json!(1)));
    assert!(schema.is_valid(&json!(1.5)));
    let tuple =
        Schema::compile(&json!({"items": [{"type": "string"}], "additionalItems": false})).unwrap();
    assert!(tuple.is_valid(&json!(["a"])));
    assert!(!tuple.is_valid(&json!(["a", 1])));
    assert!(!tuple.is_valid(&json!([1])));
}

#[test]
fn a_deep_value_under_a_recursive_schema_is_bounded() {
    let schema = Schema::compile(&json!({"properties": {"a": {"$ref": "#"}}})).unwrap();
    let mut value = json!(1);
    for _ in 0..1000 {
        value = json!({"a": value});
    }
    assert_eq!(schema.validate(&value), Err(TooComplex));
    let mut shallow = json!(1);
    for _ in 0..100 {
        shallow = json!({"a": shallow});
    }
    assert_eq!(schema.validate(&shallow), Ok(Vec::new()));
}
