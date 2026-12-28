use super::*;
use crate::standalone::contract_elements;

/// The walk that decides what needs evidence and the one here agree on the
/// pointers of the elements that carry data.
#[test]
fn every_element_with_data_is_reviewed() {
    let text = r##"
paths:
  /a~b/{id}:
    get:
      parameters: [{name: id, in: path, schema: {type: string}}]
      requestBody: {content: {a/b: {schema: {type: array, items: {properties: {x: {}}}}}}}
      responses:
        "200":
          headers: {X-A: {schema: {type: object, properties: {y: {items: {}}}}}}
          content: {a/b: {schema: {properties: {z/z: {properties: {w: {}}}}}}}
x-static-fallback:
  method: GET
  path: /*
  responses: {"200": {content: {a/b: {schema: {properties: {f: {}}}}}}}
components: {schemas: {S: {properties: {p: {type: array, items: {type: string}}}}, T: {type: string}}}
"##;
    let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).expect("yaml");
    let contract = serde_json::to_value(&yaml).expect("json");
    let found: Vec<String> = elements(&contract, &shipped(), &BTreeMap::new())
        .into_iter()
        .map(|read| read.element.pointer)
        .collect();
    let expected: Vec<String> = contract_elements(&yaml)
        .into_iter()
        .filter(|element| !matches!(element.kind, "operation" | "security"))
        .map(|element| element.pointer)
        .collect();
    assert!(expected.len() > 12, "{expected:?}");
    assert_eq!(found, expected);
}

#[test]
fn the_shipped_rules_are_valid_as_rules_of_a_person() {
    let dictionary = built_in_dictionary().expect("dictionary");
    let mut ids = BTreeSet::new();
    for rule in dictionary.rules {
        assert_eq!(checked_rule(rule.clone()), Ok(rule.clone()));
        assert!(ids.insert(rule.id));
    }
}

#[test]
fn schemas_that_refer_to_each_other_end() {
    let contract = json!({
        "paths": {},
        "components": {"schemas": {
            "A": {"$ref": "#/components/schemas/B"},
            "B": {"$ref": "#/components/schemas/A"},
            "C": {"allOf": [{"$ref": "#/components/schemas/C"}],
                  "properties": {"number": {"$ref": "#/components/schemas/C"}}},
        }},
    });
    assert_eq!(elements(&contract, &shipped(), &BTreeMap::new()).len(), 4);
}

fn shipped() -> Rules {
    Rules::load(Path::new("/nonexistent"), None).expect("rules")
}

/// The pointers of the sensitive elements.
fn sensitive(contract: &Value, rules: &Rules) -> Vec<String> {
    let elements = elements(contract, rules, &BTreeMap::new())
        .into_iter()
        .map(|read| read.element)
        .collect();
    review(&rules.dictionary, &rules.overrides, elements)
        .uncited
        .into_iter()
        .map(|entry| entry.pointer)
        .collect()
}

/// Component schemas, and the sensitive pointers below them.
fn check(schemas: Value, expected: &[&str]) {
    let contract = json!({"paths": {}, "components": {"schemas": schemas}});
    let found = sensitive(&contract, &shipped());
    let expected: Vec<String> = expected
        .iter()
        .map(|pointer| format!("/components/schemas/{pointer}"))
        .collect();
    assert_eq!(found, expected, "{contract:#}");
}

#[test]
fn no_keyword_hides_a_member() {
    let secret = json!({"properties": {"password": {"type": "string"}}});
    for key in [
        "items",
        "additionalItems",
        "unevaluatedItems",
        "contains",
        "additionalProperties",
        "unevaluatedProperties",
        "propertyNames",
        "contentSchema",
        "if",
        "then",
        "else",
        "not",
    ] {
        check(
            json!({"A": {key: secret}}),
            &[&format!("A/{key}/properties/password")],
        );
    }
    for key in ["prefixItems", "items", "allOf", "anyOf", "oneOf"] {
        check(
            json!({"A": {key: [{}, secret]}}),
            &[&format!("A/{key}/1/properties/password")],
        );
    }
    for key in [
        "properties",
        "patternProperties",
        "$defs",
        "definitions",
        "dependentSchemas",
    ] {
        check(
            json!({"A": {key: {"a/b~c": secret}}}),
            &[&format!("A/{key}/a~1b~0c/properties/password")],
        );
    }
}

#[test]
fn a_member_is_judged_with_everything_that_holds_it() {
    let number = json!({"properties": {"number": {"type": "string"}}});
    let card = |holder: Value| json!({"A": holder, "X~/": number});
    let refer = json!({"$ref": "#/components/schemas/X~0~1"});
    for holder in [
        refer.clone(),
        json!({"items": refer}),
        json!({"additionalProperties": refer}),
        json!({"oneOf": [refer, {"type": "null"}]}),
        json!({"items": {"allOf": [refer]}}),
    ] {
        check(
            card(json!({"properties": {"cards": holder}})),
            &["X~0~1/properties/number"],
        );
    }
    check(card(json!({"properties": {"things": refer}})), &[]);
    // Through an alias, and through a shared schema that is no component.
    check(
        json!({
            "A": {"properties": {"card": {"$ref": "#/components/schemas/B"}}},
            "B": {"$ref": "#/components/schemas/C/$defs/D"},
            "C": {"$defs": {"D": number}},
        }),
        &["C/$defs/D/properties/number"],
    );
    check(
        json!({
            "A": {"properties": {"card": {"$ref": "#/components/schemas/B/properties/in"}}},
            "B": {"properties": {"in": number}},
        }),
        &["B/properties/in/properties/number"],
    );
}

#[test]
fn a_schema_without_members_is_judged_by_its_name() {
    check(
        json!({
            "Credentials": {"type": "object"},
            "Secrets": {"type": "object", "additionalProperties": {"type": "string"}},
            "Passwords": {"type": "array", "items": {"type": "string"}},
            "Token": {"properties": {"id": {"type": "string"}}},
        }),
        &["Credentials", "Passwords", "Secrets"],
    );
    // And so is everything that refers to it.
    let refer = json!({"$ref": "#/components/schemas/Password"});
    check(
        json!({
            "A": {"properties": {
                "current": refer,
                "maybe": {"anyOf": [refer, {"type": "null"}]},
                "old": {"type": "array", "items": refer},
            }},
            "Password": {"type": "string"},
        }),
        &[
            "A/properties/current",
            "A/properties/maybe",
            "A/properties/old/items",
            "Password",
        ],
    );
    check(
        json!({"A": {"patternProperties": {"^password$": {"type": "string"}, ".*": {}}}}),
        &["A/patternProperties/^password$"],
    );
}

#[test]
fn only_a_schema_that_always_has_fields_loses_its_name() {
    let fields = json!({"type": "object", "properties": {"id": {"type": "string"}}});
    let text = json!({"type": "string"});
    for (schema, by_fields) in [
        (fields.clone(), true),
        (json!({"allOf": [{"description": "x"}, fields]}), true),
        (json!({"oneOf": [fields, {"type": "null"}]}), true),
        (json!({"oneOf": [fields, fields]}), true),
        (json!({"$ref": "#/components/schemas/Fields"}), true),
        (
            json!({"allOf": [fields, {"additionalProperties": text}]}),
            false,
        ),
        (json!({"oneOf": [text, fields]}), false),
        (json!({"anyOf": [fields, {}]}), false),
        (
            json!({"type": ["string", "object"], "properties": {"id": text}}),
            false,
        ),
        (
            json!({"properties": {"id": text}, "additionalProperties": text}),
            false,
        ),
        (json!({"properties": {}}), false),
    ] {
        let expected: &[&str] = if by_fields {
            &[]
        } else {
            &["A/properties/current", "Password"]
        };
        check(
            json!({
                "A": {"properties": {"current": {"$ref": "#/components/schemas/Password"}}},
                "Fields": fields,
                "Password": schema,
            }),
            expected,
        );
    }
}

#[test]
fn references_are_followed_wherever_they_lead() {
    let contract = json!({
        "definitions": {
            "Login": {"properties": {
                "password": {"type": "string"},
                "next": {"$ref": "#/x-more/Next"},
            }},
        },
        "x-more": {"Next": {"properties": {"ssn": {"type": "string"}}}},
        "paths": {},
        "components": {"schemas": {"A": {"properties": {
            "login": {"$ref": "#/definitions/Login"},
            "self": {"$ref": "#"},
            "far": {"$ref": "other.yaml#/components/schemas/api~1key"},
            "file": {"$ref": "Password.yaml"},
            "near": {"$ref": "#/components/schemas/A/$defs/Pwd"},
        }, "$defs": {"Pwd": {"type": "string"}}}}},
    });
    assert_eq!(
        sensitive(&contract, &shipped()),
        [
            "/components/schemas/A/$defs/Pwd",
            "/components/schemas/A/properties/far",
            "/components/schemas/A/properties/file",
            "/components/schemas/A/properties/near",
            "/definitions/Login/properties/password",
            "/x-more/Next/properties/ssn",
        ]
    );
}

#[test]
fn owners_and_formats_that_are_easy_to_lose() {
    let text = json!({"type": "string"});
    let number = json!({"properties": {"number": text}});
    check(
        json!({"A": {"patternProperties": {"^card$": number}}}),
        &["A/patternProperties/^card$/properties/number"],
    );
    // The name of a schema has no owner: this is no `card.number`.
    check(
        json!({
            "A": {"properties": {"card": {"properties": {
                "x": {"$ref": "#/components/schemas/Number"},
            }}}},
            "Number": text,
        }),
        &[],
    );
    for key in ["then", "else"] {
        check(
            json!({"A": {"properties": {"x": {key: {"format": "email"}}}}}),
            &["A/properties/x"],
        );
    }
    // One response of two operations, whose schema a field refers to.
    let responses = json!({"200": {"$ref": "#/components/responses/R"}});
    let contract = json!({
        "paths": {"/a": {
            "get": {"responses": responses},
            "put": {
                "responses": responses,
                "requestBody": {"content": {"multipart/form-data": {"encoding": {
                    "f": {"headers": {"X-Token": {"schema": text}}},
                }}}},
            },
        }},
        "components": {
            "responses": {"R": {"content": {"a/b": {"schema": number}}}},
            "schemas": {"A": {"properties": {"card": {
                "$ref": "#/components/responses/R/content/a~1b/schema",
            }}}},
        },
    });
    assert_eq!(
        sensitive(&contract, &shipped()),
        [
            "/paths/GET ~1a/responses/200/properties/number",
            "/paths/PUT ~1a/requestBody/encoding/f/headers/X-Token",
            "/paths/PUT ~1a/responses/200/properties/number",
        ]
    );
}

#[test]
fn an_override_for_a_schema_clears_only_the_name_of_that_schema() {
    let refer = |name: &str| json!({"$ref": format!("#/components/schemas/{name}")});
    let contract = json!({"paths": {}, "components": {"schemas": {
        "A": {"properties": {
            "api_key": refer("Token"),
            "other": refer("Token"),
            "x": {"oneOf": [refer("Token"), refer("Password")]},
        }},
        "Password": {"type": "string"},
        "Token": {"type": "string"},
    }}});
    let mut rules = shipped();
    rules
        .add("[[override]]\nname = \"token\"\nsensitive = false\nreason = \"r\"\n")
        .expect("overrides");
    assert_eq!(
        sensitive(&contract, &rules),
        [
            "/components/schemas/A/properties/api_key",
            "/components/schemas/A/properties/x",
            "/components/schemas/Password",
        ]
    );
    let elements = elements(&contract, &rules, &BTreeMap::new())
        .into_iter()
        .map(|read| read.element)
        .collect();
    let dismissed: Vec<String> = review(&rules.dictionary, &rules.overrides, elements)
        .dismissed
        .into_iter()
        .map(|entry| entry.pointer)
        .collect();
    assert_eq!(
        dismissed,
        [
            "/components/schemas/A/properties/other",
            "/components/schemas/Token",
        ]
    );
}

#[test]
fn only_a_certain_boolean_or_number_is_one() {
    for (schema, found) in [
        (json!({"type": "boolean"}), false),
        (json!({"type": ["null", "boolean"]}), false),
        (
            json!({"anyOf": [{"type": "boolean"}, {"type": "null"}]}),
            false,
        ),
        (
            json!({"allOf": [{"type": "boolean"}, {"description": "x"}]}),
            false,
        ),
        (json!({"$ref": "#/components/schemas/Flag"}), false),
        (json!({"type": ["string", "boolean"]}), true),
        (
            json!({"anyOf": [{"type": "boolean"}, {"type": "string"}]}),
            true,
        ),
        (json!({"anyOf": [{"type": "boolean"}, {}]}), true),
        (
            json!({"oneOf": [{"type": "boolean"}, {"enum": ["x"]}]}),
            true,
        ),
        (
            json!({"oneOf": [{"type": "boolean"}, {"$ref": "other.yaml#/T"}]}),
            true,
        ),
        (json!({}), true),
    ] {
        let expected: &[&str] = if found {
            &["A/properties/password"]
        } else {
            &[]
        };
        check(
            json!({"A": {"properties": {"password": schema}}, "Flag": {"type": "boolean"}}),
            expected,
        );
    }
    // Several tokens are a count only when they are a number.
    let tokens = |schema: Value| json!({"A": {"properties": {"tokens": schema}}});
    check(tokens(json!({"type": "integer"})), &[]);
    check(
        tokens(json!({"anyOf": [{"type": "integer"}, {"const": "a"}]})),
        &["A/properties/tokens"],
    );
}

#[test]
fn operations_are_read_through_their_references() {
    let secret = json!({"schema": {"properties": {"password": {"type": "string"}}}});
    let contract = json!({
        "paths": {"/a": {
            "parameters": [{"$ref": "#/components/parameters/Key"}],
            "post": {
                "parameters": [
                    {"$ref": "#/components/parameters/Key"},
                    {"name": "card", "in": "query", "content": {"a/b": {"schema": {
                        "properties": {"number": {"type": "string"}},
                    }}}},
                ],
                "requestBody": {"$ref": "#/components/requestBodies/Login"},
                "responses": {"200": {"$ref": "#/components/responses/Done"}},
            },
        }},
        "components": {
            "parameters": {"Key": {"name": "X-API-Key", "in": "header"}},
            "requestBodies": {"Login": {"content": {"a/b": secret}}},
            "headers": {"Token": {"schema": {"type": "string"}}},
            "responses": {"Done": {
                "headers": {"X-Token": {"$ref": "#/components/headers/Token"}},
                "content": {"a/b": secret},
            }},
        },
    });
    assert_eq!(
        sensitive(&contract, &shipped()),
        [
            "/paths/POST ~1a/parameters/0",
            "/paths/POST ~1a/parameters/1/properties/number",
            "/paths/POST ~1a/requestBody/properties/password",
            "/paths/POST ~1a/responses/200/headers/X-Token",
            "/paths/POST ~1a/responses/200/properties/password",
            "/paths/~1a/parameters/0",
        ]
    );
}

/// `current: Password` has two names. An override for either applies, and
/// the one for the field's own name goes first.
#[test]
fn an_override_for_the_own_name_goes_first() {
    let contract = json!({"paths": {}, "components": {"schemas": {
        "A": {"properties": {"current": {"$ref": "#/components/schemas/Password"}}},
        "Password": {"type": "string"},
    }}});
    let own = "[[override]]\nname = \"current\"\nsensitive = false\nreason = \"r\"\n";
    let shared = "[[override]]\nname = \"password\"\nsensitive = true\n\
                      category = \"pii\"\nconfidence = \"low\"\nreason = \"r\"\n";
    for (text, expected) in [
        (own.to_owned(), &["Password"][..]),
        (shared.to_owned(), &["A/properties/current", "Password"]),
        (format!("{shared}{own}"), &["Password"]),
    ] {
        let mut rules = shipped();
        rules.add(&text).expect("overrides");
        let expected: Vec<String> = expected
            .iter()
            .map(|pointer| format!("/components/schemas/{pointer}"))
            .collect();
        assert_eq!(sensitive(&contract, &rules), expected, "{text}");
    }
}

/// `x` is a password by the name of one schema, and by an override for the
/// other it is surely health data.
#[test]
fn the_surest_override_or_rule_of_a_reading_counts() {
    let refer = |name: &str| json!({"$ref": format!("#/components/schemas/{name}")});
    let contract = json!({"paths": {}, "components": {"schemas": {
        "A": {"properties": {"x": {"oneOf": [refer("Pin"), refer("Chart")]}}},
        "Chart": {"type": "string"},
        "Pin": {"type": "string"},
    }}});
    for (confidence, schema) in [("high", "Chart"), ("low", "Pin")] {
        let mut rules = shipped();
        rules
            .add(&format!(
                "[[override]]\nname = \"chart\"\nsensitive = true\ncategory = \"health\"\n\
                     confidence = \"{confidence}\"\nreason = \"r\"\n"
            ))
            .expect("overrides");
        let read = elements(&contract, &rules, &BTreeMap::new())
            .into_iter()
            .find(|read| read.element.pointer.ends_with("/x"))
            .expect("x");
        assert_eq!(read.schema.as_deref(), Some(schema));
    }
}

#[test]
fn headers_that_contain_themselves_end() {
    let header = json!({"content": {"a/b": {"encoding": {"f": {"headers": {
        "": {"$ref": "#/components/headers/H"},
    }}}}}});
    let contract = json!({
        "paths": {"/a": {"get": {"responses": {"200": {
            "headers": {"H": {"$ref": "#/components/headers/H"}},
        }}}}},
        "components": {"headers": {"H": header}},
    });
    assert_eq!(elements(&contract, &shipped(), &BTreeMap::new()).len(), 2);
}

#[test]
fn a_name_cannot_forge_a_line() {
    assert_eq!(
        one_line("a\u{1b}[2J\n\u{202e}é"),
        "a\\u{1b}[2J\\u{a}\\u{202e}é"
    );
}
