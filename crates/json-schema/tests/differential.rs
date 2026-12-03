//! Within the subset, the engine's validator decides as the `jsonschema`
//! crate does: every schema below against every value below.

use json_schema::{Options, Schema};
use serde_json::{json, Value};

fn schemas() -> Vec<Value> {
    vec![
        json!(true),
        json!(false),
        json!({}),
        json!({"type": "string"}),
        json!({"type": ["string", "null"]}),
        json!({"type": "integer"}),
        json!({"type": "number", "minimum": 1, "maximum": 10}),
        json!({"type": "number", "exclusiveMinimum": 1, "exclusiveMaximum": 10}),
        json!({"multipleOf": 3}),
        json!({"multipleOf": 0.1}),
        json!({"minLength": 2, "maxLength": 3}),
        json!({"pattern": "^[a-z]+\\d$"}),
        json!({"pattern": "b"}),
        json!({"enum": [1, "a", null, [1, 2], {"k": true}]}),
        json!({"const": {"a": [1, 2.0]}}),
        json!({"type": "array", "items": {"type": "integer"}, "minItems": 1, "maxItems": 3}),
        json!({"prefixItems": [{"type": "string"}, {"type": "integer"}], "items": false}),
        json!({"uniqueItems": true}),
        json!({"contains": {"type": "string"}}),
        json!({"contains": {"type": "integer"}, "minContains": 2, "maxContains": 3}),
        json!({
            "type": "object",
            "properties": {"a": {"type": "string"}, "b": {"type": "integer"}},
            "required": ["a"],
            "additionalProperties": false
        }),
        json!({"patternProperties": {"^x-": {"type": "string"}}, "additionalProperties": {"type": "integer"}}),
        json!({"propertyNames": {"maxLength": 1}}),
        json!({"minProperties": 1, "maxProperties": 2}),
        json!({"dependentRequired": {"a": ["b"]}}),
        json!({"allOf": [{"type": "number"}, {"minimum": 2}]}),
        json!({"anyOf": [{"type": "string"}, {"type": "integer"}]}),
        json!({"oneOf": [{"type": "number"}, {"type": "integer"}]}),
        json!({"not": {"type": "string"}}),
        json!({"if": {"type": "integer"}, "then": {"minimum": 5}, "else": {"type": "string"}}),
        json!({
            "$defs": {"node": {"type": "object", "properties": {
                "v": {"type": "integer"},
                "kids": {"type": "array", "items": {"$ref": "#/$defs/node"}}
            }, "required": ["v"]}},
            "$ref": "#/$defs/node"
        }),
        json!({"definitions": {"s": {"type": "string"}}, "items": {"$ref": "#/definitions/s"}}),
        json!({"$defs": {"n": {"$anchor": "num", "type": "number"}}, "properties": {"a": {"$ref": "#num"}}}),
        json!({"properties": {"a~b": {"type": "string"}, "c/d": {"type": "integer"}},
               "items": {"$ref": "#/properties/a~0b"}}),
        json!({"title": "annotations only", "description": "x", "default": 1, "examples": [1],
               "nullable": true, "x-vendor": {"type": "string"}}),
    ]
}

fn values() -> Vec<Value> {
    vec![
        json!(null),
        json!(true),
        json!(0),
        json!(1),
        json!(1.0),
        json!(2.5),
        json!(3),
        json!(6),
        json!(0.3),
        json!(10),
        json!(11),
        json!(-7),
        json!(""),
        json!("a"),
        json!("ab"),
        json!("abc"),
        json!("abcd"),
        json!("ab1"),
        json!("x"),
        json!([]),
        json!([1]),
        json!([1, 2]),
        json!([1, 1.0]),
        json!(["a", 2]),
        json!(["a", 2, 3]),
        json!([1, 2, 3, 4]),
        json!(["a", "b"]),
        json!([{"k": true}, {"k": true}]),
        json!({}),
        json!({"a": "x"}),
        json!({"a": "x", "b": 1}),
        json!({"a": "x", "c": 1}),
        json!({"a": 1}),
        json!({"b": 1}),
        json!({"x-a": "s", "n": 1}),
        json!({"x-a": 1}),
        json!({"ab": 1}),
        json!({"a": [1, 2.0]}),
        json!({"v": 1, "kids": [{"v": 2, "kids": []}, {"v": 3}]}),
        json!({"v": 1, "kids": [{"kids": []}]}),
        json!({"a~b": "s", "c/d": 2}),
    ]
}

#[test]
fn every_schema_decides_every_value_as_jsonschema_does() {
    let mut disagreements = Vec::new();
    let mut compared = 0;
    for schema in schemas() {
        let ours = Schema::compile(&schema).unwrap_or_else(|e| panic!("{schema}: {e}"));
        let theirs = jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("{schema}: {e}"));
        for value in values() {
            compared += 1;
            let (a, b) = (ours.is_valid(&value), theirs.is_valid(&value));
            if a != b {
                disagreements.push(format!("{schema} on {value}: ours {a}, jsonschema {b}"));
            }
            assert_eq!(a, ours.errors(&value).is_empty(), "{schema} on {value}");
        }
    }
    assert!(compared > 1000);
    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
}

#[test]
fn the_checked_formats_decide_as_jsonschema_does() {
    let cases = [
        (
            "date-time",
            vec![
                "2026-12-02T10:20:30Z",
                "2026-12-02T10:20:30.123+08:00",
                "2026-12-02",
                "x",
            ],
        ),
        (
            "date",
            vec!["2024-02-29", "2023-02-29", "2026-12-31", "26-12-31"],
        ),
        (
            "time",
            vec!["10:20:30Z", "10:20:30+01:00", "25:00:00Z", "10:20"],
        ),
        ("email", vec!["a@example.com", "a.b@c.d", "no-at", "@x.com"]),
        (
            "uri",
            vec![
                "https://example.com/x?y#z",
                "mailto:a@b.c",
                "relative/path",
                "http://a b",
            ],
        ),
        (
            "uuid",
            vec![
                "123e4567-e89b-12d3-a456-426614174000",
                "123e4567-e89b-12d3-a456-42661417400",
                "zz",
            ],
        ),
        ("ipv4", vec!["10.0.0.1", "256.1.1.1", "1.1.1"]),
        ("ipv6", vec!["::1", "fe80::1", "12345::", "1.1.1.1"]),
    ];
    for (format, strings) in cases {
        let schema = json!({"format": format});
        let ours =
            Schema::compile_with(&schema, &Options::default().validate_formats(true)).unwrap();
        let theirs = jsonschema::options()
            .should_validate_formats(true)
            .build(&schema)
            .unwrap();
        for s in strings {
            let value = json!(s);
            assert_eq!(
                ours.is_valid(&value),
                theirs.is_valid(&value),
                "{format} on {s}"
            );
        }
        assert!(Schema::compile(&schema)
            .unwrap()
            .is_valid(&json!("not checked")));
    }
}
