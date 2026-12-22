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

#print axioms Nasca.Brief.closure_terminates
#print axioms Nasca.Brief.checklist_equals_fingerprint_view
#print axioms Nasca.Brief.manifest_scope_sound
