# Formal models of the Nasca trust boundary

A small Lean 4 development. It models the pure trust-boundary decisions of
Nasca's `src/core/` modules and proves their guarantees: evidence assembly is
order-independent, structural elements are never guesses, the citation gate
cannot be bypassed or fabricate `observed` evidence, route discovery is
deterministic and isolated from the citation gate, assembly never invents
provenance or leaves dangling `$ref`s, and probe mismatches requeue instead of
upgrading evidence.

Lean only: no Mathlib, no Lake dependencies, toolchain pinned in
`lean-toolchain` to `leanprover/lean4:v4.37.0`. `lake build --wfail` must pass
with no `sorry`, no `native_decide`, and every theorem must rest on Lean's
standard axioms alone.

> **Status:** Complete for Evidence, Citation, Discovery, Merge, Probe,
> Brief, Fingerprint, PortGate, RepoScope, ClaimScan, Lexical,
> RouteAnchor, Bundle, ProbeReplay, ParamKey, Lock, BundleTrust, Context, SchemaInline, Constraint, GapSummary, Security, and Serve. Their models and proofs, the axiom audit,
> the differential oracle exporter, the committed oracle vectors, and the
> axiom/oracle/drift check scripts are all in place.

From the repository root:

```bash
(cd formal && lake build --wfail)              # the proofs
(cd formal && lake exe oracle)                 # regenerate oracle/*.json
./scripts/formal/check-axiom-audit.sh          # every theorem audited, standard axioms only
./scripts/formal/check-oracle.sh               # committed vectors match the models byte-for-byte
cargo test --lib formal_oracle                 # replay the vectors through the Rust
python3 -I scripts/formal/check-model-drift.py # fail if src/core/ drifted from models.toml
```

From `formal/` (the check scripts resolve the repository root themselves):

```bash
lake build --wfail
lake exe oracle
../scripts/formal/check-axiom-audit.sh
../scripts/formal/check-oracle.sh
../scripts/formal/check-axiom-audit.sh --self-test
python3 -I ../scripts/formal/check-model-drift.py
```

## Layout

| Path | What it is |
| --- | --- |
| `NascaProofs/Evidence.lean` | `Evidence`, `ElementKind`, `mergeEvidence`, `isAdmissible`, `applyProbe`, and the filter for captured examples (issue #148): `Mark.of`, `decideExample`, `withExamples` — mirrors `src/core/evidence.rs`. |
| `NascaProofs/Citation.lean` | `CitationFacts`, `SourceKind`, `DropReason`, `verifyElement`, `filterBatch` — mirrors `src/core/citation.rs`. |
| `NascaProofs/Discovery.lean` | Canonical `(Method, Path)`, `DiscoverySource`, `Transport`, `mergeDiscovered` — mirrors `src/core/discovery.rs`. |
| `NascaProofs/Merge.lean` | Flat canonical pointer table and `assembleSpec` — mirrors `src/core/merge.rs`. |
| `NascaProofs/Probe.lean` | `PrimType`, `ObservedPresence`, `ProbeVerdict`, `reconcile`, and the negative steps of issue #149: `reconcileNegative`, `fuzz`, `fuzzPattern`, and `selectRoute`, the stored route that a step confirms — mirrors `src/core/probe.rs`. |
| `NascaProofs/Brief.lean` | Finite reference closure, fixed-point/membership characterization, cycle/backedge detection, checklist identity, and manifest scope — mirrors `src/core/brief.rs` and the brief cycle-marker decision. |
| `NascaProofs/Fingerprint.lean` | Structural-vs-prose canonical split, deterministic/permutation-invariant fingerprinting, prose-edit invariance, anchored schema diff/rename detection with cascade/swap/ref suppression, and structural completeness — mirrors `src/core/fingerprint.rs`. |
| `NascaProofs/PortGate.lean` | Delta classification and relaxation flags, port-evidence and version-skew rules, failure priority/exit mapping, and zero-flag pass iff equality — mirrors `src/core/port_gate.rs`. |
| `NascaProofs/RepoScope.lean` | Workspace-root classification against the enclosing git work tree, the pin and read decisions, and root/repository path translation (issue #153) — mirrors `src/core/repo_scope.rs`. |
| `NascaProofs/ClaimScan.lean` | Claims-query status and summary accounting, claims missing at the base, repository-wide symbol-scan eligibility, and what a search may say after skipping files — mirrors `src/core/claim_scan.rs`. |
| `NascaProofs/Lexical.lean` | Comment and quote rules per language family for files without a dedicated lexer (issue #184) — mirrors `src/core/lexical.rs`. |
| `NascaProofs/RouteAnchor.lean` | Which token spans declare a route, for `register-route` in files without an adapter (issues #185 and #191) — mirrors `src/core/route_anchor.rs`. |
| `NascaProofs/Bundle.lean` | What an exported contract bundle may claim (issue #136) — mirrors `src/core/bundle.rs`. |
| `NascaProofs/ProbeReplay.lean` | Whether a contract covers a probe plan, and how two probe runs compare (issue #142) — mirrors `src/core/probe_replay.rs`. |
| `NascaProofs/ParamKey.lean` | Which key a handler reads a parameter by, as opposed to the variable that holds it (issue #162) — mirrors `src/core/param_key.rs`. |
| `NascaProofs/Lock.lean` | When a contract still matches its lockfile (issue #146) — mirrors `src/core/lock.rs`. |
| `NascaProofs/BundleTrust.lean` | When a signed bundle is accepted (issue #146) — mirrors `src/core/bundle_trust.rs`. |
| `NascaProofs/Context.lean` | What a budgeted contract view shows and counts as left out (issue #147) — mirrors `src/core/context.rs`. |
| `NascaProofs/SchemaInline.lean` | When a port may write out a schema that the original refers to (issue #190) — mirrors `src/core/schema_inline.rs`. |
| `NascaProofs/Constraint.lean` | What shows that a schema allows a value or keeps a bound, and what stays of an `enum` when a citation fails (issues #159, #164) — mirrors `src/core/constraint.rs`. |
| `NascaProofs/GapSummary.lean` | The short completeness summary of `assemble` and `verify`, and the emitted pointer of a completeness row (issues #158, #163) — mirrors `src/core/gap_summary.rs`. |
| `NascaProofs/Security.lean` | Which elements look sensitive, and what overrides do (issue #145) — mirrors `src/core/security.rs`. |
| `NascaProofs/Serve.lean` | Which operations an agent can call, and the one fence in front of every request (issue #150) — mirrors `src/core/serve.rs` and `src/core/fence.rs`. |
| `NascaProofs/Audit.lean` | `#print axioms` for every public theorem. |
| `OracleExport/` | `lake exe oracle`: writes `oracle/*.json` from the model definitions. |
| `oracle/` | The committed oracle vectors, replayed by `src/core/formal_oracle.rs`. |
| `models.toml` | Which Rust each model reads, with a `read_digest` fingerprint (see "Keeping the models in step with the Rust"). |
| `../scripts/formal/` | Axiom-audit, oracle-staleness and model-drift checks. |

> **Published crate layout.** `cargo package` ships `formal/oracle/` (the
> vectors embedded by `src/core/formal_oracle.rs`), `formal/models.toml` and
> this README, but not the Lean proofs, `OracleExport/`, the Lake files, or
> `scripts/formal/` (the axiom-audit/oracle/drift checks need the Lean tree
> and git history, so they are repository-only). Every command above is meant
> to run from a repository checkout, not from the unpacked crate.

## What is proved

The definitions are the Rust, rule for rule and in the Rust's match order.
Each model file opens with a header that says which Rust it covers, how
values are abstracted, and its boundary: what it does not cover, so that
silence is not read as a guarantee.

The tables below name the top-level guarantees and group the supporting
lemmas; `Audit.lean` has one `#print axioms` line for every public theorem
(685 in total), including all supporting lemmas, and
`scripts/formal/check-axiom-audit.sh` fails if any theorem is missing from the
audit or uses an axiom outside Lean's standard set.

### `Evidence.lean` (`src/core/evidence.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `merge_comm` | `mergeEvidence` is commutative: parallel assembly is order-independent. |
| `merge_assoc` | `mergeEvidence` is associative: grouping parallel merges does not change the result. |
| `merge_idem` | `mergeEvidence` is idempotent: merging an evidence value with itself is a no-op. |
| `structural_never_inferred` | No structural element may be `inferred`; structural facts are `static`, `cited` or `observed`. |
| `observed_positive` | An `observed` count is always at least 1 (`observed n` has `n >= 1`). |
| `probe_confirm_monotone` | A confirming probe never weakens evidence: it upgrades `cited` to `observed` monotonically. |
| `probe_mismatch_never_upgrades` | A probe mismatch never upgrades evidence to `observed`. |
| `Nasca.Evidence.captured_example_never_static` | Captured examples change no grade and have none: they are recorded apart from the elements. |
| `Nasca.Evidence.no_raw_sensitive_merge` | An example shows exactly the scalars that are clear, inside values that are clear; what the security review flags is never among them. |
| `Nasca.Evidence.skip_shows_no_sensitive_example` | With `skip`, an example with anything flagged in it is not shown, also when it is inside something undocumented. |
| `Nasca.Evidence.names_come_from_the_contract` | Neither the example nor the report has the key of a map or of an unknown field. |
| `Nasca.Evidence.placeholders_match_report` | Each redaction in the report has its placeholder in the example, and the other way round. |
| `Nasca.Evidence.every_loss_is_reported` | A scalar is shown, or the report has it, or the object or array that something undocumented was taken from. |
| `Nasca.Evidence.decision_for_every_capture` | Every captured body gets a decision with its own origin. |
| `Nasca.Evidence.merge_preserves_provenance` | The examples are all the merged bodies, each with its run, step, time and response, and assembling again keeps them. |

### `Citation.lean` (`src/core/citation.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `kept_implies_valid` | Gate soundness: nothing enters `kept` unless every citation check holds or the source is `deterministicStatic`. |
| `accounting_conservation` | `proposed.length = kept.length + dropped.length`: every proposed element is either kept or accounted for as dropped. |
| `citation_never_observed` | Citation checking alone never fabricates `observed` evidence. |
| `counts_perm_invariant` | Kept/dropped counts are invariant under permutation of the proposed batch. |

### `Discovery.lean` (`src/core/discovery.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `adapter_static_precedence` | Deterministic `adapterStatic` discovery takes precedence over `agentRegistered` for the same canonical `(Method, Path)` without double-counting. |
| `merge_order_independent` | `mergeDiscovered` is order-independent across adapters. |
| `trust_isolation` | No adapter can bypass the citation gate or emit `observed` evidence. |
| Supporting lemmas (`method_rank_*`, `routeKey_*`, `discoverySource_rank_eq`, `transport_rank_eq`, `candidate_rank_eq_of_eq`, `pick_*`, `source_adapterStatic_of_rank_le_three`, `adapterStatic_rank_le_three`, `pick_source_of_static_*`, `insertSorted_*`, `mem_insertSorted_imp`, `mergeCandidates_*`, `sorted_keys_nodup`, `mergeDiscovered_*`, `merge_no_double_count`, `mergeDiscovered_exists_candidate`, `agent_registered_when_no_static`, `merge_order_independent_append`) | Order, sortedness, existence and completeness lemmas used to prove the guarantees above; all are audited. |

### `Merge.lean` (`src/core/merge.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `assemble_subset_of_verified` | No fabrication: every emitted pointer traces to a verified input. |
| `every_spec_element_has_evidence` | 100% sidecar provenance coverage: every spec element carries evidence. |
| `resolved_refs_closed` | Every `$ref` target resolves inside `components/schemas`; no dangling pointers. |
| Supporting lemmas (`mergeEvidence_admissible`, `mergeEntry_admissible`, `traces_mergeEntry`, `traces_insertEntry`, `traces_canonicalize`, `admissible_insertEntry`, `admissible_canonicalize`) | Admissibility and provenance-trace lemmas used to prove the guarantees above; all are audited. |

### `Probe.lean` (`src/core/probe.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `mismatch_emits_task` | Every non-confirmed verdict (`typeMismatch`, `missingRequired`, `undocumentedField`, `unexpectedStatus`) emits a requeue task. |
| `mismatch_not_observed` | Mismatches never upgrade evidence to `observed`. |
| `confirmed_preserves_citation` | Live confirmation strengthens evidence to `observed` while keeping the original `file:line` citation. |
| `confirmed_no_requeue` | Clean runs terminate: confirmed verdicts enqueue no requeue task. |
| `negative_confirm_never_upgrades` | A negative step changes neither the evidence nor the citation of an element. |
| `garbage_accepted_is_failure` / `server_error_is_failure` | A 2xx or 5xx answer to contract-violating input fails and requeues, whatever the plan expects. |
| `rejected_is_4xx` / `named_statuses_are_exact` | Only a 4xx answer passes, and only a named one when the plan names statuses. |
| `unjudged_needs_naming` | A refusal that is not about the input, such as a 401 or a 428, passes only when the plan names it. |
| `negative_requeue_iff` | A requeue task is emitted exactly for a failure. |
| `selected_route_is_the_only_one` | An ordinary step confirms a route exactly when it has the step's method and path and no other stored route does. |
| `named_route_decides` | When a negative step names a stored route, it confirms the only one that it names, whatever else its path fits. |
| `unnamed_route_is_ordinary` | When it names none, it is treated as an ordinary step. |
| `fuzz_deterministic` | The same seed gives the same inputs. |
| `fuzz_violates` / `fuzzPattern_violates` | Each generated input breaks the rule that it is made for. |
| `fuzz_ints_exact` / `doubles_keep_order` | Generated integers are within ±(2^53 − 1), so a server that reads numbers as doubles sees them on the same side of the bound. |
| `fuzz_keeps_path` | A path parameter is never left out or emptied. |
| Supporting lemmas (`word_unreadable`, `wrongValues_wrong`, `length_le_longest`, `le_greatest`, `mem_intCase`, and one `…Case_violates` for each rule) | One rule each of `fuzz_violates`. |

### `Brief.lean` (`src/core/brief.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `closure_fixed` | A closure step with fuel at least `edges.length` reaches a fixed point, including over cyclic schemas. |
| `closure_sound` / `reachable_mem_closure` / `closure_membership` | Closure membership is characterized exactly by the finite reachability relation (roots plus edge steps). |
| `closesCycle_eq_true_iff` | `closesCycle` is true exactly when the edge source is reachable from its target, so adding the edge closes a cycle. |
| `isBackedge_sound` | A detected backedge is an actual edge whose target reaches its source. |
| `checklist_equals_fingerprint_view` | The acceptance checklist is exactly the fingerprint per-operation view. |
| `manifest_scope_sound` / `manifest_scope_complete` / `manifest_scope_membership` | Scoped comparison admits exactly the available operations declared by the manifest. |
| Supporting lemmas (`mem_insertNat`, `insertNat_of_mem`, `mem_stepEdge_of_mem`, `mem_foldl_stepEdge`, `closureStep_monotone`, `mem_foldl_stepEdge_of_edge`, `closureStep_closed`, `foldl_stepEdge_eq_of_targets`, `closureStep_eq_self_of_targets`, `closureStep_eq_or_new`, `filter_length_le_of_imp`, `filter_length_lt_of_imp`, `pending_closureStep_lt`, `closureFuel_fixed_aux`, `reachable_trans`, `mem_foldl_insertNat`, `mem_foldl_insertNat_of_mem`, `foldl_insertNat_mem_of_mem`, `closureFuel_monotone`, `foldl_stepEdge_reachable`, `closureFuel_reachable`, `closure_fixed`, `closure_closed`) | Monotonicity, pending-edge measure decrease, reachability preservation, and fuel-sufficiency lemmas used to prove the guarantees above; all are audited. |

### `Fingerprint.lean` (`src/core/fingerprint.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `deterministic` | The same contract yields the same fingerprint. |
| `fingerprint_perm_invariant` / `fingerprint_operations_perm` / `fingerprint_schemas_perm` | Reordering operations and/or schemas (with unique keys) leaves the fingerprint unchanged. |
| `sortOperations_sorted` / `sortSchemas_sorted` | Operation and schema sorting produces key-sorted output. |
| `sortOperations_perm_invariant` / `sortSchemas_perm_invariant` | Sorting is invariant under permutation of unique-key input. |
| `prose_edit_invariant` | A prose-only edit per the canonical structural/prose split yields an identical fingerprint. |
| `rename_is_remove_add` | A changed schema name surfaces as a missing delta plus an added delta, never a silent pass or collapsed rename. Anchored rename chains, cascade/swap reuse suppression, and ref-follows-rename suppression mirror the production diff. |
| `structural_complete` | Two shapes have the same canonical fingerprint exactly when every field in the structural field list has the same value. |
| Supporting lemmas (`fieldValue_append_other`, `map_eq_map_iff_forall_mem`, `canonicalShape_append_prose`, `canonicalOperation_proseEdit`, `canonicalSchema_proseEdit`, `map_canonicalOperation_proseEdit`, `map_canonicalSchema_proseEdit`, `hasSchemaName_true_iff`, `hasSchemaName_false_iff`, `diffOperationList_eq_nil_iff`, `diffSchemaList_eq_nil_iff`, `diffPathRefs_eq_nil_iff`, `diffFingerprints_eq_nil_iff`, `mem_diffFingerprints_of_mem_schema`) | Canonicalization, prose-invariance, schema-name membership, and diff completeness/rename-membership lemmas used to prove the guarantees above; all are audited. |

### `PortGate.lean` (`src/core/port_gate.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `zero_flag_pass_iff_fingerprints_equal` | With no relaxation flags and evidence present, the port gate passes exactly when the two fingerprints are equal. |
| `port_gate_pass_iff` | With no relaxation flags the gate passes exactly when both sidecars exist, the port's evidence has no gap, and the fingerprints are equal. |
| `evidenceGap_eq_false_iff` | There is no gap exactly when the port's sidecar exists, is well formed, supports every required element, and has no stale checked citation. |
| `evidence_gap_fails`, `empty_evidence_fails`, `stale_evidence_fails`, `malformed_evidence_fails` | Without `--skip-evidence`, any gap fails the gate whatever the other flags allow: an empty sidecar for a non-empty contract, one stale citation, or one structural problem, which needs no source to find (issue #186). |
| `source_check_only_tightens` | Checking citations against the port's source never turns a failing gate into a passing one. |
| `rename_needs_both_flags` | A rename (remove+add pair) passes only under both `--allow-added` and `--allow-missing`. |
| `every_delta_classified` | Conservation: every fingerprint delta is classified exactly once, so delta count equals added + missing + changed. |
| `missing_evidence_fails` | Missing evidence fails unless `--skip-evidence` is set. |
| `skew_fails_by_default` | Version skew fails by default and is accepted only for the exact directional version pair. |
| Supporting lemmas (`deltasAllowed_zeroFlags`, `skewAccepted_eq_true_iff`, `delta_count_conservation`) | Strict-default delta allowance, exact version-pair matching, and delta count conservation used to prove the guarantees above; all are audited. |

### `RepoScope.lean` (`src/core/repo_scope.rs`)

Written before the Rust it describes (issue #153), and widened before the
Rust again after the PR #175 review. Rust asks git whether it runs, whether a
work tree encloses the root, the root's prefix (or that it could not read
one), what the enclosing index has under the root (a regular entry, a
gitlink at the root, nothing, or a failed probe) and whether the root is
ignored; the model decides the location, what each read target (working
tree, a revision with or without the root, a diff) may read, and the
refusal.

| Theorem | Rust behaviour |
| --- | --- |
| `classify_total` | Every root is exactly one of own repository, tracked subdirectory, unindexed, ignored, uninitialized submodule or tracking unknown (each with a non-empty prefix, or unknown), no repository, or unavailable. |
| `own_repo_empty_prefix` | An own repository has an empty prefix and is read with paths as given. |
| `never_reads_unprefixed_inside_work_tree` / `no_repository_only_outside_work_tree` | Review F1: inside a work tree every admitted read applies the prefix git reported; an unreadable index or prefix is never treated as "no repository" (which read the enclosing repository unprefixed). |
| `tracking_unknown_never_reads` / `ignored_never_reads` | A root whose tracking cannot be read, or that is ignored, never reads the enclosing repository, for any target. |
| `unindexed_reads_only_revisions_with_root` | Review F7: a root that left the index (not ignored) is read only at revisions, or diffs, where at least one side has it; never the working tree. |
| `uninitialized_submodule_refused` | Review F8: a gitlink at the root is refused for every target, never read as a superproject subdirectory. |
| `revision_with_root_most_permissive` / `target_matters_only_for_unindexed` | Any target a location admits, a revision that has the root admits too; only unindexed roots depend on the target. |
| `untracked_copy_never_pins_outer_head` | Issue #153 `init`: a copy inside another repository that tracks nothing under it pins nothing although git, run from the copy, reports the outer `HEAD`. |
| `pinned_only_if_tracked` | A pinned commit always comes from an own repository or a tracked subdirectory. |
| `subdir_claim_read_under_prefix` | Issue #153 `verify-citations`/`citations --changed`: in a tracked subdirectory a claim path is read under the prefix, never at the top level. |
| `path_round_trip` / `fromGit_rejects_outside` | Root-relative paths round-trip through the repository spelling; repository paths outside the prefix are rejected. |
| `scope_paths_inside` / `scope_paths_complete` | A scan or diff restricted to the root reports exactly the non-empty paths git listed under the prefix, each translated back, and nothing outside the workspace. |
| Supporting lemmas (`fromGit_toGit`, `toGit_of_fromGit`, `fromGit_some_iff`, `fromGit_eq_none_iff`, `toGit_ne_self`, `classify_ownRepo_iff`, `classify_trackedSubdir_iff`, `classify_inside`, `readScope_scoped_prefix`) | Path-translation inverses and classification characterizations used above; all are audited. |

### `ClaimScan.lean` (`src/core/claim_scan.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `summary_conservation` | `citations --claims`: every claim is counted once, and `checked = matched + not_comparable + not_found + unchanged + filtered`. |
| `filtered_never_unchanged` / `filtered_changed_claim_not_unchanged` | A claim excluded by `--file`/`--lines` is `filtered`, never `unchanged`, even when its lines changed (the old count's bug). |
| `unchanged_means_considered` / `file_mode_no_unchanged` | `unchanged` means considered in `--changed` mode, comparable, with its lines at `A` and no overlap; a `--file` query has none. |
| `located_iff` / `file_missing_iff` / `not_located_is_not_found` / `unchanged_lines_exist` / `not_found_means_missing_at_base` | Issue #176: a claim whose file or lines do not exist at `A` is `not_found`, with the reason `fileMissing` or `rangeInvalid`. It is never `unchanged`, and `unchanged` implies that every cited line exists at `A`. |
| `location_matters_only_when_compared` | A claim need only be looked up at `A` when it passes the filters and its revision is `A`. |
| `filtered_ignores_rev` | Review F12: a claim excluded by `--file`/`--lines` is `filtered` whether or not its `rev` resolves, so its `rev` is never resolved. |
| `symbol_hit_is_eligible` / `ineligible_never_hits` | A repository-wide `elsewhere_in_repo` hit is always an eligible file that is not cited for the symbol, was read, and contains the symbol; ineligible files never affect the result. |
| `prose_never_eligible` / `prose_not_eligible` / `markdown_only_occurrence_is_absent` | Prose/data extensions (unless cited in the query) and extensionless files are never eligible: a symbol only in `README.md` prose is `absent`, when no file the search would look in was skipped. |
| `other_languages_eligible` / `java_sibling_is_found` / `cited_extension_eligible` | Review F6: any extension outside the prose/data denylist is searched (a symbol moved to a Java sibling is found), and so is the cited file's own extension. |
| `read_iff` / `raising_limit_keeps_reads` | Issue #177: the scan reads a file exactly when it is within `--max-file-bytes` (`0` = no limit) and has no NUL byte. A higher limit never loses a file. |
| `no_hit_means_not_in_read_files` / `absent_iff_searched_everywhere` / `incomplete_iff` / `incomplete_counts_something` / `skips_counted_once` / `cited_files_do_not_count` / `oversized_only_occurrence_is_incomplete` | `absent` means that every eligible file was read and none has the symbol. When an eligible file was skipped, the answer is "not found, and the search was incomplete", with the number of files too large and binary. A cited file never counts: it was read in full before the scan. |
| `complete_snippet_search_finds_all` / `snippet_hits_are_real` | `--relocate-across-files`: when the full search runs (no match in the file git says was renamed, and a snippet within `--max-span`) and skips nothing, it finds every other file with the snippet, before `--relocation-limit` is applied. Every file found has the snippet. |
| Supporting lemmas (`summary_add_balanced`, `summarize_foldl_balanced`, `summarize_foldl_unchanged_zero`, `summarize_foldl_checked`, `firstSymbolHit_mem`, `skipCounts_cons`, `skipCounts_total_zero`, `symbolSkips_total_zero`) | Fold invariants, hit membership and skip counts used above; all are audited. |

### `Lexical.lean` (`src/core/lexical.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `quote_never_crosses_line` / `single_line_families` | Issue #184, refused citations: in the 19 families whose strings end with their line, no quote is still open on the next line, whatever the line contains. Triple quotes and raw strings are separate constructs. |
| `carried_string_origin` / `kept_string_ends_with_line` / `apostrophe_spans_only_in` | In every family, only a quote that the language lets span lines is carried to the next line, and a string kept as code never is. An apostrophe spans lines only in Elixir, PHP, R, SQL and V. |
| `blood_carries_only_literals` / `carried_literal_blank` / `string_over_lines` | Every string literal of Blood may span lines, and is then blank: a last line such as `-r"` opens no other string, and an escaped quote ends none. |
| `raw_string_ends_at_first_quote` / `raw_string_ends_in_backslash` / `raw_string_of_one_quote` / `literals_in_expressions` | A Blood `r"..."` string ends at its first quote: a backslash before it, as in `r"C:\"`, or a `${` is text. The text of `r#"""#` is one quote. A quote or a bracket in a literal inside an expression does not end the expression, on any line, and `b"${"` and `"$${"` start none. |
| `literals_only_in_blood` / `name_before_quote_is_not_a_prefix` | No other family has these literals, and in `tr"..."` the letter is part of a name, so the string has escapes. |
| `carried_string_blank` / `carried_string_ignores_comments` / `carried_string_ends_at_quote` | Text in a string that spans lines is blank, a comment marker in it is text, and only its own quote ends it. |
| `multiline_opens_only_if_terminated` / `every_family_has_openers` | A comment, triple-quoted text or string that spans lines opens only when its terminator occurs later in the file; otherwise its opener is code. For the literals of Blood, `file_ends_outside_comments` and `bloodLiteral_le` say so instead. |
| `file_ends_outside_comments` / `closing_families` | In every family but OCaml and F#, no file ends inside a comment, raw text, Blood literal or heredoc that the scanner opened, so a misread opener never hides the rest of a file. PHP text after `?>` needs no end. |
| `nested_quote_keeps_the_string` / `glob_is_not_a_comment` / `unclosed_opener_is_code` / `heredoc_tags` / `quote_characters_open_nothing` / `elixir_interpolation` / `sql_backslash` | Openers that are not openers: a quote in an interpolation, a glob in a makefile, a shift that looks like a heredoc, `?"`, and a SQL string that ends in a backslash. |
| `lines_independent` / `zig_is_line_local` / `gleam_and_blood_are_not_line_local` | In a family with no construct that reaches the next line (Zig), every line is scanned on its own. Gleam and Blood are not such families: their strings span lines. |
| `marker_blanks_rest` / `line_comment_blank` / `cut_blank` | From a line-comment marker to the end of the line everything is blank, even when the marker is inside a kept string. |
| `block_step_blank` / `triple_step_blank` / `whole_line_blank` | Block comments, triple-quoted text, Ruby and Perl sections and heredoc bodies emit only blanks. |
| `section_opens_at_line_start` | `=begin` and Perl POD open only at the start of a line, so `@result=begin` hides nothing. |
| `scanFrom_only_blanks` / `scanLine_length` / `scanLines_length` | Scanning invents nothing: every character is the original or a blank, in its original line and column. |
| `apostrophe_in_comment_is_harmless` / `commented_field_is_blank` / `commented_block_is_blank` / `glob_in_string_is_not_a_comment` / `lookalikes_are_code` / `text_in_carried_string_is_blank` / `stray_quote_is_harmless` | The reported cases: each comment form is blank, and a route glob (`"/api/*"`), `x=begin`, a PHP attribute and F# `(*)` open no comment. |
| `family_extensions_unique` / `family_names_unique` / `name_decides_first` / `unknown_file_is_fallback` | Every extension and every known file name has one family, and the name decides first (`CMakeLists.txt` is CMake). Other files use the fallback rules. |
| Supporting lemmas (`step_char`, `scanFrom_length`, `strNext_ne_text`, `longNext_ne_text`, `tail_ne_text`, `opensText_spec`, `verbatimBody_rules`, `stepText_state`, `stepTriple_state`, `stepBlock_state`, `step_text_origin`, `scanFrom_text_origin`, `step_long_origin`, `carried_literal_origin`, `awaits_state`, `wholeLine_inline`, `opensBlock_terminated`, `occurrences_drop_le`, `ahead_drop_le`, `opensRaw_length`, `opensBlock_length`, `verbatimBody_drop`, `tail_closable`, `strNext_closable`, `lengthBefore_le`, `stringClose_le`, `piecesClose_le`, `prefixedClose_le`, `bloodLiteral_le`, `opensBlood_le`, `longNext_closable`, `stepBlock_closable`, `stepCode_closable`, `step_closable`, `scanFrom_closable`, `strNext_inline`, `longNext_inline`, `tail_inline`, `step_inline`, `scanFrom_inline`, `wholeLine_none`, `awaits_settled`, `scanLine_settled`, `endState_settled`, `startState_settled`, `strNext_local`, `step_local`, `scanFrom_local`, `tagsFrom_nil`, `carry_local`, `scanLine_local`, `step_ignores_later`, `scanFrom_ignores_later`) | State-shape lemmas used above; all are audited. |

### `RouteAnchor.lean` (`src/core/route_anchor.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `anchor_needs_path` / `anchor_needs_method` | An anchored span contains the path as a whole string literal and a name or literal that spells the method. |
| `other_method_head_never_matches` | A group headed by one method never anchors another: `post("/nodes", [get])` is not `GET /nodes`. |
| `bound_call_needs_declaration` | A call on a value, such as `client.get("/nodes")`, anchors only with a decorator, a further argument, or a block of its own. |
| `first_literal_is_the_path` / `closed_slot_never_matches` | A path label counts only when no argument without a label precedes it: `post("/login", path = "/nodes")` is not `/nodes`. |
| `spent_value_names_nothing` | A method value that is more than a plain name or literal, such as `!get`, names no method. |
| `list_of_other_items_is_refused` / `path_list_form` / `computed_path_list_is_refused` | Spring's `@GetMapping({"/nodes", "/nodes/"})` declares each path in the list. A list that holds anything but whole string literals declares none. |
| `declarations_do_not_mix` / `handler_name_is_not_a_method` / `concatenated_path_is_refused` / `no_method_is_refused` / `client_calls_are_refused` / `label_after_positional_is_refused` / `computed_method_is_refused` | Near misses that must stay refused. |
| `command_form` / `call_form` / `labelled_path_form` / `labelled_method_form` / `tuple_form` / `flask_form` / `block_forms` | The declarations of issue #185 that are accepted. |
| `enumForm_iff` / `enum_case_form` | Blood's `b.add(.Get, "/nodes", 1)` and Vapor's `app.on(.GET, "/nodes") { ... }` (issue #191) anchor: the short enum case, the path, and then something that is not another literal. |
| `enum_case_near_misses` | A qualified `HttpMethod.GET`, a path that goes on in the next argument, another method or path, and a call with nothing more do not. |
| Supporting lemmas (`hasPath_cons`, `hasMethod_cons`, `listsPath_hasPath`, `pathArgument_hasPath`, `methodArgument_hasMethod`, `commandMatches_spec`, `enumForm_spec`, `after_head`, `anchorFrom_spec`) | Used above; all are audited. |

### `Bundle.lean` (`src/core/bundle.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `sourceMap_isSome_iff` | `nasca export` succeeds exactly when no required element lacks evidence and no evidence names an unknown element. |
| `row_comes_from_evidence` | Every source-map row restates one contract element and one sidecar entry for the same pointer. |
| `required_element_has_row` / `entry_has_row` | No required element and no sidecar entry is left out. |
| `operation_pointer_in_source_map` | Every pointer in `operations.json` is a source-map row of that operation. |
| `operations_share_no_pointer` | No element is listed for two operations. |
| `path_parameter_in_force` / `own_parameter_wins` | `operations.json` lists every path-item parameter unless the operation overrides it. |
| `member_isSome_iff` | Nothing in a path item is overlooked, neither beside its `$ref` nor behind it. |
| `first_layer_wins` | What stands beside a `$ref` wins over what is behind it. |
| `next_layer_decides` | What a layer does not have is decided by the next one that does. |
| `effectiveSecurity_eq_none_iff` | `security` is null exactly when neither the operation nor the document states one. |
| `operationKeys_nodup` | Operations with different routes get different keys, whatever their `operationId`s, so none is overwritten. |
| Supporting lemmas (`lookup_spec`, `sourceMap_eq_rows`, `mem_effectiveParameters`, `filter_length_one_unique`, `operationKey_injective`, `route_determines_name`) | Used above; all are audited. |

### `ProbeReplay.lean` (`src/core/probe_replay.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `planProblems_eq_nil_iff` / `stepProblems_eq_nil_iff` | `nasca port check-plan` accepts a plan exactly when every step has an operation that declares its parameters, statuses and body. |
| `problem_names_its_step` | Every reported problem names the step that has it, and every step's problems are reported. |
| `identical_path_wins` | `/nodes/search` is checked against `/nodes/search`, not `/nodes/{id}`. |
| `classify_agreement_iff` | Agreement means that both runs observed the element and observed the same. |
| `classify_one_side` | An element that one run did not observe is never an agreement or a mismatch. |
| `classify_swap` | Swapping the two sides only swaps `original_only` and `port_only`. |
| `classify_unobserved_iff` / `unanswered_is_not_agreement` | A step that neither run got an answer for is `unobserved`, never an agreement. |
| `mem_compare` / `attempt_is_reported` | A row is the comparison of what the runs observed, and nothing that either run tried is left out. |
| Supporting lemmas (`selectOperation_spec`, `planProblemsFrom_mem`, `mem_observed`, `sameMembers_iff`) | Used above; all are audited. |

### `ParamKey.lean` (`src/core/param_key.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `anchors_iff` | A span anchors a parameter exactly when a lookup in its location reads that name, or the older rule accepts the name and no lookup of another key is bound to it, unless the name is itself passed as a string. |
| `read_key_anchors` | The key that a lookup reads anchors: `limit := q.Get("max")` is evidence for `max`. |
| `variable_name_refused` | The variable it is given to directly does not: the same line is no evidence for `limit`. |
| `newly_refused_iff` / `no_lookup_keeps_identifier_rule` | Those variables are the only names refused that the older rule accepts. Without a lookup, nothing changes. |
| `anchor_needs_evidence` / `read_key_is_spelled` | Nothing anchors without the older rule or a key that is spelled in the span. |
| `every_lookup_is_found` / `given_name_is_bound` | No lookup is missed because of what precedes it, and a name given directly to one is bound to it. |
| `other_locations_do_not_count` | A header lookup neither anchors nor refuses a query parameter. |
| `named_key_anchors` / `key_evidence_is_a_call` | A response header, and an API key sent in a header, are also anchored by a recognised call or record literal that names exactly that header, and by nothing else that the older rule refuses. The call shows that the code handles the header, not that the route refuses a request without it. |
| `keyAnchors_iff` / `key_rule_only_adds` | Nothing that the older rule accepts is refused. |
| `labelledWith_requires_companion` / `labelledWith_literal_spelled` / `labelledWith_key_first` / `labelledWith_companion_first` / `labelledWith_order_independent` / `labelledWith_missing_companion_none` / `labelledWith_empty_companion_none` / `labelledWith_unbound_ident_none` / `labelledWith_nested_none` / `labelledWith_nested_companion_none` | Named-field record literals (`Shape.labelledWith`, issue #210) such as Blood's `Header { name: "Retry-After", value: "..." }` require both a key field and a non-empty depth-0 companion field in either order, refuse missing/empty/nested companions and unbound keys, and never escape depth 0. |
| `resolve_empty_none` / `resolve_unbound_none` / `resolve_ambiguous_none` / `resolve_cycle_none` / `resolve_sound` / `resolvesTo_mem_lit` / `resolvesTo_unique` | Constant and default-field binding resolution (issue #211) is deterministic and fails closed on empty bindings, unbound words, conflicting bindings, and cycles/lassos; every resolved value comes from an explicit `.lit` binding. |
| `keyAnchorsWith_empty_eq` / `keyAnchorsWith_const_anchors` / `keyAnchorsWith_scoped_const_anchors` / `keyAnchorsWith_evidence_sound` / `keyAnchorsWith_other_locations_do_not_count` | `keyAnchorsWith` extends `keyAnchors` with single-identifier and scoped-member constant resolution, collapses to `keyAnchors` on empty bindings, preserves location isolation (e.g. response `Header { ... }` cannot leak into request/API-key headers), and anchors only when a recognised form of the location directly spells or unambiguously resolves the name. |
| Supporting lemmas (`lookupUnique_*`, `resolveFuel_*`, `resolvesTo_empty_false`, `resolvesTo_ambiguous_false`, `reads_iff`, `holds_iff`, `accessWith_has_form`, `access_has_form`, `afterOpening_mem`, `scopedIdent_go_mem`, `scopedIdent_mem`, `labelledKeyWith_sound`, `labelledKey_spelled`, `readKeyWith_sound`, `readKey_spelled`, `readKeyWith_argument_word_eq`, `hasFieldValue_append`, `balancedField_skip_*`, `balancedGroup_skip_*`, `accessesWith_suffix`, `accesses_suffix`, `every_lookupWith_is_found`, `walk_append`, `accessesWith_filter_location`, `keyAnchorsWith_iff`, `keyAnchorsWith_only_adds`) | Used above; all are audited. |

### `Lock.lean` (`src/core/lock.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `matched_iff` / `locked_pass_is_pinned` | A lock matches exactly when the contract, the evidence and the fingerprint version are the pinned ones. With `--locked`, exit 0 means that. |
| `exit_zero_iff` / `invalid_lock_fails` / `missing_file_fails` | The only other way to pass is to have no lockfile and not to ask for one. A broken lockfile or a missing file never passes. |
| `mem_drifts` / `drifted_reports_all` | Every difference is reported, and nothing else is. |
| `drift_exit_priority` | Exit 5 for the fingerprint version, else 4 for the evidence, else 3 for the contract. |
| `written_lock_matches` / `writeLock_isSome_iff` | A contract matches the lock just written over it, and a lock is written only when both files exist. |
| `provenance_is_not_compared` | The commit and Nasca version in the lockfile never decide the outcome. |
| `combinedExit_eq_zero_iff` | Neither the lock's failure nor the command's own is hidden. |
| `drifts_eq_nil_iff` | Used above; audited. |

### `Security.lean` (`src/core/security.rs`)

The review is a guess from names and formats, and it is advisory. These theorems
say that it is consistent and complete about what it found, not that it is right.

| Theorem | Rust behaviour |
| --- | --- |
| `words_flatten` / `words_nonempty` | Splitting a name into words neither loses nor adds a letter or digit. |
| `run_in_name` / `run_is_found` / `no_run_without_name` | The matches of a rule's name are exactly the whole words next to each other that spell it. A match may begin in the parent's name, as in `card.number`, but ends in the element's own. |
| `nameless_by_format` | An array item, which has no name, is judged by its format only. |
| `glued_in_name` | A stem, as in `accesstoken`, matches only at the end of a longer word. |
| `classify_from_rule` / `unclassified_iff` | A classification comes from a rule of the dictionary and is the surest there is. An element is unclassified only when no rule has a candidate. |
| `format_is_enough` / `flag_needs_always` | An exception to a name does not touch the format. A boolean is classified only by a rule for which a yes or no tells enough, as for health. |
| `classification_deterministic` | Only the words, the type and the format count, not where the element stands or what cites it. |
| `override_dominates` / `override_applies_iff` | An override that selects an element decides, whatever the dictionary says. |
| `pointer_override_first` / `no_override_no_change` | One for the element wins over one for its name. Without one the dictionary decides. |
| `no_finding_without_element` | A finding has the pointer, the citation and the verdict of an element of the contract. The verdict names the override that was applied. |
| `sensitive_is_reported` / `dismissal_is_reported` / `unused_iff` | Nothing is dropped silently: a sensitive element without a citation, a dismissed element and an override that applied to no element are all listed. |
| `dictionary_well_formed` / `benign_names` / `sensitive_names` | The shipped dictionary is usable, and gives the expected answer for a list of names. |
| Supporting lemmas (`flush_flatten`, `flush_nonempty`, `splitFrom_flatten`, `splitFrom_nonempty`, `afterRun_spells`, `afterRun_complete`, `suffixes_complete`, `mem_suffixes`, `surest_mem`, `surest_max`, `surest_none_iff`) | Used above; all are audited. |

### `Serve.lean` (`src/core/serve.rs`, `src/core/fence.rs`)

The model picks the operation that a call sends, not its URL. That arguments cannot
change the method, the origin or the path template is up to `src/serve.rs` and is
tested in `tests/issue150.rs`.

| Theorem | Rust behaviour |
| --- | --- |
| `remote_requires_dual_flags` / `mutation_requires_opt_in` / `fence_none_iff` | A request leaves this machine only with both remote flags. One that is not a `GET`, from a negative step or a tool call, needs the opt-in for mutations. |
| `fence_monotone` | Allowing more never refuses what was allowed. |
| `no_mutation_tool_without_opt_in` / `sent_passed_the_fence` | Without the opt-in no tool reaches such an operation, and every operation that a call sends passed the fence. |
| `nothing_is_hidden` / `withheld_iff` / `surface_operations` / `offered_is_reachable` | Every operation is either offered or listed as withheld, and each one that is offered can be called. |
| `surface_tools_iff` / `threshold_decides` / `threshold_collapse_deterministic` | The number of offered operations and the threshold alone decide between one tool each and one for all, and the order of the contract does not matter. |
| `tool_names_are_distinct` / `operation_id_is_the_name` | Two operations never share a tool, and a usable `operationId` is the name of its tool. |
| Supporting lemmas (the rest of the file) | Used above; all are audited. |

### `BundleTrust.lean` (`src/core/bundle_trust.rs`)

Whether a signature is valid is a parameter of the model. ed25519 and SHA-256 are
trusted, not proved.

| Theorem | Rust behaviour |
| --- | --- |
| `accepted_iff` / `exit_zero_iff` | A bundle is accepted, and exits 0, exactly when a trusted key's signature over the manifest is valid and the directory holds the listed files. |
| `accepted_directory_was_signed` | If a trusted key validates only what its owner signed, the files of an accepted directory are exactly the signed ones. |
| `tampered_directory_is_refused` / `difference_is_reported` | Changing, adding or removing a file refuses the bundle, and names the key id and the file. |
| `contents_verdict_is_authenticated` | Files are compared only under a manifest that a trusted key signed. |
| `unsigned_is_refused` / `unknown_key_is_refused` / `shared_id_is_not_trusted` | No signature, an untrusted key id, and an id that two keys share are refused. |
| `added_key_keeps_verdicts` / `retired_key_accepts_nothing` | Rotation: trusting a new key changes nothing for the others, and nothing is accepted under a removed id. |
| Supporting lemmas (`trustedKey_mem`, `digestOf_eq_none_iff`, `digestOf_of_mem`, `digestOf_eq_some_mem`, `contents_agree_iff`) | Used above; all are audited. |

### `Context.lean` (`src/core/context.rs`)

A line is its cost in characters and the element it cites. The text of lines and
markers and the order of the schemas are made in `src/context.rs`. The cost of a
marker is a parameter of the model.

| Theorem | Rust behaviour |
| --- | --- |
| `plan_within_budget` | The view never exceeds the budget, its truncation markers included. |
| `plan_is_maximal` / `everything_shown_when_it_fits` / `larger_budget_shows_no_less` | Every longer view is over budget, a view that fits whole is whole, and a larger budget never shows less. |
| `plan_none_iff` / `plan_none_iff_lt_smallest` | A budget is refused exactly when it is below the smallest budget that the error names. |
| `operations_always_shown` | Every operation's heading is printed, whatever the budget. |
| `items_lines` / `shown_lines_are_first` / `group_counted` | Every optional line is in the priority list once, and the shown lines of an operation or schema are its first ones. |
| `truncation_markers_accurate` / `shown_add_hidden` | A marker states exactly how many lines of its group are missing. |
| `no_silent_omission` / `marker_groups_opened` / `markers_unique` | Every hidden line is counted by its group's marker, or belongs to a schema that the schema marker counts. No group has two markers. |
| `details_before_schemas` / `schemas_before_flags` / `details_shared_evenly` | The priority: operation details, shared evenly over the operations, then schemas, then flags. |
| `shown_fields_have_their_schema` | A field is printed only under its schema's heading. |
| `citations_rendered_exist` | Every printed citation is the one of the sidecar's entry for that element. |
| `full_view_has_no_markers` | The complete view has no marker. |
| Supporting lemmas (the rest of the file) | Used above; all are audited. |

The issue also asked for a `deterministic` theorem. It would hold for any Lean
function, so `tests/issue147.rs` compares the bytes instead.

### `SchemaInline.lean` (`src/core/schema_inline.rs`)

| Theorem | Rust behaviour |
| --- | --- |
| `pass_means_same_shape` / `aligned_same_shape` | When the schemas of two aligned contracts do not differ, every place where an operation uses a schema says the same in both, however deep, with every reference followed. |
| `written_out_aligns` / `inline_port_passes` | A port that writes out a schema that is not recursive has no difference there. |
| `unexplained_schema_is_reported` / `unexplained_port_schema_is_reported` | A schema that only one side declares is still reported, unless a reference to it was compared with an inline schema and nothing else mentions it. |
| `mentioned_schema_is_the_same` / `mentioned_schema_is_not_dropped` | A schema that is named beside other keywords, where no reference is followed, says the same in both contracts or neither declares it. |
| `renamed_reference_stays` / `renamed_port_fails` | A renamed schema is reported as before. |
| `different_inline_port_fails` | An inline schema with another type, or without a field, is reported. |
| Supporting lemmas (the rest of the file) | Used above; all are audited. |

### `Constraint.lean` (`src/core/constraint.rs`)

- `text_anchors_iff`, `bound_anchors_iff`: an allowed value is shown only by a
  literal or by a member that has no other value, and a bound only by its number
  where the label can mean that bound.
- `given_member_does_not_anchor`, `renamed_member_does_not_anchor`,
  `other_label_does_not_anchor`: `fast = "Extreme Speed"` does not show `fast`,
  and `gt=0` is no `minimum`.
- `keptValues_verified`, `keptBounds_iff`, `dropping_widens`: only verified claims are written, and what
  is dropped never makes the contract refuse a value that the draft allows.
  `shortened_enum_refuses` shows why an `enum` is kept whole or not at all.
- `null_iff_nullable`: a written `enum` accepts `null` exactly when the field may
  be `null`.

### `GapSummary.lean` (`src/core/gap_summary.rs`)

- `summary_gap_iff`: a capability is listed exactly when one of its elements is
  unknown. Probing is counted apart and never listed.
- `parts_add_up`, `gaps_add_up`, `no_gaps_iff`: the two parts of the summary add up
  to the totals of `nasca report`, and the listed gaps to the number of unknowns.
- `unknown_row_counts`, `settled_rows_do_not_count`: a new unknown element always
  shows, and one that is absent or cannot apply changes nothing.
- `gaps_sorted`: the capability with the most unknowns comes first.
- `rebase_below`, `rebase_elsewhere`, `rebase_injective`, `rebase_back`: a pointer
  below the old base moves below the new one and any other stays, two elements of
  one operation stay two, and the stored spelling can be found again.

## Model boundaries

**What Lean proves.** The finite and shallowly inductive decision logic of the
trust boundary:

- the `Evidence` lattice laws, admissibility of structural elements, and the
  evidence effect of probe confirmations and mismatches;
- the deterministic citation gate's soundness, drop accounting, permutation
  invariance and its inability to manufacture `observed` evidence;
- route-identity precedence and order-independent discovery merge, plus trust
  isolation of adapters from the citation gate and `observed` evidence;
- provenance coverage and `$ref` closure of the assembled spec's pointer
  table;
- probe verdict handling: requeue on mismatch, no `observed` upgrade on
  mismatch, citation preservation on confirmation, and termination on clean
  runs;
- finite port-brief reference closure with fixed-point fuel sufficiency and an
  exact reachability/membership characterization, cycle/backedge detection,
  exact checklist projection, and sound/complete manifest operation scope;
- the structural-vs-prose canonical split, deterministic/permutation-invariant
  fingerprinting, prose-edit invariance, anchored schema rename as remove+add
  (cascade/swap reuse and ref-follows-rename suppression), and structural field
  completeness; the production/model bridge test checks representative
  production `FingerprintDocument` deltas against the abstract model;
- port-gate delta classification and allow flags, missing-evidence and
  version-skew rules, failure priority/exit mapping, and strict zero-flag
  pass iff fingerprint equality;
- workspace-root repository scope: classification, the pin and read
  decisions, and path translation/restriction to the root's prefix (running
  git and canonicalising paths stay in `src/io/git_repo.rs`);
- claims-query status/summary accounting and source-only symbol-scan
  eligibility (diff parsing, lexing and blob reads stay in Rust).

**What Rust and HTTP handle.** Everything outside those finite decision
functions, mirrored rule-for-rule in `src/core/`:

- raw strings, filesystem paths, repo confinement, symlink resolution, line
  ranges, snippet normalization/comment stripping and regex/anchor matching
  (`src/io/citation_reader.rs`);
- SQLite WAL state, task leases, drops and probe runs (`src/io/store.rs`);
- framework scanning for `rust-axum` and `python-ha` (`src/adapters/`);
- HTTP probing, variable capture, JSON parsing, localhost safety and
  `$ref` traversal (`src/io/probe_runner.rs`);
- OpenAPI 3.1.0 YAML and `evidence.json` emission (`src/io/openapi_emit.rs`);
- CLI and stdio MCP transports (`src/cli/`, `src/mcp/`) and the `vimanam
  2.7.x` CLI integration (`src/io/vimanam.rs`).

Lean never pulls raw strings, `HashMap`, or recursive JSON ASTs into proofs:
Rust computes the boolean/enum facts and `src/core/` mirrors the Lean
decision functions rule-for-rule.

## Differential oracle

`lake exe oracle` evaluates `Evidence`, `Citation`, `Discovery`, `Merge`,
`Probe`, `Brief`, `Fingerprint`, `PortGate`, `RepoScope`, `ClaimScan`, `Lexical`, `RouteAnchor`, `Bundle`, `ProbeReplay`, `ParamKey`, `Lock`, `BundleTrust`, `Context`, `SchemaInline`, `Constraint`, `GapSummary`, `Security`, and `Serve` over exhaustive/representative
generated inputs and writes
`formal/oracle/*.json`. `src/core/formal_oracle.rs` replays every vector
through the Rust `src/core/` functions under `cargo test --lib formal_oracle`
and asserts exact equality. The exporter is a pure function of the Lean
sources: regenerate with `(cd formal && lake exe oracle)` after a deliberate
model change. `scripts/formal/check-oracle.sh` regenerates into a temporary
directory and fails if the committed `formal/oracle/*.json` files differ
byte-for-byte or the file set differs.

## Keeping the models in step with the Rust

`models.toml` maps each modelled `.lean` file to the `src/core/*.rs` mirror it
describes and records `read_digest`, a `v1:sha256:` fingerprint of that Rust
with comments, `#[cfg(test)]` items and whitespace normalised away.
`scripts/formal/check-model-drift.py` recomputes the fingerprints and exits
non-zero when any model's Rust has changed since it was last read, naming the
changed refs (and `read_against`/history when available). It also fails on a
model with no entry, an unresolvable ref or a malformed manifest.

After re-reading the model against the changed Rust (and updating the model
if the change matters), bump the digest:

```bash
python3 -I scripts/formal/check-model-drift.py --bump Evidence
python3 -I scripts/formal/check-model-drift.py --bump-all
```

The script's own tests run with `python3 -I scripts/formal/check-model-drift.py
--self-test`.

## Checks and hygiene

- Zero `sorry`, `admit` and `native_decide`: `check-axiom-audit.sh` rejects
  them in `NascaProofs/` and `OracleExport/`.
- `lake build --wfail` must pass cleanly (warnings are errors).
- Every public theorem is audited by `#print axioms` in `Audit.lean`; the
  check requires one answer per line, one `#print axioms` line per theorem,
  and only `propext`, `Classical.choice` and `Quot.sound` (or no axioms).
- `check-oracle.sh` requires the committed oracle vectors to match the Lean
  exporter byte-for-byte.
- `check-model-drift.py` requires every model's `read_digest` to match the
  current `src/core/` Rust.
- Keep types finite or shallowly inductive (tables, `decide`, `omega`,
  shallow `List` induction).
