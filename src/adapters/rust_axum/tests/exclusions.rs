use super::super::*;
use super::*;

#[test]
fn excludes_test_directories_and_cfg_test_items_by_default() {
    let production = r#"use axum::{Router, routing::get};

fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() -> &'static str { "ok" }
"#;
    let with_cfg_test = r#"use axum::{Router, routing::get};

fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}

#[cfg(test)]
mod tests {
    use axum::{Router, routing::get};

    fn test_router() -> Router {
        Router::new().route("/api/test-module", get(mock))
    }

    async fn mock() {}
}

#[cfg(test)]
fn cfg_test_router() -> Router {
    Router::new().route("/api/test-fn", get(mock))
}

pub struct ProductionConfig {
    pub name: String,
    #[cfg(test)]
    pub test_only: bool,
}

#[cfg(test)]
fn generic_test_router<T, U>(_values: (T, U)) -> Router {
    Router::new().route("/api/test-generic", get(mock))
}

#[cfg(all(test, feature = "extra"))]
mod extra_tests {
    fn extra_router() -> Router {
        Router::new().route("/api/test-all", get(mock))
    }
}

async fn prod() -> &'static str { "ok" }
async fn mock() {}
"#;
    let simple = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/api/test-file", get(mock))
}
async fn mock() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/lib.rs", with_cfg_test),
        ("src/plain.rs", production),
        ("tests/integration.rs", simple),
        ("benches/bench.rs", simple),
        ("examples/example.rs", simple),
        ("crates/sub/tests/nested.rs", simple),
    ]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"], "test routes must be skipped");
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.reason == "test_code")
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        test_exclusions,
        [
            "benches/bench.rs",
            "crates/sub/tests/nested.rs",
            "examples/example.rs",
            "src/lib.rs",
            "tests/integration.rs"
        ]
    );
    assert!(
        default
            .exclusions
            .iter()
            .all(|exclusion| exclusion.is_test_code())
    );

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(
        included_paths,
        [
            "/api/prod",
            "/api/test-all",
            "/api/test-file",
            "/api/test-fn",
            "/api/test-generic",
            "/api/test-module"
        ]
    );
    assert!(
        included
            .exclusions
            .iter()
            .all(|exclusion| exclusion.reason != "test_code"),
        "{:?}",
        included.exclusions
    );
}

#[test]
fn cfg_test_masks_preceding_attribute_group_on_structs_and_fields() {
    let source = r#"use serde::Serialize;

#[derive(Serialize)]
// comment between attributes is part of the masked group
#[cfg(test)]
struct TestOnly {
    pub test_id: String,
}

pub struct Production {
    pub name: String,
}

#[derive(Serialize)]
pub struct Mixed {
    #[serde(rename = "test_only")]
    #[cfg(test)]
    pub hidden: String,
    pub visible: String,
}

#[derive(Serialize)]
pub struct Window {
    #[serde(rename = "before")]
    /* block comment between attributes */
    #[cfg(test)]
    pub test_field: String,
    pub after: String,
}
"#;
    let (_dir, repo) = write_repo(&[("src/domain.rs", source)]);
    let discovery = discover(&repo, &[]);
    let names: Vec<&str> = discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    assert_eq!(names, ["Mixed", "Window"]);
    assert!(
        !discovery
            .schemas
            .iter()
            .any(|schema| schema.name == "TestOnly"),
        "cfg(test) struct must be masked"
    );
    assert!(
        !discovery
            .schemas
            .iter()
            .any(|schema| schema.name == "Production"),
        "preceding derive must not leak onto the production struct"
    );

    let mixed = find_schema(&discovery, "Mixed");
    assert!(!mixed.property_spans.contains_key("test_only"));
    assert!(!mixed.property_metadata.contains_key("test_only"));
    assert!(!mixed.property_spans.contains_key("hidden"));
    let visible = &mixed.property_metadata["visible"];
    assert_eq!(visible.rust_name, "visible");
    assert_eq!(visible.wire_name, "visible");
    assert_eq!(visible.schema_type, SchemaType::String);
    assert!(visible.required);

    let window = find_schema(&discovery, "Window");
    assert!(!window.property_metadata.contains_key("before"));
    assert!(!window.property_metadata.contains_key("test_field"));
    let after = &window.property_metadata["after"];
    assert_eq!(after.rust_name, "after");
    assert_eq!(after.wire_name, "after");
    assert_eq!(after.schema_type, SchemaType::String);
    assert!(after.required);
}

#[test]
fn mask_cfg_test_items_preserves_comments_strings_and_non_test_cfgs() {
    let source = r##"// #[cfg(test)] mod commented;
const TEXT: &str = "#[cfg(test)] mod in_string { }";
const RAW: &str = r#"#[cfg(test)] mod in_raw { }"#;
#[cfg(test)]
use axum::Router as TestRouter;
#[cfg(not(test))]
pub fn not_test() {}
#[cfg(any(test, feature = "mock"))]
pub fn any_test() {}
#[cfg(all(test, feature = "mock"))]
pub fn all_test() {}
"##;
    let (masked, changed) = mask_cfg_test_items(source);
    assert!(changed);
    assert_eq!(masked.lines().count(), source.lines().count());
    assert!(masked.contains("// #[cfg(test)] mod commented;"));
    assert!(masked.contains("const TEXT: &str = \"#[cfg(test)] mod in_string { }\";"));
    assert!(masked.contains("const RAW: &str = r#\"#[cfg(test)] mod in_raw { }\"#;"));
    assert!(!masked.contains("TestRouter"));
    assert!(masked.contains("#[cfg(not(test))]"));
    assert!(masked.contains("pub fn not_test()"));
    assert!(masked.contains("#[cfg(any(test, feature = \"mock\"))]"));
    assert!(masked.contains("pub fn any_test()"));
    assert!(!masked.contains("pub fn all_test()"));

    let file_test = "#![cfg(test)]\nuse axum::Router;\nfn build() -> Router { todo!() }\n";
    let (file_masked, file_changed) = mask_cfg_test_items(file_test);
    assert!(file_changed);
    assert!(!file_masked.contains("fn build"));
    assert_eq!(file_masked.lines().count(), file_test.lines().count());
}

#[test]
fn cfg_not_test_and_cfg_any_test_routes_are_not_masked() {
    let source = r#"use axum::{Router, routing::get};
#[cfg(not(test))]
fn not_test_router() -> Router {
    Router::new().route("/api/not-test", get(handler))
}
#[cfg(any(test, feature = "mock"))]
fn any_test_router() -> Router {
    Router::new().route("/api/any-test", get(handler))
}
#[cfg(all(test, feature = "mock"))]
fn all_test_router() -> Router {
    Router::new().route("/api/all-test", get(handler))
}
async fn handler() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    let mut paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    paths.sort_unstable();
    assert_eq!(paths, ["/api/any-test", "/api/not-test"]);
}

#[test]
fn cfg_test_inner_attribute_in_nested_module_is_bounded_to_that_module() {
    let source = r#"use axum::{Router, routing::get};

mod inner {
    #![cfg(test)]
    pub fn test_router() -> Router {
        Router::new().route("/api/test-inner", get(test_handler))
    }
}

pub fn build() -> Router {
    Router::new().route("/api/after", get(after))
}

async fn test_handler() {}
async fn after() {}
"#;
    let (_dir, repo) = write_repo(&[("src/server.rs", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/after"]);

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(included_paths, ["/api/after", "/api/test-inner"]);
}

#[test]
fn excludes_out_of_line_cfg_test_modules_and_path_attributes_by_default() {
    let lib = r#"use axum::{Router, routing::get};

#[cfg(test)]
mod tests;

#[path = "path_support_tests.rs"]
#[cfg(test)]
mod path_support_tests;

mod production;

pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/out-of-line", get(out_of_line_handler))
}
async fn out_of_line_handler() {}
"#;
    let path_source = r#"use axum::{Router, routing::get};
pub fn path_router() -> Router {
    Router::new().route("/api/path-attr", get(path_attr_handler))
}
async fn path_attr_handler() {}
"#;
    let production_source = r#"use axum::{Router, routing::get};
pub fn production_router() -> Router {
    Router::new().route("/api/production-module", get(production_handler))
}
async fn production_handler() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/lib.rs", lib),
        ("src/tests.rs", tests_source),
        ("src/path_support_tests.rs", path_source),
        ("src/production.rs", production_source),
    ]);

    let default = discover(&repo, &[]);
    let mut paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    paths.sort_unstable();
    assert_eq!(paths, ["/api/prod", "/api/production-module"]);

    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        test_exclusions,
        ["src/lib.rs", "src/path_support_tests.rs", "src/tests.rs"]
    );

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(
        included_paths,
        [
            "/api/out-of-line",
            "/api/path-attr",
            "/api/prod",
            "/api/production-module"
        ]
    );
    assert!(
        included
            .exclusions
            .iter()
            .all(|exclusion| !exclusion.is_test_code()),
        "{:?}",
        included.exclusions
    );
}

#[test]
fn excludes_out_of_line_cfg_test_directory_modules_by_default() {
    let lib = r#"use axum::{Router, routing::get};
#[cfg(test)]
mod tests;
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let mod_rs = r#"use axum::{Router, routing::get};
mod helpers;
pub fn test_router() -> Router {
    Router::new().route("/api/tests-mod", get(mod_handler))
}
async fn mod_handler() {}
"#;
    let helpers_rs = r#"use axum::{Router, routing::get};
pub fn helper_router() -> Router {
    Router::new().route("/api/tests-helper", get(helper_handler))
}
async fn helper_handler() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/lib.rs", lib),
        ("src/tests/mod.rs", mod_rs),
        ("src/tests/helpers.rs", helpers_rs),
    ]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        test_exclusions,
        ["src/lib.rs", "src/tests/helpers.rs", "src/tests/mod.rs"]
    );

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(
        included_paths,
        ["/api/prod", "/api/tests-helper", "/api/tests-mod"]
    );
}

#[test]
fn excludes_out_of_line_cfg_test_module_inside_inline_module() {
    let lib = r#"use axum::{Router, routing::get};
mod outer {
    #[cfg(test)]
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/inline-test", get(inline_handler))
}
async fn inline_handler() {}
"#;
    let (_dir, repo) = write_repo(&[("src/lib.rs", lib), ("src/outer/tests.rs", tests_source)]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(test_exclusions, ["src/lib.rs", "src/outer/tests.rs"]);

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(included_paths, ["/api/inline-test", "/api/prod"]);
    assert!(
        included
            .exclusions
            .iter()
            .all(|exclusion| !exclusion.is_test_code()),
        "{:?}",
        included.exclusions
    );
}

#[test]
fn excludes_nested_inline_cfg_test_module_paths() {
    let lib = r#"use axum::{Router, routing::get};
mod outer {
    mod inner {
        #[cfg(test)]
        mod tests;
    }
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/nested-test", get(nested_handler))
}
async fn nested_handler() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/lib.rs", lib),
        ("src/outer/inner/tests.rs", tests_source),
    ]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(test_exclusions, ["src/lib.rs", "src/outer/inner/tests.rs"]);

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(included_paths, ["/api/nested-test", "/api/prod"]);
}

#[test]
fn inline_module_cfg_test_attribute_is_inherited_by_out_of_line_children() {
    let lib = r#"use axum::{Router, routing::get};
#[cfg(test)]
mod outer {
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/inherited-test", get(inherited_handler))
}
async fn inherited_handler() {}
"#;
    let (_dir, repo) = write_repo(&[("src/lib.rs", lib), ("src/outer/tests.rs", tests_source)]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(test_exclusions, ["src/lib.rs", "src/outer/tests.rs"]);

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(included_paths, ["/api/inherited-test", "/api/prod"]);
}

#[test]
fn inline_module_path_attribute_redirects_out_of_line_child_module() {
    let lib = r#"use axum::{Router, routing::get};
#[path = "custom"]
mod outer {
    #[cfg(test)]
    mod tests;
}
mod another {
    #[path = "override_tests.rs"]
    #[cfg(test)]
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let custom_tests = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/custom-test", get(custom_handler))
}
async fn custom_handler() {}
"#;
    let override_tests = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/override-test", get(override_handler))
}
async fn override_handler() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/lib.rs", lib),
        ("src/custom/tests.rs", custom_tests),
        ("src/another/override_tests.rs", override_tests),
    ]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        test_exclusions,
        [
            "src/another/override_tests.rs",
            "src/custom/tests.rs",
            "src/lib.rs"
        ]
    );

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(
        included_paths,
        ["/api/custom-test", "/api/override-test", "/api/prod"]
    );
}

#[test]
fn out_of_line_path_attribute_in_non_root_module_resolves_against_source_directory() {
    let lib = r#"use axum::{Router, routing::get};
mod foo;
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let foo = r#"#[cfg(test)]
#[path = "bar.rs"]
mod tests;
"#;
    let bar = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/foo-bar-test", get(bar_handler))
}
async fn bar_handler() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/lib.rs", lib),
        ("src/foo.rs", foo),
        ("src/bar.rs", bar),
    ]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(test_exclusions, ["src/bar.rs", "src/foo.rs"]);

    let included = RustAxumAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(included_paths, ["/api/foo-bar-test", "/api/prod"]);
    assert!(
        included
            .exclusions
            .iter()
            .all(|exclusion| !exclusion.is_test_code()),
        "{:?}",
        included.exclusions
    );
}

#[test]
fn production_sibling_inline_module_out_of_line_child_is_discovered() {
    let lib = r#"use axum::{Router, routing::get};
mod outer {
    mod real;
}
mod other {
    #[cfg(test)]
    mod tests;
}
pub fn build() -> Router {
    Router::new().route("/api/prod", get(prod))
}
async fn prod() {}
"#;
    let real_source = r#"use axum::{Router, routing::get};
pub fn real_router() -> Router {
    Router::new().route("/api/real", get(real_handler))
}
async fn real_handler() {}
"#;
    let tests_source = r#"use axum::{Router, routing::get};
pub fn test_router() -> Router {
    Router::new().route("/api/other-test", get(other_handler))
}
async fn other_handler() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/lib.rs", lib),
        ("src/outer/real.rs", real_source),
        ("src/other/tests.rs", tests_source),
    ]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod", "/api/real"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(test_exclusions, ["src/lib.rs", "src/other/tests.rs"]);
}
