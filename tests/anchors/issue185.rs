//! Issue #185: `register-route` must accept ordinary route declarations from
//! frameworks without an adapter, and still refuse spans that do not declare
//! the route.

use crate::harness::BIN;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::io::citation_reader::{anchor_language, operation_anchor_matches_in};
use tempfile::tempdir;

fn anchors(file: &str, text: &str, method: &str, path: &str) -> bool {
    operation_anchor_matches_in(text, method, path, anchor_language(Path::new(file)))
}

/// The issue's table: each row declares `GET /nodes`.
const DECLARATIONS: [(&str, &str); 13] = [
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
    (
        "Node.php",
        "#[Route(\"/nodes\", methods: [\"GET\"])]\npublic function list() {}",
    ),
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
        ("routes.rb", "get '/nodes', to: 'nodes#index'"),
        ("routes.rb", "get \"/nodes\" => \"nodes#index\""),
        ("routes.rb", "match('/nodes', to: 'nodes#index', via: :get)"),
        ("routes.rb", "get \"/nodes\", \\\n  to: \"nodes#index\""),
        ("Node.java", "@GetMapping(path = \"/nodes\", name = \"x\")"),
        (
            "Node.java",
            "@Mapping(value = \"/nodes\", method = {HttpMethod.GET})",
        ),
        ("Node.php", "#[Get(\"/nodes\")]"),
        // A list of paths declares each of them.
        ("Node.java", "@GetMapping({\"/nodes\", \"/nodes/\"})"),
        ("Node.java", "@GetMapping({\"/all\", \"/nodes\",})"),
        (
            "Node.java",
            "@RequestMapping(value = {\"/nodes\"}, method = GET)",
        ),
        (
            "Node.java",
            "@RequestMapping(path = {\"/nodes\"}, method = {RequestMethod.GET})",
        ),
        (
            "Node.kt",
            "@GetMapping(value = [\"/nodes\"], produces = [\"application/json\"])\nfun list() = x",
        ),
        ("Node.kt", "@GetMapping([\"/nodes\", \"/nodes/\"])"),
        ("Node.php", "#[Http\\Get(\"/nodes\")]"),
        // A receiver, with a sign that the call declares a route.
        ("Routes.kt", "app.get(\"/nodes\") { listNodes() }"),
        ("app.rb", "app.get \"/nodes\" do |request|"),
        ("app.rb", "app.get(\"/nodes\", to: list)"),
        ("web.php", "$router->get('/nodes', 'NodeController@index');"),
        ("main.ml", "Dream.get \"/nodes\" (fun _ -> list ())"),
        ("Node.java", "@Micronaut.Get(\"/nodes\")"),
        ("server.dart", "@Route.get('/nodes')\nResponse list() {}"),
        (
            "Routes.kt",
            "if (enabled) {\n  app.get(\"/nodes\") { list() }\n}",
        ),
        // Gleam segment-list pattern arms.
        ("main.gleam", "Get, [\"nodes\"] -> list_nodes()"),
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
        // A list that is computed, or is not the path.
        ("Node.java", "@GetMapping({\"/nodes\" + SUFFIX})"),
        ("Node.java", "@GetMapping({PREFIX + \"/nodes\"})"),
        ("Node.java", "@GetMapping({BASE, \"/nodes\"})"),
        ("Node.java", "@GetMapping({\"/other\", \"/nodes/x\"})"),
        ("Node.java", "@PostMapping({\"/nodes\"})"),
        ("Node.kt", "@GetMapping(produces = [\"/nodes\"])"),
        (
            "Node.kt",
            "@GetMapping(\"/other\", produces = [\"/nodes\"])",
        ),
        ("Node.kt", "get(listOf(\"/nodes\"))"),
        ("Node.kt", "client.get([\"/nodes\"])"),
        // The declaration only appears inside a string.
        ("Routes.kt", "log(\"get(\\\"/nodes\\\")\")"),
        // The method or path is somewhere else.
        ("urls.py", "path(\"/nodes\", views.list_nodes)"),
        // Python takes `methods=[...]`, not any call that names a method.
        ("client.py", "client.open(\"/nodes\", method=\"GET\")"),
        ("client.py", "requests.get(\"/nodes\")"),
        // A client call.
        ("Node.java", "NodeList n = client.get(\"/nodes\");"),
        ("Node.java", "Object n = cache.get(\"/nodes\");"),
        ("Node.java", "client.get(\"/nodes\");"),
        ("Node.java", "client.<Node>get(\"/nodes\");"),
        ("Node.java", "return client.get(\"/nodes\").body();"),
        ("Node.java", "var request = new HttpGet(\"/nodes\");"),
        ("app.rb", "response = HTTP.get(\"/nodes\")"),
        ("app.rb", "response = get \"/nodes\""),
        ("app.rb", "HTTP.get \"/nodes\""),
        ("app.rb", "HTTP&.get(\"/nodes\")"),
        ("app.rb", "@client.get(\"/nodes\")"),
        ("web.php", "$client->get(\"/nodes\");"),
        ("client.erl", "httpc:get(\"/nodes\")."),
        ("client.ex", "conn |> get(\"/nodes\")"),
        ("client.clj", "(http/get \"/nodes\")"),
        ("Client.kt", "all(listOf(client.get(\"/nodes\")))"),
        ("Client.kt", "this@Sync.client.get(\"/nodes\")"),
        ("client.swift", "if client.get(\"/nodes\") {"),
        ("client.lua", "while cache.get(\"/nodes\") do"),
        // A path label after an argument without one.
        (
            "app.rb",
            "client.post(\"/x\", get(\"/login\", path = \"/nodes\"))",
        ),
        ("Routes.kt", "get(\"/login\", path = \"/nodes\")"),
        ("app.py", "@app.get(\"/login\", path=\"/nodes\")"),
        // A method that is computed.
        ("Routes.kt", "route(\"/nodes\", method: !get)"),
        ("Routes.kt", "route(\"/nodes\", method: post || get)"),
        (
            "Routes.kt",
            "route(\"/nodes\", method = if (x) post else get)",
        ),
        ("app.py", "@app.route(\"/nodes\", methods=not 'GET')"),
        (
            "app.py",
            "@app.route(\"/nodes\", methods=[\"GET\"] if x else [\"POST\"])",
        ),
        ("app.rb", "match(\"/nodes\", via: [:get, :post] - [:get])"),
        // A path that goes on after a line continuation.
        ("app.rb", "get \"/nodes\" \\\n  \"/deep\""),
        ("app.rb", "get \"/nodes\" \\"),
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
