use super::*;

#[test]
fn fixture_is_embedded_and_covers_the_demo_router() {
    let paths: Vec<&str> = FIXTURE_FILES.iter().map(|(path, _)| *path).collect();
    assert_eq!(paths, ["Cargo.toml", "src/main.rs", "src/models.rs"]);
    let main = FIXTURE_FILES
        .iter()
        .find(|(path, _)| *path == "src/main.rs")
        .map(|(_, contents)| *contents)
        .expect("main.rs is embedded");
    for route in ["/users", "/users/{id}"] {
        assert!(main.contains(route), "fixture lost route {route}");
    }
    assert!(main.contains("axum::"), "fixture is no longer an axum app");
}
