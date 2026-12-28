use super::*;
pub(super) fn parse_element_kind(value: &Value) -> ElementKind {
    match expect_str(value, "ElementKind") {
        "operation" => ElementKind::Operation,
        "param" => ElementKind::Param,
        "requestField" => ElementKind::RequestField,
        "responseField" => ElementKind::ResponseField,
        "statusCode" => ElementKind::StatusCode,
        "header" => ElementKind::Header,
        "security" => ElementKind::Security,
        "description" => ElementKind::Description,
        other => panic!("unknown ElementKind {other:?}"),
    }
}
pub(super) fn encode_element_kind(kind: ElementKind) -> Value {
    json!(match kind {
        ElementKind::Operation => "operation",
        ElementKind::Param => "param",
        ElementKind::RequestField => "requestField",
        ElementKind::ResponseField => "responseField",
        ElementKind::StatusCode => "statusCode",
        ElementKind::Header => "header",
        ElementKind::Security => "security",
        ElementKind::Description => "description",
    })
}
pub(super) fn parse_mark(value: &Value) -> Mark {
    match value.as_str() {
        Some("clear") => Mark::Clear,
        Some("undocumented") => Mark::Undocumented(None),
        Some(other) => panic!("unknown Mark {other}"),
        None if value[0] == "undocumented" => Mark::Undocumented(Some(parse_category(&value[1]))),
        None => {
            assert_eq!(value[0], "sensitive", "Mark");
            Mark::Sensitive(parse_category(&value[1]))
        }
    }
}
pub(super) fn encode_mark(mark: Mark) -> Value {
    match mark {
        Mark::Clear => json!("clear"),
        Mark::Undocumented(None) => json!("undocumented"),
        Mark::Undocumented(Some(category)) => json!(["undocumented", category]),
        Mark::Sensitive(category) => json!(["sensitive", category]),
    }
}
pub(super) fn parse_body(value: &Value) -> evidence_core::Body {
    if let Some(text) = value.get("scalar") {
        let text = expect_str(text, "Body.scalar");
        return evidence_core::Body::Scalar(serde_json::from_str(text).expect("JSON text"));
    }
    let array = value.get("array").is_some();
    let members = &value[if array { "array" } else { "object" }];
    evidence_core::Body::Group {
        array,
        members: parse_vec(members, "Body members", |member| Member {
            name: expect_str(&member[0], "Member.name").to_owned(),
            mark: parse_mark(&member[1]),
            value: parse_body(&member[2]),
        }),
    }
}
pub(super) fn encode_shown(shown: &Shown) -> Value {
    match shown {
        Shown::Scalar(value) => json!({"scalar": value.to_string()}),
        Shown::Redacted(category) => json!({"redacted": category}),
        Shown::Group { array, members } => {
            let members: Vec<Value> = members
                .iter()
                .map(|(name, value)| json!([name, encode_shown(value)]))
                .collect();
            json!({if *array { "array" } else { "object" }: members})
        }
    }
}
pub(super) fn parse_captured(value: &Value) -> evidence_core::Captured {
    let origin: Origin = serde_json::from_value(value["origin"].clone()).expect("Origin");
    evidence_core::Captured {
        origin,
        fits: expect_bool(&value["fits"], "Captured.fits"),
        mark: parse_mark(&value["mark"]),
        body: parse_body(&value["body"]),
    }
}
pub(super) fn parse_example_policy(value: &Value) -> ExamplePolicy {
    serde_json::from_value(value["policy"].clone()).expect("ExamplePolicy")
}
pub(super) fn encode_example_decision(decision: &evidence_core::ExampleDecision) -> Value {
    let hidden: Vec<Value> = decision
        .hidden
        .iter()
        .map(|hidden| json!([hidden.path, encode_mark(hidden.mark)]))
        .collect();
    json!({
        "origin": decision.origin,
        "outcome": match &decision.outcome {
            ExampleOutcome::Merged(shown) => json!(["merged", encode_shown(shown)]),
            ExampleOutcome::Skipped(ExampleSkip::Unfit) => json!(["skipped", "unfit"]),
            ExampleOutcome::Skipped(ExampleSkip::Undocumented) => {
                json!(["skipped", "undocumented"])
            }
            ExampleOutcome::Skipped(ExampleSkip::Sensitive) => json!(["skipped", "sensitive"]),
        },
        "hidden": hidden,
    })
}
pub(super) fn parse_evidence(value: &Value) -> Evidence {
    match value {
        Value::String(name) => match name.as_str() {
            "inferred" => Evidence::Inferred,
            "cited" => Evidence::Cited,
            "static" => Evidence::Static,
            other => panic!("unknown Evidence constructor {other:?}"),
        },
        Value::Array(items) => {
            let [tag, count] = items.as_slice() else {
                panic!("expected Evidence payload array of length 2, got {value}");
            };
            assert_eq!(
                expect_str(tag, "Evidence constructor tag"),
                "observed",
                "unknown Evidence constructor {tag}"
            );
            let count = expect_u64(count, "observed count");
            let count = u32::try_from(count)
                .unwrap_or_else(|_| panic!("observed count {count} does not fit u32"));
            Evidence::Observed(count)
        }
        other => panic!("expected Evidence string or array, got {other}"),
    }
}
pub(super) fn encode_evidence(evidence: Evidence) -> Value {
    match evidence {
        Evidence::Inferred => json!("inferred"),
        Evidence::Cited => json!("cited"),
        Evidence::Static => json!("static"),
        Evidence::Observed(count) => json!(["observed", count]),
    }
}
pub(super) fn parse_evidence_pair(value: &Value) -> (Evidence, Evidence) {
    let object = expect_object(value, "evidence pair input");
    (
        parse_evidence(get(object, "a", "evidence pair input")),
        parse_evidence(get(object, "b", "evidence pair input")),
    )
}
pub(super) fn parse_citation_facts(value: &Value) -> CitationFacts {
    let object = expect_object(value, "CitationFacts");
    CitationFacts {
        file_exists: expect_bool(get(object, "fileExists", "CitationFacts"), "fileExists"),
        range_valid: expect_bool(get(object, "rangeValid", "CitationFacts"), "rangeValid"),
        span_within_cap: expect_bool(
            get(object, "spanWithinCap", "CitationFacts"),
            "spanWithinCap",
        ),
        snippet_matches: expect_bool(
            get(object, "snippetMatches", "CitationFacts"),
            "snippetMatches",
        ),
        anchor_matches: expect_bool(
            get(object, "anchorMatches", "CitationFacts"),
            "anchorMatches",
        ),
    }
}
pub(super) fn parse_source_kind(value: &Value) -> SourceKind {
    match expect_str(value, "SourceKind") {
        "llmDraft" => SourceKind::LlmDraft,
        "deterministicStatic" => SourceKind::DeterministicStatic,
        other => panic!("unknown SourceKind {other:?}"),
    }
}
pub(super) fn parse_drop_reason(value: &Value) -> DropReason {
    match expect_str(value, "DropReason") {
        "fileMissing" => DropReason::FileMissing,
        "rangeInvalid" => DropReason::RangeInvalid,
        "spanTooWide" => DropReason::SpanTooWide,
        "snippetMismatch" => DropReason::SnippetMismatch,
        "anchorMismatch" => DropReason::AnchorMismatch,
        other => panic!("unknown DropReason {other:?}"),
    }
}
pub(super) fn encode_drop_reason(reason: DropReason) -> Value {
    json!(match reason {
        DropReason::FileMissing => "fileMissing",
        DropReason::RangeInvalid => "rangeInvalid",
        DropReason::SpanTooWide => "spanTooWide",
        DropReason::SnippetMismatch => "snippetMismatch",
        DropReason::AnchorMismatch => "anchorMismatch",
    })
}
pub(super) fn parse_verify_result(value: &Value) -> VerifyResult {
    let items = expect_array(value, "VerifyResult");
    let [tag, payload] = items.as_slice() else {
        panic!("expected VerifyResult array of length 2, got {value}");
    };
    match expect_str(tag, "VerifyResult constructor") {
        "kept" => VerifyResult::Kept(parse_evidence(payload)),
        "dropped" => VerifyResult::Dropped(parse_drop_reason(payload)),
        other => panic!("unknown VerifyResult constructor {other:?}"),
    }
}
pub(super) fn encode_verify_result(result: VerifyResult) -> Value {
    match result {
        VerifyResult::Kept(evidence) => json!(["kept", encode_evidence(evidence)]),
        VerifyResult::Dropped(reason) => json!(["dropped", encode_drop_reason(reason)]),
    }
}
pub(super) fn parse_proposed_element(value: &Value) -> ProposedElement {
    let object = expect_object(value, "ProposedElement");
    ProposedElement {
        source_kind: parse_source_kind(get(object, "sourceKind", "ProposedElement")),
        facts: parse_citation_facts(get(object, "facts", "ProposedElement")),
    }
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("Evidence", "ElementKind::is_structural") => replay(
            model,
            rust_name,
            cases,
            parse_element_kind,
            ElementKind::is_structural,
            |value| expect_bool(value, "isStructural output"),
            |value| json!(value),
        ),
        ("Evidence", "is_admissible") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "isAdmissible input");
                (
                    parse_element_kind(get(object, "kind", "isAdmissible input")),
                    parse_evidence(get(object, "evidence", "isAdmissible input")),
                )
            },
            |(kind, evidence)| is_admissible(kind, evidence),
            |value| expect_bool(value, "isAdmissible output"),
            |value| json!(value),
        ),
        ("Evidence", "merge_evidence") => replay(
            model,
            rust_name,
            cases,
            parse_evidence_pair,
            |(a, b)| merge_evidence(a, b),
            parse_evidence,
            |value| encode_evidence(*value),
        ),
        ("Evidence", "Evidence::le") => replay(
            model,
            rust_name,
            cases,
            parse_evidence_pair,
            |(a, b)| a.le(b),
            |value| expect_bool(value, "Evidence.le output"),
            |value| json!(value),
        ),
        ("Evidence", "apply_probe") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "applyProbe input");
                (
                    expect_bool(
                        get(object, "confirmed", "applyProbe input"),
                        "applyProbe.confirmed",
                    ),
                    parse_evidence(get(object, "evidence", "applyProbe input")),
                )
            },
            |(confirmed, evidence)| apply_probe(confirmed, evidence),
            parse_evidence,
            |value| encode_evidence(*value),
        ),
        ("Evidence", "Mark::of") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let verdict = &value["verdict"];
                let verdict = (!verdict.is_null()).then(|| {
                    let outcome = &verdict["outcome"];
                    security::Verdict {
                        outcome: (!outcome.is_null())
                            .then(|| (parse_category(&outcome[0]), parse_confidence(&outcome[1]))),
                        dictionary: None,
                        applied: None,
                    }
                });
                (expect_bool(&value["named"], "Mark.of named"), verdict)
            },
            |(named, verdict)| Mark::of(named, verdict.as_ref()),
            parse_mark,
            |value| encode_mark(*value),
        ),
        ("Evidence", "decide_example") => replay(
            model,
            rust_name,
            cases,
            |value| (parse_example_policy(value), parse_captured(value)),
            |(policy, captured)| encode_example_decision(&decide_example(policy, &captured)),
            Value::clone,
            Value::clone,
        ),
        ("Evidence", "with_examples") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let captured = parse_vec(&value["captured"], "captured", parse_captured);
                (parse_example_policy(value), captured)
            },
            |(policy, captured)| {
                let decisions: Vec<_> = captured
                    .iter()
                    .map(|captured| decide_example(policy, captured))
                    .collect();
                with_examples(&decisions)
                    .iter()
                    .map(|example| {
                        json!({
                            "origin": example.origin,
                            "value": encode_shown(&example.value),
                        })
                    })
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),
        ("Citation", "CitationFacts::all") => replay(
            model,
            rust_name,
            cases,
            parse_citation_facts,
            CitationFacts::all,
            |value| expect_bool(value, "CitationFacts.all output"),
            |value| json!(value),
        ),
        ("Citation", "verify_element") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "verifyElement input");
                (
                    parse_source_kind(get(object, "sourceKind", "verifyElement input")),
                    parse_citation_facts(get(object, "facts", "verifyElement input")),
                )
            },
            |(source_kind, facts)| verify_element(source_kind, facts),
            parse_verify_result,
            |value| encode_verify_result(*value),
        ),
        ("Citation", "filter_batch") => replay(
            model,
            rust_name,
            cases,
            |value| parse_vec(value, "filterBatch input", parse_proposed_element),
            |batch| filter_batch(&batch),
            |value| {
                let object = expect_object(value, "filterBatch output");
                (
                    parse_vec(
                        get(object, "kept", "filterBatch output"),
                        "filterBatch.kept",
                        parse_evidence,
                    ),
                    parse_vec(
                        get(object, "dropped", "filterBatch output"),
                        "filterBatch.dropped",
                        parse_drop_reason,
                    ),
                )
            },
            |(kept, dropped)| {
                json!({
                    "kept": kept.iter().copied().map(encode_evidence).collect::<Vec<_>>(),
                    "dropped": dropped.iter().copied().map(encode_drop_reason).collect::<Vec<_>>(),
                })
            },
        ),
        ("Citation", "batch_counts") => replay(
            model,
            rust_name,
            cases,
            |value| parse_vec(value, "batchCounts input", parse_proposed_element),
            |batch| batch_counts(&batch),
            |value| {
                let object = expect_object(value, "batchCounts output");
                let kept = expect_u64(
                    get(object, "kept", "batchCounts output"),
                    "batchCounts.kept",
                );
                let dropped = expect_u64(
                    get(object, "dropped", "batchCounts output"),
                    "batchCounts.dropped",
                );
                (
                    usize::try_from(kept).expect("batchCounts kept fits usize"),
                    usize::try_from(dropped).expect("batchCounts dropped fits usize"),
                )
            },
            |(kept, dropped)| json!({"kept": kept, "dropped": dropped}),
        ),
        _ => return None,
    };
    Some(count)
}
