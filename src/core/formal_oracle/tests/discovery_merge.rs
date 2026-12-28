use super::*;
pub(super) fn parse_method(value: &Value) -> Method {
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
pub(super) fn encode_method(method: Method) -> Value {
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
pub(super) fn parse_route_key(value: &Value) -> RouteKey {
    let object = expect_object(value, "RouteKey");
    RouteKey {
        method: parse_method(get(object, "method", "RouteKey")),
        path: expect_u64(get(object, "path", "RouteKey"), "RouteKey.path"),
    }
}
pub(super) fn encode_route_key(key: RouteKey) -> Value {
    json!({
        "method": encode_method(key.method),
        "path": key.path,
    })
}
pub(super) fn parse_discovery_source(value: &Value) -> DiscoverySource {
    match expect_str(value, "DiscoverySource") {
        "adapterStatic" => DiscoverySource::AdapterStatic,
        "agentRegistered" => DiscoverySource::AgentRegistered,
        other => panic!("unknown DiscoverySource {other:?}"),
    }
}
pub(super) fn encode_discovery_source(source: DiscoverySource) -> Value {
    json!(match source {
        DiscoverySource::AdapterStatic => "adapterStatic",
        DiscoverySource::AgentRegistered => "agentRegistered",
    })
}
pub(super) fn parse_transport(value: &Value) -> Transport {
    match expect_str(value, "Transport") {
        "http" => Transport::Http,
        "sse" => Transport::Sse,
        "websocket" => Transport::Websocket,
        "staticFallback" => Transport::StaticFallback,
        other => panic!("unknown Transport {other:?}"),
    }
}
pub(super) fn encode_transport(transport: Transport) -> Value {
    json!(match transport {
        Transport::Http => "http",
        Transport::Sse => "sse",
        Transport::Websocket => "websocket",
        Transport::StaticFallback => "staticFallback",
    })
}
pub(super) fn parse_gate_status(value: &Value) -> GateStatus {
    match expect_str(value, "GateStatus") {
        "pending" => GateStatus::Pending,
        "verified" => GateStatus::Verified,
        other => panic!("unknown GateStatus {other:?}"),
    }
}
pub(super) fn encode_gate_status(gate: GateStatus) -> Value {
    json!(match gate {
        GateStatus::Pending => "pending",
        GateStatus::Verified => "verified",
    })
}
pub(super) fn parse_candidate(value: &Value) -> Candidate {
    let object = expect_object(value, "Candidate");
    Candidate {
        key: parse_route_key(get(object, "key", "Candidate")),
        source: parse_discovery_source(get(object, "source", "Candidate")),
        transport: parse_transport(get(object, "transport", "Candidate")),
    }
}
pub(super) fn encode_candidate(candidate: Candidate) -> Value {
    json!({
        "key": encode_route_key(candidate.key),
        "source": encode_discovery_source(candidate.source),
        "transport": encode_transport(candidate.transport),
    })
}
pub(super) fn parse_discovered_route(value: &Value) -> DiscoveredRoute {
    let object = expect_object(value, "DiscoveredRoute");
    DiscoveredRoute {
        key: parse_route_key(get(object, "key", "DiscoveredRoute")),
        source: parse_discovery_source(get(object, "source", "DiscoveredRoute")),
        transport: parse_transport(get(object, "transport", "DiscoveredRoute")),
        evidence: parse_evidence(get(object, "evidence", "DiscoveredRoute")),
        gate: parse_gate_status(get(object, "gate", "DiscoveredRoute")),
    }
}
pub(super) fn encode_discovered_route(route: DiscoveredRoute) -> Value {
    json!({
        "key": encode_route_key(route.key),
        "source": encode_discovery_source(route.source),
        "transport": encode_transport(route.transport),
        "evidence": encode_evidence(route.evidence),
        "gate": encode_gate_status(route.gate),
    })
}
pub(super) fn parse_opt_discovered_route(value: &Value) -> Option<DiscoveredRoute> {
    if value.is_null() {
        None
    } else {
        Some(parse_discovered_route(value))
    }
}
pub(super) fn encode_opt_discovered_route(route: Option<DiscoveredRoute>) -> Value {
    route.map_or(Value::Null, encode_discovered_route)
}
pub(super) fn parse_pointer_entry(value: &Value) -> PointerEntry {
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
pub(super) fn encode_pointer_entry(entry: PointerEntry) -> Value {
    json!({
        "pointer": entry.pointer,
        "kind": encode_element_kind(entry.kind),
        "evidence": encode_evidence(entry.evidence),
        "refTarget": encode_opt_pointer(entry.ref_target),
    })
}
pub(super) fn parse_pointer_entry_pair(value: &Value) -> (PointerEntry, PointerEntry) {
    let object = expect_object(value, "PointerEntry pair input");
    (
        parse_pointer_entry(get(object, "a", "PointerEntry pair input")),
        parse_pointer_entry(get(object, "b", "PointerEntry pair input")),
    )
}
pub(super) fn parse_opt_u64_pointer(value: &Value) -> Option<u64> {
    parse_opt_u64(value, "refRank input")
}
pub(super) fn parse_spec_element(value: &Value) -> SpecElement {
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
pub(super) fn encode_spec_element(element: SpecElement) -> Value {
    json!({
        "pointer": element.pointer,
        "kind": encode_element_kind(element.kind),
        "refTarget": encode_opt_pointer(element.ref_target),
    })
}
pub(super) fn parse_sidecar_entry(value: &Value) -> SidecarEntry {
    let object = expect_object(value, "SidecarEntry");
    SidecarEntry {
        pointer: expect_u64(
            get(object, "pointer", "SidecarEntry"),
            "SidecarEntry.pointer",
        ),
        evidence: parse_evidence(get(object, "evidence", "SidecarEntry")),
    }
}
pub(super) fn encode_sidecar_entry(entry: SidecarEntry) -> Value {
    json!({
        "pointer": entry.pointer,
        "evidence": encode_evidence(entry.evidence),
    })
}
pub(super) fn parse_assembled_spec(value: &Value) -> AssembledSpec {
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
pub(super) fn encode_assembled_spec(spec: &AssembledSpec) -> Value {
    json!({
        "elements": spec.elements.iter().copied().map(encode_spec_element).collect::<Vec<_>>(),
        "sidecar": spec.sidecar.iter().copied().map(encode_sidecar_entry).collect::<Vec<_>>(),
        "schemas": spec.schemas,
    })
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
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
        _ => return None,
    };
    Some(count)
}
