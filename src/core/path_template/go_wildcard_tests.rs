use super::*;

#[test]
fn go_122_wildcards_are_reported() {
    for raw in ["/files/{path...}", "/files/{path...}/x"] {
        let template = normalize_path_template(raw);
        assert!(!template.is_expressible(), "{raw}");
        assert!(
            template
                .unsupported
                .iter()
                .any(|issue| issue.reason == REASON_WILDCARD),
            "{raw}: {:?}",
            template.unsupported
        );
        assert_eq!(template.path, raw);
    }
    // A plain braced parameter still normalizes.
    let template = normalize_path_template("/users/{id}");
    assert!(template.is_expressible());
    assert_eq!(template.path, "/users/{id}");
    assert_eq!(template.parameters, ["id"]);
}

#[test]
fn go_end_of_path_marker_is_reported() {
    let template = normalize_path_template("/files/{$}");
    assert!(!template.is_expressible());
    assert!(
        template
            .unsupported
            .iter()
            .any(|issue| issue.reason == REASON_INVALID_PARAMETER)
    );
    assert!(template.parameters.is_empty());
}
