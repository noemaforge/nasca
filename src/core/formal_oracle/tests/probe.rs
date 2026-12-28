use super::*;
pub(super) fn parse_prim_type(value: &Value) -> PrimType {
    match expect_str(value, "PrimType") {
        "null" => PrimType::Null,
        "bool" => PrimType::Bool,
        "int" => PrimType::Int,
        "number" => PrimType::Number,
        "string" => PrimType::String,
        "array" => PrimType::Array,
        "object" => PrimType::Object,
        other => panic!("unknown PrimType {other:?}"),
    }
}
pub(super) fn parse_opt_prim_type(value: &Value) -> Option<PrimType> {
    if value.is_null() {
        None
    } else {
        Some(parse_prim_type(value))
    }
}
pub(super) fn parse_observed_presence(value: &Value) -> ObservedPresence {
    match value {
        Value::String(name) => {
            assert_eq!(
                name.as_str(),
                "missing",
                "unknown ObservedPresence {name:?}"
            );
            ObservedPresence::Missing
        }
        Value::Array(items) => {
            let [tag, prim] = items.as_slice() else {
                panic!("expected ObservedPresence array of length 2, got {value}");
            };
            assert_eq!(
                expect_str(tag, "ObservedPresence constructor"),
                "present",
                "unknown ObservedPresence constructor {tag}"
            );
            ObservedPresence::Present(parse_prim_type(prim))
        }
        other => panic!("expected ObservedPresence string or array, got {other}"),
    }
}
pub(super) fn parse_probe_verdict(value: &Value) -> ProbeVerdict {
    match expect_str(value, "ProbeVerdict") {
        "confirmed" => ProbeVerdict::Confirmed,
        "typeMismatch" => ProbeVerdict::TypeMismatch,
        "missingRequired" => ProbeVerdict::MissingRequired,
        "undocumentedField" => ProbeVerdict::UndocumentedField,
        "unexpectedStatus" => ProbeVerdict::UnexpectedStatus,
        other => panic!("unknown ProbeVerdict {other:?}"),
    }
}
pub(super) fn encode_probe_verdict(verdict: ProbeVerdict) -> Value {
    json!(match verdict {
        ProbeVerdict::Confirmed => "confirmed",
        ProbeVerdict::TypeMismatch => "typeMismatch",
        ProbeVerdict::MissingRequired => "missingRequired",
        ProbeVerdict::UndocumentedField => "undocumentedField",
        ProbeVerdict::UnexpectedStatus => "unexpectedStatus",
    })
}
pub(super) fn parse_observation(value: &Value) -> Observation {
    let object = expect_object(value, "Observation");
    Observation {
        status_ok: expect_bool(
            get(object, "statusOk", "Observation"),
            "Observation.statusOk",
        ),
        expected: parse_opt_prim_type(get(object, "expected", "Observation")),
        required: expect_bool(
            get(object, "required", "Observation"),
            "Observation.required",
        ),
        observed: parse_observed_presence(get(object, "observed", "Observation")),
    }
}
pub(super) fn parse_place(value: &Value) -> Place {
    match expect_str(value, "Place") {
        "path" => Place::Path,
        "query" => Place::Query,
        "header" => Place::Header,
        "body" => Place::Body,
        other => panic!("unknown Place {other:?}"),
    }
}
pub(super) const NEGATIVE_VERDICTS: [(&str, NegativeVerdict); 5] = [
    ("rejected", NegativeVerdict::Rejected),
    ("accepted", NegativeVerdict::Accepted),
    ("serverError", NegativeVerdict::ServerError),
    ("unexpected", NegativeVerdict::Unexpected),
    ("blocked", NegativeVerdict::Blocked),
];
pub(super) const RULES: [(&str, Rule); 9] = [
    ("required", Rule::Required),
    ("type", Rule::Type),
    ("enum", Rule::Enum),
    ("minimum", Rule::Minimum),
    ("maximum", Rule::Maximum),
    ("minLength", Rule::MinLength),
    ("maxLength", Rule::MaxLength),
    ("minItems", Rule::MinItems),
    ("pattern", Rule::Pattern),
];
pub(super) fn by_name<T: Copy>(table: &[(&str, T)], value: &Value, what: &str) -> T {
    let name = expect_str(value, what);
    table
        .iter()
        .find(|(known, _)| *known == name)
        .unwrap_or_else(|| panic!("unknown {what} {name:?}"))
        .1
}
pub(super) fn name_of<T: PartialEq>(table: &[(&'static str, T)], value: &T) -> &'static str {
    table
        .iter()
        .find(|(_, known)| known == value)
        .expect("every value has a name")
        .0
}
pub(super) fn parse_negative_outcome(value: &Value) -> NegativeOutcome {
    let object = expect_object(value, "NegativeOutcome");
    let field = |name| get(object, name, "NegativeOutcome");
    NegativeOutcome {
        verdict: by_name(&NEGATIVE_VERDICTS, field("verdict"), "NegativeVerdict"),
        requeue: expect_bool(field("requeue"), "NegativeOutcome.requeue"),
        evidence: parse_evidence(field("evidence")),
        citation: parse_opt_u64(field("citation"), "NegativeOutcome.citation"),
    }
}
pub(super) fn encode_negative_outcome(outcome: &NegativeOutcome) -> Value {
    json!({
        "verdict": name_of(&NEGATIVE_VERDICTS, &outcome.verdict),
        "requeue": outcome.requeue,
        "evidence": encode_evidence(outcome.evidence),
        "citation": outcome.citation,
    })
}
pub(super) fn parse_field(value: &Value) -> Field {
    let object = expect_object(value, "Field");
    let field = |name| get(object, name, "Field");
    let int = |value: &Value| value.as_i64().expect("Field: an i64");
    let opt_int = |name| Some(field(name)).filter(|value| !value.is_null()).map(int);
    Field {
        place: parse_place(field("place")),
        ty: parse_prim_type(field("ty")),
        required: expect_bool(field("required"), "Field.required"),
        enum_texts: parse_vec(field("enumTexts"), "Field.enumTexts", |value| {
            expect_str(value, "Field.enumTexts").to_owned()
        }),
        enum_ints: parse_vec(field("enumInts"), "Field.enumInts", int),
        minimum: opt_int("minimum"),
        exclusive_minimum: opt_int("exclusiveMinimum"),
        maximum: opt_int("maximum"),
        exclusive_maximum: opt_int("exclusiveMaximum"),
        min_length: parse_opt_u64(field("minLength"), "Field.minLength"),
        max_length: parse_opt_u64(field("maxLength"), "Field.maxLength"),
        min_items: parse_opt_u64(field("minItems"), "Field.minItems"),
    }
}
pub(super) fn parse_mutation(value: &Value) -> Mutation {
    let [rule, sent] = value.as_array().expect("Mutation").as_slice() else {
        panic!("Mutation: two elements");
    };
    let sent = match sent {
        Value::String(name) => match name.as_str() {
            "omitted" => Sent::Omitted,
            "emptyArray" => Sent::EmptyArray,
            "emptyObject" => Sent::EmptyObject,
            other => panic!("unknown Sent {other:?}"),
        },
        other => match other.as_array().expect("Sent").as_slice() {
            [tag, value] if tag == "text" => Sent::Text(expect_str(value, "Sent.text").to_owned()),
            [tag, value] if tag == "int" => Sent::Int(value.as_i64().expect("Sent.int")),
            [tag, value] if tag == "bool" => Sent::Bool(expect_bool(value, "Sent.bool")),
            _ => panic!("unknown Sent {other}"),
        },
    };
    Mutation {
        rule: by_name(&RULES, rule, "Rule"),
        sent,
    }
}
pub(super) fn encode_mutation(mutation: &Mutation) -> Value {
    let sent = match &mutation.sent {
        Sent::Omitted => json!("omitted"),
        Sent::EmptyArray => json!("emptyArray"),
        Sent::EmptyObject => json!("emptyObject"),
        Sent::Text(text) => json!(["text", text]),
        Sent::Int(value) => json!(["int", value]),
        Sent::Bool(value) => json!(["bool", value]),
    };
    json!([name_of(&RULES, &mutation.rule), sent])
}
pub(super) fn parse_probe_state(value: &Value) -> ProbeState {
    let object = expect_object(value, "ProbeState");
    ProbeState {
        evidence: parse_evidence(get(object, "evidence", "ProbeState")),
        citation: parse_opt_u64(get(object, "citation", "ProbeState"), "ProbeState.citation"),
    }
}
pub(super) fn encode_probe_state(state: ProbeState) -> Value {
    json!({
        "evidence": encode_evidence(state.evidence),
        "citation": state.citation,
    })
}
pub(super) fn parse_probe_outcome(value: &Value) -> ProbeOutcome {
    let object = expect_object(value, "ProbeOutcome");
    ProbeOutcome {
        verdict: parse_probe_verdict(get(object, "verdict", "ProbeOutcome")),
        requeue: expect_bool(
            get(object, "requeue", "ProbeOutcome"),
            "ProbeOutcome.requeue",
        ),
        evidence: parse_evidence(get(object, "evidence", "ProbeOutcome")),
        citation: parse_opt_u64(
            get(object, "citation", "ProbeOutcome"),
            "ProbeOutcome.citation",
        ),
    }
}
pub(super) fn encode_probe_outcome(outcome: ProbeOutcome) -> Value {
    json!({
        "verdict": encode_probe_verdict(outcome.verdict),
        "requeue": outcome.requeue,
        "evidence": encode_evidence(outcome.evidence),
        "citation": outcome.citation,
    })
}
pub(super) fn parse_statuses(value: &Value) -> Vec<u16> {
    parse_u64s(value)
        .into_iter()
        .map(|status| u16::try_from(status).expect("status"))
        .collect()
}
pub(super) fn parse_replay_operation(value: &Value) -> replay_core::Operation<u64> {
    let context = "ProbeReplay operation";
    let object = expect_object(value, context);
    replay_core::Operation {
        method: expect_u64(get(object, "method", context), context),
        path: parse_segments(get(object, "path", context)),
        params: parse_u64s(get(object, "params", context)),
        statuses: parse_statuses(get(object, "statuses", context)),
        classes: parse_statuses(get(object, "classes", context)),
        has_default: expect_bool(get(object, "hasDefault", context), context),
        has_body: expect_bool(get(object, "hasBody", context), context),
    }
}
pub(super) fn parse_replay_step(value: &Value) -> replay_core::Step<u64> {
    let context = "ProbeReplay step";
    let object = expect_object(value, context);
    replay_core::Step {
        method: expect_u64(get(object, "method", context), context),
        path: parse_segments(get(object, "path", context)),
        params: parse_u64s(get(object, "params", context)),
        statuses: parse_statuses(get(object, "statuses", context)),
        has_body: expect_bool(get(object, "hasBody", context), context),
    }
}
pub(super) fn encode_problem((step, problem): &(usize, Problem<u64>)) -> Value {
    match problem {
        Problem::NoOperation => json!({"step": step, "problem": "noOperation"}),
        Problem::UndeclaredParam(name) => {
            json!({"step": step, "problem": "undeclaredParam", "value": name})
        }
        Problem::UndeclaredStatus(status) => {
            json!({"step": step, "problem": "undeclaredStatus", "value": status})
        }
        Problem::UndeclaredBody => json!({"step": step, "problem": "undeclaredBody"}),
    }
}
pub(super) fn parse_run(value: &Value) -> BTreeMap<u64, BTreeSet<u64>> {
    let mut run: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for pair in expect_array(value, "ProbeReplay run") {
        let pair = expect_array(pair, "ProbeReplay pair");
        let key = expect_u64(&pair[0], "ProbeReplay element");
        // A null observation is an attempt without an answer.
        run.entry(key)
            .or_default()
            .extend(parse_nullable_u64(&pair[1], "ProbeReplay observation"));
    }
    run
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("Probe", "verdict_of") => replay(
            model,
            rust_name,
            cases,
            parse_observation,
            verdict_of,
            parse_probe_verdict,
            |value| encode_probe_verdict(*value),
        ),
        ("Probe", "emits_task") => replay(
            model,
            rust_name,
            cases,
            parse_probe_verdict,
            emits_task,
            |value| expect_bool(value, "emitsTask output"),
            |value| json!(value),
        ),
        ("Probe", "confirm") => replay(
            model,
            rust_name,
            cases,
            parse_evidence,
            confirm,
            parse_evidence,
            |value| encode_evidence(*value),
        ),
        ("Probe", "apply_verdict") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "applyVerdict input");
                (
                    parse_probe_verdict(get(object, "verdict", "applyVerdict input")),
                    parse_probe_state(get(object, "state", "applyVerdict input")),
                )
            },
            |(verdict, state)| apply_verdict(verdict, state),
            parse_probe_state,
            |value| encode_probe_state(*value),
        ),
        ("Probe", "reconcile") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "reconcile input");
                (
                    parse_observation(get(object, "observation", "reconcile input")),
                    parse_probe_state(get(object, "state", "reconcile input")),
                )
            },
            |(observation, state)| reconcile(observation, state),
            parse_probe_outcome,
            |value| encode_probe_outcome(*value),
        ),
        ("Probe", "select_route") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "selectRoute input");
                let list = |value: &Value| {
                    parse_vec(value, "selectRoute input", |value| {
                        value.as_bool().expect("a truth value")
                    })
                };
                let named = get(object, "named", "selectRoute input");
                (
                    (!named.is_null()).then(|| list(named)),
                    list(get(object, "calls", "selectRoute input")),
                )
            },
            |(named, calls)| {
                select_route(named.as_deref(), &calls)
                    .map(|index| u64::try_from(index).expect("an index"))
            },
            |value| parse_opt_nat(value, "selectRoute output"),
            |value| json!(value),
        ),
        ("Probe", "reconcile_negative") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "reconcileNegative input";
                let object = expect_object(value, context);
                let status = |value: &Value| {
                    u16::try_from(expect_u64(value, context)).expect("an HTTP status")
                };
                (
                    parse_place(get(object, "place", context)),
                    parse_vec(get(object, "expected", context), context, status),
                    status(get(object, "status", context)),
                    parse_probe_state(get(object, "state", context)),
                )
            },
            |(place, expected, status, state)| reconcile_negative(place, &expected, status, state),
            parse_negative_outcome,
            encode_negative_outcome,
        ),
        ("Probe", "fuzz") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "fuzz input";
                let object = expect_object(value, context);
                (
                    expect_u64(get(object, "seed", context), context),
                    expect_u64(get(object, "index", context), context),
                    parse_field(get(object, "field", context)),
                )
            },
            |(seed, index, field)| fuzz(seed, index, &field),
            |value| parse_vec(value, "fuzz output", parse_mutation),
            |value| Value::Array(value.iter().map(encode_mutation).collect()),
        ),
        ("Probe", "fuzz_pattern") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "fuzzPattern input";
                let object = expect_object(value, context);
                (
                    expect_u64(get(object, "seed", context), context),
                    expect_u64(get(object, "index", context), context),
                    expect_str(get(object, "acceptedStarts", context), context).to_owned(),
                )
            },
            |(seed, index, starts)| {
                fuzz_pattern(seed, index, |text| text.starts_with(|c| starts.contains(c)))
            },
            |value| {
                Some(value)
                    .filter(|value| !value.is_null())
                    .map(parse_mutation)
            },
            |value| value.as_ref().map_or(Value::Null, encode_mutation),
        ),
        ("ProbeReplay", "plan_problems") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "planProblems input");
                (
                    parse_vec(
                        get(object, "operations", "planProblems input"),
                        "planProblems.operations",
                        parse_replay_operation,
                    ),
                    parse_vec(
                        get(object, "steps", "planProblems input"),
                        "planProblems.steps",
                        parse_replay_step,
                    ),
                )
            },
            |(operations, steps)| {
                plan_problems(&operations, &steps)
                    .iter()
                    .map(encode_problem)
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),
        ("ProbeReplay", "classify") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "classify input");
                let seen = |key| {
                    parse_u64s(get(object, key, "classify input"))
                        .into_iter()
                        .collect::<BTreeSet<u64>>()
                };
                (seen("original"), seen("port"))
            },
            |(original, port)| json!(replay_core::classify(&original, &port)),
            Value::clone,
            Value::clone,
        ),
        ("ProbeReplay", "compare") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "compare input");
                (
                    parse_run(get(object, "original", "compare input")),
                    parse_run(get(object, "port", "compare input")),
                )
            },
            |(original, port)| {
                replay_core::compare(&original, &port)
                    .into_iter()
                    .map(|(element, result)| json!({"element": element, "result": result}))
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),
        _ => return None,
    };
    Some(count)
}
