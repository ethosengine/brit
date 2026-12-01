use std::{collections::HashMap, process::Command};

use gix_testtools::TestResult;
use regex::Regex;
use serde_json::{Map, Value};

const SCHEMA_BYTES: &[u8] = include_bytes!("fixtures/sdk/producer-declaration.schema.json");
const SCHEMA_SHA256: &str = "34ddd66772b23c7f74a25aad0f69a8a0d336e182b6b2938dd4cfdf7cabc733e6";

#[test]
fn claims_json_conforms_to_the_sdk_schema() -> TestResult {
    let mut hasher = gix::hash::hasher(gix::hash::Kind::Sha256);
    hasher.update(SCHEMA_BYTES);
    assert_eq!(
        hasher.try_finalize()?.to_string(),
        SCHEMA_SHA256,
        "the SDK schema bytes must match the pinned SHA-256"
    );
    let schema = serde_json::from_slice(SCHEMA_BYTES)?;
    let validator = Validator::new(&schema);

    let dir = tempfile::tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_brit"));
    let output = gix_testtools::configure_git_environment(&mut command, dir.path())
        .current_dir(dir.path())
        .args(["feedback", "claims", "--json"])
        .output()?;
    assert!(
        output.status.success(),
        "brit feedback claims --json exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let declaration: Value = serde_json::from_slice(&output.stdout)?;
    validator
        .validate(&declaration)
        .unwrap_or_else(|error| panic!("feedback claims output violates the SDK schema: {error}"));
    assert!(declaration["cures"].is_array(), "cures must be serialized as an array");

    let mutations: [(&str, &str, Option<Value>); 4] = [
        ("additionalProperties", "extra", Some(Value::Null)),
        ("pattern", "id", Some(Value::from("INVALID"))),
        ("required", "asserts", None),
        ("type", "weight", Some(Value::from("heavy"))),
    ];
    for (keyword, field, value) in mutations {
        let mut invalid = declaration.clone();
        let claim = invalid["claims"][0]
            .as_object_mut()
            .expect("an exported claim is needed for the validator self-checks");
        if let Some(value) = value {
            claim.insert(field.into(), value);
        } else {
            claim.remove(field);
        }
        let error = validator
            .validate(&invalid)
            .expect_err("each mutated claim must be rejected");
        assert!(
            error.contains(&format!("{keyword} at $.claims[0]")),
            "mutating {field} should violate {keyword}, got {error}"
        );
    }
    Ok(())
}

#[test]
#[should_panic(expected = "unsupported schema keyword: minItems")]
fn refuses_unknown_keywords_in_unused_definitions() {
    let mut schema: Value = serde_json::from_slice(SCHEMA_BYTES).expect("the vendored schema is JSON");
    schema["$defs"]["cure"]["properties"]["cite"]["minItems"] = Value::from(1);
    Validator::new(&schema);
}

/// Interprets the Draft 2020-12 subset used by the frozen producer-declaration schema.
struct Validator<'a> {
    root: &'a Value,
    patterns: HashMap<&'a str, Regex>,
}

impl<'a> Validator<'a> {
    fn new(root: &'a Value) -> Self {
        assert_eq!(
            root["$schema"].as_str(),
            Some("https://json-schema.org/draft/2020-12/schema"),
            "the validator implements a subset of Draft 2020-12"
        );
        let mut validator = Self {
            root,
            patterns: HashMap::new(),
        };
        validator.inspect(root);
        validator
    }

    fn inspect(&mut self, schema: &'a Value) {
        for (keyword, rule) in schema_object(schema) {
            match keyword.as_str() {
                "$defs" | "properties" => {
                    for child in schema_object(rule).values() {
                        self.inspect(child);
                    }
                }
                "items" => self.inspect(rule),
                "$ref" => {
                    schema_object(self.resolve(rule));
                }
                "type" => assert!(
                    match rule {
                        Value::Array(types) => !types.is_empty() && types.iter().all(supported_type),
                        _ => supported_type(rule),
                    },
                    "unsupported schema type: {rule}"
                ),
                "pattern" => {
                    let pattern = rule.as_str().expect("pattern must be a string");
                    // Match ECMAScript's ASCII digits and whitespace in the frozen patterns.
                    let rust_pattern = pattern.replace(r"\d", "[0-9]").replace(
                        r"\s",
                        r"[\t-\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]",
                    );
                    let regex = Regex::new(&rust_pattern)
                        .unwrap_or_else(|error| panic!("unsupported schema pattern {pattern:?}: {error}"));
                    self.patterns.insert(pattern, regex);
                }
                "additionalProperties" => assert!(rule.is_boolean(), "additionalProperties must be boolean"),
                "required" | "enum" => assert!(
                    rule.as_array()
                        .is_some_and(|values| values.iter().all(Value::is_string)),
                    "{keyword} must be an array of strings"
                ),
                "minLength" | "maxLength" => assert!(rule.is_u64(), "{keyword} must be a nonnegative integer"),
                "minimum" | "maximum" => assert!(rule.is_number(), "{keyword} must be numeric"),
                "$schema" | "$id" | "$comment" | "title" | "description" => {}
                _ => panic!("unsupported schema keyword: {keyword}"),
            }
        }
    }

    fn resolve(&self, rule: &Value) -> &'a Value {
        let reference = rule.as_str().expect("$ref must be a string");
        let name = reference
            .strip_prefix("#/$defs/")
            .filter(|name| !name.contains(['/', '~', '%']))
            .unwrap_or_else(|| panic!("unsupported schema $ref: {reference}"));
        self.root["$defs"]
            .get(name)
            .unwrap_or_else(|| panic!("unresolved schema $ref: {reference}"))
    }

    fn validate(&self, instance: &Value) -> Result<(), String> {
        self.check(self.root, instance, "$")
    }

    fn check(&self, schema: &Value, instance: &Value, path: &str) -> Result<(), String> {
        for (keyword, rule) in schema_object(schema) {
            let valid = match keyword.as_str() {
                "$ref" => {
                    self.check(self.resolve(rule), instance, path)?;
                    true
                }
                "type" => match rule {
                    Value::Array(types) => types.iter().any(|kind| matches_type(instance, kind)),
                    _ => matches_type(instance, rule),
                },
                "required" => instance.as_object().is_none_or(|object| {
                    schema_array(rule)
                        .iter()
                        .all(|field| object.contains_key(schema_string(field)))
                }),
                "properties" => {
                    for (field, child) in schema_object(rule) {
                        if let Some(value) = instance.get(field) {
                            self.check(child, value, &format!("{path}.{field}"))?;
                        }
                    }
                    true
                }
                "additionalProperties" => {
                    rule == &Value::Bool(true)
                        || instance
                            .as_object()
                            .is_none_or(|object| object.keys().all(|field| schema["properties"].get(field).is_some()))
                }
                "items" => {
                    if let Some(array) = instance.as_array() {
                        for (index, value) in array.iter().enumerate() {
                            self.check(rule, value, &format!("{path}[{index}]"))?;
                        }
                    }
                    true
                }
                "pattern" => instance
                    .as_str()
                    .is_none_or(|value| self.patterns[schema_string(rule)].is_match(value)),
                "minLength" => instance
                    .as_str()
                    .is_none_or(|value| value.chars().count() as u64 >= schema_length(rule)),
                "maxLength" => instance
                    .as_str()
                    .is_none_or(|value| value.chars().count() as u64 <= schema_length(rule)),
                "enum" => schema_array(rule).contains(instance),
                "minimum" => instance.as_f64().is_none_or(|value| value >= schema_number(rule)),
                "maximum" => instance.as_f64().is_none_or(|value| value <= schema_number(rule)),
                "$defs" | "$schema" | "$id" | "$comment" | "title" | "description" => true,
                _ => panic!("unsupported schema keyword: {keyword}"),
            };
            if !valid {
                return Err(format!("{keyword} at {path} (schema value {rule})"));
            }
        }
        Ok(())
    }
}

fn supported_type(kind: &Value) -> bool {
    matches!(kind.as_str(), Some("object" | "array" | "string" | "integer" | "null"))
}

fn matches_type(instance: &Value, kind: &Value) -> bool {
    match schema_string(kind) {
        "object" => instance.is_object(),
        "array" => instance.is_array(),
        "string" => instance.is_string(),
        "integer" => instance.as_f64().is_some_and(|number| number.fract() == 0.0),
        "null" => instance.is_null(),
        _ => panic!("unsupported schema type: {kind}"),
    }
}

fn schema_object(schema: &Value) -> &Map<String, Value> {
    schema.as_object().expect("the schema uses object-form subschemas")
}

fn schema_array(rule: &Value) -> &[Value] {
    rule.as_array().expect("validated schema array")
}

fn schema_string(rule: &Value) -> &str {
    rule.as_str().expect("validated schema string")
}

fn schema_length(rule: &Value) -> u64 {
    rule.as_u64().expect("validated schema length")
}

fn schema_number(rule: &Value) -> f64 {
    rule.as_f64().expect("validated schema number")
}
