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
    use crate::core::bundle::{
        Element, Entry, Name, Row, effective_parameters, effective_security, gaps, member,
        operation_keys, operation_pointers, orphans, source_map,
    };
    use crate::core::bundle_trust::{self as trust_core, Body, TrustedKey, Verdict, judge};
    use crate::core::citation::{
        CitationFacts, DropReason, ProposedElement, SourceKind, VerifyResult, batch_counts,
        filter_batch, verify_element,
    };
    use crate::core::claim_scan::{
        BaseLocation, CitedFile, ClaimFacts, ClaimStatus, ClaimSummary, QueryMode, ScanEntry,
        SearchAnswer, SkipCounts, SkipReason, SnippetEntry, SnippetSearch, claim_status,
        first_symbol_hit, locate_at_base, scan_skip, snippet_search, summarize, symbol_answer,
        symbol_scan_eligible,
    };
    use crate::core::constraint;
    use crate::core::context::{self, Block, Contract, Group, Line};
    use crate::core::discovery::{
        Candidate, DiscoveredRoute, DiscoverySource, GateStatus, Method, RouteKey, Transport,
        insert_sorted, lookup_route, merge_candidates, merge_discovered, pick, source_grade,
    };
    use crate::core::evidence::{
        self as evidence_core, ElementKind, Evidence, ExampleOutcome, ExamplePolicy, ExampleSkip,
        Mark, Member, Origin, Shown, apply_probe, decide_example, is_admissible, merge_evidence,
        with_examples,
    };
    use crate::core::fingerprint::{
        FingerprintDeltaClass, ModelContract, ModelDelta, ModelFingerprint, ModelLikelyRename,
        ModelOperation, ModelOperationView, ModelSchema, ModelSchemaView, model_canonical_shape,
        model_diff_fingerprints, model_field_value, model_fingerprint, model_is_prose_field,
        model_is_structural_field,
    };
    use crate::core::gap_summary::{self as gap_core, Status, Tally, rebase};
    use crate::core::lexical::{Family, family_of, scan_text};
    use crate::core::lock::{
        self as lock_core, Drift, Lock, LockState, Outcome, Working, check_lock, combined_exit,
        write_lock,
    };
    use crate::core::merge::{
        AssembledSpec, Pointer, PointerEntry, SidecarEntry, SpecElement, admissible_entry,
        assemble_spec, canonicalize, claim_lt, insert_entry, kind_rank, merge_entry, ref_rank,
        resolves,
    };
    use crate::core::param_key::{self, Pattern, Shape};
    use crate::core::port_gate::{
        DeltaDecision, FingerprintSkew, GateDecision, PortEvidence, PortFailureClass, PortFlags,
        PortGrade, classify_delta, decide_gate, deltas_allowed, evidence_gap,
        evidence_missing_fails, gate_pass, port_gate_pass, skew_accepted, skew_fails, uncovered,
    };
    use crate::core::probe::{
        Field, Mutation, NegativeOutcome, NegativeVerdict, Observation, ObservedPresence, Place,
        PrimType, ProbeOutcome, ProbeState, ProbeVerdict, Rule, Sent, apply_verdict, confirm,
        emits_task, fuzz, fuzz_pattern, reconcile, reconcile_negative, select_route, verdict_of,
    };
    use crate::core::probe_replay::{self as replay_core, Problem, Segment, plan_problems};
    use crate::core::repo_scope::{
        Location, ReadScope, ReadTarget, Refusal, RepoPath, RootFacts, TrackProbe, classify,
        from_git, pinned_commit, read_path, read_scope, scope_paths, to_git,
    };
    use crate::core::route_anchor::{Label, Token, anchor_matches};
    use crate::core::schema_inline;
    use crate::core::security::{
        self, Category, Confidence, Decision, Dictionary, Element as SecurityElement, Kind,
        Override, Selector,
    };
    use crate::core::{fence as fence_core, serve as serve_core};
    use serde_json::{Value, json};

    const EVIDENCE_JSON: &str = include_str!("../../formal/oracle/Evidence.json");
    const CITATION_JSON: &str = include_str!("../../formal/oracle/Citation.json");
    const DISCOVERY_JSON: &str = include_str!("../../formal/oracle/Discovery.json");
    const MERGE_JSON: &str = include_str!("../../formal/oracle/Merge.json");
    const PROBE_JSON: &str = include_str!("../../formal/oracle/Probe.json");
    const BRIEF_JSON: &str = include_str!("../../formal/oracle/Brief.json");
    const FINGERPRINT_JSON: &str = include_str!("../../formal/oracle/Fingerprint.json");
    const PORT_GATE_JSON: &str = include_str!("../../formal/oracle/PortGate.json");
    const REPO_SCOPE_JSON: &str = include_str!("../../formal/oracle/RepoScope.json");
    const CLAIM_SCAN_JSON: &str = include_str!("../../formal/oracle/ClaimScan.json");
    const LEXICAL_JSON: &str = include_str!("../../formal/oracle/Lexical.json");
    const ROUTE_ANCHOR_JSON: &str = include_str!("../../formal/oracle/RouteAnchor.json");
    const GAP_SUMMARY_JSON: &str = include_str!("../../formal/oracle/GapSummary.json");
    const SECURITY_JSON: &str = include_str!("../../formal/oracle/Security.json");
    const PROBE_REPLAY_JSON: &str = include_str!("../../formal/oracle/ProbeReplay.json");
    const SCHEMA_INLINE_JSON: &str = include_str!("../../formal/oracle/SchemaInline.json");
    const CONSTRAINT_JSON: &str = include_str!("../../formal/oracle/Constraint.json");
    const PARAM_KEY_JSON: &str = include_str!("../../formal/oracle/ParamKey.json");
    const BUNDLE_JSON: &str = include_str!("../../formal/oracle/Bundle.json");
    const LOCK_JSON: &str = include_str!("../../formal/oracle/Lock.json");
    const BUNDLE_TRUST_JSON: &str = include_str!("../../formal/oracle/BundleTrust.json");
    const SERVE_JSON: &str = include_str!("../../formal/oracle/Serve.json");
    const CONTEXT_JSON: &str = include_str!("../../formal/oracle/Context.json");

    fn parse_fence_host(value: &Value) -> fence_core::Host<'_> {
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

    fn parse_fence_grant(value: &Value) -> fence_core::Grant {
        fence_core::Grant {
            allow_remote: expect_bool(&value["allowRemote"], "grant"),
            confirm_remote: expect_bool(&value["confirmRemote"], "grant"),
            mutations: expect_bool(&value["mutations"], "grant"),
        }
    }

    fn encode_fence_refusal(refusal: fence_core::Refusal) -> Value {
        match refusal {
            fence_core::Refusal::RemoteNotAllowed => json!("remoteNotAllowed"),
            fence_core::Refusal::RemoteNotConfirmed => json!("remoteNotConfirmed"),
            fence_core::Refusal::Mutation => json!("mutation"),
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

    fn serve_surface(
        value: &Value,
        grant: &str,
    ) -> (serve_core::Surface, Vec<serve_core::Operation>) {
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

    fn parse_segments(value: &Value) -> Vec<Segment<u64>> {
        parse_vec(value, "ProbeReplay path", |segment| {
            if segment.is_null() {
                Segment::Hole
            } else {
                Segment::Literal(expect_u64(segment, "ProbeReplay segment"))
            }
        })
    }

    fn parse_key_token(value: &Value) -> param_key::Token {
        let context = "ParamKey token";
        if let Some(name) = value.as_str() {
            return match name {
                "scope" => param_key::Token::Scope,
                "closer" => param_key::Token::Closer,
                "comma" => param_key::Token::Comma,
                "stop" => param_key::Token::Stop,
                "symbol" => param_key::Token::Symbol,
                other => panic!("unknown ParamKey token {other}"),
            };
        }
        let object = expect_object(value, context);
        if let Some(text) = object.get("word") {
            param_key::Token::Word(expect_u64(text, context))
        } else if let Some(text) = object.get("literal") {
            param_key::Token::Literal {
                text: expect_u64(text, context),
                stem: parse_nullable_u64(get(object, "stem", context), context),
            }
        } else if let Some(names) = object.get("binder") {
            param_key::Token::Binder(parse_u64s(names))
        } else {
            param_key::Token::Opener(expect_u64(get(object, "opener", context), context))
        }
    }

    fn parse_constraint_token(value: &Value) -> constraint::Token {
        use constraint::Token;
        let context = "Constraint token";
        match value.as_str() {
            Some("renamed") => Token::Renamed,
            Some("assign") => Token::Assign,
            Some("opener") => Token::Opener,
            Some("symbol") => Token::Symbol,
            Some(other) => panic!("unknown Constraint token {other}"),
            None => {
                let (kind, id) = expect_object(value, context).iter().next().expect(context);
                match kind.as_str() {
                    "literal" => Token::Literal(expect_u64(id, context)),
                    "number" => Token::Number(expect_u64(id, context)),
                    "label" => Token::Label(expect_u64(id, context)),
                    "member" => Token::Member(parse_vec(id, context, |id| expect_u64(id, context))),
                    other => panic!("unknown Constraint token {other}"),
                }
            }
        }
    }

    fn parse_key_shape(value: &Value) -> Shape {
        match value.as_str() {
            Some("argument") => Shape::Argument,
            Some("stem") => Shape::Stem,
            Some("record") => Shape::Record,
            _ => {
                if let Some(labelled_with) = value.get("labelledWith") {
                    Shape::LabelledWith(
                        expect_u64(&labelled_with["label"], "ParamKey labelledWith.label"),
                        expect_u64(
                            &labelled_with["companion"],
                            "ParamKey labelledWith.companion",
                        ),
                    )
                } else {
                    Shape::Labelled(expect_u64(&value["labelled"], "ParamKey shape"))
                }
            }
        }
    }

    fn parse_key_binding_rhs(value: &Value) -> param_key::BindingRhs {
        let context = "ParamKey binding rhs";
        let object = expect_object(value, context);
        if let Some(val) = object.get("lit") {
            param_key::BindingRhs::Lit(expect_u64(val, context))
        } else {
            param_key::BindingRhs::Alias(expect_u64(get(object, "alias", context), context))
        }
    }

    fn parse_key_bindings(value: &Value) -> param_key::Bindings {
        parse_vec(value, "ParamKey bindings", |entry| {
            let context = "ParamKey binding";
            let object = expect_object(entry, context);
            (
                expect_u64(get(object, "key", context), context),
                parse_key_binding_rhs(get(object, "rhs", context)),
            )
        })
    }

    fn parse_key_form(value: &Value) -> param_key::Form {
        let context = "ParamKey form";
        let object = expect_object(value, context);
        param_key::Form {
            opening: parse_vec(get(object, "opening", context), context, |pattern| {
                if pattern.as_str() == Some("anyWord") {
                    Pattern::AnyWord
                } else {
                    Pattern::Token(parse_key_token(pattern))
                }
            }),
            shape: parse_key_shape(get(object, "shape", context)),
            location: expect_u64(get(object, "location", context), context),
            annotates: expect_bool(get(object, "annotates", context), context),
        }
    }

    /// The form table that every `accesses` and `anchors` case uses.
    fn key_forms() -> &'static [param_key::Form] {
        static FORMS: std::sync::OnceLock<Vec<param_key::Form>> = std::sync::OnceLock::new();
        FORMS.get_or_init(|| {
            let vectors: Value = serde_json::from_str(PARAM_KEY_JSON).expect("ParamKey JSON");
            let accesses = expect_array(&vectors["functions"], "ParamKey functions")
                .iter()
                .find(|function| function["rust"] == "accesses")
                .expect("accesses");
            parse_vec(
                &accesses["cases"][0]["input"]["forms"],
                "ParamKey forms",
                parse_key_form,
            )
        })
    }

    fn parse_inline(value: &Value) -> schema_inline::Schema<u64, u64> {
        let object = expect_object(value, "SchemaInline schema");
        match object.get("ref") {
            Some(name) => schema_inline::Schema::Ref(expect_u64(name, "SchemaInline ref")),
            None => schema_inline::Schema::Node(
                expect_u64(&value["label"], "SchemaInline label"),
                parse_inline_fields(&value["fields"]),
            ),
        }
    }

    fn parse_inline_fields(value: &Value) -> schema_inline::Fields<u64, u64> {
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

    fn inline_json(schema: &schema_inline::Schema<u64, u64>) -> Value {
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

    fn parse_statuses(value: &Value) -> Vec<u16> {
        parse_u64s(value)
            .into_iter()
            .map(|status| u16::try_from(status).expect("status"))
            .collect()
    }

    fn parse_replay_operation(value: &Value) -> replay_core::Operation<u64> {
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

    fn parse_replay_step(value: &Value) -> replay_core::Step<u64> {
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

    fn encode_problem((step, problem): &(usize, Problem<u64>)) -> Value {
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

    fn parse_run(value: &Value) -> BTreeMap<u64, BTreeSet<u64>> {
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

    type BundleElements = Vec<Element<u64>>;
    type BundleEntries = Vec<Entry<u64, u64, u64>>;

    fn parse_nullable_u64(value: &Value, context: &str) -> Option<u64> {
        (!value.is_null()).then(|| expect_u64(value, context))
    }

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

    fn parse_u64s(value: &Value) -> Vec<u64> {
        parse_vec(value, "Bundle pointers", |item| {
            expect_u64(item, "Bundle pointer")
        })
    }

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

    fn parse_strings(value: &Value) -> Vec<String> {
        parse_vec(value, "Security strings", |text| {
            expect_str(text, "Security string").to_owned()
        })
    }

    fn parse_category(value: &Value) -> Category {
        match expect_str(value, "Category") {
            "secret" => Category::Secret,
            "financial" => Category::Financial,
            "health" => Category::Health,
            "pii" => Category::Pii,
            other => panic!("unknown Category {other}"),
        }
    }

    fn parse_confidence(value: &Value) -> Confidence {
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

    fn parse_mark(value: &Value) -> Mark {
        match value.as_str() {
            Some("clear") => Mark::Clear,
            Some("undocumented") => Mark::Undocumented(None),
            Some(other) => panic!("unknown Mark {other}"),
            None if value[0] == "undocumented" => {
                Mark::Undocumented(Some(parse_category(&value[1])))
            }
            None => {
                assert_eq!(value[0], "sensitive", "Mark");
                Mark::Sensitive(parse_category(&value[1]))
            }
        }
    }

    fn encode_mark(mark: Mark) -> Value {
        match mark {
            Mark::Clear => json!("clear"),
            Mark::Undocumented(None) => json!("undocumented"),
            Mark::Undocumented(Some(category)) => json!(["undocumented", category]),
            Mark::Sensitive(category) => json!(["sensitive", category]),
        }
    }

    fn parse_body(value: &Value) -> evidence_core::Body {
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

    fn encode_shown(shown: &Shown) -> Value {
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

    fn parse_captured(value: &Value) -> evidence_core::Captured {
        let origin: Origin = serde_json::from_value(value["origin"].clone()).expect("Origin");
        evidence_core::Captured {
            origin,
            fits: expect_bool(&value["fits"], "Captured.fits"),
            mark: parse_mark(&value["mark"]),
            body: parse_body(&value["body"]),
        }
    }

    fn parse_example_policy(value: &Value) -> ExamplePolicy {
        serde_json::from_value(value["policy"].clone()).expect("ExamplePolicy")
    }

    fn encode_example_decision(decision: &evidence_core::ExampleDecision) -> Value {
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

    fn parse_place(value: &Value) -> Place {
        match expect_str(value, "Place") {
            "path" => Place::Path,
            "query" => Place::Query,
            "header" => Place::Header,
            "body" => Place::Body,
            other => panic!("unknown Place {other:?}"),
        }
    }

    const NEGATIVE_VERDICTS: [(&str, NegativeVerdict); 5] = [
        ("rejected", NegativeVerdict::Rejected),
        ("accepted", NegativeVerdict::Accepted),
        ("serverError", NegativeVerdict::ServerError),
        ("unexpected", NegativeVerdict::Unexpected),
        ("blocked", NegativeVerdict::Blocked),
    ];

    const RULES: [(&str, Rule); 9] = [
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

    fn by_name<T: Copy>(table: &[(&str, T)], value: &Value, what: &str) -> T {
        let name = expect_str(value, what);
        table
            .iter()
            .find(|(known, _)| *known == name)
            .unwrap_or_else(|| panic!("unknown {what} {name:?}"))
            .1
    }

    fn name_of<T: PartialEq>(table: &[(&'static str, T)], value: &T) -> &'static str {
        table
            .iter()
            .find(|(_, known)| known == value)
            .expect("every value has a name")
            .0
    }

    fn parse_negative_outcome(value: &Value) -> NegativeOutcome {
        let object = expect_object(value, "NegativeOutcome");
        let field = |name| get(object, name, "NegativeOutcome");
        NegativeOutcome {
            verdict: by_name(&NEGATIVE_VERDICTS, field("verdict"), "NegativeVerdict"),
            requeue: expect_bool(field("requeue"), "NegativeOutcome.requeue"),
            evidence: parse_evidence(field("evidence")),
            citation: parse_opt_u64(field("citation"), "NegativeOutcome.citation"),
        }
    }

    fn encode_negative_outcome(outcome: &NegativeOutcome) -> Value {
        json!({
            "verdict": name_of(&NEGATIVE_VERDICTS, &outcome.verdict),
            "requeue": outcome.requeue,
            "evidence": encode_evidence(outcome.evidence),
            "citation": outcome.citation,
        })
    }

    fn parse_field(value: &Value) -> Field {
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

    fn parse_mutation(value: &Value) -> Mutation {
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
                [tag, value] if tag == "text" => {
                    Sent::Text(expect_str(value, "Sent.text").to_owned())
                }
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

    fn encode_mutation(mutation: &Mutation) -> Value {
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
    // Fingerprint / PortGate model decoding and encoding
    // ---------------------------------------------------------------------

    fn parse_opt_nat(value: &Value, what: &str) -> Option<u64> {
        if value.is_null() {
            None
        } else {
            Some(expect_u64(value, what))
        }
    }

    fn parse_opt_nat_list(value: &Value, what: &str) -> Vec<Option<u64>> {
        parse_vec(value, what, |item| parse_opt_nat(item, what))
    }

    fn parse_shape(value: &Value, what: &str) -> Vec<(u64, u64)> {
        parse_vec(value, what, |entry| {
            let pair = expect_array(entry, what);
            assert_eq!(pair.len(), 2, "{what} entry must have two ids");
            (expect_u64(&pair[0], what), expect_u64(&pair[1], what))
        })
    }

    fn parse_model_operation(value: &Value) -> ModelOperation {
        let object = expect_object(value, "ModelOperation");
        ModelOperation {
            key: expect_u64(get(object, "key", "ModelOperation"), "ModelOperation.key"),
            shape: parse_shape(
                get(object, "shape", "ModelOperation"),
                "ModelOperation.shape",
            ),
        }
    }

    fn parse_u64_list(value: &Value, what: &str) -> Vec<u64> {
        parse_vec(value, what, |item| expect_u64(item, what))
    }

    fn parse_model_schema(value: &Value) -> ModelSchema {
        let object = expect_object(value, "ModelSchema");
        ModelSchema {
            name: expect_u64(get(object, "name", "ModelSchema"), "ModelSchema.name"),
            shape: parse_shape(get(object, "shape", "ModelSchema"), "ModelSchema.shape"),
            refs: parse_u64_list(get(object, "refs", "ModelSchema"), "ModelSchema.refs"),
        }
    }

    fn parse_model_contract(value: &Value) -> ModelContract {
        let object = expect_object(value, "ModelContract");
        ModelContract {
            operations: parse_vec(
                get(object, "operations", "ModelContract"),
                "ModelContract.operations",
                parse_model_operation,
            ),
            schemas: parse_vec(
                get(object, "schemas", "ModelContract"),
                "ModelContract.schemas",
                parse_model_schema,
            ),
            path_item_refs: parse_shape(
                get(object, "pathItemRefs", "ModelContract"),
                "ModelContract.pathItemRefs",
            ),
        }
    }

    fn parse_model_operation_view(value: &Value) -> ModelOperationView {
        let object = expect_object(value, "ModelOperationView");
        ModelOperationView {
            key: expect_u64(
                get(object, "key", "ModelOperationView"),
                "ModelOperationView.key",
            ),
            shape: parse_opt_nat_list(
                get(object, "shape", "ModelOperationView"),
                "ModelOperationView.shape",
            ),
        }
    }

    fn parse_model_schema_view(value: &Value) -> ModelSchemaView {
        let object = expect_object(value, "ModelSchemaView");
        ModelSchemaView {
            name: expect_u64(
                get(object, "name", "ModelSchemaView"),
                "ModelSchemaView.name",
            ),
            shape: parse_opt_nat_list(
                get(object, "shape", "ModelSchemaView"),
                "ModelSchemaView.shape",
            ),
            refs: parse_u64_list(
                get(object, "refs", "ModelSchemaView"),
                "ModelSchemaView.refs",
            ),
        }
    }

    fn parse_model_fingerprint(value: &Value) -> ModelFingerprint {
        let object = expect_object(value, "ModelFingerprint");
        ModelFingerprint {
            version: expect_u64(
                get(object, "version", "ModelFingerprint"),
                "ModelFingerprint.version",
            ),
            operations: parse_vec(
                get(object, "operations", "ModelFingerprint"),
                "ModelFingerprint.operations",
                parse_model_operation_view,
            ),
            schemas: parse_vec(
                get(object, "schemas", "ModelFingerprint"),
                "ModelFingerprint.schemas",
                parse_model_schema_view,
            ),
            path_item_refs: parse_opt_nat_list(
                get(object, "pathItemRefs", "ModelFingerprint"),
                "ModelFingerprint.pathItemRefs",
            ),
        }
    }

    fn parse_delta_class(value: &Value) -> FingerprintDeltaClass {
        match expect_str(value, "FingerprintDeltaClass") {
            "added" => FingerprintDeltaClass::Added,
            "missing" => FingerprintDeltaClass::Missing,
            "changed" => FingerprintDeltaClass::Changed,
            other => panic!("unknown FingerprintDeltaClass {other:?}"),
        }
    }

    fn parse_model_delta(value: &Value) -> ModelDelta {
        let object = expect_object(value, "ModelDelta");
        let hint_value = get(object, "likelyRename", "ModelDelta");
        let likely_rename = if hint_value.is_null() {
            None
        } else {
            let hint_object = expect_object(hint_value, "ModelLikelyRename");
            Some(ModelLikelyRename {
                from_name: expect_u64(
                    get(hint_object, "fromName", "ModelLikelyRename"),
                    "ModelLikelyRename.fromName",
                ),
                to_name: expect_u64(
                    get(hint_object, "toName", "ModelLikelyRename"),
                    "ModelLikelyRename.toName",
                ),
            })
        };
        ModelDelta {
            class: parse_delta_class(get(object, "deltaClass", "ModelDelta")),
            target: expect_u64(get(object, "target", "ModelDelta"), "ModelDelta.target"),
            likely_rename,
        }
    }

    fn parse_model_delta_list(value: &Value) -> Vec<ModelDelta> {
        parse_vec(value, "ModelDelta list", parse_model_delta)
    }

    fn parse_port_grade(value: &Value) -> PortGrade {
        match expect_str(value, "PortGrade") {
            "portDrift" => PortGrade::PortDrift,
            "portAdded" => PortGrade::PortAdded,
            "portMissing" => PortGrade::PortMissing,
            "evidenceMissing" => PortGrade::EvidenceMissing,
            "fingerprintSkew" => PortGrade::FingerprintSkew,
            "outOfScope" => PortGrade::OutOfScope,
            other => panic!("unknown PortGrade {other:?}"),
        }
    }

    fn parse_port_failure_class(value: &Value) -> PortFailureClass {
        match expect_str(value, "PortFailureClass") {
            "structuralDrift" => PortFailureClass::StructuralDrift,
            "missingEvidence" => PortFailureClass::MissingEvidence,
            "fingerprintSkew" => PortFailureClass::FingerprintSkew,
            other => panic!("unknown PortFailureClass {other:?}"),
        }
    }

    fn parse_token(value: &Value) -> Token {
        if let Some(object) = value.as_object() {
            return match object.get("word") {
                Some(method) => Token::Word(parse_opt_nat(method, "Token.word")),
                None => Token::Literal(
                    expect_u64(get(object, "literal", "Token"), "Token.literal"),
                    parse_opt_nat(get(object, "method", "Token"), "Token.method"),
                ),
            };
        }
        match expect_str(value, "Token") {
            "labelPath" => Token::Label(Label::Path),
            "labelMethod" => Token::Label(Label::Method),
            "labelOther" => Token::Label(Label::Other),
            "opener" => Token::Opener { brace: false },
            "openerBrace" => Token::Opener { brace: true },
            "closer" => Token::Closer,
            "comma" => Token::Comma,
            "join" => Token::Join,
            "scope" => Token::Scope,
            "decorator" => Token::Decorator,
            "block" => Token::Block,
            "keyword" => Token::Keyword,
            "symbol" => Token::Symbol,
            other => panic!("unknown token {other}"),
        }
    }

    fn parse_port_evidence(value: &Value) -> PortEvidence<u64> {
        let object = expect_object(value, "PortEvidence");
        let stale = get(object, "stale", "PortEvidence");
        PortEvidence {
            present: expect_bool(
                get(object, "present", "PortEvidence"),
                "PortEvidence.present",
            ),
            required: parse_u64_list(
                get(object, "required", "PortEvidence"),
                "PortEvidence.required",
            ),
            covered: parse_u64_list(
                get(object, "covered", "PortEvidence"),
                "PortEvidence.covered",
            ),
            stale: (!stale.is_null()).then(|| parse_u64_list(stale, "PortEvidence.stale")),
            malformed: parse_u64_list(
                get(object, "malformed", "PortEvidence"),
                "PortEvidence.malformed",
            ),
        }
    }

    fn parse_port_flags(value: &Value) -> PortFlags {
        let object = expect_object(value, "PortFlags");
        let accept_value = get(object, "acceptSkew", "PortFlags");
        let accept_skew = if accept_value.is_null() {
            None
        } else {
            let pair = expect_object(accept_value, "VersionPair");
            let from = expect_u64(get(pair, "fromVersion", "VersionPair"), "VersionPair.from");
            let to = expect_u64(get(pair, "toVersion", "VersionPair"), "VersionPair.to");
            Some(FingerprintSkew {
                from: u32::try_from(from).expect("VersionPair.fromVersion fits u32"),
                to: u32::try_from(to).expect("VersionPair.toVersion fits u32"),
            })
        };
        PortFlags {
            allow_added: expect_bool(
                get(object, "allowAdded", "PortFlags"),
                "PortFlags.allowAdded",
            ),
            allow_missing: expect_bool(
                get(object, "allowMissing", "PortFlags"),
                "PortFlags.allowMissing",
            ),
            skip_evidence: expect_bool(
                get(object, "skipEvidence", "PortFlags"),
                "PortFlags.skipEvidence",
            ),
            accept_skew,
        }
    }

    fn parse_delta_decision(value: &Value) -> DeltaDecision {
        let object = expect_object(value, "DeltaDecision");
        DeltaDecision {
            grade: parse_port_grade(get(object, "grade", "DeltaDecision")),
            allowed: expect_bool(
                get(object, "allowed", "DeltaDecision"),
                "DeltaDecision.allowed",
            ),
        }
    }

    fn parse_gate_decision(value: &Value) -> GateDecision {
        let object = expect_object(value, "GateDecision");
        let failure_value = get(object, "failureClass", "GateDecision");
        let failure_class = if failure_value.is_null() {
            None
        } else {
            Some(parse_port_failure_class(failure_value))
        };
        let exit_code = expect_u64(
            get(object, "exitCode", "GateDecision"),
            "GateDecision.exitCode",
        );
        GateDecision {
            failure_class,
            exit_code: i32::try_from(exit_code).expect("GateDecision.exitCode fits i32"),
            passed: expect_bool(get(object, "passed", "GateDecision"), "GateDecision.passed"),
        }
    }

    fn encode_opt_nat(value: Option<u64>) -> Value {
        value.map_or(Value::Null, |item| json!(item))
    }

    fn encode_opt_nat_list(values: &[Option<u64>]) -> Value {
        json!(
            values
                .iter()
                .copied()
                .map(encode_opt_nat)
                .collect::<Vec<_>>()
        )
    }

    fn encode_model_operation_view(view: &ModelOperationView) -> Value {
        json!({
            "key": view.key,
            "shape": encode_opt_nat_list(&view.shape),
        })
    }

    fn encode_model_schema_view(view: &ModelSchemaView) -> Value {
        json!({
            "name": view.name,
            "shape": encode_opt_nat_list(&view.shape),
            "refs": view.refs,
        })
    }

    fn encode_model_fingerprint(document: &ModelFingerprint) -> Value {
        json!({
            "version": document.version,
            "operations": document.operations.iter().map(encode_model_operation_view).collect::<Vec<_>>(),
            "schemas": document.schemas.iter().map(encode_model_schema_view).collect::<Vec<_>>(),
            "pathItemRefs": encode_opt_nat_list(&document.path_item_refs),
        })
    }

    fn encode_model_delta(delta: &ModelDelta) -> Value {
        let likely_rename = match &delta.likely_rename {
            None => Value::Null,
            Some(hint) => json!({"fromName": hint.from_name, "toName": hint.to_name}),
        };
        let class = match delta.class {
            FingerprintDeltaClass::Added => "added",
            FingerprintDeltaClass::Missing => "missing",
            FingerprintDeltaClass::Changed => "changed",
        };
        json!({
            "deltaClass": class,
            "target": delta.target,
            "likelyRename": likely_rename,
        })
    }

    fn encode_port_grade(grade: PortGrade) -> Value {
        json!(match grade {
            PortGrade::PortDrift => "portDrift",
            PortGrade::PortAdded => "portAdded",
            PortGrade::PortMissing => "portMissing",
            PortGrade::EvidenceMissing => "evidenceMissing",
            PortGrade::FingerprintSkew => "fingerprintSkew",
            PortGrade::OutOfScope => "outOfScope",
        })
    }

    fn encode_port_failure_class(failure: PortFailureClass) -> Value {
        json!(match failure {
            PortFailureClass::StructuralDrift => "structuralDrift",
            PortFailureClass::MissingEvidence => "missingEvidence",
            PortFailureClass::FingerprintSkew => "fingerprintSkew",
        })
    }

    fn encode_delta_decision(decision: &DeltaDecision) -> Value {
        json!({
            "grade": encode_port_grade(decision.grade),
            "allowed": decision.allowed,
        })
    }

    fn encode_gate_decision(decision: &GateDecision) -> Value {
        json!({
            "failureClass": decision.failure_class.map_or(Value::Null, encode_port_failure_class),
            "exitCode": decision.exit_code,
            "passed": decision.passed,
        })
    }

    // ---------------------------------------------------------------------
    // RepoScope / ClaimScan model decoding and encoding
    // ---------------------------------------------------------------------

    fn parse_repo_path(value: &Value) -> RepoPath {
        parse_vec(value, "Path", |part| {
            expect_str(part, "path component").to_owned()
        })
    }

    fn encode_repo_path(path: &RepoPath) -> Value {
        json!(path)
    }

    fn encode_opt_repo_path(path: &Option<RepoPath>) -> Value {
        path.as_ref().map_or(Value::Null, encode_repo_path)
    }

    fn parse_opt_repo_path(value: &Value) -> Option<RepoPath> {
        (!value.is_null()).then(|| parse_repo_path(value))
    }

    fn parse_root_facts(value: &Value) -> RootFacts {
        let object = expect_object(value, "RootFacts");
        RootFacts {
            git_runs: expect_bool(get(object, "gitRuns", "RootFacts"), "RootFacts.gitRuns"),
            inside_work_tree: expect_bool(
                get(object, "insideWorkTree", "RootFacts"),
                "RootFacts.insideWorkTree",
            ),
            path_prefix: parse_opt_repo_path(get(object, "pathPrefix", "RootFacts")),
            track: match expect_str(get(object, "track", "RootFacts"), "RootFacts.track") {
                "tracked" => TrackProbe::Tracked,
                "gitlink" => TrackProbe::Gitlink,
                "untracked" => TrackProbe::Untracked,
                "failed" => TrackProbe::Failed,
                other => panic!("unknown TrackProbe {other:?}"),
            },
            ignored: expect_bool(get(object, "ignored", "RootFacts"), "RootFacts.ignored"),
        }
    }

    fn parse_location(value: &Value) -> Location {
        if let Some(name) = value.as_str() {
            return match name {
                "ownRepo" => Location::OwnRepo,
                "noRepo" => Location::NoRepo,
                "gitUnavailable" => Location::GitUnavailable,
                other => panic!("unknown Location {other:?}"),
            };
        }
        let parts = expect_array(value, "Location");
        assert_eq!(parts.len(), 2, "Location constructor has one field");
        let prefix = parse_repo_path(&parts[1]);
        match expect_str(&parts[0], "Location constructor") {
            "trackedSubdir" => Location::TrackedSubdir(prefix),
            "unindexedSubdir" => Location::UnindexedSubdir(prefix),
            "ignoredInsideRepo" => Location::IgnoredInsideRepo(prefix),
            "uninitializedSubmodule" => Location::UninitializedSubmodule(prefix),
            "trackingUnknown" => Location::TrackingUnknown(prefix),
            other => panic!("unknown Location {other:?}"),
        }
    }

    fn encode_location(location: &Location) -> Value {
        match location {
            Location::OwnRepo => json!("ownRepo"),
            Location::TrackedSubdir(prefix) => json!(["trackedSubdir", prefix]),
            Location::UnindexedSubdir(prefix) => json!(["unindexedSubdir", prefix]),
            Location::IgnoredInsideRepo(prefix) => json!(["ignoredInsideRepo", prefix]),
            Location::UninitializedSubmodule(prefix) => {
                json!(["uninitializedSubmodule", prefix])
            }
            Location::TrackingUnknown(prefix) => json!(["trackingUnknown", prefix]),
            Location::NoRepo => json!("noRepo"),
            Location::GitUnavailable => json!("gitUnavailable"),
        }
    }

    fn parse_read_target(value: &Value) -> ReadTarget {
        if let Some(name) = value.as_str() {
            assert_eq!(name, "workTree", "unknown ReadTarget {name:?}");
            return ReadTarget::WorkTree;
        }
        let parts = expect_array(value, "ReadTarget");
        match expect_str(&parts[0], "ReadTarget constructor") {
            "revision" => ReadTarget::Revision {
                has_root: expect_bool(&parts[1], "ReadTarget.revision"),
            },
            "diff" => ReadTarget::Diff {
                from_has_root: expect_bool(&parts[1], "ReadTarget.diff from"),
                to_has_root: expect_bool(&parts[2], "ReadTarget.diff to"),
            },
            other => panic!("unknown ReadTarget {other:?}"),
        }
    }

    fn refusal_name(reason: Refusal) -> &'static str {
        match reason {
            Refusal::Ignored => "ignored",
            Refusal::NotInIndex => "notInIndex",
            Refusal::AbsentFromRevision => "absentFromRevision",
            Refusal::UninitializedSubmodule => "uninitializedSubmodule",
            Refusal::TrackingUnknown => "trackingUnknown",
        }
    }

    fn parse_read_scope(value: &Value) -> ReadScope {
        if let Some(name) = value.as_str() {
            assert_eq!(name, "noRepository", "unknown ReadScope {name:?}");
            return ReadScope::NoRepository;
        }
        let parts = expect_array(value, "ReadScope");
        match expect_str(&parts[0], "ReadScope constructor") {
            "scoped" => ReadScope::Scoped(parse_repo_path(&parts[1])),
            "refuse" => {
                let name = expect_str(&parts[1], "Refusal");
                let reason = [
                    Refusal::Ignored,
                    Refusal::NotInIndex,
                    Refusal::AbsentFromRevision,
                    Refusal::UninitializedSubmodule,
                    Refusal::TrackingUnknown,
                ]
                .into_iter()
                .find(|reason| refusal_name(*reason) == name)
                .unwrap_or_else(|| panic!("unknown Refusal {name:?}"));
                ReadScope::Refuse(reason)
            }
            other => panic!("unknown ReadScope {other:?}"),
        }
    }

    fn encode_read_scope(scope: &ReadScope) -> Value {
        match scope {
            ReadScope::Scoped(prefix) => json!(["scoped", prefix]),
            ReadScope::Refuse(reason) => json!(["refuse", refusal_name(*reason)]),
            ReadScope::NoRepository => json!("noRepository"),
        }
    }

    fn parse_prefix_path(value: &Value, what: &str) -> (RepoPath, RepoPath) {
        let object = expect_object(value, what);
        (
            parse_repo_path(get(object, "pathPrefix", what)),
            parse_repo_path(get(object, "path", what)),
        )
    }

    fn parse_query_mode(value: &Value) -> QueryMode {
        match expect_str(value, "QueryMode") {
            "file" => QueryMode::File,
            "changed" => QueryMode::Changed,
            other => panic!("unknown QueryMode {other:?}"),
        }
    }

    fn parse_base_location(value: &Value) -> BaseLocation {
        match expect_str(value, "BaseLocation") {
            "found" => BaseLocation::Found,
            "fileMissing" => BaseLocation::FileMissing,
            "rangeInvalid" => BaseLocation::RangeInvalid,
            other => panic!("unknown BaseLocation {other:?}"),
        }
    }

    fn base_location_name(location: BaseLocation) -> &'static str {
        match location {
            BaseLocation::Found => "found",
            BaseLocation::FileMissing => "fileMissing",
            BaseLocation::RangeInvalid => "rangeInvalid",
        }
    }

    fn parse_claim_facts(value: &Value) -> ClaimFacts {
        let object = expect_object(value, "ClaimFacts");
        ClaimFacts {
            passes_filter: expect_bool(
                get(object, "passesFilter", "ClaimFacts"),
                "ClaimFacts.passesFilter",
            ),
            rev_comparable: expect_bool(
                get(object, "revComparable", "ClaimFacts"),
                "ClaimFacts.revComparable",
            ),
            at_base: parse_base_location(get(object, "atBase", "ClaimFacts")),
            direct: expect_bool(get(object, "direct", "ClaimFacts"), "ClaimFacts.direct"),
            nearby: expect_bool(get(object, "nearby", "ClaimFacts"), "ClaimFacts.nearby"),
        }
    }

    fn claim_status_name(status: ClaimStatus) -> &'static str {
        match status {
            ClaimStatus::Filtered => "filtered",
            ClaimStatus::Matched => "matched",
            ClaimStatus::NotComparable => "notComparable",
            ClaimStatus::NotFound => "notFound",
            ClaimStatus::Direct => "direct",
            ClaimStatus::Nearby => "nearby",
            ClaimStatus::Unchanged => "unchanged",
        }
    }

    fn parse_claim_status(value: &Value) -> ClaimStatus {
        match expect_str(value, "ClaimStatus") {
            "filtered" => ClaimStatus::Filtered,
            "matched" => ClaimStatus::Matched,
            "notComparable" => ClaimStatus::NotComparable,
            "notFound" => ClaimStatus::NotFound,
            "direct" => ClaimStatus::Direct,
            "nearby" => ClaimStatus::Nearby,
            "unchanged" => ClaimStatus::Unchanged,
            other => panic!("unknown ClaimStatus {other:?}"),
        }
    }

    fn encode_claim_summary(summary: &ClaimSummary) -> Value {
        json!({
            "checked": summary.checked,
            "matched": summary.matched,
            "direct": summary.direct,
            "nearby": summary.nearby,
            "notComparable": summary.not_comparable,
            "notFound": summary.not_found,
            "unchanged": summary.unchanged,
            "filtered": summary.filtered,
        })
    }

    fn parse_claim_summary(value: &Value) -> ClaimSummary {
        let object = expect_object(value, "Summary");
        let count = |key: &str| {
            usize::try_from(expect_u64(get(object, key, "Summary"), key)).expect("count fits")
        };
        ClaimSummary {
            checked: count("checked"),
            matched: count("matched"),
            direct: count("direct"),
            nearby: count("nearby"),
            not_comparable: count("notComparable"),
            not_found: count("notFound"),
            unchanged: count("unchanged"),
            filtered: count("filtered"),
        }
    }

    fn parse_opt_string(value: &Value) -> Option<String> {
        (!value.is_null()).then(|| expect_str(value, "Option String").to_owned())
    }

    fn parse_cited(value: &Value) -> Vec<Option<String>> {
        parse_vec(value, "cited extensions", parse_opt_string)
    }

    fn cited_refs(cited: &[Option<String>]) -> Vec<Option<&str>> {
        cited.iter().map(Option::as_deref).collect()
    }

    fn parse_cited_files(value: &Value) -> Vec<CitedFile<u64>> {
        parse_vec(value, "CitedFile list", |file| {
            let object = expect_object(file, "CitedFile");
            CitedFile {
                path: expect_u64(get(object, "path", "CitedFile"), "CitedFile.path"),
                extension: parse_opt_string(get(object, "extension", "CitedFile")),
            }
        })
    }

    fn parse_symbol_scan(value: &Value) -> (u64, Vec<CitedFile<u64>>, Vec<ScanEntry<u64>>) {
        let object = expect_object(value, "symbol scan input");
        (
            expect_u64(get(object, "limit", "symbol scan input"), "limit"),
            parse_cited_files(get(object, "cited", "symbol scan input")),
            parse_scan_entries(get(object, "entries", "symbol scan input")),
        )
    }

    fn parse_skip(value: &Value) -> Option<SkipReason> {
        match parse_opt_string(value)?.as_str() {
            "tooLarge" => Some(SkipReason::TooLarge),
            "binary" => Some(SkipReason::Binary),
            other => panic!("unknown SkipReason {other:?}"),
        }
    }

    fn encode_skip(skip: &Option<SkipReason>) -> Value {
        match skip {
            None => Value::Null,
            Some(SkipReason::TooLarge) => json!("tooLarge"),
            Some(SkipReason::Binary) => json!("binary"),
        }
    }

    fn parse_skip_counts(value: &Value) -> SkipCounts {
        let object = expect_object(value, "SkipCounts");
        SkipCounts {
            too_large: parse_usize(get(object, "tooLarge", "SkipCounts"), "tooLarge"),
            binary: parse_usize(get(object, "binary", "SkipCounts"), "binary"),
        }
    }

    fn encode_skip_counts(counts: SkipCounts) -> Value {
        json!({ "tooLarge": counts.too_large, "binary": counts.binary })
    }

    fn parse_search_answer(value: &Value) -> SearchAnswer<u64> {
        if value.is_string() {
            assert_eq!(expect_str(value, "SearchAnswer"), "absent");
            return SearchAnswer::Absent;
        }
        let object = expect_object(value, "SearchAnswer");
        match object.get("found") {
            Some(path) => SearchAnswer::Found(expect_u64(path, "SearchAnswer.found")),
            None => SearchAnswer::Incomplete(parse_skip_counts(get(
                object,
                "incomplete",
                "SearchAnswer",
            ))),
        }
    }

    fn encode_search_answer(answer: &SearchAnswer<u64>) -> Value {
        match answer {
            SearchAnswer::Found(path) => json!({ "found": path }),
            SearchAnswer::Absent => json!("absent"),
            SearchAnswer::Incomplete(skipped) => {
                json!({ "incomplete": encode_skip_counts(*skipped) })
            }
        }
    }

    fn parse_scan_entries(value: &Value) -> Vec<ScanEntry<u64>> {
        parse_vec(value, "ScanEntry list", |entry| {
            let object = expect_object(entry, "ScanEntry");
            ScanEntry {
                path: expect_u64(get(object, "path", "ScanEntry"), "ScanEntry.path"),
                extension: parse_opt_string(get(object, "extension", "ScanEntry")),
                size: expect_u64(get(object, "size", "ScanEntry"), "ScanEntry.size"),
                has_nul: expect_bool(get(object, "hasNul", "ScanEntry"), "ScanEntry.hasNul"),
                symbol_in_code: expect_bool(
                    get(object, "symbolInCode", "ScanEntry"),
                    "ScanEntry.symbolInCode",
                ),
            }
        })
    }

    fn parse_usize(value: &Value, what: &str) -> usize {
        usize::try_from(expect_u64(value, what)).expect("number fits")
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
                ("Evidence", "Mark::of") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let verdict = &value["verdict"];
                        let verdict = (!verdict.is_null()).then(|| {
                            let outcome = &verdict["outcome"];
                            security::Verdict {
                                outcome: (!outcome.is_null()).then(|| {
                                    (parse_category(&outcome[0]), parse_confidence(&outcome[1]))
                                }),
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
                    |(policy, captured)| {
                        encode_example_decision(&decide_example(policy, &captured))
                    },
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
                    |(place, expected, status, state)| {
                        reconcile_negative(place, &expected, status, state)
                    },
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

                // Fingerprint
                ("Fingerprint", "model_is_structural_field") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| expect_u64(value, "isStructuralField input"),
                    model_is_structural_field,
                    |value| expect_bool(value, "isStructuralField output"),
                    |value| json!(value),
                ),
                ("Fingerprint", "model_is_prose_field") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| expect_u64(value, "isProseField input"),
                    model_is_prose_field,
                    |value| expect_bool(value, "isProseField output"),
                    |value| json!(value),
                ),
                ("Fingerprint", "model_field_value") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "fieldValue input");
                        (
                            expect_u64(
                                get(object, "field", "fieldValue input"),
                                "fieldValue.field",
                            ),
                            parse_shape(
                                get(object, "shape", "fieldValue input"),
                                "fieldValue.shape",
                            ),
                        )
                    },
                    |(field, shape)| model_field_value(field, &shape),
                    |value| parse_opt_nat(value, "fieldValue output"),
                    |value| encode_opt_nat(*value),
                ),
                ("Fingerprint", "model_canonical_shape") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| parse_shape(value, "canonicalShape input"),
                    |shape| model_canonical_shape(&shape),
                    |value| parse_opt_nat_list(value, "canonicalShape output"),
                    |value| encode_opt_nat_list(value),
                ),
                ("Fingerprint", "model_fingerprint") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_model_contract,
                    |contract| model_fingerprint(&contract),
                    parse_model_fingerprint,
                    encode_model_fingerprint,
                ),
                ("Fingerprint", "model_diff_fingerprints") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "diffFingerprints input");
                        (
                            parse_model_fingerprint(get(object, "from", "diffFingerprints input")),
                            parse_model_fingerprint(get(object, "to", "diffFingerprints input")),
                        )
                    },
                    |(from, to)| model_diff_fingerprints(&from, &to),
                    parse_model_delta_list,
                    |deltas| json!(deltas.iter().map(encode_model_delta).collect::<Vec<_>>()),
                ),

                // PortGate
                ("PortGate", "classify_delta") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "classifyDelta input");
                        (
                            parse_port_flags(get(object, "flags", "classifyDelta input")),
                            parse_delta_class(get(object, "deltaClass", "classifyDelta input")),
                        )
                    },
                    |(flags, class)| classify_delta(flags, class),
                    parse_delta_decision,
                    encode_delta_decision,
                ),
                ("PortGate", "evidence_missing_fails") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "evidenceMissingFails input");
                        (
                            expect_bool(
                                get(object, "evidenceMissing", "evidenceMissingFails input"),
                                "evidenceMissingFails.evidenceMissing",
                            ),
                            expect_bool(
                                get(object, "skipEvidence", "evidenceMissingFails input"),
                                "evidenceMissingFails.skipEvidence",
                            ),
                        )
                    },
                    |(evidence_missing, skip_evidence)| {
                        evidence_missing_fails(evidence_missing, skip_evidence)
                    },
                    |value| expect_bool(value, "evidenceMissingFails output"),
                    |value| json!(value),
                ),
                ("PortGate", "skew_accepted") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "skewAccepted input");
                        (
                            parse_port_flags(get(object, "flags", "skewAccepted input")),
                            expect_u64(
                                get(object, "fromVersion", "skewAccepted input"),
                                "skewAccepted.fromVersion",
                            ),
                            expect_u64(
                                get(object, "toVersion", "skewAccepted input"),
                                "skewAccepted.toVersion",
                            ),
                        )
                    },
                    |(flags, from, to)| skew_accepted(flags, from, to),
                    |value| expect_bool(value, "skewAccepted output"),
                    |value| json!(value),
                ),
                ("PortGate", "skew_fails") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "skewFails input");
                        (
                            parse_port_flags(get(object, "flags", "skewFails input")),
                            expect_u64(
                                get(object, "fromVersion", "skewFails input"),
                                "skewFails.fromVersion",
                            ),
                            expect_u64(
                                get(object, "toVersion", "skewFails input"),
                                "skewFails.toVersion",
                            ),
                        )
                    },
                    |(flags, from, to)| skew_fails(flags, from, to),
                    |value| expect_bool(value, "skewFails output"),
                    |value| json!(value),
                ),
                ("PortGate", "deltas_allowed") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "deltasAllowed input");
                        (
                            parse_port_flags(get(object, "flags", "deltasAllowed input")),
                            parse_model_delta_list(get(object, "deltas", "deltasAllowed input")),
                        )
                    },
                    |(flags, deltas)| deltas_allowed(flags, &deltas),
                    |value| expect_bool(value, "deltasAllowed output"),
                    |value| json!(value),
                ),
                ("PortGate", "decide_gate") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "decideGate input");
                        (
                            expect_bool(
                                get(object, "skewFailed", "decideGate input"),
                                "decideGate.skewFailed",
                            ),
                            expect_bool(
                                get(object, "evidenceFailed", "decideGate input"),
                                "decideGate.evidenceFailed",
                            ),
                            expect_bool(
                                get(object, "driftFailed", "decideGate input"),
                                "decideGate.driftFailed",
                            ),
                        )
                    },
                    |(skew_failed, evidence_failed, drift_failed)| {
                        decide_gate(skew_failed, evidence_failed, drift_failed)
                    },
                    parse_gate_decision,
                    encode_gate_decision,
                ),
                ("PortGate", "gate_pass") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "gatePass input");
                        (
                            parse_port_flags(get(object, "flags", "gatePass input")),
                            parse_model_fingerprint(get(object, "from", "gatePass input")),
                            parse_model_fingerprint(get(object, "to", "gatePass input")),
                            expect_bool(
                                get(object, "evidenceMissing", "gatePass input"),
                                "gatePass.evidenceMissing",
                            ),
                        )
                    },
                    |(flags, from, to, evidence_missing)| {
                        gate_pass(flags, &from, &to, evidence_missing)
                    },
                    |value| expect_bool(value, "gatePass output"),
                    |value| json!(value),
                ),

                ("PortGate", "uncovered") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_port_evidence,
                    |evidence| uncovered(&evidence),
                    |value| parse_u64_list(value, "uncovered output"),
                    |value| json!(value),
                ),
                ("PortGate", "evidence_gap") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_port_evidence,
                    |evidence| evidence_gap(&evidence),
                    |value| expect_bool(value, "evidenceGap output"),
                    |value| json!(value),
                ),
                ("PortGate", "port_gate_pass") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "portGatePass input");
                        (
                            parse_port_flags(get(object, "flags", "portGatePass input")),
                            parse_model_fingerprint(get(object, "from", "portGatePass input")),
                            parse_model_fingerprint(get(object, "to", "portGatePass input")),
                            expect_bool(
                                get(object, "originalPresent", "portGatePass input"),
                                "portGatePass.originalPresent",
                            ),
                            parse_port_evidence(get(object, "evidence", "portGatePass input")),
                        )
                    },
                    |(flags, from, to, original_present, evidence)| {
                        port_gate_pass(flags, &from, &to, original_present, &evidence)
                    },
                    |value| expect_bool(value, "portGatePass output"),
                    |value| json!(value),
                ),

                // RepoScope
                ("RepoScope", "classify") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_root_facts,
                    |facts| classify(&facts),
                    parse_location,
                    encode_location,
                ),
                ("RepoScope", "pinned_commit") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "pinnedCommit input");
                        (
                            parse_location(get(object, "location", "pinnedCommit input")),
                            parse_opt_u64(
                                get(object, "head", "pinnedCommit input"),
                                "pinnedCommit.head",
                            ),
                        )
                    },
                    |(location, head)| pinned_commit(&location, head),
                    |value| parse_opt_u64(value, "pinnedCommit output"),
                    |value| json!(value),
                ),
                ("RepoScope", "read_scope") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "readScope input");
                        (
                            parse_location(get(object, "location", "readScope input")),
                            parse_read_target(get(object, "target", "readScope input")),
                        )
                    },
                    |(location, target)| read_scope(&location, target),
                    parse_read_scope,
                    encode_read_scope,
                ),
                ("RepoScope", "to_git") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| parse_prefix_path(value, "toGit input"),
                    |(prefix, path)| to_git(&prefix, &path),
                    parse_repo_path,
                    encode_repo_path,
                ),
                ("RepoScope", "from_git") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| parse_prefix_path(value, "fromGit input"),
                    |(prefix, path)| from_git(&prefix, &path),
                    parse_opt_repo_path,
                    encode_opt_repo_path,
                ),
                ("RepoScope", "scope_paths") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "scopePaths input");
                        (
                            parse_repo_path(get(object, "pathPrefix", "scopePaths input")),
                            parse_vec(
                                get(object, "paths", "scopePaths input"),
                                "scopePaths.paths",
                                parse_repo_path,
                            ),
                        )
                    },
                    |(prefix, paths)| scope_paths(&prefix, &paths),
                    |value| parse_vec(value, "scopePaths output", parse_repo_path),
                    |paths| json!(paths),
                ),
                ("RepoScope", "read_path") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "readPath input");
                        (
                            parse_location(get(object, "location", "readPath input")),
                            parse_read_target(get(object, "target", "readPath input")),
                            parse_repo_path(get(object, "path", "readPath input")),
                        )
                    },
                    |(location, target, path)| read_path(&location, target, &path),
                    parse_opt_repo_path,
                    encode_opt_repo_path,
                ),

                // ClaimScan
                ("ClaimScan", "locate_at_base") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "locateAtBase input");
                        let number = |key: &str| {
                            parse_opt_u64(get(object, key, "locateAtBase input"), key)
                                .map(|number| u32::try_from(number).expect("line fits"))
                        };
                        (
                            number("lines"),
                            number("start").expect("start"),
                            number("stop").expect("stop"),
                        )
                    },
                    |(lines, start, stop)| locate_at_base(lines, start, stop),
                    parse_base_location,
                    |location| json!(base_location_name(*location)),
                ),
                ("ClaimScan", "scan_skip") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "scanSkip input");
                        (
                            expect_u64(get(object, "limit", "scanSkip input"), "limit"),
                            expect_u64(get(object, "size", "scanSkip input"), "size"),
                            expect_bool(get(object, "hasNul", "scanSkip input"), "hasNul"),
                        )
                    },
                    |(limit, size, has_nul)| scan_skip(limit, size, has_nul),
                    parse_skip,
                    encode_skip,
                ),
                ("ClaimScan", "symbol_answer") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_symbol_scan,
                    |(limit, cited, entries)| symbol_answer(limit, &cited, &entries),
                    parse_search_answer,
                    encode_search_answer,
                ),
                ("ClaimScan", "snippet_search") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "snippetSearch input");
                        (
                            expect_u64(get(object, "limit", "snippetSearch input"), "limit"),
                            expect_u64(get(object, "cited", "snippetSearch input"), "cited"),
                            parse_vec(
                                get(object, "entries", "snippetSearch input"),
                                "SnippetEntry list",
                                |entry| {
                                    let object = expect_object(entry, "SnippetEntry");
                                    let field = |key| get(object, key, "SnippetEntry");
                                    SnippetEntry {
                                        path: expect_u64(field("path"), "path"),
                                        size: expect_u64(field("size"), "size"),
                                        has_nul: expect_bool(field("hasNul"), "hasNul"),
                                        has_snippet: expect_bool(field("hasSnippet"), "hasSnippet"),
                                    }
                                },
                            ),
                        )
                    },
                    |(limit, cited, entries)| snippet_search(limit, &cited, &entries),
                    |value| {
                        let object = expect_object(value, "SnippetSearch");
                        SnippetSearch {
                            hits: parse_vec(get(object, "hits", "SnippetSearch"), "hits", |hit| {
                                expect_u64(hit, "hit")
                            }),
                            skipped: parse_skip_counts(get(object, "skipped", "SnippetSearch")),
                        }
                    },
                    |search| {
                        json!({
                            "hits": search.hits,
                            "skipped": encode_skip_counts(search.skipped),
                        })
                    },
                ),
                ("ClaimScan", "claim_status") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "claimStatus input");
                        (
                            parse_query_mode(get(object, "mode", "claimStatus input")),
                            parse_claim_facts(get(object, "claim", "claimStatus input")),
                        )
                    },
                    |(mode, claim)| claim_status(mode, claim),
                    parse_claim_status,
                    |status| json!(claim_status_name(*status)),
                ),
                ("ClaimScan", "summarize") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "summarize input");
                        (
                            parse_query_mode(get(object, "mode", "summarize input")),
                            parse_vec(
                                get(object, "claims", "summarize input"),
                                "summarize.claims",
                                parse_claim_facts,
                            ),
                        )
                    },
                    |(mode, claims)| summarize(mode, &claims),
                    parse_claim_summary,
                    encode_claim_summary,
                ),
                ("ClaimScan", "symbol_scan_eligible") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "symbolScanEligible input");
                        (
                            parse_opt_string(get(object, "extension", "symbolScanEligible input")),
                            parse_cited(get(object, "cited", "symbolScanEligible input")),
                        )
                    },
                    |(extension, cited)| {
                        symbol_scan_eligible(extension.as_deref(), &cited_refs(&cited))
                    },
                    |value| expect_bool(value, "symbolScanEligible output"),
                    |value| json!(value),
                ),
                ("ClaimScan", "first_symbol_hit") => replay(
                    model,
                    rust_name,
                    cases,
                    parse_symbol_scan,
                    |(limit, cited, entries)| first_symbol_hit(limit, &cited, &entries),
                    |value| parse_opt_u64(value, "firstSymbolHit output"),
                    |value| json!(value),
                ),

                // Lexical
                ("Lexical", "family_of") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "familyOf input");
                        ["stem", "extension"]
                            .map(|key| parse_opt_string(get(object, key, "familyOf input")))
                    },
                    |[stem, extension]| family_of(stem.as_deref(), extension.as_deref()),
                    parse_family,
                    |family| json!(family_name(*family)),
                ),
                ("Lexical", "scan_text") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "scanText input");
                        (
                            parse_family(get(object, "family", "scanText input")),
                            parse_lines(get(object, "lines", "scanText input")),
                        )
                    },
                    |(family, lines)| {
                        scan_text(
                            family,
                            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
                        )
                    },
                    parse_lines,
                    |lines| json!(lines),
                ),

                // RouteAnchor
                ("RouteAnchor", "anchor_matches") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let object = expect_object(value, "anchorMatches input");
                        (
                            expect_bool(
                                get(object, "labelledOnly", "anchorMatches input"),
                                "anchorMatches.labelledOnly",
                            ),
                            expect_u64(
                                get(object, "method", "anchorMatches input"),
                                "anchorMatches.method",
                            ),
                            expect_u64(
                                get(object, "path", "anchorMatches input"),
                                "anchorMatches.path",
                            ),
                            parse_vec(
                                get(object, "tokens", "anchorMatches input"),
                                "anchorMatches.tokens",
                                parse_token,
                            ),
                        )
                    },
                    |(labelled_only, method, path, tokens)| {
                        anchor_matches(labelled_only, method, path, &tokens)
                    },
                    |value| expect_bool(value, "anchorMatches output"),
                    |value| json!(value),
                ),

                // Lock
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

                // BundleTrust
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

                // ParamKey
                ("ParamKey", "read_key") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "readKey input";
                        let object = expect_object(value, context);
                        (
                            parse_key_shape(get(object, "shape", context)),
                            parse_vec(get(object, "rest", context), context, parse_key_token),
                        )
                    },
                    |(shape, rest)| param_key::read_key(shape, &rest),
                    |value| parse_nullable_u64(value, "readKey output"),
                    |value| json!(value),
                ),
                ("ParamKey", "accesses") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "accesses input";
                        let object = expect_object(value, context);
                        (
                            parse_vec(get(object, "forms", context), context, parse_key_form),
                            expect_u64(get(object, "location", context), context),
                            parse_vec(get(object, "tokens", context), context, parse_key_token),
                        )
                    },
                    |(forms, location, tokens)| {
                        param_key::accesses(&forms, location, &tokens)
                            .iter()
                            .map(|access| json!({"key": access.key, "bound": access.bound}))
                            .collect::<Value>()
                    },
                    Value::clone,
                    Value::clone,
                ),
                ("ParamKey", "anchors") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "anchors input";
                        let object = expect_object(value, context);
                        (
                            expect_u64(get(object, "name", context), context),
                            expect_bool(get(object, "identifier", context), context),
                            parse_vec(get(object, "tokens", context), context, parse_key_token),
                        )
                    },
                    |(name, identifier, tokens)| {
                        [0, 1, 2]
                            .map(|location| {
                                param_key::anchors(key_forms(), location, name, identifier, &tokens)
                            })
                            .into_iter()
                            .collect::<Value>()
                    },
                    Value::clone,
                    Value::clone,
                ),

                ("ParamKey", "resolve") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "resolve input";
                        let object = expect_object(value, context);
                        (
                            parse_key_bindings(get(object, "bindings", context)),
                            expect_u64(get(object, "ident", context), context),
                        )
                    },
                    |(bindings, ident)| param_key::resolve(&bindings, ident),
                    |value| parse_nullable_u64(value, "resolve output"),
                    |value| json!(value),
                ),
                ("ParamKey", "read_key_with") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "readKeyWith input";
                        let object = expect_object(value, context);
                        (
                            parse_key_bindings(get(object, "bindings", context)),
                            parse_key_shape(get(object, "shape", context)),
                            parse_vec(get(object, "rest", context), context, parse_key_token),
                        )
                    },
                    |(bindings, shape, rest)| param_key::read_key_with(&bindings, shape, &rest),
                    |value| parse_nullable_u64(value, "readKeyWith output"),
                    |value| json!(value),
                ),
                ("ParamKey", "key_anchors") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "keyAnchors input";
                        let object = expect_object(value, context);
                        (
                            expect_u64(get(object, "name", context), context),
                            expect_bool(get(object, "other", context), context),
                            parse_vec(get(object, "tokens", context), context, parse_key_token),
                        )
                    },
                    |(name, other, tokens)| {
                        [0, 1, 2]
                            .map(|location| {
                                param_key::key_anchors(key_forms(), location, name, other, &tokens)
                            })
                            .into_iter()
                            .collect::<Value>()
                    },
                    Value::clone,
                    Value::clone,
                ),
                ("ParamKey", "key_anchors_with") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "keyAnchorsWith input";
                        let object = expect_object(value, context);
                        (
                            parse_key_bindings(get(object, "bindings", context)),
                            expect_u64(get(object, "name", context), context),
                            expect_bool(get(object, "other", context), context),
                            parse_vec(get(object, "tokens", context), context, parse_key_token),
                        )
                    },
                    |(bindings, name, other, tokens)| {
                        [0, 1, 2, 3]
                            .map(|location| {
                                param_key::key_anchors_with(
                                    &bindings,
                                    key_forms(),
                                    location,
                                    name,
                                    other,
                                    &tokens,
                                )
                            })
                            .into_iter()
                            .collect::<Value>()
                    },
                    Value::clone,
                    Value::clone,
                ),

                // Constraint
                ("Constraint", "value_anchors" | "bound_anchors") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| parse_vec(value, "Constraint span", parse_constraint_token),
                    |tokens| {
                        if rust_name == "value_anchors" {
                            use constraint::Value::{Number, Text};
                            [Text(1), Text(2), Number(1)]
                                .iter()
                                .map(|value| constraint::value_anchors(*value, &tokens))
                                .collect::<Value>()
                        } else {
                            let meanings = |label| -> Option<&'static [u64]> {
                                match label {
                                    1 => Some(&[0, 1]),
                                    2 => Some(&[1]),
                                    3 => Some(&[]),
                                    _ => None,
                                }
                            };
                            [0, 1]
                                .iter()
                                .map(|keyword| {
                                    constraint::bound_anchors(meanings, *keyword, 1, &tokens)
                                })
                                .collect::<Value>()
                        }
                    },
                    Value::clone,
                    Value::clone,
                ),
                ("Constraint", "kept_values" | "kept_bounds") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        parse_vec(value, "Constraint claims", |claim| {
                            (
                                expect_u64(&claim[0], "Constraint value"),
                                expect_bool(&claim[1], "Constraint verified"),
                            )
                        })
                    },
                    |claims| {
                        if rust_name == "kept_values" {
                            json!(constraint::kept_values(&claims))
                        } else {
                            json!(constraint::kept_bounds(&claims))
                        }
                    },
                    Value::clone,
                    Value::clone,
                ),
                ("Constraint", "written") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        (
                            expect_bool(&value["nullable"], "Constraint nullable"),
                            parse_u64s(&value["values"]),
                        )
                    },
                    |(nullable, values)| {
                        let values: Vec<u64> = values.into_iter().collect();
                        json!(constraint::written(nullable, &values))
                    },
                    Value::clone,
                    Value::clone,
                ),

                // SchemaInline
                ("SchemaInline", "align" | "replaced") => replay(
                    model,
                    rust_name,
                    cases,
                    |value| {
                        let context = "align input";
                        let object = expect_object(value, context);
                        (
                            parse_inline_fields(get(object, "from", context)),
                            parse_inline_fields(get(object, "to", context)),
                            expect_u64(get(object, "fuel", context), context),
                            parse_vec(get(object, "schemas", context), context, parse_inline),
                        )
                    },
                    |(from, to, fuel, schemas)| {
                        let fuel = usize::try_from(fuel).expect("fuel");
                        let answer = |a, b| {
                            let (aligned, replaced) = schema_inline::align(&from, &to, fuel, a, b);
                            if rust_name == "align" {
                                aligned.map_or(Value::Null, |(a, b)| {
                                    json!([inline_json(&a), inline_json(&b)])
                                })
                            } else {
                                replaced.into_iter().map(|name| json!(name)).collect()
                            }
                        };
                        schemas
                            .iter()
                            .map(|a| schemas.iter().map(|b| answer(a, b)).collect::<Value>())
                            .collect::<Value>()
                    },
                    Value::clone,
                    Value::clone,
                ),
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

                // ProbeReplay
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

                // GapSummary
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
                        let tally =
                            |tally: Tally| json!({"known": tally.known, "unknown": tally.unknown});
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
                        ["old", "new", "pointer"]
                            .map(|key| pointer_text(get(object, key, "rebase input")))
                    },
                    |[old, new, pointer]| {
                        pointer_tokens(&rebase(&old, &new, &pointer).unwrap_or(pointer))
                    },
                    parse_u64s,
                    |value| json!(value),
                ),

                // Security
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
                    let dictionaries =
                        ["built-in", "custom"].map(|name| (name, security_dictionary(name)));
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
                            encode_security_verdict(&security::judge(
                                &dictionary,
                                &overrides,
                                &element,
                            ))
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
                            let unused: Vec<Value> =
                                review.unused.iter().map(encode_override).collect();
                            json!({
                                "findings": findings, "uncited": list(&review.uncited),
                                "dismissed": list(&review.dismissed), "unused": unused,
                            })
                        },
                        Value::clone,
                        Value::clone,
                    )
                }

                // Bundle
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
                        (!value.is_null())
                            .then(|| parse_vec(value, "sourceMap output", parse_bundle_row))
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
                        ["operation", "path"].map(|side| {
                            parse_parameters(get(object, side, "effectiveParameters input"))
                        })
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

    fn parse_parameters(value: &Value) -> Vec<(u64, u64)> {
        parse_vec(value, "parameters", |value| {
            let object = expect_object(value, "Parameter");
            let field = |name| expect_u64(get(object, name, "Parameter"), name);
            (field("key"), field("value"))
        })
    }

    const FAMILIES: [(&str, Family); 33] = [
        ("cLike", Family::CLike),
        ("cpp", Family::Cpp),
        ("csharp", Family::Csharp),
        ("dlang", Family::Dlang),
        ("vlang", Family::Vlang),
        ("cNested", Family::CNested),
        ("swift", Family::Swift),
        ("cQuoted", Family::CQuoted),
        ("groovy", Family::Groovy),
        ("dart", Family::Dart),
        ("zig", Family::Zig),
        ("gleam", Family::Gleam),
        ("blood", Family::Blood),
        ("php", Family::Php),
        ("hash", Family::Hash),
        ("toml", Family::Toml),
        ("powershell", Family::Powershell),
        ("cmake", Family::Cmake),
        ("elixir", Family::Elixir),
        ("r", Family::R),
        ("perl", Family::Perl),
        ("markdown", Family::Markdown),
        ("ruby", Family::Ruby),
        ("erlang", Family::Erlang),
        ("haskell", Family::Haskell),
        ("lua", Family::Lua),
        ("sql", Family::Sql),
        ("lisp", Family::Lisp),
        ("elisp", Family::Elisp),
        ("ocaml", Family::Ocaml),
        ("fsharp", Family::Fsharp),
        ("markup", Family::Markup),
        ("fallback", Family::Fallback),
    ];

    fn parse_family(value: &Value) -> Family {
        let name = value.as_str().expect("family must be a string");
        FAMILIES
            .iter()
            .find(|(known, _)| *known == name)
            .unwrap_or_else(|| panic!("unknown family {name}"))
            .1
    }

    fn family_name(family: Family) -> &'static str {
        FAMILIES
            .iter()
            .find(|(_, known)| *known == family)
            .expect("every family is listed")
            .0
    }

    fn parse_lines(value: &Value) -> Vec<String> {
        parse_vec(value, "lines", |line| {
            line.as_str().expect("line must be a string").to_owned()
        })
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
        assert_eq!((functions, cases), (1, 4326));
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
    fn oracle_files_contain_all_133_function_entries_and_80793_cases() {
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
            ("RouteAnchor", ROUTE_ANCHOR_JSON, 1, 4326),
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
        assert_eq!(total_functions, 133);
        assert_eq!(total_cases, 80793);
    }
}
