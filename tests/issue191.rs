//! Issue #191: a route registered with the method as an enum case, as with
//! Blood's `RouterBuilder`.

use std::fs;
use std::process::{Command, Output};

const APP: &str = r#"fn routes(mut b: http.RouterBuilder) fails { http.RouteConflict } {
    b.add(.Get, "/", 0)?
    b.add(.Get, "/hello/{name}", 1)?
    client.send(.Get, "/hello/{name}")?
    b.add(.Get, "/hello/{name}" + suffix, 1)?
}
"#;

fn register(method: &str, path: &str, line: usize) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("app.blood"), APP).expect("source");
    let nasca = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_nasca"))
            .current_dir(dir.path())
            .env("GIT_CEILING_DIRECTORIES", dir.path())
            .args(args)
            .output()
            .expect("nasca")
    };
    let init = nasca(&["init"]);
    assert!(init.status.success(), "{init:?}");
    let line_arg = line.to_string();
    let snippet = APP.lines().nth(line - 1).expect("line");
    nasca(&[
        "register-route",
        "--method",
        method,
        "--path",
        path,
        "--file",
        "app.blood",
        "--start-line",
        &line_arg,
        "--end-line",
        &line_arg,
        "--snippet",
        snippet,
    ])
}

#[test]
fn an_enum_case_names_the_method() {
    for (path, line) in [("/", 2), ("/hello/{name}", 3)] {
        let output = register("GET", path, line);
        assert!(output.status.success(), "{path}: {output:?}");
    }
}

#[test]
fn near_misses_are_refused() {
    for (method, path, line) in [
        ("POST", "/hello/{name}", 3),
        ("GET", "/hello", 3),
        // A client's call, and a longer path.
        ("GET", "/hello/{name}", 4),
        ("GET", "/hello/{name}", 5),
    ] {
        let output = register(method, path, line);
        assert!(!output.status.success(), "{method} {path} line {line}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("anchorMismatch"), "{stderr}");
    }
}
