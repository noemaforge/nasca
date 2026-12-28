//! Metadata validation for the Nasca composite GitHub Action.
//!
//! `action.yml` at the repository root is the action GitHub runs for
//! `uses: noemaforge/nasca@<ref>`; the examples under `examples/action/` are
//! complete workflows users copy. Both are YAML that only CI exercises, so
//! this suite checks their shape: composite steps with shells, declared
//! inputs and outputs, output references to real steps, and example `with:`
//! keys that map to declared inputs.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn load_yaml(path: &Path) -> Value {
    let text =
        fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    serde_yaml_ng::from_str(&text).unwrap_or_else(|err| panic!("parse {}: {err}", path.display()))
}

fn action() -> Value {
    load_yaml(&repo_root().join("action.yml"))
}

fn declared_inputs(action: &Value) -> BTreeSet<String> {
    action["inputs"]
        .as_object()
        .map(|inputs| inputs.keys().cloned().collect())
        .unwrap_or_default()
}

fn collect_input_refs(value: &Value, refs: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            let mut rest = text.as_str();
            while let Some(position) = rest.find("inputs.") {
                let after = &rest[position + "inputs.".len()..];
                let name: String = after
                    .chars()
                    .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
                    .collect();
                if !name.is_empty() {
                    refs.insert(name);
                }
                rest = after;
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_input_refs(item, refs);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_input_refs(item, refs);
            }
        }
        _ => {}
    }
}

#[test]
fn action_is_a_composite_with_shell_steps() {
    let action = action();
    assert!(action["name"].is_string(), "action name is required");
    assert!(
        action["description"].is_string(),
        "action description is required"
    );
    assert_eq!(action["runs"]["using"], "composite");
    let steps = action["runs"]["steps"]
        .as_array()
        .expect("composite action has steps");
    assert!(!steps.is_empty());
    for (index, step) in steps.iter().enumerate() {
        if step.get("run").is_some() {
            assert_eq!(
                step["shell"], "bash",
                "step {index} runs a command and must declare shell: bash"
            );
        }
    }
}

#[test]
fn inputs_and_outputs_are_documented() {
    let action = action();
    for (name, input) in action["inputs"].as_object().expect("inputs") {
        assert!(
            input["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "input {name} needs a description"
        );
    }
    for (name, output) in action["outputs"].as_object().expect("outputs") {
        assert!(
            output["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "output {name} needs a description"
        );
        let value = output["value"].as_str().expect("output value expression");
        assert!(
            value.starts_with("${{ steps.") && value.ends_with(" }}"),
            "output {name} must reference a step output, got {value:?}"
        );
        let step_id = value
            .trim_start_matches("${{ steps.")
            .split('.')
            .next()
            .expect("step id");
        let step_exists = action["runs"]["steps"]
            .as_array()
            .expect("steps")
            .iter()
            .any(|step| step["id"] == step_id);
        assert!(
            step_exists,
            "output {name} references missing step {step_id}"
        );
    }
}

#[test]
fn every_referenced_input_is_declared() {
    let action = action();
    let declared = declared_inputs(&action);
    let mut referenced = BTreeSet::new();
    collect_input_refs(&action, &mut referenced);
    for name in referenced {
        assert!(
            declared.contains(&name),
            "action.yml references input {name:?} but does not declare it"
        );
    }
}

#[test]
fn example_workflows_are_complete_and_use_declared_inputs() {
    let examples = repo_root().join("examples/action");
    let declared = declared_inputs(&action());
    let mut seen = 0;
    for entry in fs::read_dir(&examples).expect("examples/action directory") {
        let path = entry.expect("directory entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("yml") {
            continue;
        }
        seen += 1;
        let workflow = load_yaml(&path);
        // YAML 1.1 parsers read `on:` as boolean true; accept either spelling.
        assert!(
            workflow.get("on").is_some() || workflow.get("true").is_some(),
            "{}: workflow needs an `on:` trigger",
            path.display()
        );
        let jobs = workflow["jobs"].as_object().expect("jobs");
        assert!(!jobs.is_empty());
        for (job_name, job) in jobs {
            let steps = job["steps"].as_array().expect("job steps");
            assert!(
                steps.iter().any(|step| {
                    step["uses"]
                        .as_str()
                        .is_some_and(|uses| uses.contains("nasca"))
                }),
                "{job_name} does not use the Nasca action"
            );
            for step in steps {
                let Some(uses) = step["uses"].as_str() else {
                    continue;
                };
                if !(uses.starts_with("noemaforge/nasca@") || uses == "./") {
                    continue;
                }
                if let Some(with) = step["with"].as_object() {
                    for key in with.keys() {
                        assert!(
                            declared.contains(key),
                            "{}: {job_name} passes undeclared input {key:?}",
                            path.display()
                        );
                    }
                }
            }
        }
    }
    assert!(seen > 0, "no example workflows found under examples/action");
}
