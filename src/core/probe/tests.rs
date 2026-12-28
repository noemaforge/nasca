use super::*;
const ALL_PRIM_TYPES: [PrimType; 7] = [
    PrimType::Null,
    PrimType::Bool,
    PrimType::Int,
    PrimType::Number,
    PrimType::String,
    PrimType::Array,
    PrimType::Object,
];
const ALL_PRESENCES: [ObservedPresence; 8] = [
    ObservedPresence::Missing,
    ObservedPresence::Present(PrimType::Null),
    ObservedPresence::Present(PrimType::Bool),
    ObservedPresence::Present(PrimType::Int),
    ObservedPresence::Present(PrimType::Number),
    ObservedPresence::Present(PrimType::String),
    ObservedPresence::Present(PrimType::Array),
    ObservedPresence::Present(PrimType::Object),
];
const ALL_VERDICTS: [ProbeVerdict; 5] = [
    ProbeVerdict::Confirmed,
    ProbeVerdict::TypeMismatch,
    ProbeVerdict::MissingRequired,
    ProbeVerdict::UndocumentedField,
    ProbeVerdict::UnexpectedStatus,
];
const SAMPLE_EVIDENCE: [Evidence; 7] = [
    Evidence::Inferred,
    Evidence::Cited,
    Evidence::Static,
    Evidence::Observed(0),
    Evidence::Observed(1),
    Evidence::Observed(2),
    Evidence::Observed(7),
];
const SAMPLE_CITATIONS: [Option<CitationToken>; 3] = [None, Some(0), Some(42)];
/// All 2 x 8 x 2 x 8 = 256 observations enumerated by the oracle.
fn all_observations() -> Vec<Observation> {
    let mut observations = Vec::with_capacity(256);
    for status_ok in [false, true] {
        let expected_options = std::iter::once(None).chain(ALL_PRIM_TYPES.into_iter().map(Some));
        for expected in expected_options {
            for required in [false, true] {
                for observed in ALL_PRESENCES {
                    observations.push(Observation {
                        status_ok,
                        expected,
                        required,
                        observed,
                    });
                }
            }
        }
    }
    observations
}
fn all_states() -> Vec<ProbeState> {
    let mut states = Vec::with_capacity(SAMPLE_EVIDENCE.len() * SAMPLE_CITATIONS.len());
    for evidence in SAMPLE_EVIDENCE {
        for citation in SAMPLE_CITATIONS {
            states.push(ProbeState { evidence, citation });
        }
    }
    states
}
fn observation_for_verdict(verdict: ProbeVerdict) -> Observation {
    match verdict {
        ProbeVerdict::Confirmed => Observation {
            status_ok: true,
            expected: None,
            required: false,
            observed: ObservedPresence::Missing,
        },
        ProbeVerdict::TypeMismatch => Observation {
            status_ok: true,
            expected: Some(PrimType::Int),
            required: true,
            observed: ObservedPresence::Present(PrimType::String),
        },
        ProbeVerdict::MissingRequired => Observation {
            status_ok: true,
            expected: Some(PrimType::String),
            required: true,
            observed: ObservedPresence::Missing,
        },
        ProbeVerdict::UndocumentedField => Observation {
            status_ok: true,
            expected: None,
            required: false,
            observed: ObservedPresence::Present(PrimType::String),
        },
        ProbeVerdict::UnexpectedStatus => Observation {
            status_ok: false,
            expected: Some(PrimType::String),
            required: true,
            observed: ObservedPresence::Present(PrimType::String),
        },
    }
}
#[test]
fn verdict_precedence_unexpected_status_dominates() {
    for observation in all_observations() {
        if observation.status_ok {
            continue;
        }
        assert_eq!(
            verdict_of(observation),
            ProbeVerdict::UnexpectedStatus,
            "observation = {observation:?}"
        );
    }
}
#[test]
fn verdict_of_undocumented_and_required_rules() {
    // Absent undocumented field is confirmed, even when marked required.
    for required in [false, true] {
        let observation = Observation {
            status_ok: true,
            expected: None,
            required,
            observed: ObservedPresence::Missing,
        };
        assert_eq!(verdict_of(observation), ProbeVerdict::Confirmed);
    }

    // Present undocumented field is always undocumentedField.
    for required in [false, true] {
        for present in ALL_PRESENCES.into_iter().skip(1) {
            let observation = Observation {
                status_ok: true,
                expected: None,
                required,
                observed: present,
            };
            assert_eq!(verdict_of(observation), ProbeVerdict::UndocumentedField);
        }
    }

    // Documented missing field depends only on `required`.
    for prim_type in ALL_PRIM_TYPES {
        for required in [false, true] {
            let observation = Observation {
                status_ok: true,
                expected: Some(prim_type),
                required,
                observed: ObservedPresence::Missing,
            };
            let expected = if required {
                ProbeVerdict::MissingRequired
            } else {
                ProbeVerdict::Confirmed
            };
            assert_eq!(verdict_of(observation), expected);
        }
    }
}
#[test]
fn verdict_of_type_equality_has_no_numeric_coercion() {
    // int and number are distinct tags.
    let int_expected_number_observed = Observation {
        status_ok: true,
        expected: Some(PrimType::Int),
        required: true,
        observed: ObservedPresence::Present(PrimType::Number),
    };
    assert_eq!(
        verdict_of(int_expected_number_observed),
        ProbeVerdict::TypeMismatch
    );

    let number_expected_int_observed = Observation {
        status_ok: true,
        expected: Some(PrimType::Number),
        required: false,
        observed: ObservedPresence::Present(PrimType::Int),
    };
    assert_eq!(
        verdict_of(number_expected_int_observed),
        ProbeVerdict::TypeMismatch
    );

    for expected in ALL_PRIM_TYPES {
        for observed in ALL_PRIM_TYPES {
            let observation = Observation {
                status_ok: true,
                expected: Some(expected),
                required: true,
                observed: ObservedPresence::Present(observed),
            };
            let verdict = verdict_of(observation);
            if expected == observed {
                assert_eq!(verdict, ProbeVerdict::Confirmed, "{expected:?}");
            } else {
                assert_eq!(
                    verdict,
                    ProbeVerdict::TypeMismatch,
                    "{expected:?}/{observed:?}"
                );
            }
        }
    }
}
#[test]
fn confirm_shares_apply_probe_true() {
    for evidence in SAMPLE_EVIDENCE {
        assert_eq!(confirm(evidence), apply_probe(true, evidence));
    }
    assert_eq!(confirm(Evidence::Inferred), Evidence::Observed(1));
    assert_eq!(confirm(Evidence::Cited), Evidence::Observed(1));
    assert_eq!(confirm(Evidence::Static), Evidence::Observed(1));
    for n in 0..=5 {
        assert_eq!(confirm(Evidence::Observed(n)), Evidence::Observed(n + 1));
    }
}
#[test]
fn apply_verdict_on_every_verdict_and_state() {
    for verdict in ALL_VERDICTS {
        for evidence in SAMPLE_EVIDENCE {
            for citation in SAMPLE_CITATIONS {
                let state = ProbeState { evidence, citation };
                let actual = apply_verdict(verdict, state);
                let expected = if verdict == ProbeVerdict::Confirmed {
                    ProbeState {
                        evidence: apply_probe(true, evidence),
                        citation,
                    }
                } else {
                    state
                };
                assert_eq!(actual, expected, "{verdict:?}, {state:?}");
            }
        }
    }
}
#[test]
fn reconcile_matches_lean_on_all_256_observations_against_fixed_state() {
    let fixed_state = ProbeState {
        evidence: Evidence::Cited,
        citation: Some(7),
    };
    for observation in all_observations() {
        let verdict = verdict_of(observation);
        let outcome = reconcile(observation, fixed_state);
        let expected_evidence = if verdict == ProbeVerdict::Confirmed {
            Evidence::Observed(1)
        } else {
            Evidence::Cited
        };
        assert_eq!(
            outcome,
            ProbeOutcome {
                verdict,
                requeue: emits_task(verdict),
                evidence: expected_evidence,
                citation: Some(7),
            },
            "observation = {observation:?}"
        );
    }
}
#[test]
fn reconcile_one_observation_per_verdict_against_every_state() {
    for verdict in ALL_VERDICTS {
        let observation = observation_for_verdict(verdict);
        assert_eq!(verdict_of(observation), verdict);
        for state in all_states() {
            let outcome = reconcile(observation, state);
            assert_eq!(outcome.verdict, verdict);
            assert_eq!(outcome.requeue, emits_task(verdict));
            assert_eq!(outcome.citation, state.citation);
            if verdict == ProbeVerdict::Confirmed {
                assert_eq!(outcome.evidence, apply_probe(true, state.evidence));
            } else {
                assert_eq!(outcome.evidence, state.evidence);
            }
        }
    }
}
#[test]
fn status_failure_requeues_without_touching_evidence() {
    // Non-JSON routes are verified on status and Content-Type outside this
    // model; here `status_ok = false` is the only status signal and it
    // dominates every field combination, including an otherwise confirmed
    // absent undocumented field.
    let state = ProbeState {
        evidence: Evidence::Cited,
        citation: Some(42),
    };
    for observation in all_observations() {
        if observation.status_ok {
            continue;
        }
        let outcome = reconcile(observation, state);
        assert_eq!(outcome.verdict, ProbeVerdict::UnexpectedStatus);
        assert!(outcome.requeue);
        assert_eq!(outcome.evidence, Evidence::Cited);
        assert_eq!(outcome.citation, Some(42));
    }
}
