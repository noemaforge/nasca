//! `register-route` and standalone citation verification for Gleam, Next.js
//! App Router, and Django route declarations.

use crate::harness::BIN;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::io::citation_reader::{anchor_language, operation_anchor_matches_in};
use tempfile::tempdir;

fn anchors(file: &str, text: &str, method: &str, path: &str) -> bool {
    operation_anchor_matches_in(text, method, path, anchor_language(Path::new(file)))
}

fn nasca(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir(dir)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", dir)
        .output()
        .expect("spawn nasca")
}

fn register(
    dir: &Path,
    method: &str,
    path: &str,
    file: &str,
    start: usize,
    end: usize,
    snippet: &str,
) -> Output {
    nasca(
        dir,
        &[
            "register-route",
            "--method",
            method,
            "--path",
            path,
            "--file",
            file,
            "--start-line",
            &start.to_string(),
            "--end-line",
            &end.to_string(),
            "--snippet",
            snippet,
        ],
    )
}

fn verify_spec_with_route(
    dir: &Path,
    method: &str,
    path: &str,
    file: &str,
    op_lines: (usize, usize),
    resp_file: &str,
    resp_line: usize,
) -> Output {
    let (start, end) = op_lines;
    let op_key = format!("{method} {}", path.replace('~', "~0").replace('/', "~1"));
    let method_lower = method.to_ascii_lowercase();
    let spec = format!(
        "openapi: \"3.1.0\"\ninfo:\n  title: Test\n  version: \"1.0.0\"\npaths:\n  \"{path}\":\n    {method_lower}:\n      responses:\n        \"200\":\n          description: OK\n"
    );
    let evidence = serde_json::json!({
        "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
        "format_version": "1.0",
        "openapi": "3.1.0",
        "elements": {
            format!("/paths/{op_key}"): {
                "evidence": "cited",
                "citation": {
                    "file": file,
                    "start_line": start,
                    "end_line": end
                }
            },
            format!("/paths/{op_key}/responses/200"): {
                "evidence": "cited",
                "citation": {
                    "file": resp_file,
                    "start_line": resp_line,
                    "end_line": resp_line
                }
            }
        }
    });
    fs::write(dir.join("openapi.yaml"), spec).expect("spec");
    fs::write(
        dir.join("evidence.json"),
        serde_json::to_string_pretty(&evidence).expect("json"),
    )
    .expect("evidence");
    nasca(
        dir,
        &[
            "verify",
            "--spec",
            "openapi.yaml",
            "--evidence",
            "evidence.json",
            "--strict",
        ],
    )
}

#[test]
fn gleam_segment_pattern_arms_anchor_and_reject_near_misses() {
    assert!(anchors(
        "router.gleam",
        "Get, [\"nodes\"] -> list_nodes()",
        "GET",
        "/nodes"
    ));
    assert!(anchors(
        "router.gleam",
        "http.Get, [\"nodes\", id] -> get_node(id)",
        "GET",
        "/nodes/{id}"
    ));
    assert!(anchors(
        "router.gleam",
        "[\"nodes\"], Post -> create_node()",
        "POST",
        "/nodes"
    ));
    assert!(anchors("router.gleam", "Get, [] -> home()", "GET", "/"));
    // Near misses refused.
    assert!(!anchors(
        "router.gleam",
        "Post, [\"nodes\"] -> create_node()",
        "GET",
        "/nodes"
    ));
    assert!(!anchors(
        "router.gleam",
        "Get, [\"nodes\"] list_nodes()",
        "GET",
        "/nodes"
    ));
    assert!(!anchors(
        "router.gleam",
        "Get, [\"nodes\", id] -> get_node(id)",
        "GET",
        "/nodes"
    ));
    assert!(!anchors(
        "router.gleam",
        "Get, [\"nodes\", \"extra\"] -> f()",
        "GET",
        "/nodes/{id}"
    ));
    assert!(!anchors(
        "router.gleam",
        "Get, [\"nodes\", ..rest] -> f(rest)",
        "GET",
        "/nodes/{id}"
    ));
    assert!(!anchors(
        "router.gleam",
        "Get, [\"nodes\" <> suffix] -> f()",
        "GET",
        "/nodes"
    ));
    // Lowercase Gleam variable is a wildcard, not the GET method; Java/C# spellings rejected.
    assert!(!anchors(
        "router.gleam",
        "get, [\"nodes\"] -> handle_all()",
        "GET",
        "/nodes"
    ));
    assert!(!anchors(
        "router.gleam",
        "HttpGet, [\"nodes\"] -> handle()",
        "GET",
        "/nodes"
    ));

    let dir = tempdir().expect("tempdir");
    let source = "pub fn handle(req) {\n  case req.method, path_segments(req) {\n    http.Get, [\"nodes\", id] -> respond(200, id)\n  }\n}\n";
    fs::write(dir.path().join("router.gleam"), source).expect("write gleam");
    assert!(nasca(dir.path(), &["init"]).status.success());
    let out = register(
        dir.path(),
        "GET",
        "/nodes/{id}",
        "router.gleam",
        3,
        3,
        "    http.Get, [\"nodes\", id] -> respond(200, id)",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let verify = verify_spec_with_route(
        dir.path(),
        "GET",
        "/nodes/{id}",
        "router.gleam",
        (3, 3),
        "router.gleam",
        3,
    );
    assert!(
        verify.status.success(),
        "{}{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
}

#[test]
fn nextjs_app_router_exports_anchor_via_file_path_and_fail_closed() {
    let dir = tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("app/nodes")).expect("mkdir");
    fs::create_dir_all(dir.path().join("src/app/api/nodes/[id]")).expect("mkdir");
    fs::create_dir_all(dir.path().join("app/(marketing)/about")).expect("mkdir");

    let nodes_src = "export async function GET(req: Request) {\n  return Response.json({ ok: true }, { status: 200 });\n}\nexport const POST = async () => new Response(null, { status: 200 });\nexport { GET as helper };\nfunction PUT() {}\n";
    fs::write(dir.path().join("app/nodes/route.ts"), nodes_src).expect("nodes");

    let id_src =
        "const del = async () => new Response(null, { status: 200 });\nexport { del as DELETE };\n";
    fs::write(dir.path().join("src/app/api/nodes/[id]/route.ts"), id_src).expect("id");

    let group_src =
        "export const GET: () => Response = () => Response.json({}, { status: 200 });\n";
    fs::write(
        dir.path().join("app/(marketing)/about/route.tsx"),
        group_src,
    )
    .expect("group");

    assert!(nasca(dir.path(), &["init"]).status.success());

    // Refused cases: re-export alias `GET as helper`, non-exported `PUT`, wrong directory, wrong method.
    // Check refusals BEFORE registering `GET /nodes` (or on unused methods) so we observe `anchorMismatch`.
    let alias_refused = register(
        dir.path(),
        "GET",
        "/nodes",
        "app/nodes/route.ts",
        5,
        5,
        "export { GET as helper };",
    );
    assert!(
        String::from_utf8_lossy(&alias_refused.stderr).contains("anchorMismatch"),
        "alias stderr: {}",
        String::from_utf8_lossy(&alias_refused.stderr)
    );

    let non_export = register(
        dir.path(),
        "PUT",
        "/nodes",
        "app/nodes/route.ts",
        6,
        6,
        "function PUT() {}",
    );
    assert!(
        String::from_utf8_lossy(&non_export.stderr).contains("anchorMismatch"),
        "non_export stderr: {}",
        String::from_utf8_lossy(&non_export.stderr)
    );

    let wrong_path = register(
        dir.path(),
        "GET",
        "/other",
        "app/nodes/route.ts",
        1,
        3,
        "export async function GET(req: Request) {\n  return Response.json({ ok: true }, { status: 200 });\n}",
    );
    assert!(
        String::from_utf8_lossy(&wrong_path.stderr).contains("anchorMismatch"),
        "wrong_path stderr: {}",
        String::from_utf8_lossy(&wrong_path.stderr)
    );

    let wrong_method = register(
        dir.path(),
        "PATCH",
        "/nodes",
        "app/nodes/route.ts",
        1,
        3,
        "export async function GET(req: Request) {\n  return Response.json({ ok: true }, { status: 200 });\n}",
    );
    assert!(
        String::from_utf8_lossy(&wrong_method.stderr).contains("anchorMismatch"),
        "wrong_method stderr: {}",
        String::from_utf8_lossy(&wrong_method.stderr)
    );

    // Accepted cases.
    let get_nodes = register(
        dir.path(),
        "GET",
        "/nodes",
        "app/nodes/route.ts",
        1,
        3,
        "export async function GET(req: Request) {\n  return Response.json({ ok: true }, { status: 200 });\n}",
    );
    assert!(
        get_nodes.status.success(),
        "{}",
        String::from_utf8_lossy(&get_nodes.stderr)
    );
    let post_nodes = register(
        dir.path(),
        "POST",
        "/nodes",
        "app/nodes/route.ts",
        4,
        4,
        "export const POST = async () => new Response(null, { status: 200 });",
    );
    assert!(
        post_nodes.status.success(),
        "{}",
        String::from_utf8_lossy(&post_nodes.stderr)
    );
    let del_id = register(
        dir.path(),
        "DELETE",
        "/api/nodes/{id}",
        "src/app/api/nodes/[id]/route.ts",
        2,
        2,
        "export { del as DELETE };",
    );
    assert!(
        del_id.status.success(),
        "{}",
        String::from_utf8_lossy(&del_id.stderr)
    );
    let get_group = register(
        dir.path(),
        "GET",
        "/about",
        "app/(marketing)/about/route.tsx",
        1,
        1,
        group_src.trim_end(),
    );
    assert!(
        get_group.status.success(),
        "{}",
        String::from_utf8_lossy(&get_group.stderr)
    );

    // Standalone verify matches.
    let verify = verify_spec_with_route(
        dir.path(),
        "DELETE",
        "/api/nodes/{id}",
        "src/app/api/nodes/[id]/route.ts",
        (2, 2),
        "src/app/api/nodes/[id]/route.ts",
        1,
    );
    assert!(
        verify.status.success(),
        "{}{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
}

#[test]
fn django_inline_and_urls_to_views_anchor_and_fail_closed() {
    // Span-only check: inline require_GET anchors, bare views.list_nodes stays refused.
    assert!(anchors(
        "urls.py",
        "path(\"nodes/\", require_GET(views.list_nodes))",
        "GET",
        "/nodes"
    ));
    assert!(anchors(
        "urls.py",
        "path(\"nodes/\", require_http_methods([\"POST\"])(views.create_node))",
        "POST",
        "/nodes"
    ));
    assert!(!anchors(
        "urls.py",
        "path(\"nodes/\", views.list_nodes)",
        "GET",
        "/nodes"
    ));

    let dir = tempdir().expect("tempdir");
    let views_src = "\
@require_GET
def list_nodes(request):
    return HttpResponse(status=200)

@require_http_methods([\"POST\"])
def create_node(request):
    return HttpResponse(status=200)

@api_view([\"GET\", \"PATCH\"])
def patch_node(request, id):
    return Response(status=200)

class NodeView(View):
    def get(self, request, id):
        return HttpResponse(status=200)
    async def post(self, request):
        return HttpResponse(status=200)

def undecorated(request):
    return HttpResponse(status=200)
";
    let urls_src = "\
from django.urls import path
from . import views

urlpatterns = [
    path(\"nodes/\", views.list_nodes),
    path(\"nodes/create/\", views.create_node),
    path(\"nodes/<int:id>/patch/\", views.patch_node),
    path(\"nodes/<int:id>/\", views.NodeView.as_view()),
    path(\"nodes/bare/\", views.undecorated),
    path(\"nodes/missing/\", views.does_not_exist),
    path(\"nodes/inline/\", require_GET(views.undecorated)),
]
";
    fs::write(dir.path().join("views.py"), views_src).expect("views");
    fs::write(dir.path().join("urls.py"), urls_src).expect("urls");
    assert!(nasca(dir.path(), &["init"]).status.success());

    let url_lines: Vec<&str> = urls_src.lines().collect();
    let reg_line = |method: &str, path: &str, line: usize| {
        register(
            dir.path(),
            method,
            path,
            "urls.py",
            line,
            line,
            url_lines[line - 1],
        )
    };

    for (method, path, line) in [
        ("GET", "/nodes", 5),
        ("POST", "/nodes/create", 6),
        ("PATCH", "/nodes/{id}/patch", 7),
        ("GET", "/nodes/{id}", 8),
        ("GET", "/nodes/inline", 11),
    ] {
        let out = reg_line(method, path, line);
        assert!(
            out.status.success(),
            "{method} {path}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Refused: wrong method, undecorated view, missing view.
    for (method, path, line) in [
        ("POST", "/nodes", 5),
        ("DELETE", "/nodes/{id}", 8),
        ("GET", "/nodes/bare", 9),
        ("GET", "/nodes/missing", 10),
    ] {
        let out = reg_line(method, path, line);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("anchorMismatch"),
            "{method} {path} should fail: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Standalone verify resolves urls.py -> views.py too.
    let verify = verify_spec_with_route(
        dir.path(),
        "GET",
        "/nodes/{id}",
        "urls.py",
        (8, 8),
        "views.py",
        15,
    );
    assert!(
        verify.status.success(),
        "{}{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
}

#[test]
fn review_remediation_regressions_fail_closed_and_accept_valid_forms() {
    // 1. Django inline: reject arbitrary callees, unapplied wrappers, nested calls, member calls.
    assert!(!anchors(
        "urls.py",
        "path(\"nodes/\", exclude_methods([\"GET\"])(views.u))",
        "GET",
        "/nodes"
    ));
    assert!(!anchors(
        "urls.py",
        "path(\"nodes/\", require_http_methods([\"GET\"]))",
        "GET",
        "/nodes"
    ));
    assert!(!anchors(
        "urls.py",
        "path(\"other/\", wrap(path(\"nodes/\", require_GET(views.u))))",
        "GET",
        "/nodes"
    ));
    assert!(!anchors(
        "urls.py",
        "router.path(\"nodes/\", require_GET(views.u))",
        "GET",
        "/nodes"
    ));
    // Raw-string prefix and trailing slash + multi-converter normalization.
    assert!(anchors(
        "urls.py",
        "re_path(r\"^nodes/$\", require_GET(views.u))",
        "GET",
        "/nodes"
    ));
    assert!(anchors(
        "urls.py",
        "path(\"nodes/\", require_GET(views.u))",
        "GET",
        "/nodes/"
    ));
    assert_eq!(
        nasca::core::route_anchor::normalize_django_path("users/<str:a>-<str:b>/"),
        "/users/{a}-{b}"
    );

    // 2. Next.js: reject route.test.ts, route.d.ts, obj.export, uninitialized let, namespace inner line.
    assert_eq!(
        nasca::core::route_anchor::nextjs_route_path_from_file("app/nodes/route.test.ts"),
        None
    );
    assert_eq!(
        nasca::core::route_anchor::nextjs_route_path_from_file("app/nodes/route.d.ts"),
        None
    );
    assert_eq!(
        nasca::core::route_anchor::nextjs_route_path_from_file("app/(a)(b)/nodes/route.ts"),
        Some("/(a)(b)/nodes".to_owned())
    );
    let n_dir = tempdir().expect("tempdir");
    fs::create_dir_all(n_dir.path().join("app/nodes")).expect("mkdir");
    let ns_src = "\
namespace Internal {
  export async function GET() { return new Response(null, { status: 200 }); }
}
obj.export
function POST() {}
export let PUT: () => Response; x = 1;
export { h as DELETE, };
";
    fs::write(n_dir.path().join("app/nodes/route.ts"), ns_src).expect("write");
    assert!(nasca(n_dir.path(), &["init"]).status.success());
    let n_lines: Vec<&str> = ns_src.lines().collect();
    for (method, start, end) in [("GET", 2, 2), ("POST", 4, 5), ("PUT", 6, 6)] {
        let snippet = n_lines[start - 1..end].join("\n");
        let out = register(
            n_dir.path(),
            method,
            "/nodes",
            "app/nodes/route.ts",
            start,
            end,
            &snippet,
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("anchorMismatch"),
            "Next.js {method} should fail: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let del_ok = register(
        n_dir.path(),
        "DELETE",
        "/nodes/",
        "app/nodes/route.ts",
        7,
        7,
        n_lines[6],
    );
    assert!(
        del_ok.status.success(),
        "trailing comma & slash DELETE failed: {}",
        String::from_utf8_lossy(&del_ok.stderr)
    );

    // 3. Django urls.py -> views.py: docstrings, nested defs, as_view(http_method_names), trailing decorator expr.
    let d_dir = tempdir().expect("tempdir");
    let views_src = "\
\"\"\"
@require_GET
def spoofed(request):
    return None
\"\"\"

class RestrictedView(View):
    def get(self, request):
        return HttpResponse(status=200)
    def post(self, request):
        def delete(inner):
            return None
        return HttpResponse(status=200)

@require_http_methods([\"GET\"]) if False else identity
def conditional_dec(request):
    return HttpResponse(status=200)
";
    let urls_src = "\
from django.urls import path
from . import views

urlpatterns = [
    path(\"spoofed/\", views.spoofed),
    path(\"restricted/\", views.RestrictedView.as_view(http_method_names=[\"get\"])),
    path(\"cond/\", views.conditional_dec),
]
";
    fs::write(d_dir.path().join("views.py"), views_src).expect("views");
    fs::write(d_dir.path().join("urls.py"), urls_src).expect("urls");
    assert!(nasca(d_dir.path(), &["init"]).status.success());
    let u_lines: Vec<&str> = urls_src.lines().collect();
    for (method, path, line) in [
        ("GET", "/spoofed", 5),
        ("POST", "/restricted", 6),
        ("DELETE", "/restricted", 6),
        ("GET", "/cond", 7),
    ] {
        let out = register(
            d_dir.path(),
            method,
            path,
            "urls.py",
            line,
            line,
            u_lines[line - 1],
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("anchorMismatch"),
            "Django {method} {path} should fail: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let restricted_get = register(
        d_dir.path(),
        "GET",
        "/restricted",
        "urls.py",
        6,
        6,
        u_lines[5],
    );
    assert!(
        restricted_get.status.success(),
        "Django restricted GET should succeed: {}",
        String::from_utf8_lossy(&restricted_get.stderr)
    );
}
