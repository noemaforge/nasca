//! Issue #185: `register-route` must accept ordinary route declarations from
//! frameworks without an adapter, and still refuse spans that do not declare
//! the route.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::io::citation_reader::{anchor_language, operation_anchor_matches_in};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

fn anchors(file: &str, text: &str, method: &str, path: &str) -> bool {
    operation_anchor_matches_in(text, method, path, anchor_language(Path::new(file)))
}

/// The issue's table: each row declares `GET /nodes`.
const DECLARATIONS: [(&str, &str); 12] = [
    ("flask.py", "@app.get(\"/nodes\")"),
    (
        "flask.py",
        "@app.route(\"/nodes\", methods=[\"GET\"])\ndef list_nodes():\n    return []",
    ),
    (
        "Node.java",
        "@GetMapping(\"/nodes\")\npublic NodeList listNodes() {\n}",
    ),
    (
        "Node.java",
        "@RequestMapping(value = \"/nodes\", method = RequestMethod.GET)",
    ),
    ("routes.rb", "get \"/nodes\", to: \"nodes#index\""),
    ("router.ex", "get \"/nodes\", NodeController, :index"),
    ("routes.erl", "{\"/nodes\", node_handler, [get]}"),
    ("main.zig", "router.get(\"/nodes\", listNodes, .{});"),
    ("Program.cs", "app.MapGet(\"/nodes\", () => ListNodes());"),
    ("Routes.kt", "get(\"/nodes\") { listNodes() }"),
    (
        "web.php",
        "Route::get(\"/nodes\", [NodeController::class, \"index\"]);",
    ),
    ("node.blood", "@http.get(path: \"/nodes\")"),
];

#[test]
fn ordinary_declarations_anchor_their_own_route_only() {
    for (file, text) in DECLARATIONS {
        assert!(anchors(file, text, "GET", "/nodes"), "{file}: {text}");
        assert!(!anchors(file, text, "POST", "/nodes"), "{file}: {text}");
        assert!(!anchors(file, text, "GET", "/node"), "{file}: {text}");
        assert!(!anchors(file, text, "GET", "/nodes/{id}"), "{file}: {text}");
    }
}

#[test]
fn more_spellings_anchor() {
    for (file, text) in [
        ("Node.cs", "[HttpGet(\"/nodes\")]"),
        (
            "Node.java",
            "@GetMapping(produces = \"text/plain\", value = \"/nodes\")",
        ),
        (
            "Node.java",
            "@RequestMapping(method = {RequestMethod.POST, RequestMethod.GET}, path = \"/nodes\")",
        ),
        (
            "routes.rb",
            "match('/nodes', to: 'nodes#index', via: [:get, :post])",
        ),
        ("app.rb", "get '/nodes' do"),
    ] {
        assert!(anchors(file, text, "GET", "/nodes"), "{file}: {text}");
    }
}

#[test]
fn spans_that_do_not_declare_the_route_are_refused() {
    for (file, text) in [
        // The path of one declaration and the method of another.
        (
            "routes.rb",
            "get \"/other\", to: \"a#b\"\npost \"/nodes\", to: \"c#d\"",
        ),
        ("Node.java", "@PostMapping(\"/nodes\")\nNodeList get() {}"),
        // A handler named after a method.
        ("main.zig", "router.post(\"/nodes\", get);"),
        ("main.zig", "router.add(\"/nodes\", get);"),
        ("main.zig", "router.add(\"/nodes\", Handler.get);"),
        // A longer name, a longer path, a computed path.
        ("Routes.kt", "getNodes(\"/nodes\")"),
        ("Routes.kt", "get(\"/nodes\" + suffix)"),
        ("Routes.kt", "get(prefix + \"/nodes\")"),
        ("Program.cs", "app.MapGet($\"/nodes\", ListNodes);"),
        // The declaration only appears inside a string.
        ("Routes.kt", "log(\"get(\\\"/nodes\\\")\")"),
        // The method or path is somewhere else.
        ("urls.py", "path(\"/nodes\", views.list_nodes)"),
        ("main.gleam", "Get, [\"nodes\"] -> list_nodes()"),
        // Python takes `methods=[...]`, not any call that names a method.
        ("client.py", "client.open(\"/nodes\", method=\"GET\")"),
        ("client.py", "requests.get(\"/nodes\")"),
    ] {
        assert!(!anchors(file, text, "GET", "/nodes"), "{file}: {text}");
    }
}

fn nasca(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir(dir)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", dir)
        .output()
        .expect("spawn nasca")
}

#[test]
fn register_route_accepts_the_issue_example_and_refuses_a_comment() {
    let dir = tempdir().expect("tempdir");
    let source =
        "@GetMapping(\"/nodes\")\npublic NodeList listNodes() {\n}\n// @GetMapping(\"/old\")\n";
    fs::write(dir.path().join("NodeController.java"), source).expect("source");
    assert!(nasca(dir.path(), &["init"]).status.success());
    let lines: Vec<&str> = source.lines().collect();
    let register = |path: &str, start: usize, end: usize| {
        nasca(
            dir.path(),
            &[
                "register-route",
                "--method",
                "GET",
                "--path",
                path,
                "--file",
                "NodeController.java",
                "--start-line",
                &start.to_string(),
                "--end-line",
                &end.to_string(),
                "--snippet",
                &lines[start - 1..end].join("\n"),
            ],
        )
    };
    let output = register("/nodes", 1, 3);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = register("/old", 4, 4);
    assert!(String::from_utf8_lossy(&output.stderr).contains("anchorMismatch"));
}
