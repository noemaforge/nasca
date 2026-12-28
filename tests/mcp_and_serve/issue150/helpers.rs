//! End-to-end tests for issue #150: `nasca serve` over MCP stdio, in front of an
//! API that records every request it gets.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

pub(super) use crate::harness::BIN;

pub(super) const NODE: &str = "3f0e6b0a-0000-4000-8000-000000000001";

/// Request head and body, as received.
pub(super) type Log = Arc<Mutex<Vec<(String, String)>>>;

pub(super) fn answer(mut stream: TcpStream, log: &Log) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    while reader.read_line(&mut head).is_ok_and(|read| read > 2) {}
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.trim().parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let line = head.lines().next().unwrap_or_default().to_owned();
    log.lock()
        .unwrap()
        .push((head, String::from_utf8(body).unwrap()));
    let node = json!({"id": NODE, "label": "root", "children": []});
    let (status, extra, body) = if line.starts_with("GET /nodes ") {
        ("200 OK", "", json!({"items": [node]}).to_string())
    } else if line.starts_with(&format!("GET /nodes/{NODE} ")) {
        ("200 OK", "", node.to_string())
    } else if line.starts_with("POST /nodes ") {
        ("201 Created", "", node.to_string())
    } else if line.starts_with("GET /big ") {
        ("200 OK", "", json!("a".repeat(1024 * 1024)).to_string())
    } else if line.starts_with("GET /slow ") {
        std::thread::sleep(Duration::from_secs(4));
        ("200 OK", "", String::new())
    } else if line.starts_with("GET /old ") {
        ("302 Found", "Location: /secret\r\n", String::new())
    } else {
        ("404 Not Found", "", json!({"detail": "no"}).to_string())
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

pub(super) fn api() -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let seen = Arc::clone(&seen);
            std::thread::spawn(move || answer(stream, &seen));
        }
    });
    (url, log)
}

pub(super) fn first_lines(log: &Log) -> Vec<String> {
    let log = log.lock().unwrap();
    log.iter()
        .map(|(head, _)| head.lines().next().unwrap().to_owned())
        .collect()
}

pub(super) struct Client {
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) lines: Receiver<String>,
    pub(super) next: u64,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(BIN);
    command
        .current_dir(dir)
        .env_remove("NASCA_PROBE_TOKEN")
        .args(args);
    command
}

impl Client {
    pub(super) fn start(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take().unwrap();
        let mut client = Self {
            child,
            stdin,
            lines,
            next: 0,
        };
        client.request(
            "initialize",
            &json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "0"},
            }),
        );
        client.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client
    }

    pub(super) fn write(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    pub(super) fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .expect("an answer");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == id {
                return message;
            }
        }
    }

    pub(super) fn tools(&mut self) -> Vec<Value> {
        let answer = self.request("tools/list", &json!({}));
        answer["result"]["tools"].as_array().unwrap().clone()
    }

    pub(super) fn names(&mut self) -> Vec<String> {
        self.tools()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The structured result, and whether it is an error.
    pub(super) fn call(&mut self, tool: &str, arguments: &Value) -> (Value, bool) {
        let answer = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
        let result = &answer["result"];
        assert!(result.is_object(), "{answer}");
        (
            result["structuredContent"].clone(),
            result["isError"] == true,
        )
    }

    pub(super) fn refused(&mut self, tool: &str, arguments: &Value) -> String {
        let (value, failed) = self.call(tool, arguments);
        assert!(failed, "{value}");
        value["error"]["code"].as_str().unwrap().to_owned()
    }
}

pub(super) fn nasca(dir: &Path, args: &[&str]) -> Output {
    command(dir, args)
        .stdin(Stdio::null())
        .output()
        .expect("run nasca")
}

pub(super) fn ok(dir: &Path, args: &[&str]) {
    let output = nasca(dir, args);
    assert!(output.status.success(), "{output:?}");
}

pub(super) fn code(dir: &Path, args: &[&str]) -> String {
    let output = nasca(dir, &[&["--json"], args].concat());
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "stdout is for MCP: {output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).expect("a JSON error");
    error["error"]["code"].as_str().unwrap().to_owned()
}

/// A bundle of the port conformance fixture, in a directory that is no repository.
pub(super) fn conformance_bundle(sign_key: Option<&Path>) -> TempDir {
    let dir = tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/port-conformance/fastapi");
    let (spec, evidence) = (fixture.join("openapi.yaml"), fixture.join("evidence.json"));
    let mut args = vec![
        "export",
        "--spec",
        spec.to_str().unwrap(),
        "--evidence",
        evidence.to_str().unwrap(),
        "--out",
        "bundle",
    ];
    if let Some(key) = sign_key {
        args.extend(["--sign-key", key.to_str().unwrap()]);
    }
    ok(dir.path(), &args);
    dir
}

/// A bundle of a contract written for a test. Everything in it is `inferred` or
/// cited without a check, as `nasca export --spec` allows.
pub(super) fn bundle_of(spec: &str) -> TempDir {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("openapi.yaml"), spec).unwrap();
    let mut elements = serde_json::Map::new();
    // Ask Nasca which elements it misses until it has them all.
    for _ in 0..2 {
        fs::write(
            dir.path().join("evidence.json"),
            json!({
                "openapi": "3.1.0",
                "format_version": "1.1",
                "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
                "elements": elements,
            })
            .to_string(),
        )
        .unwrap();
        let bundle: PathBuf = dir.path().join("bundle");
        let source = nasca::export::ExportSource::Files {
            spec: dir.path().join("openapi.yaml"),
            evidence: dir.path().join("evidence.json"),
        };
        match nasca::export::run(&source, &bundle, None) {
            Ok(_) => return dir,
            Err(nasca::export::ExportError::Inconsistent { missing, .. }) => {
                for pointer in missing {
                    elements.insert(
                        pointer,
                        json!({
                            "evidence": "cited",
                            "citation": {"file": "app.py", "start_line": 3, "end_line": 5},
                        }),
                    );
                }
            }
            Err(err) => panic!("{err}"),
        }
    }
    panic!("no bundle");
}
