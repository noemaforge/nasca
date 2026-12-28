use super::*;
const ALL_METHODS: [Method; 7] = [
    Method::Get,
    Method::Post,
    Method::Put,
    Method::Patch,
    Method::Delete,
    Method::Head,
    Method::Options,
];
const ALL_SOURCES: [DiscoverySource; 2] = [
    DiscoverySource::AdapterStatic,
    DiscoverySource::AgentRegistered,
];
const ALL_TRANSPORTS: [Transport; 4] = [
    Transport::Http,
    Transport::Sse,
    Transport::Websocket,
    Transport::StaticFallback,
];
fn key(method: Method, path: Path) -> RouteKey {
    RouteKey { method, path }
}
fn candidate(
    method: Method,
    path: Path,
    source: DiscoverySource,
    transport: Transport,
) -> Candidate {
    Candidate {
        key: key(method, path),
        source,
        transport,
    }
}
#[test]
fn route_key_order_is_method_rank_then_numeric_path() {
    // Method rank dominates any path difference.
    for a in ALL_METHODS {
        for b in ALL_METHODS {
            let ka = key(a, 100);
            let kb = key(b, 0);
            assert_eq!(ka.lt(kb), a.rank() < b.rank(), "{a:?}, {b:?}");
            assert_eq!(ka.le(kb), a.rank() < b.rank(), "{a:?}, {b:?}");
        }
    }

    // Same method compares numeric path identity.
    let early = key(Method::Post, 2);
    let late = key(Method::Post, 10);
    assert!(early.lt(late));
    assert!(!late.lt(early));
    assert!(early.le(late));
    assert!(early.le(early));
    assert!(!late.le(early));

    // Distinct keys with the same path but different methods compare by rank.
    let get = key(Method::Get, 7);
    let post = key(Method::Post, 7);
    assert!(get.lt(post));
    assert!(!post.lt(get));
    assert!(get.le(post));
}
#[test]
fn source_grade_maps_only_to_static_or_cited() {
    assert_eq!(
        source_grade(DiscoverySource::AdapterStatic),
        Evidence::Static
    );
    assert_eq!(
        source_grade(DiscoverySource::AgentRegistered),
        Evidence::Cited
    );
    for source in ALL_SOURCES {
        let grade = source_grade(source);
        assert!(matches!(grade, Evidence::Static | Evidence::Cited));
    }
}
#[test]
fn insert_sorted_on_empty_and_single() {
    let c = candidate(
        Method::Get,
        3,
        DiscoverySource::AdapterStatic,
        Transport::Http,
    );
    assert_eq!(insert_sorted(c, &[]), vec![c]);
    assert_eq!(merge_candidates(&[]), Vec::<Candidate>::new());
    assert_eq!(merge_discovered(&[]), Vec::<DiscoveredRoute>::new());
    assert_eq!(lookup_route(c.key, &[]), None);
}
#[test]
fn insert_sorted_places_before_equal_and_after_greater() {
    let get = candidate(
        Method::Get,
        1,
        DiscoverySource::AdapterStatic,
        Transport::Http,
    );
    let post = candidate(
        Method::Post,
        1,
        DiscoverySource::AdapterStatic,
        Transport::Http,
    );
    assert_eq!(insert_sorted(get, &[post]), vec![get, post]);
    assert_eq!(insert_sorted(post, &[get]), vec![get, post]);
}
#[test]
fn insert_sorted_replaces_same_key_with_preferred_candidate() {
    let existing = candidate(
        Method::Get,
        1,
        DiscoverySource::AgentRegistered,
        Transport::Http,
    );
    let better = candidate(
        Method::Get,
        1,
        DiscoverySource::AdapterStatic,
        Transport::StaticFallback,
    );
    let tail = candidate(
        Method::Post,
        1,
        DiscoverySource::AdapterStatic,
        Transport::Http,
    );

    let table = vec![existing, tail];
    assert_eq!(insert_sorted(better, &table), vec![better, tail]);
    assert_eq!(insert_sorted(existing, &[better, tail]), vec![better, tail]);
}
#[test]
fn same_key_same_source_uses_transport_tie_break() {
    for source in ALL_SOURCES {
        for preferred in ALL_TRANSPORTS {
            for other in ALL_TRANSPORTS {
                let a = candidate(Method::Post, 5, source, preferred);
                let b = candidate(Method::Post, 5, source, other);
                let expected = if preferred.rank() <= other.rank() {
                    preferred
                } else {
                    other
                };
                for claims in [vec![a, b], vec![b, a]] {
                    let merged = merge_candidates(&claims);
                    assert_eq!(merged.len(), 1, "claims = {claims:?}");
                    assert_eq!(merged[0].transport, expected, "claims = {claims:?}");
                }
            }
        }
    }
}
#[test]
fn merge_no_double_count_and_keys_complete() {
    let claims = vec![
        candidate(
            Method::Post,
            20,
            DiscoverySource::AgentRegistered,
            Transport::Http,
        ),
        candidate(
            Method::Get,
            20,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Post,
            20,
            DiscoverySource::AdapterStatic,
            Transport::Sse,
        ),
        candidate(
            Method::Get,
            20,
            DiscoverySource::AgentRegistered,
            Transport::Websocket,
        ),
        candidate(
            Method::Delete,
            3,
            DiscoverySource::AgentRegistered,
            Transport::Http,
        ),
    ];

    let routes = merge_discovered(&claims);
    assert_eq!(routes.len(), 3);

    let mut output_keys: Vec<RouteKey> = routes.iter().map(|r| r.key).collect();
    let mut input_keys: Vec<RouteKey> = claims.iter().map(|c| c.key).collect();
    input_keys.sort_by(|a, b| {
        if a.lt(*b) {
            std::cmp::Ordering::Less
        } else if b.lt(*a) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    input_keys.dedup();
    output_keys.sort_by(|a, b| {
        if a.lt(*b) {
            std::cmp::Ordering::Less
        } else if b.lt(*a) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    assert_eq!(output_keys, input_keys);

    // Output is canonically sorted and has no duplicate keys.
    for pair in routes.windows(2) {
        assert!(pair[0].key.lt(pair[1].key), "not sorted: {pair:?}");
    }
    for (i, a) in routes.iter().enumerate() {
        for b in &routes[i + 1..] {
            assert_ne!(a.key, b.key, "duplicate key: {a:?}, {b:?}");
        }
    }
}
#[test]
fn merge_output_is_sorted_by_method_then_path() {
    let claims = vec![
        candidate(
            Method::Delete,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Get,
            10,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Get,
            2,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Post,
            0,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Options,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Head,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Put,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Patch,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
    ];

    let routes = merge_discovered(&claims);
    let keys: Vec<RouteKey> = routes.iter().map(|r| r.key).collect();
    assert_eq!(
        keys,
        vec![
            key(Method::Get, 2),
            key(Method::Get, 10),
            key(Method::Post, 0),
            key(Method::Put, 1),
            key(Method::Patch, 1),
            key(Method::Delete, 1),
            key(Method::Head, 1),
            key(Method::Options, 1),
        ]
    );
}
#[test]
fn merge_order_independent_for_all_source_transport_combinations() {
    // Every source/transport pair for one key, shuffled into a handful of
    // orders, must collapse to one deterministic route.
    let claims: Vec<Candidate> = ALL_SOURCES
        .into_iter()
        .flat_map(|source| {
            ALL_TRANSPORTS
                .into_iter()
                .map(move |transport| candidate(Method::Patch, 11, source, transport))
        })
        .collect();
    let expected = merge_discovered(&claims);
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].source, DiscoverySource::AdapterStatic);
    assert_eq!(expected[0].transport, Transport::Http);
    assert_eq!(expected[0].evidence, Evidence::Static);

    let reversed: Vec<Candidate> = claims.iter().rev().copied().collect();
    assert_eq!(merge_discovered(&reversed), expected);

    let mut rotated = claims.clone();
    rotated.rotate_left(3);
    assert_eq!(merge_discovered(&rotated), expected);
}
#[test]
fn agent_registered_only_when_no_static_claim() {
    let claims = vec![
        candidate(
            Method::Get,
            1,
            DiscoverySource::AgentRegistered,
            Transport::Http,
        ),
        candidate(
            Method::Get,
            2,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Get,
            2,
            DiscoverySource::AgentRegistered,
            Transport::Sse,
        ),
    ];
    let routes = merge_discovered(&claims);
    let agent = lookup_route(key(Method::Get, 1), &routes).expect("agent route");
    assert_eq!(agent.source, DiscoverySource::AgentRegistered);
    assert_eq!(agent.evidence, Evidence::Cited);
    let static_route = lookup_route(key(Method::Get, 2), &routes).expect("static route");
    assert_eq!(static_route.source, DiscoverySource::AdapterStatic);
    assert_eq!(static_route.evidence, Evidence::Static);
}
#[test]
fn lookup_route_finds_present_and_misses_absent() {
    let claims = vec![
        candidate(
            Method::Get,
            1,
            DiscoverySource::AdapterStatic,
            Transport::Http,
        ),
        candidate(
            Method::Post,
            2,
            DiscoverySource::AgentRegistered,
            Transport::Sse,
        ),
    ];
    let routes = merge_discovered(&claims);

    let get = lookup_route(key(Method::Get, 1), &routes).expect("get route");
    assert_eq!(get.key, key(Method::Get, 1));
    assert_eq!(get.transport, Transport::Http);

    let post = lookup_route(key(Method::Post, 2), &routes).expect("post route");
    assert_eq!(post.key, key(Method::Post, 2));
    assert_eq!(post.transport, Transport::Sse);
    assert_eq!(post.gate, GateStatus::Pending);

    assert_eq!(lookup_route(key(Method::Get, 2), &routes), None);
    assert_eq!(lookup_route(key(Method::Post, 1), &routes), None);
}
