use super::*;
pub(super) fn parse_inline(value: &Value) -> schema_inline::Schema<u64, u64> {
    let object = expect_object(value, "SchemaInline schema");
    match object.get("ref") {
        Some(name) => schema_inline::Schema::Ref(expect_u64(name, "SchemaInline ref")),
        None => schema_inline::Schema::Node(
            expect_u64(&value["label"], "SchemaInline label"),
            parse_inline_fields(&value["fields"]),
        ),
    }
}
pub(super) fn parse_inline_fields(value: &Value) -> schema_inline::Fields<u64, u64> {
    parse_vec(value, "SchemaInline fields", |field| {
        (
            expect_u64(&field[0], "SchemaInline key"),
            parse_inline(&field[1]),
        )
    })
}
fn parse_inline_contract(value: &Value) -> schema_inline::Contract<u64, u64> {
    schema_inline::Contract {
        declared: parse_inline_fields(&value["declared"]),
        uses: parse_inline_fields(&value["uses"]),
    }
}
pub(super) fn inline_json(schema: &schema_inline::Schema<u64, u64>) -> Value {
    match schema {
        schema_inline::Schema::Ref(name) => json!({ "ref": name }),
        schema_inline::Schema::Node(label, fields) => {
            json!({ "label": label, "fields": inline_fields_json(fields) })
        }
    }
}
fn inline_fields_json(fields: &[(u64, schema_inline::Schema<u64, u64>)]) -> Value {
    fields
        .iter()
        .map(|(key, schema)| json!([key, inline_json(schema)]))
        .collect()
}
pub(super) fn parse_category(value: &Value) -> Category {
    match expect_str(value, "Category") {
        "secret" => Category::Secret,
        "financial" => Category::Financial,
        "health" => Category::Health,
        "pii" => Category::Pii,
        other => panic!("unknown Category {other}"),
    }
}
pub(super) fn parse_confidence(value: &Value) -> Confidence {
    match expect_str(value, "Confidence") {
        "low" => Confidence::Low,
        "medium" => Confidence::Medium,
        "high" => Confidence::High,
        other => panic!("unknown Confidence {other}"),
    }
}
fn parse_dictionary(value: &Value) -> Dictionary {
    let context = "Dictionary";
    let object = expect_object(value, context);
    Dictionary {
        version: expect_str(get(object, "version", context), context).to_owned(),
        benign_heads: parse_strings(get(object, "benignHeads", context)),
        carriers: parse_strings(get(object, "carriers", context)),
        rules: parse_vec(get(object, "rules", context), context, |rule| {
            let rule = expect_object(rule, "Rule");
            let strings = |key| parse_strings(get(rule, key, "Rule"));
            security::Rule {
                id: expect_str(get(rule, "id", "Rule"), "Rule").to_owned(),
                category: parse_category(get(rule, "category", "Rule")),
                confidence: parse_confidence(get(rule, "confidence", "Rule")),
                names: strings("names"),
                stems: strings("stems"),
                except: strings("except"),
                formats: strings("formats"),
                always: expect_bool(get(rule, "always", "Rule"), "Rule"),
            }
        }),
    }
}
/// The dictionary that the program uses, or the one of the test vectors.
fn security_dictionary(name: &str) -> Dictionary {
    if name == "built-in" {
        return crate::security_review::built_in_dictionary().expect("built-in dictionary");
    }
    let root: Value = serde_json::from_str(SECURITY_JSON).expect("Security oracle");
    let case = root["functions"]
        .as_array()
        .expect("functions")
        .iter()
        .find(|function| function["lean"] == "dictionary")
        .and_then(|function| function["cases"].as_array())
        .and_then(|cases| cases.iter().find(|case| case["input"] == name))
        .expect("dictionary case");
    parse_dictionary(&case["output"])
}
fn parse_security_element(value: &Value) -> SecurityElement<u64> {
    let context = "Security element";
    let object = expect_object(value, context);
    let format = get(object, "format", context);
    SecurityElement {
        pointer: expect_str(get(object, "pointer", context), context).to_owned(),
        owners: parse_vec(get(object, "owners", context), context, parse_strings),
        name: parse_strings(get(object, "name", context)),
        kind: match expect_str(get(object, "kind", context), context) {
            "text" => Kind::Text,
            "number" => Kind::Number,
            "flag" => Kind::Flag,
            other => panic!("unknown Kind {other}"),
        },
        format: format.as_str().map(str::to_owned),
        citation: parse_nullable_u64(get(object, "citation", context), context),
    }
}
fn parse_override(value: &Value) -> Override {
    let context = "Override";
    let object = expect_object(value, context);
    let selector = parse_strings(get(object, "selector", context));
    let [kind, text] = selector.as_slice() else {
        panic!("selector {selector:?}");
    };
    let decision = get(object, "decision", context);
    Override {
        selector: match kind.as_str() {
            "pointer" => Selector::Pointer(text.clone()),
            "name" => Selector::Name(text.clone()),
            other => panic!("unknown Selector {other}"),
        },
        decision: if decision == "notSensitive" {
            Decision::NotSensitive
        } else {
            assert_eq!(decision[0], "sensitive");
            Decision::Sensitive {
                category: parse_category(&decision[1]),
                confidence: parse_confidence(&decision[2]),
            }
        },
    }
}
fn encode_override(entry: &Override) -> Value {
    json!({
        "selector": match &entry.selector {
            Selector::Pointer(pointer) => json!(["pointer", pointer]),
            Selector::Name(name) => json!(["name", name]),
        },
        "decision": match entry.decision {
            Decision::NotSensitive => json!("notSensitive"),
            Decision::Sensitive { category, confidence } => {
                json!(["sensitive", category, confidence])
            }
        },
    })
}
fn encode_security_verdict(verdict: &security::Verdict) -> Value {
    json!({
        "outcome": verdict.outcome,
        "dictionary": verdict.dictionary,
        "override": verdict.applied.as_ref().map(encode_override),
    })
}
fn encode_security_entry(entry: &security::Entry) -> Value {
    json!({"pointer": entry.pointer, "verdict": encode_security_verdict(&entry.verdict)})
}
pub(super) fn parse_fence_host(value: &Value) -> fence_core::Host<'_> {
    match value[0].as_str() {
        Some("name") => fence_core::Host::Name(value[1].as_str().expect("host name")),
        Some("v4") => {
            let bits = u32::try_from(expect_u64(&value[1], "v4 host")).expect("v4 host");
            fence_core::Host::V4(bits.into())
        }
        _ => {
            let bits: u128 = value[1]
                .as_str()
                .expect("v6 host")
                .parse()
                .expect("v6 host");
            fence_core::Host::V6(bits.into())
        }
    }
}
pub(super) fn parse_fence_grant(value: &Value) -> fence_core::Grant {
    fence_core::Grant {
        allow_remote: expect_bool(&value["allowRemote"], "grant"),
        confirm_remote: expect_bool(&value["confirmRemote"], "grant"),
        mutations: expect_bool(&value["mutations"], "grant"),
    }
}
pub(super) fn encode_fence_refusal(refusal: fence_core::Refusal) -> Value {
    match refusal {
        fence_core::Refusal::RemoteNotAllowed => json!("remoteNotAllowed"),
        fence_core::Refusal::RemoteNotConfirmed => json!("remoteNotConfirmed"),
        fence_core::Refusal::Mutation => json!("mutation"),
    }
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("SchemaInline", "align_contracts") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "alignContracts input";
                let object = expect_object(value, context);
                (
                    expect_u64(get(object, "fuel", context), context),
                    parse_u64s(get(object, "mentions", context)),
                    parse_inline_contract(get(object, "a", context)),
                    parse_inline_contract(get(object, "b", context)),
                )
            },
            |(fuel, mentions, a, b)| {
                schema_inline::align_contracts(
                    usize::try_from(fuel).expect("fuel"),
                    |_| 0,
                    &mentions.into_iter().collect(),
                    &a,
                    &b,
                )
                .map_or(Value::Null, |(a, b)| {
                    [a, b]
                        .iter()
                        .map(|contract| {
                            json!({
                                "declared": inline_fields_json(&contract.declared),
                                "uses": inline_fields_json(&contract.uses),
                            })
                        })
                        .collect()
                })
            },
            Value::clone,
            Value::clone,
        ),
        ("GapSummary", "summarize") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "summarize input";
                let object = expect_object(value, context);
                let rows = parse_vec(get(object, "rows", context), context, |row| {
                    let row = expect_object(row, "summarize row");
                    let status = match get(row, "status", context).as_str() {
                        Some("known") => Status::Known,
                        Some("absent") => Status::Absent,
                        Some("unknown") => Status::Unknown,
                        Some("notApplicable") => Status::NotApplicable,
                        other => panic!("{context}: status {other:?}"),
                    };
                    (expect_u64(get(row, "capability", context), context), status)
                });
                (expect_u64(get(object, "probe", context), context), rows)
            },
            |(probe, rows)| {
                let summary = gap_core::summarize(rows, &probe);
                let tally = |tally: Tally| json!({"known": tally.known, "unknown": tally.unknown});
                let gaps: Value = summary
                        .gaps
                        .iter()
                        .map(|(capability, unknown)| {
                            json!({"capability": capability, "unknown": unknown})
                        })
                        .collect();
                json!({
                    "documented": tally(summary.documented),
                    "probed": tally(summary.probed),
                    "gaps": gaps,
                })
            },
            Value::clone,
            Value::clone,
        ),
        ("GapSummary", "rebase") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "rebase input");
                ["old", "new", "pointer"].map(|key| pointer_text(get(object, key, "rebase input")))
            },
            |[old, new, pointer]| pointer_tokens(&rebase(&old, &new, &pointer).unwrap_or(pointer)),
            parse_u64s,
            |value| json!(value),
        ),
        ("Security", "dictionary") => replay(
            model,
            rust_name,
            cases,
            |value| expect_str(value, "dictionary input").to_owned(),
            |name| security_dictionary(&name),
            parse_dictionary,
            |dictionary| {
                let rules: Vec<Value> = dictionary
                    .rules
                    .iter()
                    .map(|rule| {
                        json!({
                            "id": rule.id, "category": rule.category,
                            "confidence": rule.confidence, "names": rule.names,
                            "stems": rule.stems, "except": rule.except,
                            "formats": rule.formats, "always": rule.always,
                        })
                    })
                    .collect();
                json!({
                    "version": dictionary.version,
                    "benignHeads": dictionary.benign_heads,
                    "carriers": dictionary.carriers,
                    "rules": rules,
                })
            },
        ),
        ("Security", "words") => replay(
            model,
            rust_name,
            cases,
            |value| expect_str(value, "words input").to_owned(),
            |name| security::words(&name),
            parse_strings,
            |words| json!(words),
        ),
        ("Security", "runs") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "runs input");
                (
                    expect_str(get(object, "target", "runs input"), "target").to_owned(),
                    parse_strings(get(object, "owner", "runs input")),
                    parse_strings(get(object, "name", "runs input")),
                )
            },
            |(target, owner, name)| security::oracle::runs(&target, &owner, &name),
            |value| parse_vec(value, "runs output", parse_strings),
            |rests| json!(rests),
        ),
        ("Security", "singular") => replay(
            model,
            rust_name,
            cases,
            |value| expect_str(value, "singular input").to_owned(),
            |word| security::oracle::singular(&word),
            |value| expect_str(value, "singular output").to_owned(),
            |word| json!(word),
        ),
        ("Security", "classify") => {
            let dictionaries = ["built-in", "custom"].map(|name| (name, security_dictionary(name)));
            replay(
                model,
                rust_name,
                cases,
                |value| {
                    let object = expect_object(value, "classify input");
                    let name = get(object, "dictionary", "classify input");
                    (
                        &dictionaries
                            .iter()
                            .find(|(known, _)| name == known)
                            .expect("dictionary")
                            .1,
                        parse_security_element(get(object, "element", "classify input")),
                    )
                },
                |(dictionary, element)| json!(security::classify(dictionary, &element)),
                Value::clone,
                Value::clone,
            )
        }
        ("Security", "judge") => {
            let dictionary = security_dictionary("built-in");
            replay(
                model,
                rust_name,
                cases,
                |value| {
                    let object = expect_object(value, "judge input");
                    (
                        parse_vec(
                            get(object, "overrides", "judge input"),
                            "overrides",
                            parse_override,
                        ),
                        parse_security_element(get(object, "element", "judge input")),
                    )
                },
                |(overrides, element)| {
                    encode_security_verdict(&security::judge(&dictionary, &overrides, &element))
                },
                Value::clone,
                Value::clone,
            )
        }
        ("Security", "review") => {
            let dictionary = security_dictionary("built-in");
            replay(
                model,
                rust_name,
                cases,
                |value| {
                    let object = expect_object(value, "review input");
                    (
                        parse_vec(
                            get(object, "overrides", "review input"),
                            "overrides",
                            parse_override,
                        ),
                        parse_vec(
                            get(object, "elements", "review input"),
                            "elements",
                            parse_security_element,
                        ),
                    )
                },
                |(overrides, elements)| {
                    let review = security::review(&dictionary, &overrides, elements);
                    let list = |entries: &[security::Entry]| -> Vec<Value> {
                        entries.iter().map(encode_security_entry).collect()
                    };
                    let findings: Vec<Value> = review
                        .findings
                        .iter()
                        .map(|finding| {
                            json!({
                                "entry": encode_security_entry(&finding.entry),
                                "citation": finding.citation,
                            })
                        })
                        .collect();
                    let unused: Vec<Value> = review.unused.iter().map(encode_override).collect();
                    json!({
                        "findings": findings, "uncited": list(&review.uncited),
                        "dismissed": list(&review.dismissed), "unused": unused,
                    })
                },
                Value::clone,
                Value::clone,
            )
        }
        _ => return None,
    };
    Some(count)
}
