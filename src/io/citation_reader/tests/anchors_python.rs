use tempfile::tempdir;

use super::*;
use crate::core::evidence::ElementKind;

#[test]
fn python_const_resolver_folds_multiline_concat_fstrings_and_last_wins() {
    let source = r#"
API_BASE = (
    "/api/"
    "multi"
)
API_BASE = "/api/new"
PATH = API_BASE + "/things"
FSTR = f"{API_BASE}/f"
IMPLICIT = "/a" "/b"
NONSTR = 42
"#;
    let maps = build_python_const_maps(&[("pkg/mod.py".to_owned(), source.to_owned())]);
    let consts = &maps[0];
    assert_eq!(consts.get("API_BASE").map(String::as_str), Some("/api/new"));
    assert_eq!(
        consts.get("PATH").map(String::as_str),
        Some("/api/new/things")
    );
    assert_eq!(consts.get("FSTR").map(String::as_str), Some("/api/new/f"));
    assert_eq!(consts.get("IMPLICIT").map(String::as_str), Some("/a/b"));
    assert!(!consts.contains_key("NONSTR"));
}
#[test]
fn python_const_resolver_follows_imports_and_prefers_user_const() {
    let sources = vec![
        (
            "homeassistant/const.py".to_owned(),
            "URL_API_STATES = \"/api/custom-states\"\nURL_API_COMPONENTS = \"/api/custom-components\"\nURL_API_STATES_ENTITY = 42\n".to_owned(),
        ),
        ("pkg/__init__.py".to_owned(), String::new()),
        (
            "pkg/consts.py".to_owned(),
            "API_BASE = \"/api\"\nAPI_PATH = API_BASE + \"/things\"\n".to_owned(),
        ),
        (
            "pkg/views.py".to_owned(),
            "from homeassistant.const import URL_API_STATES, URL_API_COMPONENTS, URL_API_STATES_ENTITY\nfrom .consts import API_PATH\nurl = API_PATH\nstates = URL_API_STATES\ncomponents = URL_API_COMPONENTS\nentity = URL_API_STATES_ENTITY\n".to_owned(),
        ),
    ];
    let maps = build_python_const_maps(&sources);
    let views = &maps[3];
    assert_eq!(views.get("url").map(String::as_str), Some("/api/things"));
    assert_eq!(
        views.get("states").map(String::as_str),
        Some("/api/custom-states")
    );
    assert_eq!(
        views.get("components").map(String::as_str),
        Some("/api/custom-components")
    );
    // User const.py defines URL_API_STATES_ENTITY as a non-string: the
    // built-in table must not be substituted.
    assert!(!views.contains_key("entity"));
}
#[test]
fn python_const_resolver_uses_builtin_when_user_const_absent() {
    let source = "from homeassistant.const import URL_API_STATES\nurl = URL_API_STATES\n";
    let maps = build_python_const_maps(&[("components/view.py".to_owned(), source.to_owned())]);
    assert_eq!(maps[0].get("url").map(String::as_str), Some("/api/states"));
}
#[test]
fn python_const_resolver_loads_repo_imports_for_the_reader() {
    let dir = tempdir().expect("tempdir");
    let files = [
        ("pkg/__init__.py", ""),
        (
            "pkg/consts.py",
            "API_BASE = \"/api\"\nAPI_PATH = API_BASE + \"/things\"\n",
        ),
        (
            "pkg/views.py",
            "from .consts import API_PATH\nurl = API_PATH\n",
        ),
    ];
    for (rel, content) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, content).expect("write");
    }
    let cited = fs::read_to_string(dir.path().join("pkg/views.py")).expect("read");
    let consts = resolve_python_consts_for_repo(dir.path(), "pkg/views.py", &cited);
    assert_eq!(consts.get("url").map(String::as_str), Some("/api/things"));
}
#[test]
fn operation_anchor_scopes_python_ha_classes() {
    let python = "\
class RunsView(HomeAssistantView):
    url = \"/api/runs\"
    requires_auth = True

    async def post(self, request):
        return self.json({})

class UsersView(HomeAssistantView):
    url = \"/api/users\"
    requires_auth = True

    async def get(self, request):
        return self.json([])
";
    let (_dir, reader) = repo_with_file("view.py", python);
    let rules = AnchorRules::empty();
    let span = cite("view.py", 1, 13, python.trim_end());
    let verify = |method: &str, path: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span.clone(),
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };

    // Same-class path + method pairs pass.
    assert!(verify("POST", "/api/runs").is_kept());
    assert!(verify("GET", "/api/users").is_kept());

    // Path and method from different classes must never combine.
    for (method, path) in [("GET", "/api/runs"), ("POST", "/api/users")] {
        let result = verify(method, path);
        assert_eq!(
            result.drop_record().map(|d| d.drop_reason),
            Some(DropReason::AnchorMismatch),
            "cross-class {method} {path} must fail"
        );
    }
}
#[test]
fn operation_anchor_matches_fastapi_decorators() {
    let python = "\
@router.get(\"/items\", response_model=ItemsPublic)
async def read_items() -> ItemsPublic:
    return ItemsPublic(data=[], count=0)

@router.post(\"/items\", status_code=status.HTTP_201_CREATED)
def create_item(item: ItemCreate) -> ItemPublic:
    return ItemPublic(id=1, title=item.title)
";
    let (_dir, reader) = repo_with_file("routes.py", python);
    let rules = AnchorRules::empty();
    let span = cite("routes.py", 1, 7, python.trim_end());
    let verify = |method: &str, path: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span.clone(),
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };
    assert!(verify("GET", "/items").is_kept());
    assert!(verify("POST", "/items").is_kept());
    // A prefix from another file is a suffix of the emitted path.
    assert!(verify("GET", "/api/v1/items").is_kept());
    for (method, path) in [
        ("DELETE", "/items"),
        ("GET", "/other"),
        ("GET", "/item"),
        ("POST", "/api/v1/users"),
    ] {
        let result = verify(method, path);
        assert_eq!(
            result.drop_record().map(|drop| drop.drop_reason),
            Some(DropReason::AnchorMismatch),
            "{method} {path} must not anchor"
        );
    }

    // The decorator inside a string literal never anchors.
    let quoted = "DOC = '@app.get(\"/fake\")'\n";
    let (_dir, reader) = repo_with_file("quoted.py", quoted);
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            cite("quoted.py", 1, 1, quoted.trim_end()),
            AnchorTarget::operation("GET", "/fake"),
        ),
        &rules,
    );
    assert_eq!(
        result.drop_record().map(|drop| drop.drop_reason),
        Some(DropReason::AnchorMismatch)
    );
}
#[test]
fn operation_anchor_matches_fastapi_non_ascii_callee_without_panicking() {
    // `ràuter` contains a multi-byte identifier character; scanning it by
    // bytes would slice inside `à` and panic.
    let python = "@ràuter.get(\"/café\")\nasync def café() -> dict:\n    return {}\n";
    let (_dir, reader) = repo_with_file("routes.py", python);
    let rules = AnchorRules::empty();
    let span = cite("routes.py", 1, 3, python.trim_end());
    for (method, path) in [("GET", "/café"), ("GET", "/api/café")] {
        let result = reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span.clone(),
                AnchorTarget::operation(method, path),
            ),
            &rules,
        );
        assert!(result.is_kept(), "{method} {path}: {result:?}");
    }
    let result = reader.verify_element_citation(
        &request(
            "route",
            ElementKind::Operation,
            "/paths",
            span,
            AnchorTarget::operation("POST", "/café"),
        ),
        &rules,
    );
    assert!(result.drop_record().is_some());
}
#[test]
fn operation_anchor_matches_fastapi_api_route_and_multiline_decorator() {
    let python = "\
@app.api_route(
    \"/runs\",
    methods=[\"GET\", \"POST\"],
)
async def runs() -> dict:
    return {}

@router.get(
    path=\"/root\",
)
async def root() -> dict:
    return {}
";
    let (_dir, reader) = repo_with_file("routes.py", python);
    let rules = AnchorRules::empty();
    let verify = |span: Citation, method: &str, path: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span,
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };
    let first = cite(
        "routes.py",
        1,
        5,
        "@app.api_route(\n    \"/runs\",\n    methods=[\"GET\", \"POST\"],\n)\nasync def runs() -> dict:",
    );
    assert!(verify(first.clone(), "GET", "/runs").is_kept());
    assert!(verify(first.clone(), "POST", "/runs").is_kept());
    assert!(verify(first, "DELETE", "/runs").drop_record().is_some());

    let second = cite(
        "routes.py",
        8,
        11,
        "@router.get(\n    path=\"/root\",\n)\nasync def root() -> dict:",
    );
    assert!(verify(second.clone(), "GET", "/root").is_kept());
    assert!(verify(second, "POST", "/root").drop_record().is_some());
}
#[test]
fn operation_anchor_matches_fastapi_fstring_paths() {
    let python = "\
@app.get(f\"{API_PREFIX}/health\")
async def health() -> dict:
    return {}

@app.get(
    f\"{API_PREFIX}/projects/{{project_id}}\",
)
async def project(project_id: str) -> dict:
    return {}
";
    let (_dir, reader) = repo_with_file("routes.py", python);
    let rules = AnchorRules::empty();
    let verify = |span: Citation, method: &str, path: &str| {
        reader.verify_element_citation(
            &request(
                "route",
                ElementKind::Operation,
                "/paths",
                span,
                AnchorTarget::operation(method, path),
            ),
            &rules,
        )
    };
    let health = cite(
        "routes.py",
        1,
        3,
        "@app.get(f\"{API_PREFIX}/health\")\nasync def health() -> dict:\n    return {}",
    );
    assert!(verify(health.clone(), "GET", "/api/v1/health").is_kept());
    assert!(verify(health.clone(), "GET", "/health").is_kept());
    assert!(
        verify(health, "GET", "/api/v1/healthz")
            .drop_record()
            .is_some()
    );
    let project = cite(
        "routes.py",
        5,
        9,
        "@app.get(\n    f\"{API_PREFIX}/projects/{{project_id}}\",\n)\nasync def project(project_id: str) -> dict:\n    return {}",
    );
    assert!(verify(project.clone(), "GET", "/api/v1/projects/{project_id}").is_kept());
    assert!(
        verify(project, "GET", "/api/v1/projects/7")
            .drop_record()
            .is_some()
    );
}
#[test]
fn python_const_resolver_applies_top_level_events_in_source_order() {
    // An assignment before a later import loses to the import (Python's
    // last binding wins).
    let dir = tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("pkg")).expect("create package");
    fs::write(dir.path().join("pkg/__init__.py"), "").expect("write init");
    fs::write(
        dir.path().join("pkg/consts.py"),
        "API_PATH = \"/api/from-import\"\n",
    )
    .expect("write consts");
    let source = "API_PATH = \"/api/local\"\nfrom .consts import API_PATH\nurl = API_PATH\n";
    let cited_rel = "pkg/views.py";
    fs::write(dir.path().join(cited_rel), source).expect("write views");
    let consts = resolve_python_consts_for_repo(dir.path(), cited_rel, source);
    assert_eq!(
        consts.get("url").map(String::as_str),
        Some("/api/from-import")
    );

    // An import before a later assignment loses to the assignment.
    let source = "from .consts import API_PATH\nAPI_PATH = \"/api/override\"\nurl = API_PATH\n";
    fs::write(dir.path().join(cited_rel), source).expect("rewrite views");
    let consts = resolve_python_consts_for_repo(dir.path(), cited_rel, source);
    assert_eq!(consts.get("url").map(String::as_str), Some("/api/override"));

    // Module import without alias binds the full dotted prefix.
    let module_source = "import pkg.consts\nurl = pkg.consts.API_PATH\n";
    fs::write(dir.path().join(cited_rel), module_source).expect("rewrite views");
    let consts = resolve_python_consts_for_repo(dir.path(), cited_rel, module_source);
    assert_eq!(
        consts.get("url").map(String::as_str),
        Some("/api/from-import")
    );
}
