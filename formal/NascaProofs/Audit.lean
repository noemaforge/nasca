/-
# Axiom audit

`#print axioms` for every public theorem under `NascaProofs/`. Private helpers
are covered transitively by the public theorems that use them. CI elaborates
this file and requires each answer to name only Lean's standard axioms
(`propext`, `Quot.sound`, `Classical.choice`), and one answer per line here.
-/
import NascaProofs.Evidence
import NascaProofs.Citation
import NascaProofs.Discovery
import NascaProofs.Merge
import NascaProofs.Probe
import NascaProofs.Brief
import NascaProofs.Fingerprint
import NascaProofs.PortGate
import NascaProofs.RepoScope
import NascaProofs.ClaimScan
import NascaProofs.Lexical
import NascaProofs.RouteAnchor
import NascaProofs.Bundle
import NascaProofs.ProbeReplay

#print axioms merge_comm
#print axioms merge_assoc
#print axioms merge_idem
#print axioms structural_never_inferred
#print axioms observed_positive
#print axioms probe_confirm_monotone
#print axioms probe_mismatch_never_upgrades

#print axioms Nasca.Citation.kept_implies_valid
#print axioms Nasca.Citation.citation_never_observed
#print axioms Nasca.Citation.accounting_conservation
#print axioms Nasca.Citation.counts_perm_invariant

#print axioms Nasca.Discovery.method_rank_lt_or_eq
#print axioms Nasca.Discovery.method_rank_injective
#print axioms Nasca.Discovery.routeKey_le_refl
#print axioms Nasca.Discovery.routeKey_lt_irrefl
#print axioms Nasca.Discovery.routeKey_lt_trichotomy
#print axioms Nasca.Discovery.routeKey_le_of_lt
#print axioms Nasca.Discovery.routeKey_lt_of_le_ne
#print axioms Nasca.Discovery.routeKey_lt_asymm
#print axioms Nasca.Discovery.routeKey_lt_trans
#print axioms Nasca.Discovery.routeKey_le_trans
#print axioms Nasca.Discovery.routeKey_le_antisymm
#print axioms Nasca.Discovery.routeKey_le_total
#print axioms Nasca.Discovery.discoverySource_rank_eq
#print axioms Nasca.Discovery.transport_rank_eq
#print axioms Nasca.Discovery.candidate_rank_eq_of_eq
#print axioms Nasca.Discovery.pick_key
#print axioms Nasca.Discovery.pick_rank
#print axioms Nasca.Discovery.pick_comm
#print axioms Nasca.Discovery.pick_assoc
#print axioms Nasca.Discovery.pick_nested_comm
#print axioms Nasca.Discovery.source_adapterStatic_of_rank_le_three
#print axioms Nasca.Discovery.adapterStatic_rank_le_three
#print axioms Nasca.Discovery.pick_source_of_static_left
#print axioms Nasca.Discovery.pick_source_of_static_right
#print axioms Nasca.Discovery.routeKey_ne_of_lt
#print axioms Nasca.Discovery.routeKey_not_le_of_lt
#print axioms Nasca.Discovery.routeKey_lt_of_not_le
#print axioms Nasca.Discovery.insertSorted_of_key_eq
#print axioms Nasca.Discovery.insertSorted_of_lt
#print axioms Nasca.Discovery.insertSorted_of_gt
#print axioms Nasca.Discovery.mem_insertSorted_imp
#print axioms Nasca.Discovery.insertSorted_sorted
#print axioms Nasca.Discovery.insertSorted_single_comm
#print axioms Nasca.Discovery.insertSorted_comm
#print axioms Nasca.Discovery.insertSorted_mem_key
#print axioms Nasca.Discovery.insertSorted_preserves_static
#print axioms Nasca.Discovery.insertSorted_static_added
#print axioms Nasca.Discovery.mergeCandidates_sorted
#print axioms Nasca.Discovery.sorted_keys_nodup
#print axioms Nasca.Discovery.mergeCandidates_mem_imp
#print axioms Nasca.Discovery.mergeCandidates_mem_key
#print axioms Nasca.Discovery.mergeCandidates_mem_key_imp
#print axioms Nasca.Discovery.mergeCandidates_static_mem
#print axioms Nasca.Discovery.mergeCandidates_static_only_from_input
#print axioms Nasca.Discovery.mergeDiscovered_key_map
#print axioms Nasca.Discovery.mergeDiscovered_keys_nodup
#print axioms Nasca.Discovery.mergeDiscovered_keys_complete
#print axioms Nasca.Discovery.merge_no_double_count
#print axioms Nasca.Discovery.mergeDiscovered_exists_candidate
#print axioms Nasca.Discovery.adapter_static_precedence
#print axioms Nasca.Discovery.agent_registered_when_no_static
#print axioms Nasca.Discovery.mergeCandidates_perm
#print axioms Nasca.Discovery.merge_order_independent
#print axioms Nasca.Discovery.merge_order_independent_append
#print axioms Nasca.Discovery.trust_isolation

#print axioms Nasca.Merge.mergeEvidence_admissible
#print axioms Nasca.Merge.mergeEntry_admissible
#print axioms Nasca.Merge.traces_mergeEntry
#print axioms Nasca.Merge.traces_insertEntry
#print axioms Nasca.Merge.traces_canonicalize
#print axioms Nasca.Merge.admissible_insertEntry
#print axioms Nasca.Merge.admissible_canonicalize
#print axioms Nasca.Merge.assemble_subset_of_verified
#print axioms Nasca.Merge.every_spec_element_has_evidence
#print axioms Nasca.Merge.resolved_refs_closed

#print axioms Nasca.Probe.mismatch_emits_task
#print axioms Nasca.Probe.mismatch_not_observed
#print axioms Nasca.Probe.confirmed_preserves_citation
#print axioms Nasca.Probe.confirmed_no_requeue

#print axioms Nasca.Brief.mem_insertNat
#print axioms Nasca.Brief.insertNat_of_mem
#print axioms Nasca.Brief.mem_stepEdge_of_mem
#print axioms Nasca.Brief.mem_foldl_stepEdge
#print axioms Nasca.Brief.closureStep_monotone
#print axioms Nasca.Brief.mem_foldl_stepEdge_of_edge
#print axioms Nasca.Brief.closureStep_closed
#print axioms Nasca.Brief.foldl_stepEdge_eq_of_targets
#print axioms Nasca.Brief.closureStep_eq_self_of_targets
#print axioms Nasca.Brief.closureStep_eq_or_new
#print axioms Nasca.Brief.filter_length_le_of_imp
#print axioms Nasca.Brief.filter_length_lt_of_imp
#print axioms Nasca.Brief.pending_closureStep_lt
#print axioms Nasca.Brief.closureFuel_fixed_aux
#print axioms Nasca.Brief.reachable_trans
#print axioms Nasca.Brief.mem_foldl_insertNat
#print axioms Nasca.Brief.mem_foldl_insertNat_of_mem
#print axioms Nasca.Brief.foldl_insertNat_mem_of_mem
#print axioms Nasca.Brief.closureFuel_monotone
#print axioms Nasca.Brief.foldl_stepEdge_reachable
#print axioms Nasca.Brief.closureFuel_reachable
#print axioms Nasca.Brief.closure_sound
#print axioms Nasca.Brief.closure_fixed
#print axioms Nasca.Brief.closure_closed
#print axioms Nasca.Brief.reachable_mem_closure
#print axioms Nasca.Brief.closure_membership
#print axioms Nasca.Brief.closesCycle_eq_true_iff
#print axioms Nasca.Brief.isBackedge_sound
#print axioms Nasca.Brief.checklist_equals_fingerprint_view
#print axioms Nasca.Brief.manifest_scope_sound
#print axioms Nasca.Brief.manifest_scope_complete
#print axioms Nasca.Brief.manifest_scope_membership
#print axioms Nasca.Fingerprint.fieldValue_append_other
#print axioms Nasca.Fingerprint.map_eq_map_iff_forall_mem
#print axioms Nasca.Fingerprint.canonicalShape_append_prose
#print axioms Nasca.Fingerprint.canonicalOperation_proseEdit
#print axioms Nasca.Fingerprint.canonicalSchema_proseEdit
#print axioms Nasca.Fingerprint.map_canonicalOperation_proseEdit
#print axioms Nasca.Fingerprint.map_canonicalSchema_proseEdit
#print axioms Nasca.Fingerprint.hasSchemaName_true_iff
#print axioms Nasca.Fingerprint.hasSchemaName_false_iff
#print axioms Nasca.Fingerprint.diffOperationList_eq_nil_iff
#print axioms Nasca.Fingerprint.diffSchemaList_eq_nil_iff
#print axioms Nasca.Fingerprint.diffPathRefs_eq_nil_iff
#print axioms Nasca.Fingerprint.diffFingerprints_eq_nil_iff
#print axioms Nasca.Fingerprint.mem_diffFingerprints_of_mem_schema
#print axioms Nasca.Fingerprint.sortOperations_sorted
#print axioms Nasca.Fingerprint.sortSchemas_sorted
#print axioms Nasca.Fingerprint.sortOperations_perm_invariant
#print axioms Nasca.Fingerprint.sortSchemas_perm_invariant
#print axioms Nasca.Fingerprint.fingerprint_operations_perm
#print axioms Nasca.Fingerprint.fingerprint_schemas_perm
#print axioms Nasca.Fingerprint.fingerprint_perm_invariant
#print axioms Nasca.Fingerprint.deterministic
#print axioms Nasca.Fingerprint.prose_edit_invariant
#print axioms Nasca.Fingerprint.rename_is_remove_add
#print axioms Nasca.Fingerprint.structural_complete

#print axioms Nasca.PortGate.deltasAllowed_zeroFlags
#print axioms Nasca.PortGate.skewAccepted_eq_true_iff
#print axioms Nasca.PortGate.delta_count_conservation
#print axioms Nasca.PortGate.zero_flag_pass_iff_fingerprints_equal
#print axioms Nasca.PortGate.rename_needs_both_flags
#print axioms Nasca.PortGate.every_delta_classified
#print axioms Nasca.PortGate.missing_evidence_fails
#print axioms Nasca.PortGate.skew_fails_by_default
#print axioms Nasca.PortGate.evidenceGap_eq_false_iff
#print axioms Nasca.PortGate.port_gate_pass_iff
#print axioms Nasca.PortGate.evidence_gap_fails
#print axioms Nasca.PortGate.empty_evidence_fails
#print axioms Nasca.PortGate.stale_evidence_fails
#print axioms Nasca.PortGate.source_check_only_tightens

#print axioms Nasca.RepoScope.fromGit_toGit
#print axioms Nasca.RepoScope.toGit_of_fromGit
#print axioms Nasca.RepoScope.fromGit_some_iff
#print axioms Nasca.RepoScope.fromGit_eq_none_iff
#print axioms Nasca.RepoScope.toGit_ne_self
#print axioms Nasca.RepoScope.classify_ownRepo_iff
#print axioms Nasca.RepoScope.classify_trackedSubdir_iff
#print axioms Nasca.RepoScope.classify_inside
#print axioms Nasca.RepoScope.readScope_scoped_prefix
#print axioms Nasca.RepoScope.classify_total
#print axioms Nasca.RepoScope.own_repo_empty_prefix
#print axioms Nasca.RepoScope.never_reads_unprefixed_inside_work_tree
#print axioms Nasca.RepoScope.no_repository_only_outside_work_tree
#print axioms Nasca.RepoScope.tracking_unknown_never_reads
#print axioms Nasca.RepoScope.ignored_never_reads
#print axioms Nasca.RepoScope.untracked_copy_never_pins_outer_head
#print axioms Nasca.RepoScope.unindexed_reads_only_revisions_with_root
#print axioms Nasca.RepoScope.uninitialized_submodule_refused
#print axioms Nasca.RepoScope.revision_with_root_most_permissive
#print axioms Nasca.RepoScope.target_matters_only_for_unindexed
#print axioms Nasca.RepoScope.pinned_only_if_tracked
#print axioms Nasca.RepoScope.subdir_claim_read_under_prefix
#print axioms Nasca.RepoScope.path_round_trip
#print axioms Nasca.RepoScope.fromGit_rejects_outside
#print axioms Nasca.RepoScope.scope_paths_inside
#print axioms Nasca.RepoScope.scope_paths_complete

#print axioms Nasca.ClaimScan.summary_add_balanced
#print axioms Nasca.ClaimScan.summarize_foldl_balanced
#print axioms Nasca.ClaimScan.summarize_foldl_unchanged_zero
#print axioms Nasca.ClaimScan.summarize_foldl_checked
#print axioms Nasca.ClaimScan.firstSymbolHit_mem
#print axioms Nasca.ClaimScan.summary_conservation
#print axioms Nasca.ClaimScan.filtered_never_unchanged
#print axioms Nasca.ClaimScan.unchanged_means_considered
#print axioms Nasca.ClaimScan.filtered_changed_claim_not_unchanged
#print axioms Nasca.ClaimScan.file_mode_no_unchanged
#print axioms Nasca.ClaimScan.filtered_ignores_rev
#print axioms Nasca.ClaimScan.symbol_hit_is_eligible
#print axioms Nasca.ClaimScan.ineligible_never_hits
#print axioms Nasca.ClaimScan.prose_never_eligible
#print axioms Nasca.ClaimScan.prose_not_eligible
#print axioms Nasca.ClaimScan.other_languages_eligible
#print axioms Nasca.ClaimScan.cited_extension_eligible
#print axioms Nasca.ClaimScan.java_sibling_is_found
#print axioms Nasca.ClaimScan.markdown_only_occurrence_is_absent

#print axioms Nasca.Lexical.step_char
#print axioms Nasca.Lexical.scanFrom_length
#print axioms Nasca.Lexical.scanLine_length
#print axioms Nasca.Lexical.scanLines_length
#print axioms Nasca.Lexical.scanFrom_only_blanks
#print axioms Nasca.Lexical.strNext_ne_text
#print axioms Nasca.Lexical.tail_ne_text
#print axioms Nasca.Lexical.step_text_origin
#print axioms Nasca.Lexical.scanFrom_text_origin
#print axioms Nasca.Lexical.wholeLine_inline
#print axioms Nasca.Lexical.carried_string_origin
#print axioms Nasca.Lexical.kept_string_ends_with_line
#print axioms Nasca.Lexical.quote_never_crosses_line
#print axioms Nasca.Lexical.single_line_families
#print axioms Nasca.Lexical.apostrophe_spans_only_in
#print axioms Nasca.Lexical.carried_string_ignores_rules
#print axioms Nasca.Lexical.carried_string_ends_at_quote
#print axioms Nasca.Lexical.strNext_local
#print axioms Nasca.Lexical.step_local
#print axioms Nasca.Lexical.scanFrom_local
#print axioms Nasca.Lexical.tagsFrom_nil
#print axioms Nasca.Lexical.carry_local
#print axioms Nasca.Lexical.scanLine_local
#print axioms Nasca.Lexical.lines_independent
#print axioms Nasca.Lexical.zig_is_line_local
#print axioms Nasca.Lexical.gleam_and_blood_are_not_line_local
#print axioms Nasca.Lexical.line_comment_blank
#print axioms Nasca.Lexical.cut_blank
#print axioms Nasca.Lexical.marker_blanks_rest
#print axioms Nasca.Lexical.block_step_blank
#print axioms Nasca.Lexical.triple_step_blank
#print axioms Nasca.Lexical.carried_string_blank
#print axioms Nasca.Lexical.whole_line_blank
#print axioms Nasca.Lexical.strNext_inline
#print axioms Nasca.Lexical.tail_inline
#print axioms Nasca.Lexical.step_inline
#print axioms Nasca.Lexical.scanFrom_inline
#print axioms Nasca.Lexical.section_opens_at_line_start
#print axioms Nasca.Lexical.no_extension_is_fallback
#print axioms Nasca.Lexical.family_extensions_unique
#print axioms Nasca.Lexical.apostrophe_in_comment_is_harmless
#print axioms Nasca.Lexical.commented_field_is_blank
#print axioms Nasca.Lexical.commented_block_is_blank
#print axioms Nasca.Lexical.glob_in_string_is_not_a_comment
#print axioms Nasca.Lexical.lookalikes_are_code
#print axioms Nasca.Lexical.text_in_carried_string_is_blank
#print axioms Nasca.Lexical.stray_quote_is_harmless

#print axioms Nasca.RouteAnchor.hasPath_cons
#print axioms Nasca.RouteAnchor.hasMethod_cons
#print axioms Nasca.RouteAnchor.pathArgument_hasPath
#print axioms Nasca.RouteAnchor.methodArgument_hasMethod
#print axioms Nasca.RouteAnchor.commandMatches_spec
#print axioms Nasca.RouteAnchor.after_head
#print axioms Nasca.RouteAnchor.anchorFrom_spec
#print axioms Nasca.RouteAnchor.anchor_needs_path
#print axioms Nasca.RouteAnchor.anchor_needs_method
#print axioms Nasca.RouteAnchor.other_method_head_never_matches
#print axioms Nasca.RouteAnchor.closed_slot_never_matches
#print axioms Nasca.RouteAnchor.first_literal_is_the_path
#print axioms Nasca.RouteAnchor.bound_call_needs_declaration
#print axioms Nasca.RouteAnchor.spent_value_names_nothing
#print axioms Nasca.RouteAnchor.command_form
#print axioms Nasca.RouteAnchor.call_form
#print axioms Nasca.RouteAnchor.labelled_path_form
#print axioms Nasca.RouteAnchor.labelled_method_form
#print axioms Nasca.RouteAnchor.tuple_form
#print axioms Nasca.RouteAnchor.flask_form
#print axioms Nasca.RouteAnchor.declarations_do_not_mix
#print axioms Nasca.RouteAnchor.handler_name_is_not_a_method
#print axioms Nasca.RouteAnchor.concatenated_path_is_refused
#print axioms Nasca.RouteAnchor.no_method_is_refused
#print axioms Nasca.RouteAnchor.client_calls_are_refused
#print axioms Nasca.RouteAnchor.block_forms
#print axioms Nasca.RouteAnchor.label_after_positional_is_refused
#print axioms Nasca.RouteAnchor.computed_method_is_refused
#print axioms Nasca.Bundle.lookup_spec
#print axioms Nasca.Bundle.sourceMap_isSome_iff
#print axioms Nasca.Bundle.sourceMap_eq_rows
#print axioms Nasca.Bundle.row_comes_from_evidence
#print axioms Nasca.Bundle.required_element_has_row
#print axioms Nasca.Bundle.entry_has_row
#print axioms Nasca.Bundle.operation_pointer_in_source_map
#print axioms Nasca.Bundle.operations_share_no_pointer
#print axioms Nasca.ProbeReplay.selectOperation_spec
#print axioms Nasca.ProbeReplay.identical_path_wins
#print axioms Nasca.ProbeReplay.stepProblems_eq_nil_iff
#print axioms Nasca.ProbeReplay.planProblemsFrom_mem
#print axioms Nasca.ProbeReplay.problem_names_its_step
#print axioms Nasca.ProbeReplay.planProblems_eq_nil_iff
#print axioms Nasca.ProbeReplay.mem_observed
#print axioms Nasca.ProbeReplay.sameMembers_iff
#print axioms Nasca.ProbeReplay.classify_agreement_iff
#print axioms Nasca.ProbeReplay.classify_one_side
#print axioms Nasca.ProbeReplay.classify_swap
#print axioms Nasca.ProbeReplay.mem_compare
#print axioms Nasca.ProbeReplay.observation_is_reported
