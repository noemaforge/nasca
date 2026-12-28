use super::super::*;
use super::*;
use crate::core::evidence::ElementKind;
use crate::io::citation_reader::{AnchorRules, AnchorTarget};

#[test]
fn test_code_excluded_by_default_and_included_on_request() {
    let test_file = |path: &str| {
        format!(
            "from fastapi import FastAPI\n\napp = FastAPI()\n\n\n@app.get(\"{path}\")\nasync def from_test() -> dict:\n    return {{}}\n"
        )
    };
    let routes_file = test_file("/from-test");
    let conftest_file = test_file("/from-conftest");
    let items_file = test_file("/from-items-test");
    let (_dir, repo) = write_repo(&[
        ("app/main.py", APP_MAIN),
        ("tests/test_routes.py", &routes_file),
        ("app/conftest.py", &conftest_file),
        ("app/items_test.py", &items_file),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 2);
    let test_paths: Vec<&str> = discovery
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        test_paths,
        [
            "app/conftest.py",
            "app/items_test.py",
            "tests/test_routes.py"
        ]
    );

    let included = FastApiAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover with tests");
    assert_eq!(included.routes.len(), 5);
    assert!(
        included
            .exclusions
            .iter()
            .all(|exclusion| !exclusion.is_test_code())
    );
}

#[test]
fn comments_strings_and_docstrings_do_not_create_routes() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()

# @app.get("/commented")
DOC = """
@app.get("/docstring")
async def fake() -> dict:
    return {}
"""


@app.get("/real")
async def real() -> dict:
    text = '@app.post("/string")'
    return {"text": text}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    let routes: Vec<&str> = discovery.routes.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(routes, ["/real"]);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn dedupes_canonical_route_spellings() {
    let source = r#"from fastapi import FastAPI, APIRouter

app = FastAPI()
router = APIRouter()


@app.get("/runs/{run_id}")
async def by_id(run_id: int) -> dict:
    return {}


@router.get("/runs/{other_id}")
async def by_other(other_id: int) -> dict:
    return {}


app.include_router(router)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    assert_eq!(discovery.routes[0].path, "/runs/{run_id}");
}

#[test]
fn route_order_is_deterministic() {
    let source = r#"from fastapi import FastAPI, APIRouter

app = FastAPI()
router = APIRouter(prefix="/z")


@router.post("/b")
async def zeb() -> dict:
    return {}


@app.get("/a")
async def first() -> dict:
    return {}


@router.get("/b")
async def zeb_get() -> dict:
    return {}


app.include_router(router)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    let pairs: Vec<(Method, &str)> = discovery
        .routes
        .iter()
        .map(|route| (route.method, route.path.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            (Method::Post, "/z/b"),
            (Method::Get, "/a"),
            (Method::Get, "/z/b")
        ]
    );
    let again = discover(&repo, &[]);
    assert_eq!(again.routes, discovery.routes);
}

#[test]
fn anchor_rules_integration_uses_python_language() {
    let rules = AnchorRules::new(
        |code| FastApiAdapter.status_symbols(code),
        FastApiAdapter.implicit_ok_markers(),
    );
    let snippet = "@router.get(\"/items/{item_id}\", status_code=status.HTTP_200_OK)\nasync def read_item(item_id: int) -> dict:\n    return {}\n";
    assert!(rules.matches_in(
        ElementKind::Operation,
        &AnchorTarget::operation("GET", "/items/{item_id}"),
        snippet,
        AnchorLanguage::Python,
    ));
    assert!(rules.matches_in(
        ElementKind::StatusCode,
        &AnchorTarget::status_code(200),
        snippet,
        AnchorLanguage::Python,
    ));
    assert!(!rules.matches_in(
        ElementKind::Operation,
        &AnchorTarget::operation("POST", "/items/{item_id}"),
        snippet,
        AnchorLanguage::Python,
    ));
    assert!(!rules.matches_in(
        ElementKind::StatusCode,
        &AnchorTarget::status_code(404),
        snippet,
        AnchorLanguage::Python,
    ));
    assert!(rules.matches_in(
        ElementKind::StatusCode,
        &AnchorTarget::status_code(200),
        "return JSONResponse(content={})",
        AnchorLanguage::Python,
    ));
}

#[test]
fn crlf_sources_produce_matching_citations() {
    let source = "from fastapi import FastAPI\r\n\r\napp = FastAPI()\r\n\r\n\r\n@app.get(\"/crlf\")\r\nasync def crlf() -> dict:\r\n    return {}\r\n";
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn include_globs_scope_files() {
    let (_dir, repo) = write_repo(&[
        ("app/api/main.py", APP_MAIN),
        ("app/other/main.py", APP_MAIN),
    ]);
    let includes = [GlobPattern::new("app/api/**")];
    let discovery = discover(&repo, &includes);
    assert_eq!(discovery.routes.len(), 2);
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.handler_citation.file == "app/api/main.py")
    );
}

#[test]
fn app_title_and_version_are_discovered_from_fastapi_constructor() {
    let source = r#"from fastapi import FastAPI

app = FastAPI(title="Poocha API", version="0.5.0")


@app.get("/")
async def root() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("proxy/app.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title.as_deref(), Some("Poocha API"));
    assert_eq!(discovery.version.as_deref(), Some("0.5.0"));
}

#[test]
fn app_version_and_title_resolve_through_unique_constants() {
    let init = "__version__ = \"0.5.0\"\n";
    let settings = r#"class Settings:
    TITLE = "Poocha API"


settings = Settings()
"#;
    let main = r#"from fastapi import FastAPI

from app import __version__
from app.config import settings

app = FastAPI(title=settings.TITLE, version=__version__)
"#;
    let (_dir, repo) = write_repo(&[
        ("app/__init__.py", init),
        ("app/config.py", settings),
        ("app/main.py", main),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title.as_deref(), Some("Poocha API"));
    assert_eq!(discovery.version.as_deref(), Some("0.5.0"));
}

#[test]
fn ambiguous_app_metadata_constants_stay_unresolved() {
    let main = r#"from fastapi import FastAPI

app = FastAPI(title=APP_TITLE, version=__version__)
"#;
    let (_dir, repo) = write_repo(&[
        ("app/main.py", main),
        ("app/a.py", "APP_TITLE = \"One\"\n__version__ = \"1.0.0\"\n"),
        ("app/b.py", "APP_TITLE = \"Two\"\n__version__ = \"2.0.0\"\n"),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title, None);
    assert_eq!(discovery.version, None);
}

#[test]
fn dotted_fastapi_constructor_metadata_is_discovered() {
    let source = r#"import fastapi

app: fastapi.FastAPI = fastapi.FastAPI(title="Dotted API", version="2.0.0")
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title.as_deref(), Some("Dotted API"));
    assert_eq!(discovery.version.as_deref(), Some("2.0.0"));
}

#[test]
fn include_in_schema_false_decorator_is_excluded() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.get("/")
async def root() -> dict:
    return {}


@app.get("/hidden", include_in_schema=False)
async def hidden() -> dict:
    return {}


@app.get("/shown", include_in_schema=True)
async def shown() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/", "/shown"], "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/hidden");
    assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
}

#[test]
fn include_router_include_in_schema_false_hides_child_routes() {
    let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(prefix="/items")
app.include_router(router, include_in_schema=False)


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/items/{item_id}");
    assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
}

#[test]
fn api_router_include_in_schema_false_hides_its_routes() {
    let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(include_in_schema=False)
app.include_router(router)


@router.get("/internal")
async def internal() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/internal");
    assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
}

#[test]
fn add_api_route_include_in_schema_false_is_excluded() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()


def internal_endpoint() -> dict:
    return {}


app.add_api_route("/internal", internal_endpoint, methods=["GET", "POST"], include_in_schema=False)
app.add_api_route("/visible", internal_endpoint, include_in_schema=True)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    find_exclusion(&discovery, Method::Get, "/internal");
    find_exclusion(&discovery, Method::Post, "/internal");
    assert_eq!(
        discovery
            .exclusions
            .iter()
            .find(|exclusion| exclusion.path == "/internal")
            .expect("internal exclusion")
            .reason,
        REASON_HIDDEN_FROM_SCHEMA
    );
    assert!(
        !discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.path == "/visible"),
        "visible add_api_route registrations are not reported: {:?}",
        discovery.exclusions
    );
}

#[test]
fn app_metadata_resolves_static_fstrings() {
    let source = r#"from fastapi import FastAPI

NAME = "Poocha"
MAJOR = "0"
MINOR = "5"

app = FastAPI(title=f"{NAME} API", version=f"{MAJOR}.{MINOR}.0")
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title.as_deref(), Some("Poocha API"));
    assert_eq!(discovery.version.as_deref(), Some("0.5.0"));
}

#[test]
fn dynamic_app_metadata_is_dropped() {
    let source = r#"import os
from fastapi import FastAPI

app = FastAPI(title=os.environ.get("TITLE"), version=compute_version())
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title, None);
    assert_eq!(discovery.version, None);
}

#[test]
fn blank_app_metadata_is_dropped() {
    let source = r#"from fastapi import FastAPI

app = FastAPI(title="", version=None)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title, None);
    assert_eq!(discovery.version, None);
}

#[test]
fn disagreeing_app_metadata_declarations_cancel() {
    let source = r#"from fastapi import FastAPI

app = FastAPI(title="One", version="1.0.0")
other = FastAPI(title="Two", version="2.0.0")
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title, None);
    assert_eq!(discovery.version, None);
}

#[test]
fn factory_local_fastapi_metadata_is_discovered() {
    let source = r#"from fastapi import FastAPI


def create_app() -> FastAPI:
    app = FastAPI(title="Factory API", version="3.0.0")
    return app
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.title.as_deref(), Some("Factory API"));
    assert_eq!(discovery.version.as_deref(), Some("3.0.0"));
}

#[test]
fn fastapi_include_in_schema_false_hides_routes() {
    let source = r#"from fastapi import FastAPI

app = FastAPI(include_in_schema=False)


@app.get("/hidden")
async def hidden() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/hidden");
    assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
}

#[test]
fn add_route_include_in_schema_false_is_excluded() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()


def endpoint() -> dict:
    return {}


app.add_route("/internal", endpoint, include_in_schema=False)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/internal");
    assert_eq!(exclusion.reason, REASON_HIDDEN_FROM_SCHEMA);
}

#[test]
fn visible_add_route_registrations_create_no_exclusions() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()
other = object()


def handler() -> dict:
    return {}


app.add_api_route(make_path(), handler)
other.add_route("/not-a-router", handler)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.exclusions.is_empty(),
        "visible registrations must not be reported: {:?}",
        discovery.exclusions
    );
}

#[test]
fn visible_mount_wins_over_hidden_mount_of_the_same_router() {
    let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter()

app.include_router(router)
app.include_router(router, include_in_schema=False)


@router.get("/items")
async def items() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    find_route(&discovery, Method::Get, "/items");
    assert!(
        !discovery
            .exclusions
            .iter()
            .any(|exclusion| exclusion.path == "/items"),
        "a visible mount keeps the route: {:?}",
        discovery.exclusions
    );
}
