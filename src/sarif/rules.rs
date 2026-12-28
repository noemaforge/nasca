use super::log::kebab;
use super::types::{
    HELP_ADAPTERS, HELP_CITATIONS, HELP_CLI, HELP_PORTING, HELP_TRUST_MODEL, SarifLevel, SarifRule,
};
use crate::changes::PortGrade;

pub(super) fn rule_name(id: &str) -> String {
    let mut name = String::new();
    for segment in id.split('/') {
        for word in segment.split('-') {
            if word.is_empty() {
                continue;
            }
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                name.extend(first.to_uppercase());
                name.push_str(chars.as_str());
            }
        }
    }
    name
}

pub(super) fn drop_rule_id(reason: &str) -> String {
    format!("nasca/drop/{}", kebab(reason))
}

pub(super) fn stale_rule_id(reason: &str) -> String {
    format!("nasca/stale/{}", kebab(reason))
}

pub(super) fn exclusion_rule_id(reason: &str) -> String {
    format!("nasca/exclusion/{}", kebab(reason))
}

pub(super) fn port_rule_id(grade: PortGrade) -> &'static str {
    match grade {
        PortGrade::PortDrift => "nasca/port/drift",
        PortGrade::PortAdded => "nasca/port/added",
        PortGrade::PortMissing => "nasca/port/missing",
        PortGrade::EvidenceMissing => "nasca/port/evidence-missing",
        PortGrade::FingerprintSkew => "nasca/port/fingerprint-skew",
        PortGrade::OutOfScope => "nasca/port/out-of-scope",
    }
}

pub(super) fn rule_for(id: &str) -> SarifRule {
    if let Some(kind) = id.strip_prefix("nasca/drop/") {
        drop_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/stale/") {
        stale_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/semantic/") {
        semantic_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/path/") {
        path_rule(kind)
    } else if let Some(rule) = id.strip_prefix("nasca/policy/") {
        policy_rule(rule)
    } else if let Some(kind) = id.strip_prefix("nasca/hygiene/") {
        hygiene_rule(kind)
    } else if let Some(reason) = id.strip_prefix("nasca/exclusion/") {
        exclusion_rule(reason)
    } else if let Some(status) = id.strip_prefix("nasca/completeness/") {
        completeness_rule(status)
    } else if let Some(kind) = id.strip_prefix("nasca/port/") {
        port_rule(kind)
    } else if let Some(kind) = id.strip_prefix("nasca/standalone/") {
        standalone_rule(kind)
    } else if let Some(category) = id.strip_prefix("nasca/security/") {
        security_rule(category)
    } else if id == "nasca/type-mismatch" {
        SarifRule::new(
            id,
            "Drafted schema property disagrees with source metadata",
            "A drafted schema property's type or requiredness differs from the adapter metadata read from the cited declaration (issue #89). The finding is report-only: the property is kept and the owning schema task is requeued.",
            SarifLevel::Warning,
            HELP_TRUST_MODEL,
        )
    } else {
        SarifRule::new(
            id,
            "Nasca finding",
            "A finding reported by Nasca.",
            SarifLevel::Warning,
            HELP_CLI,
        )
    }
}

pub(super) fn drop_rule(kind: &str) -> SarifRule {
    let (short, full) = match kind {
        "file-missing" => (
            "Cited file is missing",
            "The citation gate dropped an element because the cited file does not exist or is not a repo-confined regular file.",
        ),
        "range-invalid" => (
            "Cited line range is invalid",
            "The citation gate dropped an element because the cited line range is not valid within the file.",
        ),
        "span-too-wide" => (
            "Cited span exceeds the line cap",
            "The citation gate dropped an element because the cited span is wider than the anti-gaming line cap.",
        ),
        "snippet-mismatch" => (
            "Cited snippet does not match the source",
            "The citation gate dropped an element because the cited snippet is not the source text at the cited range.",
        ),
        "anchor-mismatch" => (
            "Cited span lacks the element anchor",
            "The citation gate dropped an element because the cited span does not contain the anchor expected for its element kind.",
        ),
        "dependency-stale" => (
            "A declared dependency changed or disappeared",
            "Re-verification found that a source dependency beyond the cited span (type definition, helper, referenced schema, module) changed or disappeared, so the element's claim is stale.",
        ),
        "removed-since" => (
            "Element retired because its source was removed",
            "The source route or schema no longer exists, so its kept elements were retired from the contract and audited in the drops table.",
        ),
        _ => (
            "Citation gate drop",
            "An element was dropped by the citation gate for a recorded reason.",
        ),
    };
    SarifRule::new(
        format!("nasca/drop/{kind}"),
        short,
        full,
        SarifLevel::Error,
        HELP_CITATIONS,
    )
}

pub(super) fn stale_rule(kind: &str) -> SarifRule {
    if kind == "observed-reset" {
        return SarifRule::new(
            "nasca/stale/observed-reset",
            "Observed evidence could not be reproduced",
            "A stored observed:N grade was reset to cited because the runtime observation cannot be reproduced by re-verification. Informational: the citation itself still verifies.",
            SarifLevel::Note,
            HELP_TRUST_MODEL,
        );
    }
    let base = drop_rule(kind);
    SarifRule::new(
        format!("nasca/stale/{kind}"),
        format!("Stale citation: {}", base.short_description),
        format!(
            "Workspace or portable verification found a stored claim that no longer verifies: {} Re-verification is read-only; assemble requeues the owning task.",
            base.full_description
        ),
        SarifLevel::Warning,
        HELP_CITATIONS,
    )
}

pub(super) fn semantic_rule(kind: &str) -> SarifRule {
    let (short, full) = match kind {
        "nullability-mismatch" => (
            "Drafted nullability disagrees with the source",
            "The drafted property's nullable flag disagrees with Option/Optional/union metadata from the source (issue #101).",
        ),
        "rename-mismatch" => (
            "Drafted property name ignores the source wire name",
            "A drafted property name does not match the effective serde wire name recorded in adapter metadata, or a wire name has no citable source token (issue #101).",
        ),
        "status-code-mismatch" => (
            "Documented status code disagrees with the handler",
            "A documented response status is not supported by the handler's explicit return markers, an explicit handler status is undocumented, a range/default key hides an exact code, or a status has no schema or content note (issue #101).",
        ),
        "request-response-swap" => (
            "Request and response schemas look swapped",
            "A request body references a response schema (or vice versa), or Serialize/Deserialize derives place a schema on the wrong side (issue #101).",
        ),
        _ => (
            "Semantic consistency finding",
            "A report-only semantic check found an inconsistency between a draft and its source (issue #101).",
        ),
    };
    SarifRule::new(
        format!("nasca/semantic/{kind}"),
        short,
        full,
        SarifLevel::Warning,
        HELP_TRUST_MODEL,
    )
}

pub(super) fn path_rule(kind: &str) -> SarifRule {
    let (short, full) = match kind {
        "missing-path-parameter" => (
            "Path template variable has no path parameter",
            "The route path declares a {name} variable but the operation has no matching in: path, required: true parameter (issue #99).",
        ),
        "undeclared-path-parameter" => (
            "Path parameter is not in the path template",
            "The operation declares an in: path parameter that the route path template does not contain (issue #99).",
        ),
        "duplicate-path-parameter" => (
            "Path parameter is declared more than once",
            "OpenAPI requires unique (name, in) parameter pairs, but the operation declares the same in: path parameter twice (issue #99).",
        ),
        "unsupported-path-template" => (
            "Path template cannot be expressed in OpenAPI",
            "The framework path uses a wildcard/catch-all or optional segment that OpenAPI cannot express faithfully (issue #99).",
        ),
        "duplicate-path-template" => (
            "Two routes normalize to the same operation",
            "Two stored routes normalize to the same METHOD and path template; only one operation can be emitted, so both tasks are reported and skipped (issue #99).",
        ),
        _ => (
            "Path-template finding",
            "A route path template or its path parameters are invalid for OpenAPI (issue #99).",
        ),
    };
    SarifRule::new(
        format!("nasca/path/{kind}"),
        short,
        full,
        SarifLevel::Error,
        HELP_ADAPTERS,
    )
}

pub(super) fn policy_rule(rule: &str) -> SarifRule {
    SarifRule::new(
        format!("nasca/policy/{rule}"),
        format!("Policy rule {rule} violated"),
        format!(
            "A [policy] threshold in nasca.toml (or its baseline) is violated for {rule}. The policy report carries the limit, actual value, source, and message (issue #106)."
        ),
        SarifLevel::Error,
        HELP_CLI,
    )
}

pub(super) fn hygiene_rule(kind: &str) -> SarifRule {
    SarifRule::new(
        format!("nasca/hygiene/{kind}"),
        format!("Contract hygiene finding: {kind}"),
        format!(
            "Vimanam Contract v2 (or Nasca path-template) hygiene finding `{kind}` on the assembled contract. The affected canonical task is requeued so the draft can be corrected."
        ),
        SarifLevel::Warning,
        HELP_CLI,
    )
}

pub(super) fn exclusion_rule(reason: &str) -> SarifRule {
    let full = if is_mount_gap(reason) {
        format!(
            "A framework mount could not be resolved (`{reason}`), so routes under it are missing from the contract. This is a coverage gap, not a proven absence."
        )
    } else {
        format!(
            "A route was excluded from discovery with reason `{reason}`. Excluded routes are counted in route coverage rather than the hygiene queue."
        )
    };
    SarifRule::new(
        format!("nasca/exclusion/{reason}"),
        format!("Route excluded: {reason}"),
        full,
        SarifLevel::Warning,
        HELP_ADAPTERS,
    )
}

/// Whether an exclusion reason means a framework mount/router could not be
/// resolved (a coverage gap rather than a deliberate exclusion).
pub(super) fn is_mount_gap(reason: &str) -> bool {
    crate::policy::MOUNT_EXCLUSION_REASONS.contains(&reason)
        || ["mount", "router", "unresolved", "cycle"]
            .iter()
            .any(|needle| reason.contains(needle))
}

pub(super) fn completeness_rule(status: &str) -> SarifRule {
    match status {
        "unknown" => SarifRule::new(
            "nasca/completeness/unknown",
            "Contract completeness could not be determined",
            "A contract element's completeness is unknown: stored state cannot prove the capability is present or absent. An empty result is not proof of absence (issue #102).",
            SarifLevel::Warning,
            HELP_TRUST_MODEL,
        ),
        "absent" => SarifRule::new(
            "nasca/completeness/absent",
            "Contract capability is absent",
            "Stored state positively establishes that a contract capability is not present (issue #102).",
            SarifLevel::Note,
            HELP_TRUST_MODEL,
        ),
        other => SarifRule::new(
            format!("nasca/completeness/{other}"),
            "Contract completeness finding",
            "A contract completeness row worth review (issue #102).",
            SarifLevel::Note,
            HELP_TRUST_MODEL,
        ),
    }
}

pub(super) fn port_rule(kind: &str) -> SarifRule {
    let (short, full, level) = match kind {
        "drift" => (
            "Port structural fingerprint drift",
            "A structural field differs between the original and port fingerprints. Changed fields always fail the port gate (issue #139).",
            SarifLevel::Error,
        ),
        "added" => (
            "Port adds a structural element",
            "The port fingerprint contains a structural element absent from the original. This fails unless --allow-added explicitly relaxes it (issue #139).",
            SarifLevel::Error,
        ),
        "missing" => (
            "Port misses a structural element",
            "The original fingerprint contains a structural element absent from the port. This fails unless --allow-missing explicitly relaxes it (issue #139).",
            SarifLevel::Error,
        ),
        "evidence-missing" => (
            "Port gate evidence sidecar is missing",
            "An original or port evidence.json sidecar is missing. This fails unless --skip-evidence explicitly downgrades it to a warning (issue #139).",
            SarifLevel::Error,
        ),
        "fingerprint-skew" => (
            "Port fingerprint versions differ",
            "The original and port use different structural fingerprint versions. This fails unless the exact directional pair is accepted with --accept-fingerprint-skew (issue #139).",
            SarifLevel::Error,
        ),
        "out-of-scope" => (
            "Operation is outside the port brief scope",
            "The port brief manifest excludes this operation from the staged conformance gate. Informational only; it never fails the gate (issue #140).",
            SarifLevel::Note,
        ),
        _ => (
            "Port conformance finding",
            "A record from the structural fingerprint port conformance gate.",
            SarifLevel::Warning,
        ),
    };
    SarifRule::new(
        format!("nasca/port/{kind}"),
        short,
        full,
        level,
        HELP_PORTING,
    )
}

pub(super) fn security_rule(category: &str) -> SarifRule {
    let short = match category {
        "secret" => "Contract element looks like a secret",
        "financial" => "Contract element looks like financial data",
        "health" => "Contract element looks like health data",
        "pii" => "Contract element looks like personal data",
        _ => "Contract element looks sensitive",
    };
    SarifRule::new(
        format!("nasca/security/{category}"),
        short,
        "The name or the format of a contract element matches the security dictionary or an override (issue #145). Advisory: this is a guess about a cited element, not a fact of the contract, and it gates nothing.",
        SarifLevel::Warning,
        HELP_CLI,
    )
}

pub(super) fn standalone_rule(kind: &str) -> SarifRule {
    let (short, full, level) = match kind {
        "missing-evidence" => (
            "Spec element has no evidence entry",
            "Portable verification walked the emitted OpenAPI document and found an element with no matching evidence.json entry (issue #110).",
            SarifLevel::Warning,
        ),
        "orphan-evidence" => (
            "Evidence entry names no spec element",
            "Portable verification found an evidence.json entry that names no element of the emitted OpenAPI document (issue #110).",
            SarifLevel::Warning,
        ),
        "evidence-error" => (
            "Evidence sidecar is structurally invalid",
            "The evidence.json sidecar violates the published evidence schema invariants (issue #110).",
            SarifLevel::Error,
        ),
        "provenance-mismatch" => (
            "Evidence provenance does not match HEAD",
            "The commit recorded in evidence.json differs from the checkout HEAD, so the sidecar may describe another revision. Portable verification reports it; --strict exits 1 (issue #110).",
            SarifLevel::Warning,
        ),
        _ => (
            "Portable verification finding",
            "A finding from standalone verification of an OpenAPI document and its evidence sidecar (issue #110).",
            SarifLevel::Warning,
        ),
    };
    SarifRule::new(
        format!("nasca/standalone/{kind}"),
        short,
        full,
        level,
        HELP_TRUST_MODEL,
    )
}
