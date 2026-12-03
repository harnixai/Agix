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

#[test]
fn a_format_check_never_panics_on_multibyte_text() {
    let formats = [
        "date-time",
        "date",
        "time",
        "email",
        "uri",
        "uuid",
        "ipv4",
        "ipv6",
    ];
    let base = "2020-01-01T12:34:56Z";
    for format in formats {
        let schema = Schema::compile_with(
            &json!({"format": format}),
            &json_schema::Options::default().validate_formats(true),
        )
        .unwrap();
        for at in 0..=base.len() {
            for odd in ["é", "中", "😀"] {
                let mut text = base.to_string();
                text.insert_str(at, odd);
                let _ = schema.is_valid(&json!(text));
                text.truncate(at);
                text.push_str(odd);
                let _ = schema.is_valid(&json!(text));
            }
        }
    }
}

#[test]
fn multiple_of_holds_for_large_values() {
    let cents = Schema::compile(&json!({"multipleOf": 0.01})).unwrap();
    assert!(!cents.is_valid(&json!(10000000.005)));
    assert!(!cents.is_valid(&json!(100000000.001)));
    assert!(cents.is_valid(&json!(10000000.01)));
    assert!(cents.is_valid(&json!(0.07)));
    let whole = Schema::compile(&json!({"multipleOf": 1})).unwrap();
    assert!(!whole.is_valid(&json!(10000000000.5)));
    assert!(whole.is_valid(&json!(10000000000.0)));
}

#[test]
fn unique_items_takes_a_long_array_of_distinct_values() {
    let schema = Schema::compile(&json!({"uniqueItems": true})).unwrap();
    let distinct: Vec<i64> = (0..20_000).collect();
    assert_eq!(schema.validate(&json!(distinct)), Ok(Vec::new()));
    let mut repeated: Vec<Value> = (0..20_000).map(|i| json!(i)).collect();
    repeated.push(json!(17.0));
    assert!(!schema.is_valid(&Value::Array(repeated)));
    let objects = json!([{"a": 1, "b": [1, 2]}, {"b": [1, 2.0], "a": 1.0}]);
    assert!(!schema.is_valid(&objects));
}

#[test]
fn a_fragment_reference_resolves_within_its_own_resource() {
    let schema = Schema::compile(&json!({
        "$defs": {
            "c": {"type": "integer"},
            "b": {
                "$id": "https://example.com/b.json",
                "properties": {"p": {"$ref": "#/$defs/c"}},
                "$defs": {"c": {"type": "string"}}
            }
        },
        "$ref": "#/$defs/b"
    }))
    .unwrap();
    assert!(schema.is_valid(&json!({"p": "str"})));
    assert!(!schema.is_valid(&json!({"p": 1})));
}

/// Five levels of ten-way `anyOf`, each branch a reference to the level
/// below, over `leaf`: 100,000 applications of it.
fn fanned_out(leaf: Value) -> Value {
    let mut defs = serde_json::Map::new();
    defs.insert("l0".into(), leaf);
    for level in 1..=5 {
        let below = json!({"$ref": format!("#/$defs/l{}", level - 1)});
        defs.insert(format!("l{level}"), json!({"anyOf": vec![below; 10]}));
    }
    json!({"$defs": defs, "$ref": "#/$defs/l5"})
}

#[test]
fn scanning_large_values_spends_the_budget() {
    let pattern = Schema::compile(&fanned_out(json!({"pattern": "^nothing$"}))).unwrap();
    assert_eq!(
        pattern.validate(&json!("x".repeat(1 << 20))),
        Err(TooComplex)
    );

    let options: Vec<i64> = (0..10_000).collect();
    let listed = Schema::compile(&fanned_out(json!({"enum": options}))).unwrap();
    assert_eq!(listed.validate(&json!(-1)), Err(TooComplex));
}

#[test]
fn ecma_patterns_mean_what_they_say_or_are_refused() {
    let and = Schema::compile(&json!({"pattern": "^[a&&b]$"})).unwrap();
    assert!(and.is_valid(&json!("&")) && and.is_valid(&json!("a")));
    let dot = Schema::compile(&json!({"pattern": "^.$"})).unwrap();
    assert!(!dot.is_valid(&json!("\r")));
    let not_digit = Schema::compile(&json!({"pattern": "^[\\D]$"})).unwrap();
    assert!(!not_digit.is_valid(&json!("٣")) || !not_digit.is_valid(&json!("3")));
    assert!(!not_digit.is_valid(&json!("3")));
    assert!(Schema::compile(&json!({"pattern": "(?i)abc"})).is_err());
}

#[test]
fn ordinary_records_with_small_enums_are_not_too_complex() {
    let schema = Schema::compile(&json!({"items": {"properties": {
        "a": {"enum": (0..23).collect::<Vec<i32>>()},
        "b": {"enum": (0..23).collect::<Vec<i32>>()},
        "c": {"enum": (0..23).collect::<Vec<i32>>()}
    }}}))
    .unwrap();
    let records: Vec<Value> = (0..20_000)
        .map(|i| json!({"a": i % 23, "b": 22, "c": 0}))
        .collect();
    assert_eq!(schema.validate(&Value::Array(records)), Ok(Vec::new()));
}

#[test]
fn comparing_large_values_spends_the_budget() {
    let long = "x".repeat(100_000);
    let mut other = long.clone();
    other.push('y');
    let constant = Schema::compile(&fanned_out(json!({"const": long}))).unwrap();
    assert_eq!(constant.validate(&json!(other)), Err(TooComplex));
    let unique = Schema::compile(&fanned_out(json!({"uniqueItems": true, "minItems": 3}))).unwrap();
    assert_eq!(unique.validate(&json!([long, other])), Err(TooComplex));
}

#[test]
fn a_hash_id_names_a_location_and_starts_no_resource() {
    let schema = Schema::compile(&json!({
        "definitions": {
            "a": {"$id": "#a", "properties": {"p": {"$ref": "#/definitions/b"}}},
            "b": {"type": "string"}
        },
        "properties": {"via_name": {"$ref": "#a"}},
        "$ref": "#/definitions/a"
    }))
    .unwrap();
    assert!(schema.is_valid(&json!({"p": "s", "via_name": {"p": "t"}})));
    assert!(!schema.is_valid(&json!({"p": 1})));
}

#[test]
fn whole_numbers_past_i64_are_judged_exactly() {
    let two = Schema::compile(&json!({"multipleOf": 2})).unwrap();
    assert!(!two.is_valid(&json!(18446744073709551615u64)));
    assert!(two.is_valid(&json!(18446744073709551614u64)));
    let three = Schema::compile(&json!({"multipleOf": 3})).unwrap();
    assert!(!three.is_valid(&serde_json::from_str::<Value>("1.00000000000000016e17").unwrap()));
    let big = serde_json::from_str::<Value>("[9007199254740993, 9007199254740992.0]").unwrap();
    let unique = Schema::compile(&json!({"uniqueItems": true})).unwrap();
    let listed = Schema::compile(&json!({"enum": [9007199254740993u64]})).unwrap();
    assert!(unique.is_valid(&big));
    assert!(!listed.is_valid(&big[1]));
}

#[test]
fn a_dash_after_a_dash_in_a_class_is_a_range_end() {
    let schema = Schema::compile(&json!({"pattern": "^[+--]$"})).unwrap();
    for c in ["+", ",", "-"] {
        assert!(schema.is_valid(&json!(c)), "{c}");
    }
    assert!(!schema.is_valid(&json!("a")));
}

#[test]
fn whole_floats_past_i128_still_divide() {
    let two = Schema::compile(&json!({"multipleOf": 2})).unwrap();
    assert!(two.is_valid(&json!(1e300)));
    assert!(!two.is_valid(&json!(2.5)));
}

#[test]
fn a_dash_opening_a_class_starts_a_range() {
    let schema = Schema::compile(&json!({"pattern": "^[--a]$"})).unwrap();
    for c in ["-", "0", "A", "a"] {
        assert!(schema.is_valid(&json!(c)), "{c}");
    }
    assert!(!schema.is_valid(&json!("b")));
}

#[test]
fn a_message_shows_little_of_a_huge_schema_value() {
    let schema = Schema::compile(&json!({"const": "y".repeat(1 << 20)})).unwrap();
    let errors = schema.errors(&json!("x"));
    assert!(
        errors[0].message.chars().count() < 200,
        "{}",
        errors[0].message
    );
    let listed = Schema::compile(&json!({"enum": ["z".repeat(1 << 20), 1, 2]})).unwrap();
    assert!(listed.errors(&json!("x"))[0].message.chars().count() < 300);
}

#[test]
fn a_huge_property_name_spends_the_budget() {
    let schema =
        Schema::compile(&fanned_out(json!({"propertyNames": {"type": "number"}}))).unwrap();
    let mut value = serde_json::Map::new();
    value.insert("k".repeat(1 << 20), json!(1));
    assert_eq!(schema.validate(&Value::Object(value)), Err(TooComplex));
    let shown = Schema::compile(&json!({"type": "number"})).unwrap();
    let mut keyed = serde_json::Map::new();
    keyed.insert("k".repeat(1 << 20), json!(1));
    assert!(
        shown.errors(&Value::Object(keyed))[0]
            .message
            .chars()
            .count()
            < 200
    );
}
