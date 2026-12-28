use super::*;

#[test]
fn path_parameter_names_reads_every_template_spelling() {
    assert_eq!(path_parameter_names("/users/{id}"), ["id"]);
    assert_eq!(path_parameter_names("/users/:id"), ["id"]);
    assert_eq!(path_parameter_names("/a/{x}/b/<int:y>"), ["x", "y"]);
    assert!(path_parameter_names("/users").is_empty());
}

#[test]
fn restore_file_guard_puts_the_original_contents_back() {
    let dir = std::env::temp_dir().join(format!(
        "nasca-restore-guard-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("models.rs");
    fs::write(&path, "pub email: String,\n").expect("write original");
    {
        let _guard = RestoreFile {
            path: path.clone(),
            contents: "pub email: String,\n".to_owned(),
            restored: false,
        };
        fs::write(&path, "pub email: u32,\n").expect("edit source");
    }
    assert_eq!(
        fs::read_to_string(&path).expect("read restored"),
        "pub email: String,\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn run_is_deterministic_and_leaves_no_workspace_behind() {
    let first = run(DemoOptions::default()).expect("demo run");
    let second = run(DemoOptions::default()).expect("demo run");
    assert_eq!(first, second);
    assert_eq!(first.render_human(), second.render_human());
    assert!(first.workspace.is_none());
}
