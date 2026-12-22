//! Differential oracle replay for `formal/oracle/*.json`.
//!
//! Run via `cargo test --lib formal_oracle`.
//!
//! The committed oracle JSON files are embedded at compile time with
//! `include_str!`, so the tests never read the filesystem at runtime and do not
//! depend on the current working directory. This module contains test-only
//! code; the runtime core stays free of I/O and external dependencies.

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::core::brief::{
        acceptance_checklist, closes_cycle, is_backedge, manifest_contains, reference_closure,
    };
    use crate::core::citation::{
        CitationFacts, DropReason, ProposedElement, SourceKind, VerifyResult, batch_counts,
        filter_batch, verify_element,
    };
    use crate::core::discovery::{
        Candidate, DiscoveredRoute, DiscoverySource, GateStatus, Method, RouteKey, Transport,
        insert_sorted, lookup_route, merge_candidates, merge_discovered, pick, source_grade,
    };
    use crate::core::evidence::{
        ElementKind, Evidence, apply_probe, is_admissible, merge_evidence,
    };
    use crate::core::merge::{
        AssembledSpec, Pointer, PointerEntry, SidecarEntry, SpecElement, admissible_entry,
        assemble_spec, canonicalize, claim_lt, insert_entry, kind_rank, merge_entry, ref_rank,
        resolves,
    };
    use crate::core::probe::{
        Observation, ObservedPresence, PrimType, ProbeOutcome, ProbeState, ProbeVerdict,
        apply_verdict, confirm, emits_task, reconcile, verdict_of,
    };
    use serde_json::{Value, json};

    const EVIDENCE_JSON: &str = include_str!("../../formal/oracle/Evidence.json");
    const CITATION_JSON: &str = include_str!("../../formal/oracle/Citation.json");
    const DISCOVERY_JSON: &str = include_str!("../../formal/oracle/Discovery.json");
    const MERGE_JSON: &str = include_str!("../../formal/oracle/Merge.json");
    const PROBE_JSON: &str = include_str!("../../formal/oracle/Probe.json");
    const BRIEF_JSON: &str = include_str!("../../formal/oracle/Brief.json");

    // ---------------------------------------------------------------------
    // JSON decoding helpers (documented Lean -> Rust encoding)
    // ---------------------------------------------------------------------

    fn expect_object<'a>(value: &'a Value, what: &str) -> &'a serde_json::Map<String, Value> {
        value
            .as_object()
            .unwrap_or_else(|| panic!("expected {what} to be a JSON object, got {value}"))
    }

    fn get<'a>(object: &'a serde_json::Map<String, Value>, key: &str, what: &str) -> &'a Value {
        object
            .get(key)
            .unwrap_or_else(|| panic!("missing field {key:?} in {what}: {object:?}"))
    }

    fn expect_array<'a>(value: &'a Value, what: &str) -> &'a Vec<Value> {
        value
            .as_array()
            .unwrap_or_else(|| panic!("expected {what} to be a JSON array, got {value}"))
    }

    fn expect_str<'a>(value: &'a Value, what: &str) -> &'a str {
        value
            .as_str()
            .unwrap_or_else(|| panic!("expected {what} to be a JSON string, got {value}"))
    }

    fn expect_bool(value: &Value, what: &str) -> bool {
        value
            .as_bool()
            .unwrap_or_else(|| panic!("expected {what} to be a JSON bool, got {value}"))
    }

    fn expect_u64(value: &Value, what: &str) -> u64 {
        value
            .as_u64()
            .unwrap_or_else(|| panic!("expected {what} to be an unsigned integer, got {value}"))
    }

    fn parse_opt_u64(value: &Value, what: &str) -> Option<u64> {
        if value.is_null() {
            None
        } else {
            Some(expect_u64(value, what))
        }
    }

    fn parse_vec<T>(value: &Value, what: &str, mut parse: impl FnMut(&Value) -> T) -> Vec<T> {
        expect_array(value, what).iter().map(&mut parse).collect()
    }

    fn parse_element_kind(value: &Value) -> ElementKind {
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

    fn parse_evidence(value: &Value) -> Evidence {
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

    fn parse_citation_facts(value: &Value) -> CitationFacts {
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

    fn parse_source_kind(value: &Value) -> SourceKind {
        match expect_str(value, "SourceKind") {
            "llmDraft" => SourceKind::LlmDraft,
            "deterministicStatic" => SourceKind::DeterministicStatic,
            other => panic!("unknown SourceKind {other:?}"),
        }
    }

    fn parse_drop_reason(value: &Value) -> DropReason {
        match expect_str(value, "DropReason") {
            "fileMissing" => DropReason::FileMissing,
            "rangeInvalid" => DropReason::RangeInvalid,
            "spanTooWide" => DropReason::SpanTooWide,
            "snippetMismatch" => DropReason::SnippetMismatch,
            "anchorMismatch" => DropReason::AnchorMismatch,
            other => panic!("unknown DropReason {other:?}"),
        }
    }

    fn parse_verify_result(value: &Value) -> VerifyResult {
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

    fn parse_proposed_element(value: &Value) -> ProposedElement {
        let object = expect_object(value, "ProposedElement");
        ProposedElement {
            source_kind: parse_source_kind(get(object, "sourceKind", "ProposedElement")),
            facts: parse_citation_facts(get(object, "facts", "ProposedElement")),
        }
    }

    fn parse_method(value: &Value) -> Method {
        match expect_str(value, "Method") {
            "get" => Method::Get,
            "post" => Method::Post,
            "put" => Method::Put,
            "patch" => Method::Patch,
            "delete" => Method::Delete,
            "head" => Method::Head,
            "options" => Method::Options,
            other => panic!("unknown Method {other:?}"),
        }
    }

    fn parse_route_key(value: &Value) -> RouteKey {
        let object = expect_object(value, "RouteKey");
        RouteKey {
            method: parse_method(get(object, "method", "RouteKey")),
            path: expect_u64(get(object, "path", "RouteKey"), "RouteKey.path"),
        }
    }

    fn parse_discovery_source(value: &Value) -> DiscoverySource {
        match expect_str(value, "DiscoverySource") {
            "adapterStatic" => DiscoverySource::AdapterStatic,
            "agentRegistered" => DiscoverySource::AgentRegistered,
            other => panic!("unknown DiscoverySource {other:?}"),
        }
    }

    fn parse_transport(value: &Value) -> Transport {
        match expect_str(value, "Transport") {
            "http" => Transport::Http,
            "sse" => Transport::Sse,
            "websocket" => Transport::Websocket,
            "staticFallback" => Transport::StaticFallback,
            other => panic!("unknown Transport {other:?}"),
        }
    }

    fn parse_gate_status(value: &Value) -> GateStatus {
        match expect_str(value, "GateStatus") {
            "pending" => GateStatus::Pending,
            "verified" => GateStatus::Verified,
            other => panic!("unknown GateStatus {other:?}"),
        }
    }

    fn parse_candidate(value: &Value) -> Candidate {
        let object = expect_object(value, "Candidate");
        Candidate {
            key: parse_route_key(get(object, "key", "Candidate")),
            source: parse_discovery_source(get(object, "source", "Candidate")),
            transport: parse_transport(get(object, "transport", "Candidate")),
        }
    }

    fn parse_discovered_route(value: &Value) -> DiscoveredRoute {
        let object = expect_object(value, "DiscoveredRoute");
        DiscoveredRoute {
            key: parse_route_key(get(object, "key", "DiscoveredRoute")),
            source: parse_discovery_source(get(object, "source", "DiscoveredRoute")),
            transport: parse_transport(get(object, "transport", "DiscoveredRoute")),
            evidence: parse_evidence(get(object, "evidence", "DiscoveredRoute")),
            gate: parse_gate_status(get(object, "gate", "DiscoveredRoute")),
        }
    }

    fn parse_opt_discovered_route(value: &Value) -> Option<DiscoveredRoute> {
        if value.is_null() {
            None
        } else {
            Some(parse_discovered_route(value))
        }
    }

    fn parse_pointer_entry(value: &Value) -> PointerEntry {
        let object = expect_object(value, "PointerEntry");
        PointerEntry {
            pointer: expect_u64(
                get(object, "pointer", "PointerEntry"),
                "PointerEntry.pointer",
            ),
            kind: parse_element_kind(get(object, "kind", "PointerEntry")),
            evidence: parse_evidence(get(object, "evidence", "PointerEntry")),
            ref_target: parse_opt_u64(
                get(object, "refTarget", "PointerEntry"),
                "PointerEntry.refTarget",
            ),
        }
    }

    fn parse_spec_element(value: &Value) -> SpecElement {
        let object = expect_object(value, "SpecElement");
        SpecElement {
            pointer: expect_u64(get(object, "pointer", "SpecElement"), "SpecElement.pointer"),
            kind: parse_element_kind(get(object, "kind", "SpecElement")),
            ref_target: parse_opt_u64(
                get(object, "refTarget", "SpecElement"),
                "SpecElement.refTarget",
            ),
        }
    }

    fn parse_sidecar_entry(value: &Value) -> SidecarEntry {
        let object = expect_object(value, "SidecarEntry");
        SidecarEntry {
            pointer: expect_u64(
                get(object, "pointer", "SidecarEntry"),
                "SidecarEntry.pointer",
            ),
            evidence: parse_evidence(get(object, "evidence", "SidecarEntry")),
        }
    }

    fn parse_assembled_spec(value: &Value) -> AssembledSpec {
        let object = expect_object(value, "AssembledSpec");
        AssembledSpec {
            elements: parse_vec(
                get(object, "elements", "AssembledSpec"),
                "AssembledSpec.elements",
                parse_spec_element,
            ),
            sidecar: parse_vec(
                get(object, "sidecar", "AssembledSpec"),
                "AssembledSpec.sidecar",
                parse_sidecar_entry,
            ),
            schemas: parse_vec(
                get(object, "schemas", "AssembledSpec"),
                "AssembledSpec.schemas",
                |v| expect_u64(v, "AssembledSpec.schemas element"),
            ),
        }
    }

    fn parse_prim_type(value: &Value) -> PrimType {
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

    fn parse_opt_prim_type(value: &Value) -> Option<PrimType> {
        if value.is_null() {
            None
        } else {
            Some(parse_prim_type(value))
        }
    }

    fn parse_observed_presence(value: &Value) -> ObservedPresence {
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

    fn parse_probe_verdict(value: &Value) -> ProbeVerdict {
        match expect_str(value, "ProbeVerdict") {
            "confirmed" => ProbeVerdict::Confirmed,
            "typeMismatch" => ProbeVerdict::TypeMismatch,
            "missingRequired" => ProbeVerdict::MissingRequired,
            "undocumentedField" => ProbeVerdict::UndocumentedField,
            "unexpectedStatus" => ProbeVerdict::UnexpectedStatus,
            other => panic!("unknown ProbeVerdict {other:?}"),
        }
    }

    fn parse_observation(value: &Value) -> Observation {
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

    fn parse_probe_state(value: &Value) -> ProbeState {
        let object = expect_object(value, "ProbeState");
        ProbeState {
            evidence: parse_evidence(get(object, "evidence", "ProbeState")),
            citation: parse_opt_u64(get(object, "citation", "ProbeState"), "ProbeState.citation"),
        }
    }

    fn parse_probe_outcome(value: &Value) -> ProbeOutcome {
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

    // ---------------------------------------------------------------------
    // JSON encoding helpers for exact comparison with the Lean output
    // ---------------------------------------------------------------------

    fn encode_element_kind(kind: ElementKind) -> Value {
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

    fn encode_evidence(evidence: Evidence) -> Value {
        match evidence {
            Evidence::Inferred => json!("inferred"),
            Evidence::Cited => json!("cited"),
            Evidence::Static => json!("static"),
            Evidence::Observed(count) => json!(["observed", count]),
        }
    }

    fn encode_drop_reason(reason: DropReason) -> Value {
        json!(match reason {
            DropReason::FileMissing => "fileMissing",
            DropReason::RangeInvalid => "rangeInvalid",
            DropReason::SpanTooWide => "spanTooWide",
            DropReason::SnippetMismatch => "snippetMismatch",
            DropReason::AnchorMismatch => "anchorMismatch",
        })
    }

    fn encode_verify_result(result: VerifyResult) -> Value {
        match result {
            VerifyResult::Kept(evidence) => json!(["kept", encode_evidence(evidence)]),
            VerifyResult::Dropped(reason) => json!(["dropped", encode_drop_reason(reason)]),
        }
    }

    fn encode_method(method: Method) -> Value {
        json!(match method {
            Method::Get => "get",
            Method::Post => "post",
            Method::Put => "put",
            Method::Patch => "patch",
            Method::Delete => "delete",
            Method::Head => "head",
            Method::Options => "options",
        })
    }

    fn encode_route_key(key: RouteKey) -> Value {
        json!({
            "method": encode_method(key.method),
            "path": key.path,
        })
    }

    fn encode_discovery_source(source: DiscoverySource) -> Value {
        json!(match source {
            DiscoverySource::AdapterStatic => "adapterStatic",
            DiscoverySource::AgentRegistered => "agentRegistered",
        })
    }

    fn encode_transport(transport: Transport) -> Value {
        json!(match transport {
            Transport::Http => "http",
            Transport::Sse => "sse",
            Transport::Websocket => "websocket",
            Transport::StaticFallback => "staticFallback",
        })
    }

    fn encode_gate_status(gate: GateStatus) -> Value {
        json!(match gate {
            GateStatus::Pending => "pending",
            GateStatus::Verified => "verified",
        })
    }

    fn encode_candidate(candidate: Candidate) -> Value {
        json!({
            "key": encode_route_key(candidate.key),
            "source": encode_discovery_source(candidate.source),
            "transport": encode_transport(candidate.transport),
        })
    }

    fn encode_discovered_route(route: DiscoveredRoute) -> Value {
        json!({
            "key": encode_route_key(route.key),
            "source": encode_discovery_source(route.source),
            "transport": encode_transport(route.transport),
            "evidence": encode_evidence(route.evidence),
            "gate": encode_gate_status(route.gate),
        })
    }

    fn encode_opt_discovered_route(route: Option<DiscoveredRoute>) -> Value {
        route.map_or(Value::Null, encode_discovered_route)
    }

    fn encode_opt_pointer(pointer: Option<Pointer>) -> Value {
        pointer.map_or(Value::Null, |value| json!(value))
    }

    fn encode_pointer_entry(entry: PointerEntry) -> Value {
        json!({
            "pointer": entry.pointer,
            "kind": encode_element_kind(entry.kind),
            "evidence": encode_evidence(entry.evidence),
            "refTarget": encode_opt_pointer(entry.ref_target),
        })
    }

    fn encode_spec_element(element: SpecElement) -> Value {
        json!({
            "pointer": element.pointer,
            "kind": encode_element_kind(element.kind),
            "refTarget": encode_opt_pointer(element.ref_target),
        })
    }

    fn encode_sidecar_entry(entry: SidecarEntry) -> Value {
        json!({
            "pointer": entry.pointer,
            "evidence": encode_evidence(entry.evidence),
        })
    }

    fn encode_assembled_spec(spec: &AssembledSpec) -> Value {
        json!({
            "elements": spec.elements.iter().copied().map(encode_spec_element).collect::<Vec<_>>(),
            "sidecar": spec.sidecar.iter().copied().map(encode_sidecar_entry).collect::<Vec<_>>(),
            "schemas": spec.schemas,
        })
    }

    fn encode_probe_verdict(verdict: ProbeVerdict) -> Value {
        json!(match verdict {
            ProbeVerdict::Confirmed => "confirmed",
            ProbeVerdict::TypeMismatch => "typeMismatch",
            ProbeVerdict::MissingRequired => "missingRequired",
            ProbeVerdict::UndocumentedField => "undocumentedField",
            ProbeVerdict::UnexpectedStatus => "unexpectedStatus",
        })
    }

    fn encode_probe_state(state: ProbeState) -> Value {
        json!({
            "evidence": encode_evidence(state.evidence),
            "citation": state.citation,
        })
    }

    fn encode_probe_outcome(outcome: ProbeOutcome) -> Value {
        json!({
            "verdict": encode_probe_verdict(outcome.verdict),
            "requeue": outcome.requeue,
            "evidence": encode_evidence(outcome.evidence),
            "citation": outcome.citation,
        })
    }

    // ---------------------------------------------------------------------
    // Generic replay harness
    // ---------------------------------------------------------------------

    fn replay<In, Out>(
        model: &str,
        rust_name: &str,
        cases: &[Value],
        decode_input: impl Fn(&Value) -> In,
        run: impl Fn(In) -> Out,
        decode_output: impl Fn(&Value) -> Out,
        encode_output: impl Fn(&Out) -> Value,
    ) -> usize
    where
        Out: PartialEq + std::fmt::Debug,
    {
        for (index, case) in cases.iter().enumerate() {
            let case_object = expect_object(case, "oracle case");
            let input_json = get(case_object, "input", "oracle case");
            let expected_json = get(case_object, "output", "oracle case");

            let input = decode_input(input_json);
            let actual = run(input);
            let expected = decode_output(expected_json);

            assert_eq!(
                actual, expected,
                "{model}::{rust_name} case {index}: input={input_json} expected_output={expected_json} actual={actual:?}"
            );

            let actual_json = encode_output(&actual);
            assert_eq!(
                &actual_json, expected_json,
                "{model}::{rust_name} case {index}: encoded output mismatch input={input_json} expected_output={expected_json} actual_output={actual_json}"
            );
        }
        cases.len()
    }

    fn replay_model(model: &str, json_text: &str) -> (usize, usize) {
        let root: Value = serde_json::from_str(json_text)
            .unwrap_or_else(|err| panic!("failed to parse {model} oracle JSON: {err}"));
        let root_object = expect_object(&root, "oracle root");
        let functions = expect_array(
            get(root_object, "functions", "oracle root"),
            "oracle functions",
        );

        let mut total_cases = 0usize;
        for (function_index, function) in functions.iter().enumerate() {
            let function_object = expect_object(function, "oracle function");
            let lean_name = expect_str(
                get(function_object, "lean", "oracle function"),
                "function lean name",
            );
            let rust_name = expect_str(
                get(function_object, "rust", "oracle function"),
                "function rust name",
            );
            let cases = expect_array(
                get(function_object, "cases", "oracle function"),
                "oracle function cases",
            );
            let count = match (model, rust_name) {
                // Evidence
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

                // Citation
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

                // Discovery
                ("Discovery", "Method::rank") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_method,
                    Method::rank,
                    |value| {
                        u32::try_from(expect_u64(value, "Method.rank output"))
                            .expect("Method.rank output fits u32")
                    },
                    |value| json!(value),
                ),
                ("Discovery", "DiscoverySource::rank") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_discovery_source,
                    DiscoverySource::rank,
                    |value| {
                        u32::try_from(expect_u64(value, "DiscoverySource.rank output"))
                            .expect("DiscoverySource.rank output fits u32")
                    },
                    |value| json!(value),
                ),
                ("Discovery", "Transport::rank") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_transport,
                    Transport::rank,
                    |value| {
                        u32::try_from(expect_u64(value, "Transport.rank output"))
                            .expect("Transport.rank output fits u32")
                    },
                    |value| json!(value),
                ),
                ("Discovery", "Candidate::rank") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_candidate,
                    Candidate::rank,
                    |value| {
                        u32::try_from(expect_u64(value, "Candidate.rank output"))
                            .expect("Candidate.rank output fits u32")
                    },
                    |value| json!(value),
                ),
                ("Discovery", "RouteKey::lt, RouteKey::le") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "RouteKey.lt/le input");
                        (
                            parse_route_key(get(object, "a", "RouteKey.lt/le input")),
                            parse_route_key(get(object, "b", "RouteKey.lt/le input")),
                        )
                    },
                    |(a, b)| (a.lt(b), a.le(b)),
                    |value| {
                        let object = expect_object(value, "RouteKey.lt/le output");
                        (
                            expect_bool(get(object, "lt", "RouteKey.lt/le output"), "lt"),
                            expect_bool(get(object, "le", "RouteKey.lt/le output"), "le"),
                        )
                    },
                    |(lt, le)| json!({"lt": lt, "le": le}),
                ),
                ("Discovery", "pick") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "pick input");
                        (
                            parse_candidate(get(object, "a", "pick input")),
                            parse_candidate(get(object, "b", "pick input")),
                        )
                    },
                    |(a, b)| pick(a, b),
                    parse_candidate,
                    |value| encode_candidate(*value),
                ),
                ("Discovery", "insert_sorted") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "insertSorted input");
                        (
                            parse_candidate(get(object, "candidate", "insertSorted input")),
                            parse_vec(
                                get(object, "table", "insertSorted input"),
                                "insertSorted.table",
                                parse_candidate,
                            ),
                        )
                    },
                    |(candidate, table)| insert_sorted(candidate, &table),
                    |value| parse_vec(value, "insertSorted output", parse_candidate),
                    |value| {
                        json!(
                            value
                                .iter()
                                .copied()
                                .map(encode_candidate)
                                .collect::<Vec<_>>()
                        )
                    },
                ),
                ("Discovery", "source_grade") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_discovery_source,
                    source_grade,
                    parse_evidence,
                    |value| encode_evidence(*value),
                ),
                ("Discovery", "Candidate::to_route") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_candidate,
                    Candidate::to_route,
                    parse_discovered_route,
                    |value| encode_discovered_route(*value),
                ),
                ("Discovery", "merge_candidates, merge_discovered") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| parse_vec(value, "mergeCandidates input", parse_candidate),
                    |claims| (merge_candidates(&claims), merge_discovered(&claims)),
                    |value| {
                        let object = expect_object(value, "mergeCandidates output");
                        (
                            parse_vec(
                                get(object, "candidates", "mergeCandidates output"),
                                "mergeCandidates.candidates",
                                parse_candidate,
                            ),
                            parse_vec(
                                get(object, "routes", "mergeCandidates output"),
                                "mergeCandidates.routes",
                                parse_discovered_route,
                            ),
                        )
                    },
                    |(candidates, routes)| {
                        json!({
                            "candidates": candidates.iter().copied().map(encode_candidate).collect::<Vec<_>>(),
                            "routes": routes.iter().copied().map(encode_discovered_route).collect::<Vec<_>>(),
                        })
                    },
                ),
                ("Discovery", "lookup_route") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "lookupRoute input");
                        (
                            parse_route_key(get(object, "key", "lookupRoute input")),
                            parse_vec(
                                get(object, "routes", "lookupRoute input"),
                                "lookupRoute.routes",
                                parse_discovered_route,
                            ),
                        )
                    },
                    |(key, routes)| lookup_route(key, &routes),
                    parse_opt_discovered_route,
                    |value| encode_opt_discovered_route(*value),
                ),

                // Merge
                ("Merge", "kind_rank") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_element_kind,
                    kind_rank,
                    |value| {
                        u32::try_from(expect_u64(value, "kindRank output"))
                            .expect("kindRank output fits u32")
                    },
                    |value| json!(value),
                ),
                ("Merge", "ref_rank") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_opt_u64_pointer,
                    ref_rank,
                    |value| expect_u64(value, "refRank output") as u128,
                    |value| json!(u64::try_from(*value).expect("refRank output fits u64")),
                ),
                ("Merge", "claim_lt") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_pointer_entry_pair,
                    |(a, b)| claim_lt(a, b),
                    |value| expect_bool(value, "claimLt output"),
                    |value| json!(value),
                ),
                ("Merge", "merge_entry") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_pointer_entry_pair,
                    |(a, b)| merge_entry(a, b),
                    parse_pointer_entry,
                    |value| encode_pointer_entry(*value),
                ),
                ("Merge", "insert_entry") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "insertEntry input");
                        (
                            parse_pointer_entry(get(object, "entry", "insertEntry input")),
                            parse_vec(
                                get(object, "table", "insertEntry input"),
                                "insertEntry.table",
                                parse_pointer_entry,
                            ),
                        )
                    },
                    |(entry, table)| insert_entry(entry, &table),
                    |value| parse_vec(value, "insertEntry output", parse_pointer_entry),
                    |value| {
                        json!(
                            value
                                .iter()
                                .copied()
                                .map(encode_pointer_entry)
                                .collect::<Vec<_>>()
                        )
                    },
                ),
                ("Merge", "canonicalize") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| parse_vec(value, "canonicalize input", parse_pointer_entry),
                    |entries| canonicalize(&entries),
                    |value| parse_vec(value, "canonicalize output", parse_pointer_entry),
                    |value| {
                        json!(
                            value
                                .iter()
                                .copied()
                                .map(encode_pointer_entry)
                                .collect::<Vec<_>>()
                        )
                    },
                ),
                ("Merge", "admissible_entry") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_pointer_entry,
                    admissible_entry,
                    |value| expect_bool(value, "admissibleEntry output"),
                    |value| json!(value),
                ),
                ("Merge", "resolves") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "resolves input");
                        (
                            parse_vec(
                                get(object, "schemas", "resolves input"),
                                "resolves.schemas",
                                |v| expect_u64(v, "resolves.schemas element"),
                            ),
                            parse_pointer_entry(get(object, "entry", "resolves input")),
                        )
                    },
                    |(schemas, entry)| resolves(&schemas, entry),
                    |value| expect_bool(value, "resolves output"),
                    |value| json!(value),
                ),
                ("Merge", "assemble_spec") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "assembleSpec input");
                        (
                            parse_vec(
                                get(object, "verified", "assembleSpec input"),
                                "assembleSpec.verified",
                                parse_pointer_entry,
                            ),
                            parse_vec(
                                get(object, "schemas", "assembleSpec input"),
                                "assembleSpec.schemas",
                                |v| expect_u64(v, "assembleSpec.schemas element"),
                            ),
                        )
                    },
                    |(verified, schemas)| assemble_spec(&verified, &schemas),
                    parse_assembled_spec,
                    encode_assembled_spec,
                ),

                // Probe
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

                // Brief
                ("Brief", "reference_closure") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "closure input");
                        let roots =
                            parse_vec(get(object, "roots", "closure input"), "roots", |value| {
                                expect_u64(value, "closure root")
                            });
                        let edge_list =
                            parse_vec(get(object, "edges", "closure input"), "edges", |value| {
                                let pair = expect_array(value, "closure edge");
                                assert_eq!(pair.len(), 2, "closure edge must have two ids");
                                (
                                    expect_u64(&pair[0], "closure edge source"),
                                    expect_u64(&pair[1], "closure edge target"),
                                )
                            });
                        let mut edges: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
                        for (source, target) in edge_list {
                            edges.entry(source).or_default().push(target);
                        }
                        (roots, edges)
                    },
                    |(roots, edges)| reference_closure(&roots, &edges),
                    |value| {
                        parse_vec(value, "closure output", |value| {
                            expect_u64(value, "closure output id")
                        })
                        .into_iter()
                        .collect::<BTreeSet<_>>()
                    },
                    |value| json!(value.iter().copied().collect::<Vec<_>>()),
                ),
                ("Brief", "acceptance_checklist") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| expect_u64(value, "checklist input"),
                    acceptance_checklist,
                    |value| expect_u64(value, "checklist output"),
                    |value| json!(value),
                ),
                ("Brief", "manifest_contains") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "manifestContains input");
                        let scope = parse_vec(
                            get(object, "scope", "manifestContains input"),
                            "scope",
                            |value| expect_u64(value, "scope operation"),
                        )
                        .into_iter()
                        .collect::<BTreeSet<_>>();
                        let operation = expect_u64(
                            get(object, "operation", "manifestContains input"),
                            "manifest operation",
                        );
                        (scope, operation)
                    },
                    |(scope, operation)| manifest_contains(&scope, &operation),
                    |value| expect_bool(value, "manifestContains output"),
                    |value| json!(value),
                ),
                ("Brief", "closes_cycle") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_cycle_input,
                    |(edges, source, target)| closes_cycle(&edges, &source, &target),
                    |value| expect_bool(value, "closesCycle output"),
                    |value| json!(value),
                ),
                ("Brief", "is_backedge") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_cycle_input,
                    |(edges, source, target)| is_backedge(&edges, &source, &target),
                    |value| expect_bool(value, "isBackedge output"),
                    |value| json!(value),
                ),

                _ => panic!(
                    "{model} function {function_index} ({lean_name} -> {rust_name}) has no replay arm"
                ),
            };
            assert_eq!(
                count,
                cases.len(),
                "{model}::{rust_name}: replay did not exercise every case"
            );
            total_cases += count;
        }
        (functions.len(), total_cases)
    }

    fn parse_cycle_input(value: &Value) -> (BTreeMap<u64, Vec<u64>>, u64, u64) {
        let object = expect_object(value, "cycle input");
        let edge_list = parse_vec(get(object, "edges", "cycle input"), "edges", |value| {
            let pair = expect_array(value, "cycle edge");
            assert_eq!(pair.len(), 2, "cycle edge must have two ids");
            (
                expect_u64(&pair[0], "cycle edge source"),
                expect_u64(&pair[1], "cycle edge target"),
            )
        });
        let mut edges: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for (source, target) in edge_list {
            edges.entry(source).or_default().push(target);
        }
        let source = expect_u64(get(object, "source", "cycle input"), "cycle source");
        let target = expect_u64(get(object, "target", "cycle input"), "cycle target");
        (edges, source, target)
    }

    fn parse_opt_u64_pointer(value: &Value) -> Option<u64> {
        parse_opt_u64(value, "refRank input")
    }

    fn parse_evidence_pair(value: &Value) -> (Evidence, Evidence) {
        let object = expect_object(value, "evidence pair input");
        (
            parse_evidence(get(object, "a", "evidence pair input")),
            parse_evidence(get(object, "b", "evidence pair input")),
        )
    }

    fn parse_pointer_entry_pair(value: &Value) -> (PointerEntry, PointerEntry) {
        let object = expect_object(value, "PointerEntry pair input");
        (
            parse_pointer_entry(get(object, "a", "PointerEntry pair input")),
            parse_pointer_entry(get(object, "b", "PointerEntry pair input")),
        )
    }

    fn oracle_case_counts(json_text: &str, model: &str) -> (usize, usize) {
        let root: Value = serde_json::from_str(json_text)
            .unwrap_or_else(|err| panic!("failed to parse {model} oracle JSON: {err}"));
        let root_object = expect_object(&root, "oracle root");
        let functions = expect_array(
            get(root_object, "functions", "oracle root"),
            "oracle functions",
        );
        let cases = functions
            .iter()
            .map(|function| {
                let function_object = expect_object(function, "oracle function");
                expect_array(
                    get(function_object, "cases", "oracle function"),
                    "oracle function cases",
                )
                .len()
            })
            .sum();
        (functions.len(), cases)
    }

    // ---------------------------------------------------------------------
    // Tests
    // ---------------------------------------------------------------------

    #[test]
    fn replays_evidence_oracle_vectors() {
        let (functions, cases) = replay_model("Evidence", EVIDENCE_JSON);
        assert_eq!((functions, cases), (5, 176));
    }

    #[test]
    fn replays_citation_oracle_vectors() {
        let (functions, cases) = replay_model("Citation", CITATION_JSON);
        assert_eq!((functions, cases), (4, 136));
    }

    #[test]
    fn replays_discovery_oracle_vectors() {
        let (functions, cases) = replay_model("Discovery", DISCOVERY_JSON);
        assert_eq!((functions, cases), (11, 657));
    }

    #[test]
    fn replays_merge_oracle_vectors() {
        let (functions, cases) = replay_model("Merge", MERGE_JSON);
        assert_eq!((functions, cases), (9, 846));
    }

    #[test]
    fn replays_probe_oracle_vectors() {
        let (functions, cases) = replay_model("Probe", PROBE_JSON);
        assert_eq!((functions, cases), (5, 734));
    }

    #[test]
    fn replays_brief_oracle_vectors() {
        let (functions, cases) = replay_model("Brief", BRIEF_JSON);
        assert_eq!((functions, cases), (5, 33));
    }

    #[test]
    fn oracle_files_contain_all_39_function_entries_and_2582_cases() {
        let models = [
            ("Evidence", EVIDENCE_JSON, 5usize, 176usize),
            ("Citation", CITATION_JSON, 4, 136),
            ("Discovery", DISCOVERY_JSON, 11, 657),
            ("Merge", MERGE_JSON, 9, 846),
            ("Probe", PROBE_JSON, 5, 734),
            ("Brief", BRIEF_JSON, 5, 33),
        ];
        let mut total_functions = 0usize;
        let mut total_cases = 0usize;
        for (model, json_text, expected_functions, expected_cases) in models {
            let (functions, cases) = oracle_case_counts(json_text, model);
            assert_eq!(
                (functions, cases),
                (expected_functions, expected_cases),
                "{model} oracle vector counts changed"
            );
            total_functions += functions;
            total_cases += cases;
        }
        assert_eq!(total_functions, 39);
        assert_eq!(total_cases, 2582);
    }
}
