use super::*;

#[test]
fn maps_blood_types_cleanly() {
    let s = map_blood_type("str");
    assert_eq!(s.schema_type, SchemaType::String);
    assert!(!s.is_option);

    let b = map_blood_type("bool");
    assert_eq!(b.schema_type, SchemaType::Boolean);

    for int_ty in [
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
    ] {
        assert_eq!(
            map_blood_type(int_ty).schema_type,
            SchemaType::Integer,
            "{int_ty}"
        );
    }
    assert_eq!(map_blood_type("f32").schema_type, SchemaType::Number);
    assert_eq!(map_blood_type("f64").schema_type, SchemaType::Number);

    let opt = map_blood_type("Option<i64>");
    assert_eq!(opt.schema_type, SchemaType::Integer);
    assert!(opt.is_option);

    let vec_ref = map_blood_type("Vec<JobAttempt>");
    assert_eq!(vec_ref.schema_type, SchemaType::Array);
    assert_eq!(vec_ref.item_type, Some(SchemaType::Object));
    assert_eq!(vec_ref.type_refs, ["JobAttempt"]);

    let slice_ref = map_blood_type("[str]");
    assert_eq!(slice_ref.schema_type, SchemaType::Array);
    assert_eq!(slice_ref.item_type, Some(SchemaType::String));

    let map_ref = map_blood_type("Map<str, ErrorBody>");
    assert_eq!(map_ref.schema_type, SchemaType::Object);
    assert_eq!(map_ref.type_refs, ["ErrorBody"]);

    let named = map_blood_type("keel.wire.ErrorBody");
    assert_eq!(named.schema_type, SchemaType::Object);
    assert_eq!(named.type_name.as_deref(), Some("ErrorBody"));
    assert_eq!(named.type_refs, ["ErrorBody"]);
}

#[test]
fn blood_source_detection_ignores_comments_and_strings() {
    assert!(!blood_source_looks_http("// RouterBuilder\nfn main() {}\n"));
    assert!(!blood_source_looks_http(
        "fn main() { let s = \"@derive(http.Api)\" }\n"
    ));
    assert!(!blood_source_looks_http(
        "@derive(std.Json)\npub struct Foo { pub x: i64 }\n"
    ));
    assert!(blood_source_looks_http(
        "fn routes(mut b: http.RouterBuilder) { b.add(.Get, \"/x\", 1) }\n"
    ));
    assert!(blood_source_looks_http(
        "@derive(http.Api)\npub service Api {}\n"
    ));
    assert!(blood_source_looks_http(
        "@derive(std.Json)\npub struct Foo { pub x: i64 }\nfn f() { http.Response.ok(\"hi\") }\n"
    ));
}

#[test]
fn test_path_filter_matches_blood_conventions() {
    assert!(is_blood_test_path("pkg/wire/wire_tests.blood"));
    assert!(is_blood_test_path("pkg/wire/wire_test.blood"));
    assert!(is_blood_test_path("tests/integration.blood"));
    assert!(is_blood_test_path("pkg/foo/testdata/sample.blood"));
    assert!(!is_blood_test_path("hosts/blood/jobhost/routes.blood"));
    assert!(!is_blood_test_path("pkg/wire/error.blood"));
}

fn discover_single_blood_file(source: &str) -> AdapterDiscovery {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch/tmp");
    let unique = format!(
        "blood-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    );
    let root = dir.join(unique);
    fs::create_dir_all(&root).expect("create test repo");
    fs::write(root.join("api.blood"), source).expect("write api.blood");
    let result = BloodAdapter.discover(&root, &[]).expect("discover");
    let _ = fs::remove_dir_all(&root);
    result
}

#[test]
fn inline_fails_and_needs_clauses_do_not_hide_schema_seeds() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "inline fails",
            r#"
@derive(std.Json)
pub struct Piece { pub id: u64 }

@derive(http.Api)
pub service Api {
    @http.get(path: "/pieces/{id}")
    fn piece(id: u64) -> Piece fails { NotFound }
}

layer ApiLive: Api {
    fn piece(id: u64) -> Piece fails { NotFound } {
        fail NotFound
    }
}
"#,
            &["Piece"],
        ),
        (
            "multiline fails",
            r#"
@derive(std.Json)
pub struct Piece { pub id: u64 }

@derive(http.Api)
pub service Api {
    @http.get(path: "/pieces/{id}")
    fn piece(id: u64) -> Piece
        fails { NotFound }
}

layer ApiLive: Api {
    fn piece(id: u64) -> Piece
        fails { NotFound }
    {
        fail NotFound
    }
}
"#,
            &["Piece"],
        ),
        (
            "inline needs",
            r#"
@derive(std.Json)
pub struct Piece { pub id: u64 }

@derive(http.Api)
pub service Api {
    @http.get(path: "/pieces/{id}")
    fn piece(id: u64) -> Piece needs { Db }
}

layer ApiLive: Api {
    fn piece(id: u64) -> Piece needs { Db } {
        fail Db
    }
}
"#,
            &["Piece"],
        ),
        (
            "inline needs and fails",
            r#"
@derive(std.Json)
pub struct PieceView { pub id: u64 }

@derive(http.Api)
pub service Api {
    @http.get(path: "/pieces/{id}")
    fn piece(id: u64) -> raga.PieceView needs { Db } fails { NotFound }
}

layer ApiLive: Api {
    fn piece(id: u64) -> raga.PieceView needs { Db } fails { NotFound } {
        fail NotFound
    }
}
"#,
            &["PieceView"],
        ),
        (
            "http.With generic with inline fails",
            r#"
@derive(std.Json)
pub struct PieceView { pub id: u64 }

@derive(http.Api)
pub service Api {
    @http.get(path: "/pieces/{id}")
    fn piece(id: u64) -> http.With<PieceView> fails { NotFound }
}

layer ApiLive: Api {
    fn piece(id: u64) -> http.With<PieceView> fails { NotFound } {
        fail NotFound
    }
}
"#,
            &["PieceView"],
        ),
        (
            "type name containing Fails and Needs substrings",
            r#"
@derive(std.Json)
pub struct FailsReport { pub count: u64 }

@derive(std.Json)
pub struct NeedsReview { pub ok: bool }

@derive(http.Api)
pub service Api {
    @http.get(path: "/fails")
    fn fails_report() -> FailsReport fails { NotFound }

    @http.get(path: "/needs")
    fn needs_review() -> NeedsReview needs { Db }
}

layer ApiLive: Api {
    fn fails_report() -> FailsReport fails { NotFound } {
        fail NotFound
    }

    fn needs_review() -> NeedsReview needs { Db } {
        fail Db
    }
}
"#,
            &["FailsReport", "NeedsReview"],
        ),
    ];

    for (label, source, expected_all) in cases {
        let discovery = discover_single_blood_file(source);
        assert!(
            !discovery.routes.is_empty(),
            "{label}: expected discovered routes"
        );
        let mut got: Vec<&str> = discovery
            .routes
            .iter()
            .flat_map(|r| r.schema_seeds.iter().map(String::as_str))
            .collect();
        got.sort();
        got.dedup();
        assert_eq!(got, *expected_all, "{label}: schema_seeds mismatch");
        for route in &discovery.routes {
            assert!(
                !route.schema_seed_unknown,
                "{label}: route {} had schema_seed_unknown=true",
                route.path
            );
        }
    }
}

#[test]
fn service_method_fallback_trims_inline_fails_and_needs() {
    let source = r#"
@derive(std.Json)
pub struct PieceView { pub id: u64 }

@derive(http.Api)
pub service Api {
    @http.get(path: "/pieces/{id}")
    fn piece(id: u64) -> raga.PieceView needs { Db } fails { NotFound }
}
"#;
    let discovery = discover_single_blood_file(source);
    assert_eq!(discovery.routes.len(), 1);
    assert_eq!(discovery.routes[0].schema_seeds, vec!["PieceView"]);
    assert!(!discovery.routes[0].schema_seed_unknown);
}

#[test]
fn slice_return_type_preserves_substr_names_and_handles_effects() {
    assert_eq!(slice_return_type("Piece fails { NotFound }"), "Piece");
    assert_eq!(slice_return_type("Piece fails{ NotFound }"), "Piece");
    assert_eq!(
        slice_return_type("raga.PieceView needs { Db } fails { NotFound } {"),
        "raga.PieceView"
    );
    assert_eq!(
        slice_return_type("http.With<PieceView> fails { NotFound } {"),
        "http.With<PieceView>"
    );
    assert_eq!(
        slice_return_type("FailsReport fails { NotFound }"),
        "FailsReport"
    );
    assert_eq!(slice_return_type("NeedsReview"), "NeedsReview");
    assert_eq!(slice_return_type("my_fails_type"), "my_fails_type");
    assert_eq!(slice_return_type("Vec<Piece> fails { E }"), "Vec<Piece>");
    assert_eq!(
        slice_return_type("Map<str, PieceView> fails { NotFound } {"),
        "Map<str, PieceView>"
    );
    assert_eq!(
        slice_return_type("Result<PieceView, ApiError> needs { Db } {"),
        "Result<PieceView, ApiError>"
    );
    assert_eq!(
        slice_return_type("(PieceView, u64) fails { E } {"),
        "(PieceView, u64)"
    );
}

#[test]
fn multi_arg_generic_return_type_with_inline_fails_keeps_schema_seeds() {
    let source = r#"
@derive(std.Json)
pub struct PieceView { pub id: u64 }

@derive(http.Api)
pub service Api {
    @http.get(path: "/map")
    fn map_view() -> Map<str, PieceView> fails { NotFound }

    @http.get(path: "/fallback")
    fn fallback_map() -> Map<str, PieceView> needs { Db } fails { NotFound }
}

layer ApiLive: Api {
    fn map_view() -> Map<str, PieceView> fails { NotFound } {
        fail NotFound
    }
}
"#;
    let discovery = discover_single_blood_file(source);
    assert_eq!(discovery.routes.len(), 2);
    for route in &discovery.routes {
        assert_eq!(
            route.schema_seeds,
            vec!["PieceView"],
            "route {} lost PieceView seed",
            route.path
        );
        assert!(!route.schema_seed_unknown, "route {}", route.path);
    }
}
