use super::super::*;
use super::*;
use std::path::Path;

#[test]
fn detect_finds_fastapi_markers() {
    let (_dir, empty) = write_repo(&[("README.md", "nothing here")]);
    assert!(!FastApiAdapter.detect(&empty));

    let (_dir, requirements) = write_repo(&[("requirements.txt", "fastapi==0.115\nuvicorn\n")]);
    assert!(FastApiAdapter.detect(&requirements));

    let (_dir, pyproject) = write_repo(&[(
        "backend/pyproject.toml",
        "[project]\ndependencies = [\"fastapi>=0.110\"]\n",
    )]);
    assert!(FastApiAdapter.detect(&pyproject));

    let (_dir, imports) = write_repo(&[(
        "app/main.py",
        "from fastapi import FastAPI\napp = FastAPI()\n",
    )]);
    assert!(FastApiAdapter.detect(&imports));

    let (_dir, decorators) = write_repo(&[(
        "app/routes.py",
        "from .deps import APIRouter\nrouter = APIRouter()\n",
    )]);
    assert!(FastApiAdapter.detect(&decorators));

    // A bare `@router.get(...)` decorator (no fastapi import in the file)
    // still identifies a FastAPI router module.
    let (_dir, bare) = write_repo(&[(
        "app/items.py",
        "from .deps import router\n\n\n@router.get(\"/items\")\nasync def items() -> dict:\n    return {}\n",
    )]);
    assert!(FastApiAdapter.detect(&bare));

    // A Flask blueprint's `@bp.get(...)` is not a FastAPI marker.
    let (_dir, flask) = write_repo(&[(
        "app/views.py",
        "from flask import Blueprint\nbp = Blueprint(\"bp\", __name__)\n\n\n@bp.get(\"/items\")\ndef items():\n    return {}\n",
    )]);
    assert!(!FastApiAdapter.detect(&flask));

    let (_dir, unrelated) =
        write_repo(&[("app/main.py", "import flask\napp = flask.Flask(__name__)\n")]);
    assert!(!FastApiAdapter.detect(&unrelated));

    // Non-repository paths never detect.
    assert!(!FastApiAdapter.detect(Path::new("/nonexistent/nasca-fastapi")));
}

#[test]
fn discovers_basic_app_decorators() {
    let (_dir, repo) = write_repo(&[("app/main.py", APP_MAIN)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 2, "{:?}", discovery.routes);
    let get = find_route(&discovery, Method::Get, "/health");
    assert_eq!(get.transport, Transport::Http);
    assert_eq!(
        get.security,
        Some(SecurityHint {
            requires_auth: false
        })
    );
    assert!(get.handler_citation.snippet.contains("async def health("));
    assert!(
        get.operation_citation
            .snippet
            .contains("@app.get(\"/health\")")
    );
    assert!(get.operation_citation.snippet.contains("async def health("));
    let post = find_route(&discovery, Method::Post, "/items");
    assert!(post.handler_citation.snippet.contains("def create_item("));
    assert_all_citations(&repo, &discovery);
}

#[test]
fn router_prefix_composes_with_include_router() {
    let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(prefix="/items")


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}


app.include_router(router)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1);
    let route = find_route(&discovery, Method::Get, "/items/{item_id}");
    // The decorator path is a suffix of the emitted path; the anchor
    // still passes.
    assert!(
        !route
            .operation_citation
            .snippet
            .contains("/items/{item_id}")
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn nested_include_router_prefixes_compose() {
    let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
api = APIRouter(prefix="/v1")
items = APIRouter(prefix="/items")

api.include_router(items)
app.include_router(api, prefix="/api")


@items.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/api/v1/items/{item_id}");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn cross_file_router_imports_resolve() {
    let router = r#"from fastapi import APIRouter

router = APIRouter(prefix="/items")


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
    let main = r#"from fastapi import FastAPI

from app.routers.items import router as items_router

app = FastAPI()
app.include_router(items_router, prefix="/api")
"#;
    let (_dir, repo) = write_repo(&[
        ("app/main.py", main),
        ("app/routers/__init__.py", ""),
        ("app/routers/items.py", router),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/api/items/{item_id}");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn re_exported_router_resolves_through_package_init() {
    let items = r#"from fastapi import APIRouter

router = APIRouter(prefix="/items")


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
    let package = "from app.api.routes.items import router\n";
    let main = r#"from fastapi import FastAPI

from app.api import router

app = FastAPI()
app.include_router(router, prefix="/api")
"#;
    let (_dir, repo) = write_repo(&[
        ("app/main.py", main),
        ("app/api/__init__.py", package),
        ("app/api/routes/__init__.py", ""),
        ("app/api/routes/items.py", items),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/api/items/{item_id}");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn same_named_module_and_package_prefer_the_package() {
    // `app/routers/items.py` and `app/routers/items/__init__.py` share the
    // module name `app.routers.items`; Python imports the package first.
    let module_file = r#"from fastapi import APIRouter

router = APIRouter(prefix="/from-module")


@router.get("/x")
async def from_module() -> dict:
    return {}
"#;
    let package_file = r#"from fastapi import APIRouter

router = APIRouter(prefix="/from-package")


@router.get("/y")
async def from_package() -> dict:
    return {}
"#;
    let main = r#"from fastapi import FastAPI

from app.routers.items import router

app = FastAPI()
app.include_router(router)
"#;
    let (_dir, repo) = write_repo(&[
        ("app/main.py", main),
        ("app/routers/__init__.py", ""),
        ("app/routers/items.py", module_file),
        ("app/routers/items/__init__.py", package_file),
    ]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/from-package/y"], "{:?}", discovery.routes);
}

#[test]
fn unresolved_router_import_is_excluded() {
    let source = r#"from fastapi import APIRouter

from app.missing import router


@router.get("/items")
async def read_items() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/routes.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(
        &discovery,
        Method::Get,
        &join_route_paths(UNRESOLVED_ROUTER_PATH, "/items"),
    );
    assert_eq!(exclusion.reason, REASON_ROUTER_UNRESOLVED);
}

#[test]
fn dynamic_include_prefix_is_excluded_at_known_prefix() {
    let source = r#"from fastapi import APIRouter, FastAPI

app = FastAPI()
router = APIRouter(prefix="/items")
settings = object()

app.include_router(router, prefix=settings.api_prefix)


@router.get("/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let expected = "/items/<router-prefix-unresolved>/{item_id}";
    let exclusion = find_exclusion(&discovery, Method::Get, expected);
    assert_eq!(exclusion.reason, REASON_ROUTER_PREFIX_UNRESOLVED);
}

#[test]
fn unique_static_constant_resolves_as_prefix() {
    let source = r#"from fastapi import APIRouter, FastAPI

API_V1_STR = "/api/v1"

app = FastAPI()
router = APIRouter()


@router.get("/items")
async def read_items() -> dict:
    return {}


app.include_router(router, prefix=API_V1_STR)
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    find_route(&discovery, Method::Get, "/api/v1/items");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn ambiguous_constant_prefix_stays_dynamic() {
    let source = r#"from fastapi import APIRouter, FastAPI

PREFIX = "/api"
app = FastAPI()
router = APIRouter()

app.include_router(router, prefix=PREFIX)


@router.get("/items")
async def read_items() -> dict:
    return {}
"#;
    let other = "PREFIX = \"/v2\"\n";
    let (_dir, repo) = write_repo(&[("app/main.py", source), ("app/other.py", other)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    find_exclusion(&discovery, Method::Get, "/<router-prefix-unresolved>/items");
}

#[test]
fn path_parameter_pattern_is_recorded_as_constraint() {
    let source = r#"from fastapi import FastAPI, Path

app = FastAPI()


@app.get("/users/{user_id}")
async def read_user(user_id: str = Path(..., pattern="^[0-9a-f]{8}$")) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    let route = find_route(&discovery, Method::Get, "/users/{user_id}");
    assert_eq!(
        route.path_constraints.get("user_id").map(String::as_str),
        Some("^[0-9a-f]{8}$")
    );
}

#[test]
fn api_route_expands_static_methods() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.api_route("/items", methods=["GET", "POST", "DELETE"])
async def items() -> dict:
    return {}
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
            (Method::Get, "/items"),
            (Method::Post, "/items"),
            (Method::Delete, "/items")
        ]
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn stacked_decorators_emit_each_method() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()


@app.get("/items")
@app.post("/items")
async def items() -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    let methods: Vec<Method> = discovery.routes.iter().map(|route| route.method).collect();
    assert_eq!(methods, [Method::Get, Method::Post]);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn path_template_forms_normalize_and_record_constraints() {
    let source = r#"from fastapi import FastAPI, APIRouter

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get("/items/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}


@router.get("/files/{path:path}")
async def read_file(path: str) -> dict:
    return {}


@router.get("/numbers/{value:\d+}")
async def read_number(value: int) -> dict:
    return {}


@router.get("/wild/{*rest}")
async def read_wild() -> dict:
    return {}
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
            (Method::Get, "/items/{item_id}"),
            (Method::Get, "/files/{path:path}"),
            (Method::Get, r"/numbers/{value:\d+}"),
        ]
    );
    let path = find_route(&discovery, Method::Get, "/files/{path:path}");
    assert_eq!(
        path.path_constraints.get("path").map(String::as_str),
        Some("path")
    );
    let number = find_route(&discovery, Method::Get, r"/numbers/{value:\d+}");
    assert_eq!(
        number.path_constraints.get("value").map(String::as_str),
        Some(r"\d+")
    );
    let wild = find_exclusion(&discovery, Method::Get, "/wild/{*rest}");
    assert_eq!(wild.reason, REASON_UNSUPPORTED_PATH_TEMPLATE);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn websocket_routes_are_excluded() {
    let source = r#"from fastapi import FastAPI, WebSocket

app = FastAPI()


@app.websocket("/ws")
async def websocket_endpoint(websocket: WebSocket) -> None:
    await websocket.accept()
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, "/ws");
    assert_eq!(exclusion.reason, REASON_WEBSOCKET_ROUTE);
}

#[test]
fn dynamic_decorator_path_is_excluded() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()
BASE = "/items"


@app.get(BASE + "/{item_id}")
async def read_item(item_id: int) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn oversized_prefix_truncates_on_a_char_boundary() {
    // 510 ASCII bytes then `é` (2 bytes): the 512-byte cap falls inside
    // the `é`, so the prefix must be cut back to 511 bytes, not panic.
    let long_prefix = format!("/{}{}", "a".repeat(510), "é");
    assert_eq!(long_prefix.len(), 513);
    assert!(!long_prefix.is_char_boundary(MAX_PREFIX_BYTES));
    let source = format!(
        "from fastapi import APIRouter, FastAPI\n\napp = FastAPI()\nbig = APIRouter(prefix=\"{long_prefix}\")\nchild = APIRouter()\nbig.include_router(child)\napp.include_router(big)\n\n\n@child.get(\"/x\")\nasync def x() -> dict:\n    return {{}}\n"
    );
    let (_dir, repo) = write_repo(&[("app/main.py", &source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let truncated = "/".to_owned() + &"a".repeat(510);
    let expected = format!("{truncated}{UNRESOLVED_PREFIX_SEGMENT}/x");
    let exclusion = find_exclusion(&discovery, Method::Get, &expected);
    assert_eq!(exclusion.reason, REASON_ROUTER_PREFIX_UNRESOLVED);
}

#[test]
fn fstring_route_paths_resolve_through_module_constants() {
    let source = r#"from fastapi import APIRouter, FastAPI

API_PREFIX = "/api/v1"

app = FastAPI()
router = APIRouter()
app.include_router(router)


@router.get(f"{API_PREFIX}/health")
async def health() -> dict:
    return {}


@router.get(f"{API_PREFIX}/projects/{{project_id}}")
async def project(project_id: str) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 2, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/api/v1/health");
    // `{{project_id}}` unescapes to a path parameter, not an interpolation.
    find_route(&discovery, Method::Get, "/api/v1/projects/{project_id}");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn ambiguous_fstring_constant_stays_dynamic() {
    let source = r#"from fastapi import FastAPI

API_PREFIX = "/api/v1"
app = FastAPI()


@app.get(f"{API_PREFIX}/items")
async def items() -> dict:
    return {}
"#;
    let other = "API_PREFIX = \"/v2\"\n";
    let (_dir, repo) = write_repo(&[("app/main.py", source), ("app/other.py", other)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn fstring_handler_parameter_stays_dynamic_even_with_same_named_constant() {
    let source = r#"from fastapi import FastAPI

app = FastAPI()
item_id = "/constant"


@app.get(f"/items/{item_id}")
async def read_item(item_id: str) -> dict:
    return {}
"#;
    let (_dir, repo) = write_repo(&[("app/main.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(exclusion.reason, REASON_DYNAMIC_URL);
}

#[test]
fn factory_returned_app_resolves_include_owner_and_keeps_other_routers_out_of_root() {
    let app = r#"from fastapi import FastAPI

API_PREFIX = "/api/v1"


def create_app() -> FastAPI:
    app = FastAPI()

    @app.get(f"{API_PREFIX}/health")
    def health() -> dict:
        return {}

    return app
"#;
    let dashboard = r#"from fastapi import APIRouter

router = APIRouter()


@router.api_route("/", methods=["GET", "HEAD"])
def dashboard() -> dict:
    return {}


@router.api_route("/{path:path}", methods=["GET", "HEAD"])
def spa(path: str) -> dict:
    return {}
"#;
    let unmounted = r#"from fastapi import APIRouter

router = APIRouter()


@router.get("/leak")
async def leak() -> dict:
    return {}
"#;
    let main = r#"from app.api.app import create_app
from app.api.dashboard import router as dashboard_router

app = create_app()
app.include_router(dashboard_router)
"#;
    let (_dir, repo) = write_repo(&[
        ("app/api/__init__.py", ""),
        ("app/api/app.py", app),
        ("app/api/dashboard.py", dashboard),
        ("app/api/main.py", main),
        ("app/api/unmounted.py", unmounted),
    ]);
    let discovery = discover(&repo, &[]);
    let pairs: Vec<(Method, &str)> = discovery
        .routes
        .iter()
        .map(|route| (route.method, route.path.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            (Method::Get, "/api/v1/health"),
            (Method::Get, "/"),
            (Method::Head, "/"),
            (Method::Get, "/{path:path}"),
            (Method::Head, "/{path:path}"),
        ],
        "{:?}",
        discovery.routes
    );
    // The unmounted router is reported, never emitted at the root.
    let exclusion = find_exclusion(
        &discovery,
        Method::Get,
        &join_route_paths(UNRESOLVED_PREFIX_SEGMENT, "/leak"),
    );
    assert_eq!(exclusion.reason, REASON_ROUTER_PREFIX_UNRESOLVED);
    assert!(
        !discovery.routes.iter().any(|route| route.path == "/leak"),
        "unmounted router leaked at the root: {:?}",
        discovery.routes
    );
    assert_all_citations(&repo, &discovery);
}
