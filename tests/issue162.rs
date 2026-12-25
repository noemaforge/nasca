//! Issue #162: a parameter is anchored by the key that the code reads, not by
//! the variable that holds the value.

use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::core::evidence::ElementKind;
use nasca::core::fragment::ParameterLocation::{self, Cookie, Header, Path as InPath, Query};
use nasca::io::citation_reader::{AnchorRules, AnchorTarget, anchor_language};

/// Whether `text`, in a file with this extension, anchors `name`.
fn anchors(extension: &str, location: ParameterLocation, text: &str, name: &str) -> bool {
    let language = anchor_language(Path::new(&format!("a.{extension}")));
    AnchorRules::empty().matches_in(
        ElementKind::Param,
        &AnchorTarget::parameter(name, location),
        text,
        language,
    )
}

type Case = (&'static str, ParameterLocation, &'static str);

/// Collects every wrong answer, so that one run shows them all.
fn check(cases: &[Case], name: &str, expected: bool) {
    let wrong: Vec<_> = cases
        .iter()
        .filter(|(extension, location, text)| anchors(extension, *location, text, name) != expected)
        .map(|(extension, _, text)| format!("{extension}: {text}"))
        .collect();
    assert!(
        wrong.is_empty(),
        "`{name}` should {}anchor:\n{}",
        if expected { "" } else { "not " },
        wrong.join("\n")
    );
}

/// The code reads `max` into a variable called `limit`.
const RENAMED: &[Case] = &[
    (
        "rs",
        Query,
        "let limit = q\n    .split('&')\n    .find_map(|kv| kv.strip_prefix(\"max=\"));",
    ),
    (
        "rs",
        Query,
        "async fn f(Query(params): Query<HashMap<String, String>>) {\n    let limit = params.get(\"max\").cloned();\n}",
    ),
    (
        "rs",
        Header,
        "fn f(headers: HeaderMap) { let limit = headers.get(\"max\"); }",
    ),
    (
        "rs",
        Query,
        "fn f(Query(q): Query<HashMap<String, String>>) { if let Some(limit) = q.get(\"max\") { go(limit) } }",
    ),
    ("go", Query, "limit := r.URL.Query().Get(\"max\")"),
    ("go", Query, "q := r.URL.Query()\nlimit := q.Get(\"max\")"),
    (
        "go",
        Query,
        "limit, err := strconv.Atoi(r.URL.Query().Get(\"max\"))",
    ),
    ("go", Query, "limit := c.Query(\"max\")"),
    ("go", Query, "limit := c.DefaultQuery(\"max\", \"5\")"),
    ("go", InPath, "limit := r.PathValue(\"max\")"),
    ("go", InPath, "limit := chi.URLParam(r, \"max\")"),
    ("go", InPath, "limit := mux.Vars(r)[\"max\"]"),
    ("go", Header, "limit := r.Header.Get(\"max\")"),
    ("ts", Query, "const limit = Number(req.query.max);"),
    ("ts", Query, "const { max: limit } = req.query;"),
    (
        "ts",
        Query,
        "const { max: limit = 5, ...rest } = req.query;",
    ),
    ("ts", Query, "const limit = req.query[\"max\"];"),
    ("ts", Query, "const limit = req.query.max ? 1 : 2"),
    ("ts", Query, "const limit: string = req.query.max"),
    ("ts", Header, "const limit = req.get(\"max\");"),
    ("ts", Cookie, "const limit = req.cookies.max;"),
    ("ts", Query, "list(@Query(\"max\") limit: number) {}"),
    (
        "py",
        Query,
        "def f(limit: int = Query(5, alias=\"max\")):\n    pass",
    ),
    ("py", Query, "limit = request.args.get(\"max\")"),
    (
        "py",
        Query,
        "limit = int(request.args.get(\n    \"max\",\n    5,\n))",
    ),
    (
        "py",
        Query,
        "if (limit := request.args.get(\"max\")):\n    pass",
    ),
    ("java", Query, "String limit = req.getParameter(\"max\");"),
    (
        "java",
        Query,
        "List<N> f(@RequestParam(\"max\") int limit) {",
    ),
    (
        "java",
        Query,
        "List<N> f(@RequestParam(name = \"max\", required = false) @Size(min = 5) int limit) {",
    ),
    (
        "java",
        Query,
        "f(@RequestParam(\"max\") Map<String, Integer> limit, int b) {",
    ),
    (
        "kt",
        Query,
        "val limit = call.request.queryParameters[\"max\"]",
    ),
    ("kt", Query, "fun f(@RequestParam(\"max\") limit: Int) {}"),
    ("cs", Query, "string limit = Request.Query[\"max\"];"),
    ("cs", Query, "Get([FromQuery(Name = \"max\")] int limit) {}"),
    ("rb", Query, "limit = params[:max]"),
    ("rb", Query, "limit = params.fetch(:max, 5)"),
    ("php", Query, "$limit = $_GET[\"max\"];"),
    ("php", Query, "$limit = $request->query('max');"),
    ("php", Query, "$limit = $request->query->get('max');"),
    (
        "php",
        Query,
        "function f(#[MapQueryParameter(name: 'max')] int $limit) {}",
    ),
    // One for each framework that the documentation names.
    ("go", Query, "limit := c.QueryParam(\"max\")"),
    ("go", Query, "limit := c.Query(\"max\", \"5\")"),
    ("go", InPath, "limit := c.Param(\"max\")"),
    ("go", InPath, "limit := c.Params(\"max\")"),
    ("go", Header, "limit := c.GetHeader(\"max\")"),
    ("go", InPath, "vars := mux.Vars(r)\nlimit := vars[\"max\"]"),
    ("ts", InPath, "const limit = req.params.max;"),
    ("ts", InPath, "f(@Param(\"max\") limit: string) {}"),
    ("ts", Header, "const limit = req.headers[\"max\"];"),
    ("ts", Query, "const limit = url.searchParams.get(\"max\");"),
    (
        "ts",
        Query,
        "const limit = (req.query.max as string) ?? \"5\";",
    ),
    ("py", Query, "limit = request.GET.get(\"max\")"),
    ("py", Query, "limit = request.GET[\"max\"]"),
    ("py", Query, "limit = request.query_params.get(\"max\")"),
    ("py", Header, "limit = request.headers[\"max\"]"),
    (
        "py",
        Query,
        "def f(limit: Annotated[int, Query(alias=\"max\")] = 5): pass",
    ),
    (
        "py",
        Query,
        "def f(\n    limit: Annotated[int | None, Query(alias=\"max\")] = None,\n): pass",
    ),
    ("java", InPath, "N f(@PathVariable(\"max\") Long limit) {"),
    (
        "java",
        Header,
        "N f(@RequestHeader(\"max\") String limit) {",
    ),
    (
        "java",
        Query,
        "N f(@QueryParam(\"max\") @DefaultValue(\"5\") int limit) {",
    ),
    (
        "java",
        Query,
        "int limit = Integer.parseInt(request.getParameter(\"max\"));",
    ),
    ("kt", InPath, "val limit = call.parameters[\"max\"]"),
    (
        "kt",
        InPath,
        "val limit = call.parameters[\"max\"]!!.toInt()",
    ),
    (
        "kt",
        Query,
        "val limit = call.request.queryParameters[\"max\"]?.toIntOrNull() ?: 5",
    ),
    (
        "cs",
        InPath,
        "Get([FromRoute(Name = \"max\")] int limit) {}",
    ),
    (
        "cs",
        Header,
        "var limit = Request.Headers[\"max\"].ToString();",
    ),
    ("cs", Query, "var limit = context.Request.Query[\"max\"];"),
    ("php", Query, "$limit = $request->input('max', 5);"),
    ("php", InPath, "$limit = $request->route('max');"),
    (
        "php",
        Query,
        "$limit = isset($_GET['max']) ? $_GET['max'] : 5;",
    ),
    ("php", Query, "$limit = $_GET['max'] ?? 5;"),
    ("rb", Query, "limit = params.require(:max)"),
    ("rb", Query, "limit = (params[:max] || 5).to_i"),
    ("rb", Query, "limit = params[\"max\"].to_i"),
    ("rb", Header, "limit = request.headers[\"max\"]"),
    // Continuation lines.
    ("ts", Query, "const limit = req\n  .query\n  .max"),
    ("rb", Query, "limit = params\n  .fetch(:max)"),
    ("py", Query, "limit = \\\n    request.args.get('max')"),
    // Other spellings of the key.
    (
        "java",
        Query,
        "f(@RequestParam(value = \"max\") int limit) {",
    ),
    ("py", Cookie, "limit = request.cookies['max']"),
    ("ts", Query, "const { 'max': limit } = req.query;"),
    ("ts", Query, "const { max: limit } = req.query as Q;"),
    ("ts", Query, "const { max: limit } = req.query || {};"),
    ("ts", Query, "const limit = req.query?.[\"max\"];"),
    (
        "rs",
        Query,
        "fn f(Query(q): Query<HashMap<String, String>>) { let limit = q.get(r\"max\"); }",
    ),
    ("py", Query, "limit = request.GET.get(r\"max\")"),
    ("php", Query, "$limit = request()->query('max');"),
    ("php", Query, "$limit = $request->query->getInt('max');"),
    ("kt", Query, "val limit = call.queryParameters[\"max\"]"),
    ("rs", Header, "let limit = req.headers().get(\"max\");"),
    ("rs", Header, "let limit = req.headers().get(r\"max\");"),
    (
        "java",
        Query,
        "String limit = request.getQueryString(\"max\");",
    ),
    // Lists and declarations.
    ("rb", Query, "limit, b = params[:max], 1"),
    ("go", Query, "var limit string = r.URL.Query().Get(\"max\")"),
    (
        "go",
        Query,
        "var (\n\tlimit string = r.URL.Query().Get(\"max\")\n)",
    ),
    (
        "go",
        Query,
        "if limit := r.URL.Query().Get(\"max\"); limit != \"\" {\n\tgo(limit)\n}",
    ),
    (
        "rs",
        Query,
        "let limit = if ok { q.strip_prefix(\"max=\") } else { None };",
    ),
    (
        "rs",
        Query,
        "let limit = if ok { None } else { q.strip_prefix(\"max=\") };",
    ),
    (
        "cs",
        Query,
        "Get([FromQuery(Name = \"max\"), Range(1, 5)] int limit) {}",
    ),
    (
        "cs",
        Query,
        "Get([Range(1, 5), FromQuery(Name = \"max\")] int limit) {}",
    ),
    (
        "cs",
        Query,
        "[FromQuery(Name = \"max\")]\npublic int limit { get; set; }",
    ),
];

#[test]
fn the_variable_does_not_anchor_a_parameter() {
    check(RENAMED, "limit", false);
}

#[test]
fn the_key_that_is_read_does() {
    check(RENAMED, "max", true);
}

#[test]
fn a_name_the_code_does_not_have_does_not() {
    check(RENAMED, "zzz", false);
}

/// Correct ports: `limit` is the parameter.
const CORRECT: &[Case] = &[
    // A helper that is not known, beside a lookup that is.
    (
        "go",
        Query,
        "limit := queryInt(r, \"limit\", 20)\nmax := r.URL.Query().Get(\"max\")",
    ),
    (
        "go",
        Query,
        "limit := queryInt(r, \"limit\", r.URL.Query().Get(\"max\"))",
    ),
    ("go", Query, "limit := r.URL.Query().Get(\"limit\")"),
    // A typed extractor or argument names the parameter itself.
    (
        "rs",
        Query,
        "async fn f(Query(ListParams { limit, max }): Query<ListParams>) {}",
    ),
    ("rs", Query, "struct P { limit: u32, max: u32 }"),
    (
        "py",
        Query,
        "def f(limit: int = 5, page: int = Query(1, alias=\"max\")):\n    pass",
    ),
    (
        "py",
        Query,
        "def f(limit: int, max = request.args.get(\"max\")): pass",
    ),
    (
        "java",
        Query,
        "f(@RequestParam int limit, @RequestParam(\"max\") int m) {",
    ),
    // The end of a line ends a statement.
    ("go", Query, "limit := 5\nn := r.URL.Query().Get(\"max\")"),
    (
        "ts",
        Query,
        "const limit = parse(req)\nconst n = req.query.max",
    ),
    (
        "py",
        Query,
        "limit = parse(request)\nn = request.args.get(\"max\")",
    ),
    ("rb", Query, "limit = parse(self)\nn = params[:max]"),
    (
        "ts",
        Query,
        "xs.map(v => {\n  const limit = v.a\n  const n = req.query.max\n})",
    ),
    // The head of a statement is not bound to its body.
    (
        "go",
        Query,
        "for _, limit := range limits {\n\tn := r.URL.Query().Get(\"max\")\n}",
    ),
    (
        "rs",
        Query,
        "fn f(Query(q): Query<HashMap<String, String>>) { if let Some(limit) = take() { q.get(\"max\"); } }",
    ),
    (
        "py",
        Query,
        "for limit in xs:\n    n = request.args.get(\"max\")",
    ),
    // Comparisons, compound assignments and other colons bind nothing.
    ("ts", Query, "if (limit == req.query.max) { }"),
    ("ts", Query, "limit += req.query.max;"),
    ("ts", Query, "limit ??= req.query.max;"),
    ("rb", Query, "limit ||= params[:max]"),
    ("ts", Query, "const n = ok ? limit : req.query.max;"),
    ("ts", Query, "switch (x) { case limit: n = req.query.max; }"),
    ("py", Query, "if limit: n = request.args.get(\"max\")"),
    ("py", Query, "limit = limit or request.args.get(\"max\")"),
    (
        "py",
        Query,
        "limit: int = limit or request.args.get(\"max\")",
    ),
    // A handler that is only passed the parameter.
    (
        "php",
        Query,
        "foreach ($a as $limit => $v) { $n = $_GET['max']; }",
    ),
    // A map that is not the request.
    ("go", Query, "limit := cache.Get(\"max\")"),
    ("ts", Query, "const limit = cache.get(\"max\");"),
    ("ts", Query, "const limit = req.query.toString();"),
    // A cookie is not a query parameter.
    ("ts", Query, "const limit = req.cookies.max;"),
    // A regex literal, also before text that is not ASCII.
    (
        "ts",
        Query,
        "const { query } = req;\nconst limit = String(query.limit).split(/,/);\nconst page = Number(req.query.page);",
    ),
    (
        "tsx",
        Query,
        "const limit = searchParams.limit;\nconst on = <b>{limit}</b>是/否;",
    ),
    // A line that starts with a prefix is a new statement.
    (
        "rb",
        Query,
        "limit = limit_param\n@items = Item.where(state: params[:state]).limit(limit)",
    ),
    ("rb", Query, "limit = limit_param\n\n@sort = params[:sort]"),
    (
        "ts",
        Query,
        "limit = f()\n@Get() list(@Query(\"max\") n) {}",
    ),
    // A property ends with its body.
    (
        "cs",
        Query,
        "[FromQuery(Name = \"page_size\")]\npublic int PageSize { get; set; }\n\n[FromQuery]\npublic int limit { get; set; }",
    ),
    (
        "cs",
        Query,
        "[FromQuery(Name = \"page_size\")]\npublic int PageSize { get; set; }\npublic int limit { get; set; }",
    ),
    (
        "java",
        Query,
        "@QueryParam(\"max\")\npublic void setMax(int m) { this.m = m; }\npublic void limit(int limit) {}",
    ),
    (
        "cs",
        Query,
        "[FromQuery(Name = \"page_size\")]\npublic int PageSize { get; set; }\n#region paging\npublic int limit { get; set; }",
    ),
    (
        "go",
        Query,
        "var (\n\ta = 1\n\tlimit = getInt(r, limitKey)\n\tsort = r.URL.Query().Get(\"sort\")\n)",
    ),
    (
        "rs",
        Query,
        "fn f(Query(q): Query<HashMap<String, String>>) { if a { return; } let Ok(limit) = b() else { q.get(\"n\"); return }; }",
    ),
    (
        "rs",
        Query,
        "let limit = kv.strip_prefix(LIMIT)?.strip_prefix(\"=\")?;",
    ),
    (
        "ts",
        Query,
        "let limit: Promise<A | { a: string }>\nconst n = req.query.max",
    ),
    (
        "go",
        Query,
        "switch limit := f(); limit {\ncase 1:\n\tn = r.URL.Query().Get(\"max\")\n}",
    ),
    // Go's grouped declaration, Rust's let-else, a span that starts in a list.
    (
        "go",
        Query,
        "var (\n\tlimit = getInt(r, limitKey)\n\tsort = r.URL.Query().Get(\"sort\")\n)",
    ),
    (
        "rs",
        Query,
        "fn f(Query(q): Query<HashMap<String, String>>) { let Ok(mut limit) = a() else { q.get(\"n\"); return }; }",
    ),
    ("py", Query, "    limit,\n    page = Query(1, alias=\"p\"),"),
    (
        "ts",
        Query,
        "let limit: Promise<{ a: string }>\nconst n = req.query.max",
    ),
    (
        "go",
        Query,
        "if v := f(limit); v != \"\" {\n\tn = r.URL.Query().Get(\"max\")\n}",
    ),
    ("py", Query, "limit = lambda r: request.args.get(\"max\")"),
    ("ts", Query, "const o = { limit: a, n: req.query.max };"),
    // Not the request's record, nor the whole of it.
    (
        "ts",
        Query,
        "const q = req.query.filter;\nconst limit = q.max;",
    ),
    (
        "rs",
        Query,
        "fn f(Query(p): Query<Params>) { let limit = p.get(\"max\"); }",
    ),
];

#[test]
fn a_correct_port_keeps_its_anchor() {
    check(CORRECT, "limit", true);
}

#[test]
fn a_key_read_into_an_out_argument_anchors() {
    let text = "Request.Query.TryGetValue(\"max\", out var limit);";
    assert!(anchors("cs", Query, text, "max"));
}

#[test]
fn header_names_ignore_case_only_as_headers() {
    let text = "token := r.Header.Get(\"X-Request-ID\")";
    assert!(anchors("go", Header, text, "x-request-id"));
    let text = "const n = req.query.Max;";
    assert!(!anchors("ts", Query, text, "max"));
}

/// Text that is cut, unbalanced or not ASCII must give an answer, in time.
#[test]
fn broken_text_is_answered() {
    let pieces = [
        "'''b'月",
        "/,/é",
        "</b>是/",
        "r#\"é",
        "(",
        "]",
        "{a,",
        "a<",
        "\n\n",
        "@",
        "?.[",
        "limit = ",
        "req.query",
        "é",
        "\"",
        "`",
        ":max",
        "$é",
        "=",
        "\\\n",
    ];
    for extension in ["rs", "go", "ts", "py", "java", "kt", "cs", "php", "rb"] {
        for first in pieces {
            for second in pieces {
                anchors(extension, Query, &format!("{first}{second}"), "limit");
                anchors(
                    extension,
                    Query,
                    &format!("{first} {second}{first}"),
                    "limit",
                );
            }
            let start = std::time::Instant::now();
            anchors(extension, Query, &first.repeat(4000), "limit");
            assert!(start.elapsed().as_secs() < 5, "{extension}: {first:?}");
        }
    }
}

#[test]
fn a_language_without_known_lookups_keeps_the_older_rule() {
    assert!(anchors(
        "ex",
        Query,
        "limit = conn.params[\"max\"]",
        "limit"
    ));
}

/// `nasca verify` on a contract whose parameter is `name`.
fn verify(name: &str) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::write(root.join("a.go"), "limit := r.URL.Query().Get(\"max\")\n").expect("source");
    let spec = format!(
        "openapi: 3.1.0\ninfo: {{title: t, version: \"1\"}}\npaths:\n  /nodes:\n    get:\n      operationId: x\n      parameters:\n        - {{name: {name}, in: query, required: true, schema: {{type: string}}}}\n      responses:\n        \"200\": {{description: ok}}\n"
    );
    fs::write(root.join("openapi.yaml"), spec).expect("spec");
    fs::write(
        root.join("evidence.json"),
        r#"{"$schema":"https://vimanam.dev/nasca/schemas/evidence-v1.schema.json","openapi":"3.1.0","format_version":"1.1","elements":{"/paths/GET ~1nodes/parameters/0":{"evidence":"cited","citation":{"file":"a.go","start_line":1,"end_line":1}}}}"#,
    )
    .expect("evidence");
    let path = |file: &str| Path::new(root).join(file);
    let output = Command::new(env!("CARGO_BIN_EXE_nasca"))
        .arg("--repo")
        .arg(root)
        .arg("verify")
        .arg("--spec")
        .arg(path("openapi.yaml"))
        .arg("--evidence")
        .arg(path("evidence.json"))
        .arg("--json")
        .output()
        .expect("nasca verify");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("report");
    report["stale"].to_string()
}

#[test]
fn verify_refuses_the_variable_and_accepts_the_key() {
    assert!(
        verify("limit").contains("anchorMismatch"),
        "{}",
        verify("limit")
    );
    assert!(
        !verify("max").contains("anchorMismatch"),
        "{}",
        verify("max")
    );
}
