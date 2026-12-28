use tempfile::tempdir;

use super::*;
use crate::core::evidence::ElementKind;
use crate::core::fragment::SourceKind;

fn repo_with_file(contents: &str) -> (tempfile::TempDir, CitationReader) {
    let dir = tempdir().expect("tempdir");
    std::fs::write(dir.path().join("main.go"), contents).expect("write");
    let reader = CitationReader::new(dir.path()).expect("reader");
    (dir, reader)
}

fn verify(reader: &CitationReader, line: u32, snippet: &str, name: &str) -> bool {
    reader
        .verify_element_citation(
            &ElementRequest::new(
                "route:GET /x/{id}",
                ElementKind::Param,
                "/parameters/0",
                SourceKind::LlmDraft,
                Citation {
                    file: "main.go".to_owned(),
                    start_line: line,
                    end_line: line,
                    snippet: snippet.to_owned(),
                },
                AnchorTarget::identifier(name),
            ),
            &AnchorRules::empty(),
        )
        .is_kept()
}

#[test]
fn go_parameter_lookups_anchor_but_arbitrary_strings_do_not() {
    let source = "package main\n\nimport (\n\t\"net/http\"\n\n\t\"github.com/go-chi/chi/v5\"\n)\n\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tid := chi.URLParam(r, \"id\")\n\tq := r.URL.Query().Get(\"q\")\n\thdr := r.Header.Get(\"X-Token\")\n\tpv := r.PathValue(\"slug\")\n\t_ = id\n\t_ = q\n\t_ = hdr\n\t_ = pv\n\tlog(\"id\")\n}\n";
    let (_dir, reader) = repo_with_file(source);
    assert!(verify(&reader, 10, "\tid := chi.URLParam(r, \"id\")", "id"));
    assert!(verify(&reader, 11, "\tq := r.URL.Query().Get(\"q\")", "q"));
    assert!(verify(
        &reader,
        12,
        "\thdr := r.Header.Get(\"X-Token\")",
        "X-Token"
    ));
    assert!(verify(&reader, 13, "\tpv := r.PathValue(\"slug\")", "slug"));
    // A plain string mention never anchors.
    assert!(!verify(&reader, 17, "\tlog(\"id\")", "id"));
    // The identifier in code still anchors normally.
    assert!(verify(
        &reader,
        10,
        "\tid := chi.URLParam(r, \"id\")",
        "chi"
    ));
}
