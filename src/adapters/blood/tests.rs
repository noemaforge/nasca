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
