pub(super) use crate::core::brief::{
    acceptance_checklist, closes_cycle, is_backedge, manifest_contains, reference_closure,
};
pub(super) use crate::core::bundle::{
    Element, Entry, Name, Row, effective_parameters, effective_security, gaps, member,
    operation_keys, operation_pointers, orphans, source_map,
};
pub(super) use crate::core::bundle_trust::{self as trust_core, Body, TrustedKey, Verdict, judge};
pub(super) use crate::core::citation::{
    CitationFacts, DropReason, ProposedElement, SourceKind, VerifyResult, batch_counts,
    filter_batch, verify_element,
};
pub(super) use crate::core::claim_scan::{
    BaseLocation, CitedFile, ClaimFacts, ClaimStatus, ClaimSummary, QueryMode, ScanEntry,
    SearchAnswer, SkipCounts, SkipReason, SnippetEntry, SnippetSearch, claim_status,
    first_symbol_hit, locate_at_base, scan_skip, snippet_search, summarize, symbol_answer,
    symbol_scan_eligible,
};
pub(super) use crate::core::constraint;
pub(super) use crate::core::context::{self, Block, Contract, Group, Line};
pub(super) use crate::core::discovery::{
    Candidate, DiscoveredRoute, DiscoverySource, GateStatus, Method, RouteKey, Transport,
    insert_sorted, lookup_route, merge_candidates, merge_discovered, pick, source_grade,
};
pub(super) use crate::core::evidence::{
    self as evidence_core, ElementKind, Evidence, ExampleOutcome, ExamplePolicy, ExampleSkip, Mark,
    Member, Origin, Shown, apply_probe, decide_example, is_admissible, merge_evidence,
    with_examples,
};
pub(super) use crate::core::fingerprint::{
    FingerprintDeltaClass, ModelContract, ModelDelta, ModelFingerprint, ModelLikelyRename,
    ModelOperation, ModelOperationView, ModelSchema, ModelSchemaView, model_canonical_shape,
    model_diff_fingerprints, model_field_value, model_fingerprint, model_is_prose_field,
    model_is_structural_field,
};
pub(super) use crate::core::gap_summary::{self as gap_core, Status, Tally, rebase};
pub(super) use crate::core::lexical::{Family, family_of, scan_text};
pub(super) use crate::core::lock::{
    self as lock_core, Drift, Lock, LockState, Outcome, Working, check_lock, combined_exit,
    write_lock,
};
pub(super) use crate::core::merge::{
    AssembledSpec, Pointer, PointerEntry, SidecarEntry, SpecElement, admissible_entry,
    assemble_spec, canonicalize, claim_lt, insert_entry, kind_rank, merge_entry, ref_rank,
    resolves,
};
pub(super) use crate::core::param_key::{self, Pattern, Shape};
pub(super) use crate::core::port_gate::{
    DeltaDecision, FingerprintSkew, GateDecision, PortEvidence, PortFailureClass, PortFlags,
    PortGrade, classify_delta, decide_gate, deltas_allowed, evidence_gap, evidence_missing_fails,
    gate_pass, port_gate_pass, skew_accepted, skew_fails, uncovered,
};
pub(super) use crate::core::probe::{
    Field, Mutation, NegativeOutcome, NegativeVerdict, Observation, ObservedPresence, Place,
    PrimType, ProbeOutcome, ProbeState, ProbeVerdict, Rule, Sent, apply_verdict, confirm,
    emits_task, fuzz, fuzz_pattern, reconcile, reconcile_negative, select_route, verdict_of,
};
pub(super) use crate::core::probe_replay::{self as replay_core, Problem, Segment, plan_problems};
pub(super) use crate::core::repo_scope::{
    Location, ReadScope, ReadTarget, Refusal, RepoPath, RootFacts, TrackProbe, classify, from_git,
    pinned_commit, read_path, read_scope, scope_paths, to_git,
};
pub(super) use crate::core::route_anchor::{
    ExportToken, Label, Token, anchor_matches, django_inline_matches, nextjs_export_matches,
    segment_anchor_matches,
};
pub(super) use crate::core::schema_inline;
pub(super) use crate::core::security::{
    self, Category, Confidence, Decision, Dictionary, Element as SecurityElement, Kind, Override,
    Selector,
};
pub(super) use crate::core::{fence as fence_core, serve as serve_core};
pub(super) use serde_json::{Value, json};
pub(super) use std::collections::{BTreeMap, BTreeSet};

mod brief_fingerprint;
mod bundle_lock;
mod cli_contract;
mod discovery_merge;
mod evidence_citation;
mod file_contract;
mod json;
mod lexical_routes;
mod port_gate;
mod probe;
mod repo_claim;
mod schema_security;
mod sqlite_contract;
mod sse_contract;

use brief_fingerprint::{parse_delta_class, parse_model_delta_list, parse_model_fingerprint};
use evidence_citation::{encode_element_kind, encode_evidence, parse_element_kind, parse_evidence};
use json::*;
use lexical_routes::{parse_parameters, parse_segments};
use port_gate::parse_token;
use schema_security::{
    encode_fence_refusal, inline_json, parse_category, parse_confidence, parse_fence_grant,
    parse_fence_host, parse_inline, parse_inline_fields,
};

const EVIDENCE_JSON: &str = include_str!("../../../../formal/oracle/Evidence.json");
const CITATION_JSON: &str = include_str!("../../../../formal/oracle/Citation.json");
const DISCOVERY_JSON: &str = include_str!("../../../../formal/oracle/Discovery.json");
const MERGE_JSON: &str = include_str!("../../../../formal/oracle/Merge.json");
const PROBE_JSON: &str = include_str!("../../../../formal/oracle/Probe.json");
const BRIEF_JSON: &str = include_str!("../../../../formal/oracle/Brief.json");
const FINGERPRINT_JSON: &str = include_str!("../../../../formal/oracle/Fingerprint.json");
const PORT_GATE_JSON: &str = include_str!("../../../../formal/oracle/PortGate.json");
const REPO_SCOPE_JSON: &str = include_str!("../../../../formal/oracle/RepoScope.json");
const CLAIM_SCAN_JSON: &str = include_str!("../../../../formal/oracle/ClaimScan.json");
const LEXICAL_JSON: &str = include_str!("../../../../formal/oracle/Lexical.json");
const ROUTE_ANCHOR_JSON: &str = include_str!("../../../../formal/oracle/RouteAnchor.json");
const GAP_SUMMARY_JSON: &str = include_str!("../../../../formal/oracle/GapSummary.json");
const SECURITY_JSON: &str = include_str!("../../../../formal/oracle/Security.json");
const PROBE_REPLAY_JSON: &str = include_str!("../../../../formal/oracle/ProbeReplay.json");
const SCHEMA_INLINE_JSON: &str = include_str!("../../../../formal/oracle/SchemaInline.json");
const CONSTRAINT_JSON: &str = include_str!("../../../../formal/oracle/Constraint.json");
const PARAM_KEY_JSON: &str = include_str!("../../../../formal/oracle/ParamKey.json");
const BUNDLE_JSON: &str = include_str!("../../../../formal/oracle/Bundle.json");
const LOCK_JSON: &str = include_str!("../../../../formal/oracle/Lock.json");
const BUNDLE_TRUST_JSON: &str = include_str!("../../../../formal/oracle/BundleTrust.json");
const SERVE_JSON: &str = include_str!("../../../../formal/oracle/Serve.json");
const CONTEXT_JSON: &str = include_str!("../../../../formal/oracle/Context.json");
const CLI_CONTRACT_JSON: &str = include_str!("../../../../formal/oracle/CliContract.json");
const CLI_FINGERPRINT_JSON: &str = include_str!("../../../../formal/oracle/CliFingerprint.json");
const CLI_PORT_GATE_JSON: &str = include_str!("../../../../formal/oracle/CliPortGate.json");
const SSE_CONTRACT_JSON: &str = include_str!("../../../../formal/oracle/SseContract.json");
const FILE_CONTRACT_JSON: &str = include_str!("../../../../formal/oracle/FileContract.json");
const SQLITE_CONTRACT_JSON: &str = include_str!("../../../../formal/oracle/SqliteContract.json");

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
        let count = evidence_citation::replay_arm(model, rust_name, cases)
            .or_else(|| discovery_merge::replay_arm(model, rust_name, cases))
            .or_else(|| probe::replay_arm(model, rust_name, cases))
            .or_else(|| brief_fingerprint::replay_arm(model, rust_name, cases))
            .or_else(|| port_gate::replay_arm(model, rust_name, cases))
            .or_else(|| repo_claim::replay_arm(model, rust_name, cases))
            .or_else(|| lexical_routes::replay_arm(model, rust_name, cases))
            .or_else(|| bundle_lock::replay_arm(model, rust_name, cases))
            .or_else(|| schema_security::replay_arm(model, rust_name, cases))
            .or_else(|| cli_contract::replay_arm(model, rust_name, cases))
            .or_else(|| sse_contract::replay_arm(model, rust_name, cases))
            .or_else(|| file_contract::replay_arm(model, rust_name, cases))
            .or_else(|| sqlite_contract::replay_arm(model, rust_name, cases))
            .unwrap_or_else(|| {
                panic!(
                    "{model} function {function_index} ({lean_name} -> {rust_name}) has no replay arm"
                )
            });
        assert_eq!(
            count,
            cases.len(),
            "{model}::{rust_name}: replay did not exercise every case"
        );
        total_cases += count;
    }
    (functions.len(), total_cases)
}

pub(super) fn replay<In, Out>(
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
#[test]
fn replays_evidence_oracle_vectors() {
    let (functions, cases) = replay_model("Evidence", EVIDENCE_JSON);
    assert_eq!((functions, cases), (8, 954));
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
    assert_eq!((functions, cases), (9, 7339));
}
#[test]
fn replays_brief_oracle_vectors() {
    let (functions, cases) = replay_model("Brief", BRIEF_JSON);
    assert_eq!((functions, cases), (5, 33));
}
#[test]
fn replays_fingerprint_oracle_vectors() {
    let (functions, cases) = replay_model("Fingerprint", FINGERPRINT_JSON);
    assert_eq!((functions, cases), (6, 136));
}
#[test]
fn replays_port_gate_oracle_vectors() {
    let (functions, cases) = replay_model("PortGate", PORT_GATE_JSON);
    assert_eq!((functions, cases), (10, 713));
}
#[test]
fn replays_repo_scope_oracle_vectors() {
    let (functions, cases) = replay_model("RepoScope", REPO_SCOPE_JSON);
    assert_eq!((functions, cases), (7, 769));
}
#[test]
fn replays_claim_scan_oracle_vectors() {
    let (functions, cases) = replay_model("ClaimScan", CLAIM_SCAN_JSON);
    assert_eq!((functions, cases), (8, 1233));
}
#[test]
fn replays_lexical_oracle_vectors() {
    let (functions, cases) = replay_model("Lexical", LEXICAL_JSON);
    assert_eq!((functions, cases), (2, 4750));
}
#[test]
fn replays_route_anchor_oracle_vectors() {
    let (functions, cases) = replay_model("RouteAnchor", ROUTE_ANCHOR_JSON);
    assert_eq!((functions, cases), (4, 4370));
}
#[test]
fn replays_param_key_oracle_vectors() {
    let (functions, cases) = replay_model("ParamKey", PARAM_KEY_JSON);
    assert_eq!((functions, cases), (7, 16065));
}
#[test]
fn replays_lock_oracle_vectors() {
    let (functions, cases) = replay_model("Lock", LOCK_JSON);
    assert_eq!((functions, cases), (4, 748));
}
#[test]
fn replays_bundle_trust_oracle_vectors() {
    let (functions, cases) = replay_model("BundleTrust", BUNDLE_TRUST_JSON);
    assert_eq!((functions, cases), (4, 4299));
}
#[test]
fn replays_context_oracle_vectors() {
    let (functions, cases) = replay_model("Context", CONTEXT_JSON);
    assert_eq!((functions, cases), (6, 4132));
}
#[test]
fn replays_constraint_oracle_vectors() {
    let (functions, cases) = replay_model("Constraint", CONSTRAINT_JSON);
    assert_eq!((functions, cases), (5, 9972));
}
#[test]
fn replays_schema_inline_oracle_vectors() {
    let (functions, cases) = replay_model("SchemaInline", SCHEMA_INLINE_JSON);
    assert_eq!((functions, cases), (3, 4850));
}
#[test]
fn replays_bundle_oracle_vectors() {
    let (functions, cases) = replay_model("Bundle", BUNDLE_JSON);
    assert_eq!((functions, cases), (8, 1755));
}
#[test]
fn replays_gap_summary_oracle_vectors() {
    let (functions, cases) = replay_model("GapSummary", GAP_SUMMARY_JSON);
    assert_eq!((functions, cases), (2, 2626));
}
#[test]
fn replays_security_oracle_vectors() {
    let (functions, cases) = replay_model("Security", SECURITY_JSON);
    assert_eq!((functions, cases), (7, 8128));
}
#[test]
fn replays_serve_oracle_vectors() {
    let (functions, cases) = replay_model("Serve", SERVE_JSON);
    assert_eq!((functions, cases), (4, 5712));
}
/// Tokens such as `1` and `12` where one starts another, to show that only
/// whole tokens match.
fn pointer_text(value: &Value) -> String {
    parse_u64s(value)
        .iter()
        .map(|token| "/1".to_owned() + &"2".repeat(expect_index(*token)))
        .collect()
}
/// The tokens that [`pointer_text`] wrote.
fn pointer_tokens(pointer: &str) -> Vec<u64> {
    pointer
        .split('/')
        .skip(1)
        .map(|token| u64::try_from(token.len()).expect("token"))
        .collect()
}
fn expect_index(token: u64) -> usize {
    usize::try_from(token).expect("token") - 1
}
#[test]
fn replays_probe_replay_oracle_vectors() {
    let (functions, cases) = replay_model("ProbeReplay", PROBE_REPLAY_JSON);
    assert_eq!((functions, cases), (3, 614));
}
#[test]
fn replays_cli_contract_oracle_vectors() {
    let (functions, cases) = replay_model("CliContract", CLI_CONTRACT_JSON);
    assert_eq!((functions, cases), (9, 107));
}
#[test]
fn replays_cli_fingerprint_oracle_vectors() {
    let (functions, cases) = replay_model("CliFingerprint", CLI_FINGERPRINT_JSON);
    assert_eq!((functions, cases), (4, 30));
}
#[test]
fn replays_cli_port_gate_oracle_vectors() {
    let (functions, cases) = replay_model("CliPortGate", CLI_PORT_GATE_JSON);
    assert_eq!((functions, cases), (4, 59));
}
#[test]
fn replays_sse_contract_oracle_vectors() {
    let (functions, cases) = replay_model("SseContract", SSE_CONTRACT_JSON);
    assert_eq!((functions, cases), (5, 62));
}
#[test]
fn replays_file_contract_oracle_vectors() {
    let (functions, cases) = replay_model("FileContract", FILE_CONTRACT_JSON);
    assert_eq!((functions, cases), (6, 93));
}
#[test]
fn replays_sqlite_contract_oracle_vectors() {
    let (functions, cases) = replay_model("SqliteContract", SQLITE_CONTRACT_JSON);
    assert_eq!((functions, cases), (5, 77));
}
#[test]
fn oracle_files_contain_all_169_function_entries_and_81265_cases() {
    let models = [
        ("Evidence", EVIDENCE_JSON, 8usize, 954usize),
        ("Citation", CITATION_JSON, 4, 136),
        ("Discovery", DISCOVERY_JSON, 11, 657),
        ("Merge", MERGE_JSON, 9, 846),
        ("Probe", PROBE_JSON, 9, 7339),
        ("Brief", BRIEF_JSON, 5, 33),
        ("Fingerprint", FINGERPRINT_JSON, 6, 136),
        ("PortGate", PORT_GATE_JSON, 10, 713),
        ("RepoScope", REPO_SCOPE_JSON, 7, 769),
        ("ClaimScan", CLAIM_SCAN_JSON, 8, 1233),
        ("Lexical", LEXICAL_JSON, 2, 4750),
        ("RouteAnchor", ROUTE_ANCHOR_JSON, 4, 4370),
        ("Bundle", BUNDLE_JSON, 8, 1755),
        ("ProbeReplay", PROBE_REPLAY_JSON, 3, 614),
        ("ParamKey", PARAM_KEY_JSON, 7, 16065),
        ("Lock", LOCK_JSON, 4, 748),
        ("BundleTrust", BUNDLE_TRUST_JSON, 4, 4299),
        ("Context", CONTEXT_JSON, 6, 4132),
        ("SchemaInline", SCHEMA_INLINE_JSON, 3, 4850),
        ("Constraint", CONSTRAINT_JSON, 5, 9972),
        ("GapSummary", GAP_SUMMARY_JSON, 2, 2626),
        ("Security", SECURITY_JSON, 7, 8128),
        ("Serve", SERVE_JSON, 4, 5712),
        ("CliContract", CLI_CONTRACT_JSON, 9, 107),
        ("CliFingerprint", CLI_FINGERPRINT_JSON, 4, 30),
        ("CliPortGate", CLI_PORT_GATE_JSON, 4, 59),
        ("SseContract", SSE_CONTRACT_JSON, 5, 62),
        ("FileContract", FILE_CONTRACT_JSON, 6, 93),
        ("SqliteContract", SQLITE_CONTRACT_JSON, 5, 77),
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
    assert_eq!(total_functions, 169);
    assert_eq!(total_cases, 81265);
}
