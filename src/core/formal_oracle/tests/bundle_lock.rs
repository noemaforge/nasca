use super::*;
type BundleElements = Vec<Element<u64>>;
type BundleEntries = Vec<Entry<u64, u64, u64>>;
fn parse_bundle_element(value: &Value) -> Element<u64> {
    let context = "Bundle element";
    let object = expect_object(value, context);
    Element {
        pointer: expect_u64(get(object, "pointer", context), context),
        owner: parse_nullable_u64(get(object, "owner", context), context),
        required: expect_bool(get(object, "required", context), context),
    }
}
fn parse_bundle_entry(value: &Value) -> Entry<u64, u64, u64> {
    let context = "Bundle entry";
    let object = expect_object(value, context);
    Entry {
        pointer: expect_u64(get(object, "pointer", context), context),
        grade: expect_u64(get(object, "grade", context), context),
        citation: parse_nullable_u64(get(object, "citation", context), context),
    }
}
fn parse_bundle_row(value: &Value) -> Row<u64, u64, u64> {
    let context = "Bundle row";
    let object = expect_object(value, context);
    Row {
        pointer: expect_u64(get(object, "pointer", context), context),
        owner: parse_nullable_u64(get(object, "owner", context), context),
        grade: expect_u64(get(object, "grade", context), context),
        citation: parse_nullable_u64(get(object, "citation", context), context),
    }
}
fn parse_bundle_pair(value: &Value) -> (BundleElements, BundleEntries) {
    let object = expect_object(value, "Bundle input");
    (
        parse_vec(
            get(object, "elements", "Bundle input"),
            "Bundle.elements",
            parse_bundle_element,
        ),
        parse_vec(
            get(object, "entries", "Bundle input"),
            "Bundle.entries",
            parse_bundle_entry,
        ),
    )
}
fn parse_files(value: &Value) -> BTreeMap<u64, u64> {
    let files = expect_array(value, "BundleTrust files");
    let map: BTreeMap<u64, u64> = files
        .iter()
        .map(|file| {
            (
                expect_u64(&file["name"], "BundleTrust name"),
                expect_u64(&file["digest"], "BundleTrust digest"),
            )
        })
        .collect();
    assert_eq!(map.len(), files.len(), "file names are unique");
    map
}
fn encode_verdict(verdict: &Verdict<u64, u64>) -> Value {
    match verdict {
        Verdict::Unsigned => json!("unsigned"),
        Verdict::UnknownKey(id) => json!(["unknownKey", id]),
        Verdict::BadSignature(id) => json!(["badSignature", id]),
        Verdict::Contents {
            key_id,
            mismatched,
            extra,
        } => json!(["contents", key_id, mismatched, extra]),
        Verdict::Accepted(id) => json!(["accepted", id]),
    }
}
fn parse_verdict(value: &Value) -> Verdict<u64, u64> {
    let id = || expect_u64(&value[1], "BundleTrust key id");
    match value[0].as_str() {
        Some("unknownKey") => Verdict::UnknownKey(id()),
        Some("badSignature") => Verdict::BadSignature(id()),
        Some("contents") => Verdict::Contents {
            key_id: id(),
            mismatched: parse_u64s(&value[2]),
            extra: parse_u64s(&value[3]),
        },
        Some("accepted") => Verdict::Accepted(id()),
        _ => {
            assert_eq!(value, "unsigned");
            Verdict::Unsigned
        }
    }
}
/// Validity in the vectors: the value is the key, `rest`, and every listed
/// `name * digest` added up.
fn sum_is_valid(key: &u64, body: &Body<u64, u64, u64>, value: &u64) -> bool {
    let files: u64 = body.files.iter().map(|(name, digest)| name * digest).sum();
    *value == key + body.rest + files
}
fn parse_lock_version(value: &Value) -> u32 {
    u32::try_from(expect_u64(value, "Lock version")).expect("Lock version")
}
fn parse_lock(value: &Value) -> Lock<u64> {
    Lock {
        spec: expect_u64(&value["spec"], "Lock.spec"),
        evidence: expect_u64(&value["evidence"], "Lock.evidence"),
        fingerprint_version: parse_lock_version(&value["fingerprintVersion"]),
        commit: parse_nullable_u64(&value["commit"], "Lock.commit"),
        nasca_version: expect_u64(&value["nascaVersion"], "Lock.nascaVersion"),
    }
}
fn encode_lock(lock: &Lock<u64>) -> Value {
    json!({
        "spec": lock.spec,
        "evidence": lock.evidence,
        "fingerprintVersion": lock.fingerprint_version,
        "commit": lock.commit,
        "nascaVersion": lock.nasca_version,
    })
}
fn parse_working(value: &Value) -> Working<u64> {
    Working {
        spec: parse_nullable_u64(&value["spec"], "Working.spec"),
        evidence: parse_nullable_u64(&value["evidence"], "Working.evidence"),
        fingerprint_version: parse_lock_version(&value["fingerprintVersion"]),
    }
}
fn parse_lock_state(value: &Value) -> LockState<u64> {
    match value.as_str() {
        Some("absent") => LockState::Absent,
        Some("invalid") => LockState::Invalid,
        _ => LockState::Present(parse_lock(&value[1])),
    }
}
fn parse_drift(value: &Value) -> Drift {
    match value.as_str() {
        Some("fingerprintVersion") => Drift::FingerprintVersion,
        Some("evidence") => Drift::Evidence,
        Some("spec") => Drift::Spec,
        _ => panic!("unknown drift {value}"),
    }
}
fn parse_outcome(value: &Value) -> Outcome {
    match value.as_str() {
        Some("notLocked") => Outcome::NotLocked,
        Some("matched") => Outcome::Matched,
        Some("missingLock") => Outcome::MissingLock,
        Some("invalidLock") => Outcome::InvalidLock,
        _ => {
            assert_eq!(value[0], "drifted");
            let mut drifts = vec![parse_drift(&value[1])];
            drifts.extend(parse_vec(&value[2], "Lock drifts", parse_drift));
            Outcome::Drifted(drifts)
        }
    }
}
fn encode_outcome(outcome: &Outcome) -> Value {
    let name = |drift: &Drift| match drift {
        Drift::FingerprintVersion => "fingerprintVersion",
        Drift::Evidence => "evidence",
        Drift::Spec => "spec",
    };
    match outcome {
        Outcome::NotLocked => json!("notLocked"),
        Outcome::Matched => json!("matched"),
        Outcome::MissingLock => json!("missingLock"),
        Outcome::InvalidLock => json!("invalidLock"),
        Outcome::Drifted(drifts) => {
            let names: Vec<_> = drifts.iter().map(name).collect();
            json!(["drifted", names[0], names[1..]])
        }
    }
}
fn parse_serve_operation(value: &Value) -> serve_core::Operation {
    let text = |name: &str| value[name].as_str().expect("operation text").to_owned();
    serve_core::Operation {
        key: text("key"),
        method: text("method"),
        path: text("path"),
        http: expect_bool(&value["http"], "operation.http"),
    }
}
fn serve_surface(value: &Value, grant: &str) -> (serve_core::Surface, Vec<serve_core::Operation>) {
    let operations = parse_vec(&value["operations"], "operations", parse_serve_operation);
    let (offered, withheld) = serve_core::split(parse_fence_grant(&value[grant]), operations);
    let threshold =
        usize::try_from(expect_u64(&value["threshold"], "threshold")).expect("threshold");
    (serve_core::surface(threshold, offered), withheld)
}
fn encode_serve_surface(surface: &serve_core::Surface) -> Value {
    match surface {
        serve_core::Surface::Tools(named) => {
            let named: Vec<Value> = named
                .iter()
                .map(|(name, operation)| json!([name, operation.key]))
                .collect();
            json!(["tools", named])
        }
        serve_core::Surface::Generic(operations) => json!(["generic", keys_of(operations)]),
    }
}
fn keys_of(operations: &[serve_core::Operation]) -> Vec<&str> {
    operations.iter().map(|one| one.key.as_str()).collect()
}
fn parse_group(value: &Value) -> Group {
    if let Some(name) = value.as_str() {
        return match name {
            "schemas" => Group::Schemas,
            "flags" => Group::Flags,
            other => panic!("unknown group {other}"),
        };
    }
    let parts = expect_array(value, "Group");
    let index = parse_usize(&parts[1], "group index");
    match expect_str(&parts[0], "group name") {
        "details" => Group::Details(index),
        "fields" => Group::Fields(index),
        other => panic!("unknown group {other}"),
    }
}
fn encode_group(group: Group) -> Value {
    match group {
        Group::Details(index) => json!(["details", index]),
        Group::Schemas => json!("schemas"),
        Group::Fields(index) => json!(["fields", index]),
        Group::Flags => json!("flags"),
    }
}
/// The marker cost of the vectors (`markerCost` in `ContextVectors.lean`).
fn oracle_marker_cost(group: Group, number: usize) -> usize {
    let base = match group {
        Group::Details(_) => 2,
        Group::Schemas => 4,
        Group::Fields(_) => 1,
        Group::Flags => 3,
    };
    base + number * number % 5
}
fn parse_line(value: &Value) -> Line<u64> {
    let object = expect_object(value, "Line");
    Line {
        cost: parse_usize(get(object, "cost", "Line"), "cost"),
        pointer: get(object, "pointer", "Line").as_u64(),
    }
}
fn parse_context(value: &Value) -> Contract<u64> {
    let object = expect_object(value, "Contract");
    let blocks = |key: &str| {
        parse_vec(get(object, key, "Contract"), key, |block| {
            let block = expect_object(block, "Block");
            Block {
                head: parse_line(get(block, "head", "Block")),
                lines: parse_vec(get(block, "lines", "Block"), "lines", parse_line),
            }
        })
    };
    Contract {
        base: parse_usize(get(object, "base", "Contract"), "base"),
        operations: blocks("operations"),
        schemas: blocks("schemas"),
        flags: parse_vec(get(object, "flags", "Contract"), "flags", parse_line),
    }
}
fn parse_context_count(value: &Value) -> (Contract<u64>, usize) {
    let object = expect_object(value, "view input");
    (
        parse_context(get(object, "contract", "view input")),
        parse_usize(get(object, "count", "view input"), "count"),
    )
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("Bundle", "gaps") => replay(
            model,
            rust_name,
            cases,
            parse_bundle_pair,
            |(elements, entries)| gaps(&elements, &entries),
            parse_u64s,
            |value| json!(value),
        ),
        ("Bundle", "orphans") => replay(
            model,
            rust_name,
            cases,
            parse_bundle_pair,
            |(elements, entries)| orphans(&elements, &entries),
            parse_u64s,
            |value| json!(value),
        ),
        ("Bundle", "source_map") => replay(
            model,
            rust_name,
            cases,
            parse_bundle_pair,
            |(elements, entries)| source_map(&elements, &entries),
            |value| {
                (!value.is_null()).then(|| parse_vec(value, "sourceMap output", parse_bundle_row))
            },
            |rows| {
                rows.as_ref().map_or(Value::Null, |rows| {
                    rows.iter()
                        .map(|row| {
                            json!({
                                "pointer": row.pointer,
                                "owner": row.owner,
                                "grade": row.grade,
                                "citation": row.citation,
                            })
                        })
                        .collect()
                })
            },
        ),
        ("Bundle", "operation_pointers") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "operationPointers input");
                (
                    expect_u64(
                        get(object, "operation", "operationPointers input"),
                        "operationPointers.operation",
                    ),
                    parse_vec(
                        get(object, "map", "operationPointers input"),
                        "operationPointers.map",
                        parse_bundle_row,
                    ),
                )
            },
            |(operation, map)| operation_pointers(&operation, &map),
            parse_u64s,
            |value| json!(value),
        ),
        ("Bundle", "effective_parameters") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "effectiveParameters input");
                ["operation", "path"]
                    .map(|side| parse_parameters(get(object, side, "effectiveParameters input")))
            },
            |[operation, path]| effective_parameters(&operation, &path, |(key, _)| *key),
            parse_parameters,
            |parameters| {
                parameters
                    .iter()
                    .map(|(key, value)| json!({"key": key, "value": value}))
                    .collect()
            },
        ),
        ("Bundle", "member") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "member input");
                (
                    parse_vec(
                        get(object, "layers", "member input"),
                        "member.layers",
                        parse_parameters,
                    ),
                    expect_u64(get(object, "key", "member input"), "member.key"),
                )
            },
            |(layers, key)| {
                member(&layers, |layer| {
                    let found = layer.iter().find(|(own, _)| *own == key);
                    found.map(|(_, value)| *value)
                })
            },
            |value| parse_opt_nat(value, "member output"),
            |value| json!(value),
        ),
        ("Bundle", "effective_security") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "effectiveSecurity input");
                ["operation", "document"].map(|side| {
                    parse_opt_nat(
                        get(object, side, "effectiveSecurity input"),
                        "effectiveSecurity input",
                    )
                })
            },
            |[operation, document]| effective_security(operation, document),
            |value| parse_opt_nat(value, "effectiveSecurity output"),
            |value| json!(value),
        ),
        ("Bundle", "operation_keys") => replay(
            model,
            rust_name,
            cases,
            |value| {
                parse_vec(value, "operationKeys input", |value| {
                    let object = expect_object(value, "Name");
                    Name {
                        route: expect_u64(get(object, "route", "Name"), "Name.route"),
                        id: parse_opt_nat(get(object, "id", "Name"), "Name.id"),
                    }
                })
            },
            |names| operation_keys(&names),
            parse_u64s,
            |value| json!(value),
        ),
        ("BundleTrust", "judge") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let signature = &value["signature"];
                (
                    Body {
                        files: parse_files(&value["files"]),
                        rest: expect_u64(&value["rest"], "judge.rest"),
                    },
                    (!signature.is_null()).then(|| trust_core::Signature {
                        key_id: expect_u64(&signature["keyId"], "judge.keyId"),
                        value: expect_u64(&signature["value"], "judge.value"),
                    }),
                    parse_vec(&value["trusted"], "judge.trusted", |entry| TrustedKey {
                        id: expect_u64(&entry["id"], "judge.id"),
                        key: expect_u64(&entry["key"], "judge.key"),
                    }),
                    parse_files(&value["directory"]),
                )
            },
            |(body, signature, trusted, directory)| {
                judge(
                    sum_is_valid,
                    &trusted,
                    &body,
                    signature.as_ref(),
                    &directory,
                )
            },
            parse_verdict,
            encode_verdict,
        ),
        ("BundleTrust", "exit_code") => replay(
            model,
            rust_name,
            cases,
            parse_verdict,
            |verdict| trust_core::exit_code(&verdict),
            |value| i32::try_from(expect_u64(value, "verdict exit")).expect("exit code"),
            |code| json!(code),
        ),
        ("Lock", "write_lock") => replay(
            model,
            rust_name,
            cases,
            |value| {
                (
                    parse_working(&value["working"]),
                    parse_nullable_u64(&value["commit"], "writeLock.commit"),
                    expect_u64(&value["nascaVersion"], "writeLock.nascaVersion"),
                )
            },
            |(working, commit, version)| write_lock(&working, commit, version),
            |value| (!value.is_null()).then(|| parse_lock(value)),
            |lock| lock.as_ref().map_or(Value::Null, encode_lock),
        ),
        ("Lock", "check_lock") => replay(
            model,
            rust_name,
            cases,
            |value| {
                (
                    expect_bool(&value["required"], "checkLock.required"),
                    parse_lock_state(&value["file"]),
                    parse_working(&value["working"]),
                )
            },
            |(required, state, working)| check_lock(required, &state, &working),
            parse_outcome,
            encode_outcome,
        ),
        ("Lock", "exit_code") => replay(
            model,
            rust_name,
            cases,
            parse_outcome,
            |outcome| lock_core::exit_code(&outcome),
            |value| i32::try_from(expect_u64(value, "Lock exit")).expect("exit code"),
            |code| json!(code),
        ),
        ("Lock", "combined_exit") => replay(
            model,
            rust_name,
            cases,
            |value| {
                (
                    i32::try_from(expect_u64(&value["own"], "Lock own")).expect("own"),
                    parse_outcome(&value["outcome"]),
                )
            },
            |(own, outcome)| combined_exit(own, &outcome),
            |value| i32::try_from(expect_u64(value, "Lock exit")).expect("exit code"),
            |code| json!(code),
        ),
        ("Serve", "is_local") => replay(
            model,
            rust_name,
            cases,
            |value| fence_core::is_local(parse_fence_host(value)),
            |local| local,
            |value| expect_bool(value, "isLocal output"),
            |value| json!(value),
        ),
        ("Serve", "fence") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let caller = match value["caller"].as_str() {
                    Some("step") => fence_core::Caller::Step,
                    Some("negative") => fence_core::Caller::Negative,
                    Some("tool") => fence_core::Caller::Tool,
                    other => panic!("unknown caller {other:?}"),
                };
                fence_core::fence(
                    caller,
                    parse_fence_host(&value["host"]),
                    value["method"].as_str().expect("method"),
                    parse_fence_grant(&value["grant"]),
                )
            },
            |refusal| refusal.map_or(Value::Null, encode_fence_refusal),
            Value::clone,
            Value::clone,
        ),
        ("Serve", "surface") => replay(
            model,
            rust_name,
            cases,
            |value| serve_surface(value, "grant"),
            |(surface, withheld)| {
                json!({
                    "surface": encode_serve_surface(&surface),
                    "withheld": keys_of(&withheld),
                })
            },
            Value::clone,
            Value::clone,
        ),
        ("Serve", "call") => replay(
            model,
            rust_name,
            cases,
            Value::clone,
            |value| {
                let (surface, _) = serve_surface(&value, "made");
                let outcome = serve_core::call(
                    parse_fence_grant(&value["grant"]),
                    parse_fence_host(&value["host"]),
                    &surface,
                    value["tool"].as_str().expect("tool"),
                    value["operation"].as_str(),
                );
                match outcome {
                    serve_core::Outcome::Unknown => json!("unknown"),
                    serve_core::Outcome::Refused(reason) => {
                        json!(["refused", encode_fence_refusal(reason)])
                    }
                    serve_core::Outcome::Sent(operation) => {
                        json!(["sent", operation.key])
                    }
                }
            },
            Value::clone,
            Value::clone,
        ),
        ("Context", "items") => replay(
            model,
            rust_name,
            cases,
            parse_context,
            |contract| {
                context::items(&contract)
                    .into_iter()
                    .map(|item| (item.group, item.line.clone()))
                    .collect::<Vec<_>>()
            },
            |value| {
                parse_vec(value, "items", |item| {
                    let item = expect_object(item, "Item");
                    (
                        parse_group(get(item, "group", "Item")),
                        parse_line(get(item, "line", "Item")),
                    )
                })
            },
            |items| {
                items
                    .iter()
                    .map(|(group, line)| {
                        json!({
                            "group": encode_group(*group),
                            "line": {"cost": line.cost, "pointer": line.pointer},
                        })
                    })
                    .collect()
            },
        ),
        ("Context", "markers") => replay(
            model,
            rust_name,
            cases,
            parse_context_count,
            |(contract, count)| context::markers(&contract, count),
            |value| {
                parse_vec(value, "markers", |marker| {
                    let marker = expect_array(marker, "marker");
                    (parse_group(&marker[0]), parse_usize(&marker[1], "number"))
                })
                .into_iter()
                .collect()
            },
            |markers| {
                markers
                    .iter()
                    .map(|(group, number)| json!([encode_group(*group), number]))
                    .collect()
            },
        ),
        ("Context", "cost") => replay(
            model,
            rust_name,
            cases,
            parse_context_count,
            |(contract, count)| context::costs(&contract, oracle_marker_cost)[count],
            |value| parse_usize(value, "cost"),
            |cost| json!(cost),
        ),
        ("Context", "plan") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "plan input");
                (
                    parse_context(get(object, "contract", "plan input")),
                    parse_usize(get(object, "budget", "plan input"), "budget"),
                )
            },
            |(contract, budget)| {
                context::plan(&context::costs(&contract, oracle_marker_cost), budget)
            },
            |value| (!value.is_null()).then(|| parse_usize(value, "plan")),
            |count| json!(count),
        ),
        ("Context", "smallest") => replay(
            model,
            rust_name,
            cases,
            parse_context,
            |contract| context::smallest(&context::costs(&contract, oracle_marker_cost)),
            |value| parse_usize(value, "smallest"),
            |budget| json!(budget),
        ),
        ("Context", "citations") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "citations input");
                let entries = parse_vec(
                    get(object, "entries", "citations input"),
                    "entries",
                    |entry| {
                        let entry = expect_object(entry, "Entry");
                        Entry {
                            pointer: expect_u64(get(entry, "pointer", "Entry"), "pointer"),
                            grade: expect_u64(get(entry, "grade", "Entry"), "grade"),
                            citation: get(entry, "citation", "Entry").as_u64(),
                        }
                    },
                );
                let (contract, count) = parse_context_count(value);
                (contract, entries, count)
            },
            |(contract, entries, count)| context::citations(&contract, &entries, count),
            |value| {
                parse_vec(value, "citations", |pair| {
                    let pair = expect_array(pair, "citation");
                    (
                        expect_u64(&pair[0], "pointer"),
                        expect_u64(&pair[1], "citation"),
                    )
                })
            },
            |citations| json!(citations),
        ),
        ("BundleTrust", "mismatched" | "extra") => replay(
            model,
            rust_name,
            cases,
            |value| {
                (
                    parse_files(&value["listed"]),
                    parse_files(&value["directory"]),
                )
            },
            |(listed, directory)| {
                if rust_name == "extra" {
                    trust_core::extra(&listed, &directory)
                } else {
                    trust_core::mismatched(&listed, &directory)
                }
            },
            parse_u64s,
            |names| json!(names),
        ),
        _ => return None,
    };
    Some(count)
}
