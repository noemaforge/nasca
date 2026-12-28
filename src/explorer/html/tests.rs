use super::*;
use serde_json::json;

#[test]
fn escape_html_covers_every_markup_character() {
    assert_eq!(
        escape_html("<script>alert('x' & \"y\")</script>"),
        "&lt;script&gt;alert(&#39;x&#39; &amp; &quot;y&quot;)&lt;/script&gt;"
    );
}

#[test]
fn embedded_json_cannot_close_the_data_script() {
    let payload = "</script><script>alert(1)</script><!-- \u{2028} & \u{2029}";
    let json = embed_json(&json!({
        "pointer": payload,
        "file": "src/<img src=x onerror=alert(1)>.rs",
    }))
    .expect("embed");
    assert!(!json.contains("</script"), "{json}");
    assert!(!json.contains("<script"), "{json}");
    assert!(!json.contains("<!--"), "{json}");
    assert!(!json.contains('\u{2028}'), "{json}");
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    assert_eq!(parsed["pointer"], json!(payload));
}

#[test]
fn percent_formats_basis_points() {
    assert_eq!(percent(0), "0.00%");
    assert_eq!(percent(30), "0.30%");
    assert_eq!(percent(7778), "77.78%");
    assert_eq!(percent(10_000), "100.00%");
}

#[test]
fn pointer_tokens_are_escaped_by_the_shared_helper() {
    assert_eq!(crate::io::pointer::escape_token("a/b~c"), "a~1b~0c");
}

#[test]
fn inline_script_never_assigns_markup_or_evaluates_strings() {
    for sink in [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "eval(",
        "new Function",
    ] {
        assert!(!SCRIPT.contains(sink), "inline script uses {sink}");
    }
}

#[test]
fn static_assets_have_no_external_references() {
    for asset in [STYLE, SCRIPT] {
        for forbidden in ["@import", "url(", "http://", "https://", "src=", "href="] {
            assert!(
                !asset.contains(forbidden),
                "static asset contains {forbidden:?}"
            );
        }
    }
}
