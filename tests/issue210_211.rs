//! Integration tests for issues #210 (Blood pure `Header` struct literals for
//! `HeaderUse::Set`) and #211 (`const` and config-default header names for
//! `HeaderUse::Read` / `AnchorTarget::ApiKey`).

use std::fs;
use std::path::Path;

use nasca::core::citation::SourceKind;
use nasca::core::evidence::ElementKind;
use nasca::io::citation_reader::{
    AnchorRules, AnchorTarget, Citation, CitationReader, ElementRequest, anchor_language,
    anchor_text_for_span,
};

fn matches_span(ext: &str, kind: ElementKind, target: &AnchorTarget, text: &str) -> bool {
    let path = Path::new("a").with_extension(ext);
    let end = text.lines().count().max(1) as u32;
    let stripped = anchor_text_for_span(&path, text, 1, end);
    AnchorRules::empty().matches_in(kind, target, &stripped, anchor_language(&path))
}

fn verify_in_repo(
    root: &Path,
    file: &str,
    start_line: u32,
    end_line: u32,
    snippet: &str,
    kind: ElementKind,
    target: AnchorTarget,
) -> bool {
    let reader = CitationReader::new(root).expect("citation reader");
    let req = ElementRequest::new(
        "test",
        kind,
        "/test",
        SourceKind::LlmDraft,
        Citation {
            file: file.to_owned(),
            start_line,
            end_line,
            snippet: snippet.to_owned(),
        },
        target,
    );
    reader
        .verify_element_citation(&req, &AnchorRules::empty())
        .is_kept()
}

// ---------------------------------------------------------------------------
// Issue #210: Blood pure `Header { name: "...", value: ... }` struct literals
// ---------------------------------------------------------------------------

#[test]
fn blood_header_struct_literal_anchors_set_in_both_orders_and_qualified_forms() {
    let positives = [
        // Exact repro from keel-blood pkg/wire/error.blood
        r#"headers.push(Header { name: "Retry-After", value: "${retry_seconds(detail_raw)}" })"#,
        // Reversed field order
        r#"Header { value: "1", name: "Retry-After" }"#,
        // Qualified forms
        r#"headers.push(wire.Header { name: "Retry-After", value: "1" })"#,
        r#"headers.push(keel.wire.Header { value: "1", name: "Retry-After" })"#,
        // Multiline without trailing comma (both orders)
        "headers.push(Header {\n    name: \"Retry-After\",\n    value: \"${retry_seconds(detail_raw)}\"\n})",
        "headers.push(Header {\n    value: \"1\",\n    name: \"Retry-After\"\n})",
        // Multiline with trailing comma and extra fields
        "Header {\n    kind: 1,\n    value: \"1\",\n    name: \"Retry-After\",\n}",
        // Compound expression value containing commas
        r#"Header { value: format("{},{}", a, b), name: "Retry-After" }"#,
        // Shadowed `name` inside nested call in value; outer `name` still wins
        r#"Header { value: make(name: "X-Other"), name: "Retry-After" }"#,
    ];

    for text in positives {
        for header_name in ["Retry-After", "retry-after", "RETRY-AFTER"] {
            assert!(
                matches_span(
                    "blood",
                    ElementKind::Header,
                    &AnchorTarget::identifier(header_name),
                    text,
                ),
                "expected {header_name} to match HeaderUse::Set in:\n{text}"
            );
        }
        // Must NEVER leak into HeaderUse::Read / ApiKey!
        assert!(
            !matches_span(
                "blood",
                ElementKind::Security,
                &AnchorTarget::api_key("Retry-After"),
                text,
            ),
            "Header struct literal must NOT anchor ApiKey in:\n{text}"
        );
    }
}

#[test]
fn blood_header_struct_literal_rejects_invalid_and_non_blood_forms() {
    let negatives = [
        // Missing companion `value:`
        r#"Header { name: "Retry-After" }"#,
        // Empty companion `value:`
        r#"Header { name: "Retry-After", value: }"#,
        r#"Header { name: "Retry-After", value: , }"#,
        r#"Header { value: , name: "Retry-After" }"#,
        // Non-Header struct names
        r#"Other { name: "Retry-After", value: "1" }"#,
        r#"OtherHeader { name: "Retry-After", value: "1" }"#,
        // Unbound identifier in `name:` (even when const exists in same span)
        "pub const HDR: str = \"Retry-After\"\nHeader { name: HDR, value: \"1\" }",
        // Nested / shadowed fields outside depth 0
        r#"Header { outer: { name: "Retry-After", value: "1" } }"#,
        r#"Header { name: "Retry-After", outer: { value: "1" } }"#,
        // Missing comma between fields (statement stop emitted between lines)
        "Header {\n    name: \"Retry-After\"\n    value: \"1\"\n}",
        // Comments and string literals
        r#"// Header { name: "Retry-After", value: "1" }"#,
        r#"log("Header { name: \"Retry-After\", value: \"1\" }")"#,
        // Getter inside `value:` must not leak its header name
        r#"Header { name: "X-Other", value: resp.header("Retry-After") }"#,
        // Trailing operators / non-literal key
        r#"Header { name: "Retry-After" + suffix, value: "1" }"#,
    ];

    for text in negatives {
        assert!(
            !matches_span(
                "blood",
                ElementKind::Header,
                &AnchorTarget::identifier("Retry-After"),
                text,
            ),
            "expected Retry-After to be REJECTED for HeaderUse::Set in:\n{text}"
        );
    }

    // Non-Blood languages must NOT accept Blood Header struct literals.
    let blood_literal = r#"Header { name: "Retry-After", value: "1" }"#;
    for ext in [
        "go", "rs", "js", "ts", "py", "java", "kt", "cs", "php", "rb",
    ] {
        assert!(
            !matches_span(
                ext,
                ElementKind::Header,
                &AnchorTarget::identifier("Retry-After"),
                blood_literal,
            ),
            "extension .{ext} must not accept Blood Header struct literal"
        );
    }
}

// ---------------------------------------------------------------------------
// Issue #211: const & config-default header names in HeaderUse::Read / ApiKey
// ---------------------------------------------------------------------------

#[test]
fn go_and_blood_const_and_default_headers_anchor_api_key_in_same_span() {
    let cases = [
        // Go const + direct read
        (
            "go",
            "const defaultPasscodeHeader = \"X-Passcode\"\nkey := r.Header.Get(defaultPasscodeHeader)",
            "X-Passcode",
        ),
        // Go case-insensitive match
        (
            "go",
            "const defaultPasscodeHeader = \"X-Passcode\"\nkey := r.Header.Get(defaultPasscodeHeader)",
            "x-passcode",
        ),
        // Go grouped const + config default + scoped field read
        (
            "go",
            "const (\n\tdefaultPasscodeHeader = \"X-Passcode\"\n)\ng := &Gate{passcodeHeader: cfg.PasscodeHeader}\nif g.passcodeHeader == \"\" {\n\tg.passcodeHeader = defaultPasscodeHeader\n}\nkey := r.Header.Get(g.passcodeHeader)",
            "X-Passcode",
        ),
        // Go var declaration
        (
            "go",
            "var passcodeHeader string = \"X-Passcode\"\nkey := r.Header.Get(passcodeHeader)",
            "X-Passcode",
        ),
        // Go cfg empty check assigning directly to g.passcodeHeader
        (
            "go",
            "const defaultPasscodeHeader = \"X-Passcode\"\nif cfg.PasscodeHeader == \"\" {\n\tg.passcodeHeader = defaultPasscodeHeader\n}\nkey := r.Header.Get(g.passcodeHeader)",
            "X-Passcode",
        ),
        // Blood pub const + if is_empty default + req.header
        (
            "blood",
            "pub const DEFAULT_PASSCODE_HEADER: str = \"X-Passcode\"\nlet passcode_header = if config.passcode_header.is_empty() { DEFAULT_PASSCODE_HEADER.clone() } else { config.passcode_header.clone() }\nlet k = req.header(passcode_header) ?? \"\"",
            "X-Passcode",
        ),
        // Blood qualified const
        (
            "blood",
            "pub const CLOUDFLARE_CLIENT_HEADER: str = \"CF-Connecting-IP\"\nlet ip = req.header(keel.gate.CLOUDFLARE_CLIENT_HEADER) ?? \"\"",
            "CF-Connecting-IP",
        ),
        // Rust const
        (
            "rs",
            "const PASSCODE_HEADER: &str = \"X-Passcode\";\nlet key = headers.get(PASSCODE_HEADER);",
            "X-Passcode",
        ),
        // JS/TS const
        (
            "ts",
            "const PASSCODE_HEADER = \"X-Passcode\";\nconst key = req.headers.get(PASSCODE_HEADER);",
            "X-Passcode",
        ),
        // Python UPPER_CASE constant
        (
            "py",
            "PASSCODE_HEADER = \"X-Passcode\"\nkey = request.headers.get(PASSCODE_HEADER)",
            "X-Passcode",
        ),
        // Java final String
        (
            "java",
            "static final String PASSCODE_HEADER = \"X-Passcode\";\nString key = request.getHeader(PASSCODE_HEADER);",
            "X-Passcode",
        ),
        // Kotlin const val
        (
            "kt",
            "const val PASSCODE_HEADER = \"X-Passcode\"\nval key = call.request.header(PASSCODE_HEADER)",
            "X-Passcode",
        ),
        // C# const string
        (
            "cs",
            "const string PasscodeHeader = \"X-Passcode\";\nvar key = Request.Headers[PasscodeHeader];",
            "X-Passcode",
        ),
        // PHP const
        (
            "php",
            "const PASSCODE_HEADER = 'X-Passcode';\n$key = $request->header(PASSCODE_HEADER);",
            "X-Passcode",
        ),
        // Ruby constant
        (
            "rb",
            "PASSCODE_HEADER = \"X-Passcode\"\nkey = request.headers[PASSCODE_HEADER]",
            "X-Passcode",
        ),
    ];

    for (ext, text, header) in cases {
        assert!(
            matches_span(
                ext,
                ElementKind::Security,
                &AnchorTarget::api_key(header),
                text,
            ),
            "expected {ext} to anchor ApiKey({header}) in:\n{text}"
        );
    }
}

#[test]
fn const_header_resolution_fails_closed_on_ambiguity_cycles_and_misuse() {
    let negatives = [
        // Ambiguous duplicate constants
        (
            "go",
            "const H = \"X-One\"\nconst H = \"X-Two\"\nkey := r.Header.Get(H)",
            "X-One",
        ),
        (
            "go",
            "const H = \"X-One\"\nconst H = \"X-Two\"\nkey := r.Header.Get(H)",
            "X-Two",
        ),
        // Ambiguous config defaults
        (
            "go",
            "const d1 = \"X-One\"\nconst d2 = \"X-Two\"\nif a == \"\" { g.hdr = d1 }\nif b == \"\" { g.hdr = d2 }\nkey := r.Header.Get(g.hdr)",
            "X-One",
        ),
        // Explicitly bound config override conflicts with default
        (
            "go",
            "const defaultPasscodeHeader = \"X-Passcode\"\nconst PasscodeHeader = \"X-Other\"\ng.passcodeHeader = cfg.PasscodeHeader\nif g.passcodeHeader == \"\" { g.passcodeHeader = defaultPasscodeHeader }\nkey := r.Header.Get(g.passcodeHeader)",
            "X-Passcode",
        ),
        // Self-cycle and 2-cycle aliases
        ("go", "const A = A\nkey := r.Header.Get(A)", "A"),
        (
            "go",
            "const A = B\nconst B = A\nkey := r.Header.Get(A)",
            "X-Passcode",
        ),
        (
            "blood",
            "pub const A: str = B\npub const B: str = A\nlet k = req.header(A)",
            "X-Passcode",
        ),
        // Unbound variable
        (
            "go",
            "key := r.Header.Get(passcodeHeader)",
            "passcodeHeader",
        ),
        ("blood", "let k = req.header(passcode_header)", "X-Passcode"),
        // Runtime expressions must never become constants
        (
            "go",
            "var hdr = os.Getenv(\"PASSCODE_HEADER\")\nkey := r.Header.Get(hdr)",
            "PASSCODE_HEADER",
        ),
        (
            "blood",
            "let hdr = std.sys.Env.var(\"X-Passcode\") ?? \"\"\nlet k = req.header(hdr)",
            "X-Passcode",
        ),
        // Method call in key slot
        (
            "go",
            "const passcodeHeader = \"X-Passcode\"\nkey := r.Header.Get(g.passcodeHeader())",
            "X-Passcode",
        ),
        // Compound expression in key slot
        (
            "blood",
            "pub const H: str = \"X-Passcode\"\nlet k = req.header(H + \"-v2\")",
            "X-Passcode",
        ),
        // Foreign request
        (
            "go",
            "const defaultPasscodeHeader = \"X-Passcode\"\nkey := resp.Header.Get(defaultPasscodeHeader)",
            "X-Passcode",
        ),
        (
            "blood",
            "pub const DEFAULT_PASSCODE_HEADER: str = \"X-Passcode\"\nlet k = resp.req.header(DEFAULT_PASSCODE_HEADER)",
            "X-Passcode",
        ),
        // Response setter
        (
            "go",
            "const defaultPasscodeHeader = \"X-Passcode\"\nw.Header().Set(defaultPasscodeHeader, \"1\")",
            "X-Passcode",
        ),
        (
            "blood",
            "pub const DEFAULT_PASSCODE_HEADER: str = \"X-Passcode\"\nres.with_header(DEFAULT_PASSCODE_HEADER, \"1\")",
            "X-Passcode",
        ),
        // Commented-out constant
        (
            "go",
            "// const defaultPasscodeHeader = \"X-Passcode\"\nkey := r.Header.Get(defaultPasscodeHeader)",
            "X-Passcode",
        ),
    ];

    for (ext, text, header) in negatives {
        assert!(
            !matches_span(
                ext,
                ElementKind::Security,
                &AnchorTarget::api_key(header),
                text,
            ),
            "expected {ext} to REJECT ApiKey({header}) in:\n{text}"
        );
    }
}

#[test]
fn citation_reader_resolves_go_same_package_and_cross_package_and_ignores_test_files() {
    let repo = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(repo.path().join("internal/gate")).expect("mkdir");
    fs::create_dir_all(repo.path().join("cmd/server")).expect("mkdir");

    fs::write(
        repo.path().join("internal/gate/consts.go"),
        "package gate\n\nconst DefaultPasscodeHeader = \"X-Passcode\"\n",
    )
    .expect("write consts");
    // Conflicting constant in a *_test.go file must NOT poison production.
    fs::write(
        repo.path().join("internal/gate/gate_test.go"),
        "package gate\n\nconst DefaultPasscodeHeader = \"X-Test-Only\"\n",
    )
    .expect("write test");
    fs::write(
        repo.path().join("internal/gate/gate.go"),
        "package gate\n\nimport \"net/http\"\n\nfunc (g *Gate) Auth(r *http.Request) string {\n\treturn r.Header.Get(DefaultPasscodeHeader)\n}\n",
    )
    .expect("write gate");
    fs::write(
        repo.path().join("cmd/server/main.go"),
        "package main\n\nimport (\n\t\"net/http\"\n\t\"example.com/app/internal/gate\"\n)\n\nfunc handler(r *http.Request) string {\n\treturn r.Header.Get(gate.DefaultPasscodeHeader)\n}\n",
    )
    .expect("write main");

    // Same-package resolution
    assert!(verify_in_repo(
        repo.path(),
        "internal/gate/gate.go",
        6,
        6,
        "\treturn r.Header.Get(DefaultPasscodeHeader)",
        ElementKind::Security,
        AnchorTarget::api_key("X-Passcode"),
    ));
    // Cross-package imported resolution
    assert!(verify_in_repo(
        repo.path(),
        "cmd/server/main.go",
        9,
        9,
        "\treturn r.Header.Get(gate.DefaultPasscodeHeader)",
        ElementKind::Security,
        AnchorTarget::api_key("X-Passcode"),
    ));
    // Wrong header still rejected
    assert!(!verify_in_repo(
        repo.path(),
        "cmd/server/main.go",
        9,
        9,
        "\treturn r.Header.Get(gate.DefaultPasscodeHeader)",
        ElementKind::Security,
        AnchorTarget::api_key("X-Other"),
    ));
}

#[test]
fn citation_reader_fails_closed_on_cross_file_ambiguity_and_repo_escape() {
    let repo = tempfile::tempdir().expect("tempdir");
    let outside = tempfile::tempdir().expect("outside");
    fs::write(
        outside.path().join("secret.go"),
        "package gate\n\nconst OutsideHeader = \"X-Outside\"\n",
    )
    .expect("write outside");

    fs::create_dir_all(repo.path().join("pkg/ambig")).expect("mkdir ambig");
    fs::write(
        repo.path().join("pkg/ambig/a.go"),
        "package ambig\n\nconst PasscodeHeader = \"X-One\"\n",
    )
    .expect("write a");
    fs::write(
        repo.path().join("pkg/ambig/b.go"),
        "package ambig\n\nconst PasscodeHeader = \"X-Two\"\n",
    )
    .expect("write b");
    fs::write(
        repo.path().join("pkg/ambig/handler.go"),
        "package ambig\n\nimport \"net/http\"\n\nfunc h(r *http.Request) string {\n\treturn r.Header.Get(PasscodeHeader)\n}\n",
    )
    .expect("write handler");

    assert!(!verify_in_repo(
        repo.path(),
        "pkg/ambig/handler.go",
        6,
        6,
        "\treturn r.Header.Get(PasscodeHeader)",
        ElementKind::Security,
        AnchorTarget::api_key("X-One"),
    ));

    #[cfg(unix)]
    {
        fs::create_dir_all(repo.path().join("pkg/esc")).expect("mkdir esc");
        std::os::unix::fs::symlink(
            outside.path().join("secret.go"),
            repo.path().join("pkg/esc/secret.go"),
        )
        .expect("symlink");
        fs::write(
            repo.path().join("pkg/esc/handler.go"),
            "package esc\n\nimport \"net/http\"\n\nfunc h(r *http.Request) string {\n\treturn r.Header.Get(OutsideHeader)\n}\n",
        )
        .expect("write esc handler");

        assert!(!verify_in_repo(
            repo.path(),
            "pkg/esc/handler.go",
            6,
            6,
            "\treturn r.Header.Get(OutsideHeader)",
            ElementKind::Security,
            AnchorTarget::api_key("X-Outside"),
        ));
    }
}

#[test]
fn citation_reader_resolves_blood_cross_package_and_real_keel_blood() {
    let repo = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(repo.path().join("pkg/gate/http")).expect("mkdir");
    fs::write(
        repo.path().join("pkg/gate/gate.blood"),
        "namespace keel.gate\n\npub const DEFAULT_PASSCODE_HEADER: str = \"X-Passcode\"\n\npub fn Gate.new(config: Config) -> Gate {\n    let passcode_header = if config.passcode_header.is_empty() { DEFAULT_PASSCODE_HEADER.clone() } else { config.passcode_header.clone() }\n    Gate { passcode_header }\n}\n\npub fn Gate.passcode_header(g: Gate) -> str {\n    g.passcode_header.clone()\n}\n",
    )
    .expect("write gate.blood");
    fs::write(
        repo.path().join("pkg/gate/client.blood"),
        "namespace keel.gate\n\npub const CLOUDFLARE_CLIENT_HEADER: str = \"CF-Connecting-IP\"\n",
    )
    .expect("write client.blood");
    fs::write(
        repo.path().join("pkg/gate/gate_tests.blood"),
        "namespace keel.gate\n\npub const DEFAULT_PASSCODE_HEADER: str = \"X-Test-Poison\"\n",
    )
    .expect("write gate_tests.blood");
    fs::write(
        repo.path().join("pkg/gate/http/gate_http.blood"),
        "namespace keel.gate.http\n\npub fn caller_from_request(req: http.Request, passcode_header: str) -> keel.gate.Caller {\n    keel.gate.Caller {\n        cf_connecting_ip: req.header(keel.gate.CLOUDFLARE_CLIENT_HEADER) ?? \"\",\n        passcode_header: req.header(passcode_header) ?? \"\",\n    }\n}\n",
    )
    .expect("write gate_http.blood");

    assert!(verify_in_repo(
        repo.path(),
        "pkg/gate/http/gate_http.blood",
        5,
        5,
        "        cf_connecting_ip: req.header(keel.gate.CLOUDFLARE_CLIENT_HEADER) ?? \"\",",
        ElementKind::Security,
        AnchorTarget::api_key("CF-Connecting-IP"),
    ));
    assert!(verify_in_repo(
        repo.path(),
        "pkg/gate/http/gate_http.blood",
        6,
        6,
        "        passcode_header: req.header(passcode_header) ?? \"\",",
        ElementKind::Security,
        AnchorTarget::api_key("X-Passcode"),
    ));

    // Read-only verification against real keel-blood checkout when present.
    let keel = Path::new("/home/nryn/work/keel-blood");
    if keel.is_dir() {
        let error_snippet = r#"        headers.push(Header { name: "Retry-After", value: "${retry_seconds(detail_raw)}" })"#;
        assert!(verify_in_repo(
            keel,
            "pkg/wire/error.blood",
            189,
            189,
            error_snippet,
            ElementKind::Header,
            AnchorTarget::identifier("Retry-After"),
        ));
        assert!(!verify_in_repo(
            keel,
            "pkg/wire/error.blood",
            189,
            189,
            error_snippet,
            ElementKind::Security,
            AnchorTarget::api_key("Retry-After"),
        ));
        assert!(verify_in_repo(
            keel,
            "pkg/gate/http/gate_http.blood",
            13,
            13,
            r#"        cf_connecting_ip: req.header(keel.gate.CLOUDFLARE_CLIENT_HEADER) ?? "","#,
            ElementKind::Security,
            AnchorTarget::api_key("CF-Connecting-IP"),
        ));
        assert!(verify_in_repo(
            keel,
            "pkg/gate/http/gate_http.blood",
            14,
            14,
            r#"        forwarded_for: req.header(keel.gate.FORWARDED_FOR_HEADER) ?? "","#,
            ElementKind::Security,
            AnchorTarget::api_key("X-Forwarded-For"),
        ));
        assert!(verify_in_repo(
            keel,
            "pkg/gate/http/gate_http.blood",
            15,
            15,
            r#"        passcode_header: req.header(passcode_header) ?? "","#,
            ElementKind::Security,
            AnchorTarget::api_key("X-Passcode"),
        ));
    }
}
