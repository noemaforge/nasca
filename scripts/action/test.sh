#!/usr/bin/env bash
# Local test harness for the Nasca composite GitHub Action.
#
# Exercises scripts/action/run-nasca.sh the way a workflow would (INPUT_*
# environment, $GITHUB_OUTPUT / $GITHUB_STEP_SUMMARY) against a demo workspace
# fixture, covering success and failure paths. No network and no `act` needed.
#
# Usage: scripts/action/test.sh
#   NASCA_BIN=/path/to/nasca  binary to use (default: target/debug/nasca,
#                             built with `cargo build --locked --bin nasca`)
set -uo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
nasca_bin="${NASCA_BIN:-${root}/target/debug/nasca}"
# Canonicalize before any case changes directory: cases run in temp repo copies.
case "$nasca_bin" in
  /*) ;;
  */*)
    if dir="$(cd "$(dirname "$nasca_bin")" 2>/dev/null && pwd)"; then
      nasca_bin="$dir/$(basename "$nasca_bin")"
    fi
    ;;
  *)
    if resolved="$(command -v "$nasca_bin" 2>/dev/null)"; then
      nasca_bin="$resolved"
    fi
    ;;
esac
if [ ! -x "$nasca_bin" ]; then
  echo "building nasca (${root}/target/debug/nasca)..."
  cargo build --manifest-path "${root}/Cargo.toml" --locked --bin nasca || exit 1
  nasca_bin="${root}/target/debug/nasca"
fi
command -v python3 >/dev/null 2>&1 || {
  echo "python3 is required by the action summary and this harness" >&2
  exit 1
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "creating a demo workspace fixture..."
"$nasca_bin" demo --keep --json >"$tmp/demo.json" || exit 1
workspace="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["workspace"])' "$tmp/demo.json")"
base="$tmp/base"
cp -R "${workspace}/repo" "$base" || exit 1
rm -rf "$workspace"

failures=0
case_name=""
case_expect=0
case_dir=""
case_repo=""
case_code=0

begin_case() {
  case_name="$1"
  case_expect="$2"
  case_dir="$tmp/cases/$case_name"
  case_repo="$case_dir/repo"
  mkdir -p "$case_dir"
  cp -R "$base" "$case_repo"
  : >"$case_dir/outputs"
  : >"$case_dir/summary"
}

run_action() {
  (
    cd "$case_repo" || exit 99
    env -i PATH="$PATH" HOME="$HOME" \
      GITHUB_OUTPUT="$case_dir/outputs" \
      GITHUB_STEP_SUMMARY="$case_dir/summary" \
      RUNNER_TEMP="$case_dir/tmp" \
      INPUT_NASCA="$nasca_bin" \
      INPUT_OUTPUT_DIR="$case_dir/reports" \
      "$@" \
      bash "${root}/scripts/action/run-nasca.sh"
  ) >"$case_dir/stdout" 2>"$case_dir/stderr"
  case_code=$?
}

end_case() {
  if [ "$case_code" -ne "$case_expect" ]; then
    failures=$((failures + 1))
    echo "FAIL $case_name: expected exit $case_expect, got $case_code" >&2
    sed -n '1,40p' "$case_dir/stdout" >&2
    sed -n '1,40p' "$case_dir/stderr" >&2
  else
    echo "ok   $case_name (exit $case_code)"
  fi
}

expect_in() { # file, fixed string
  if ! grep -qF -- "$2" "$1"; then
    failures=$((failures + 1))
    echo "FAIL $case_name: '${2}' not found in ${1##*/}" >&2
  fi
}

expect_not_in() {
  if grep -qF -- "$2" "$1"; then
    failures=$((failures + 1))
    echo "FAIL $case_name: '${2}' unexpectedly found in ${1##*/}" >&2
  fi
}

expect_file() { # path
  if [ ! -f "$1" ]; then
    failures=$((failures + 1))
    echo "FAIL $case_name: expected file $1" >&2
  fi
}

expect_absent() { # path
  if [ -e "$1" ]; then
    failures=$((failures + 1))
    echo "FAIL $case_name: unexpected path $1" >&2
  fi
}

replace_text() { # file, old, new: replace every occurrence (portable sed -i)
  python3 - "$1" "$2" "$3" <<'PY'
import sys
path, old, new = sys.argv[1], sys.argv[2], sys.argv[3]
text = open(path, encoding="utf-8").read()
assert old in text, f"{old!r} not found in {path}"
open(path, "w", encoding="utf-8").write(text.replace(old, new))
PY
}

# Turn the case repo into a git repository with one contract-breaking commit
# and set `case_from` to the parent revision.
prepare_git_fixture() {
  (
    cd "$case_repo" || exit 1
    git init -q .
    git -c user.email=test@example.com -c user.name=test add -A
    git -c user.email=test@example.com -c user.name=test commit -qm one
    python3 - src/models.rs <<'PY2'
import sys
path = sys.argv[1]
text = open(path, encoding="utf-8").read()
open(path, "w", encoding="utf-8").write(text.replace("pub name: String", "pub name: u32"))
PY2
    git -c user.email=test@example.com -c user.name=test commit -qam two
  ) || exit 1
  case_from="$(cd "$case_repo" && git rev-parse HEAD~1)"
}

make_fake_gh() { # dir: logs `gh ...` invocations to $GH_LOG
  mkdir -p "$1"
  cat >"$1/gh" <<'EOF'
#!/usr/bin/env bash
echo "$*" >>"${GH_LOG:?}"
EOF
  chmod +x "$1/gh"
}

# 1. Policy gate passes.
begin_case policy-pass 0
printf '[policy]\nmax_drop_rate_bps = 10000\n' >"$case_repo/nasca.toml"
run_action INPUT_COMMAND=policy
end_case
expect_in "$case_dir/outputs" "policy-passed=true"
expect_in "$case_dir/outputs" "violations=0"
expect_in "$case_dir/summary" "| Policy | passed |"
expect_not_in "$case_dir/stdout" "::error::"

# 2. Policy gate fails: the step must fail with an annotation and outputs.
begin_case policy-fail 1
printf '[policy]\nmax_drop_rate_bps = 0\n' >"$case_repo/nasca.toml"
run_action INPUT_COMMAND=policy
end_case
expect_in "$case_dir/outputs" "policy-passed=false"
expect_in "$case_dir/outputs" "violations=1"
expect_in "$case_dir/outputs" "exit-code=1"
expect_in "$case_dir/stdout" "::error::nasca: policy drop_rate"

# 3. Workspace verify.
begin_case verify-workspace 0
run_action INPUT_COMMAND=verify
end_case
expect_in "$case_dir/summary" "| Stale citations | 0 |"
expect_in "$case_dir/outputs" "findings=0"

# 4. Portable verify of an assembled spec/evidence pair.
begin_case verify-portable 0
run_action INPUT_COMMAND=verify INPUT_SPEC=openapi.yaml INPUT_EVIDENCE=evidence.json INPUT_STRICT=true
end_case
expect_in "$case_dir/outputs" "spec=$case_repo/openapi.yaml"
expect_in "$case_dir/outputs" "evidence=$case_repo/evidence.json"
expect_in "$case_dir/summary" "| Mode | standalone |"

# 5. Portable verify fails strictly when a cited source file is gone.
begin_case verify-portable-fail 1
rm "$case_repo/src/models.rs"
run_action INPUT_COMMAND=verify INPUT_SPEC=openapi.yaml INPUT_EVIDENCE=evidence.json INPUT_STRICT=true
end_case
expect_in "$case_dir/stdout" "::error::nasca: stale citation"

# 6. assemble --strict fails on stale citations (error envelope on stderr).
begin_case assemble-strict-fail 1
replace_text "$case_repo/src/models.rs" "pub name: String" "pub name: u32" || exit 1
# The demo workspace pins its recorded output paths; drop them so assemble
# writes fresh files instead of refusing foreign ones.
rm -f "$case_repo/openapi.yaml" "$case_repo/evidence.json"
run_action INPUT_COMMAND=assemble INPUT_STRICT=true
end_case
expect_in "$case_dir/stderr" "stale_citations"
expect_in "$case_dir/stdout" "::error::nasca: stale_citations"

# 7. changes with fail-on-breaking fails the step even though changes exits 0.
begin_case changes-breaking 1
prepare_git_fixture
run_action INPUT_COMMAND=changes INPUT_FROM="$case_from" INPUT_FAIL_ON_BREAKING=true
end_case
expect_in "$case_dir/stdout" "::error::nasca changes:"
expect_in "$case_dir/outputs" "exit-code=1"

# 8. comment + fail-on-breaking: the gate must still fail the step (markdown
#    report) while the comment is posted.
begin_case changes-comment-breaking 1
prepare_git_fixture
make_fake_gh "$case_dir/bin"
: >"$case_dir/gh.log"
run_action INPUT_COMMAND=changes INPUT_FROM="$case_from" INPUT_FAIL_ON_BREAKING=true \
  INPUT_COMMENT=true INPUT_PR_NUMBER=7 INPUT_TOKEN=fake \
  GH_LOG="$case_dir/gh.log" PATH="$case_dir/bin:$PATH"
end_case
expect_in "$case_dir/outputs" "exit-code=1"
expect_in "$case_dir/outputs" "findings="
expect_in "$case_dir/stdout" "::error::nasca changes:"
expect_in "$case_dir/gh.log" "pr comment 7"

# 8b. changes --spec passes a repository-relative path even from a subdirectory.
begin_case changes-spec 0
prepare_git_fixture
run_action INPUT_COMMAND=changes INPUT_FROM="$case_from" INPUT_SPEC=openapi.yaml \
  INPUT_WORKING_DIRECTORY=src
end_case
expect_in "$case_dir/outputs" "exit-code=0"

# 8c. A relative output-dir resolves against the caller, not the working dir.
begin_case output-dir-relative 0
run_action INPUT_COMMAND=report INPUT_WORKING_DIRECTORY=src INPUT_OUTPUT_DIR=relative-out
end_case
expect_file "$case_repo/relative-out/nasca-report.json"
expect_absent "$case_repo/src/relative-out"

# 8d. Port gate: the faithful pair passes, exposes its class, and writes SARIF.
#     Relative inputs resolve from the caller even with a subdirectory workdir.
begin_case port-gate-clean 0
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml \
  INPUT_WORKING_DIRECTORY=src INPUT_SARIF=true
end_case
expect_in "$case_dir/outputs" "command=changes"
expect_in "$case_dir/outputs" "exit-code-class=pass"
expect_in "$case_dir/outputs" "findings=0"
expect_in "$case_dir/summary" "| Port gate | passed |"
expect_in "$case_dir/summary" "| Port citations | not checked |"
port_sarif="$(sed -n 's/^sarif-file=//p' "$case_dir/outputs" | tail -n1)"
expect_file "$port_sarif"
if ! python3 - "$port_sarif" <<'CLEAN_SARIF_PY'
import json
import sys
sarif = json.load(open(sys.argv[1], encoding="utf-8"))
assert sarif["version"] == "2.1.0"
assert sarif["runs"][0]["results"] == []
CLEAN_SARIF_PY
then
  failures=$((failures + 1))
  echo "FAIL $case_name: clean port SARIF assertions failed" >&2
fi

# 8d2. A sidecar copied from the original fails once port-source is given.
begin_case port-gate-copied-evidence 4
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
cp "$case_repo/original/evidence.json" "$case_repo/port/evidence.json"
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml \
  INPUT_PORT_SOURCE=port INPUT_WORKING_DIRECTORY=src
end_case
expect_in "$case_dir/outputs" "exit-code-class=missing-evidence"
expect_in "$case_dir/summary" "| Port citations | checked,"

# 8e. A relative briefs path also resolves from the caller and scopes the gate.
begin_case port-gate-briefs 0
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
mkdir -p "$case_repo/briefs"
cat >"$case_repo/briefs/manifest.json" <<'BRIEF_MANIFEST'
{"brief_version":1,"fingerprint_version":1,"nasca_version":"test","commit":"fixture","spec_sha256":"eb4f1edbef84cdc7c4282fea6bfc4a5509bdceaafd0423cf80bb7f8b95e03049","operations":[{"method":"GET","path":"/nodes/{id}","operation_id":"getNode","slug":"get-node","pointer":"/paths/GET ~1nodes~1{id}"}]}
BRIEF_MANIFEST
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml \
  INPUT_BRIEFS=briefs INPUT_WORKING_DIRECTORY=src INPUT_SARIF=true
end_case
expect_in "$case_dir/outputs" "exit-code-class=pass"
expect_in "$case_dir/outputs" "findings=2"
expect_in "$case_dir/summary" "| Brief scope |"
expect_in "$case_dir/stdout" "::notice::nasca: OUT-OF-SCOPE"
port_sarif="$(sed -n 's/^sarif-file=//p' "$case_dir/outputs" | tail -n1)"
if ! python3 - "$port_sarif" <<'BRIEF_SARIF_PY'
import json
import sys
sarif = json.load(open(sys.argv[1], encoding="utf-8"))
results = sarif["runs"][0]["results"]
assert len(results) == 2
assert {result["ruleId"] for result in results} == {"nasca/port/out-of-scope"}
assert {result["level"] for result in results} == {"note"}
BRIEF_SARIF_PY
then
  failures=$((failures + 1))
  echo "FAIL $case_name: brief-scope SARIF assertions failed" >&2
fi

# 8f. A mutated port fails red as drift, preserves exit 3, annotates the record,
#     and emits a valid SARIF result at the port spec with the original citation.
begin_case port-gate-drift 3
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
python3 - "$case_repo/port/openapi.yaml" <<'DRIFT_PY'
import sys
path = sys.argv[1]
text = open(path, encoding="utf-8").read()
assert 'format: "uuid"' in text
open(path, "w", encoding="utf-8").write(text.replace('format: "uuid"', 'format: "int64"', 1))
DRIFT_PY
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml \
  INPUT_SARIF=true
end_case
expect_in "$case_dir/outputs" "exit-code=3"
expect_in "$case_dir/outputs" "exit-code-class=drift"
expect_in "$case_dir/outputs" "findings=1"
expect_in "$case_dir/stdout" "::error::nasca: PORT-DRIFT schema_format_changed"
expect_in "$case_dir/summary" "| PORT-DRIFT | schema_format_changed |"
port_sarif="$(sed -n 's/^sarif-file=//p' "$case_dir/outputs" | tail -n1)"
expect_file "$port_sarif"
if ! python3 - "$port_sarif" "$case_dir/reports/nasca-changes.json" <<'DRIFT_SARIF_PY'
import json
import sys
sarif = json.load(open(sys.argv[1], encoding="utf-8"))
report = json.load(open(sys.argv[2], encoding="utf-8"))
run = sarif["runs"][0]
assert len(run["results"]) == len(report["changes"]) == 1
result = run["results"][0]
assert result["ruleId"] == "nasca/port/drift"
assert result["level"] == "error"
assert result["partialFingerprints"]["nascaFinding/v1"]
assert "original citation: src/main.rs:" in result["message"]["text"]
location = result["locations"][0]["physicalLocation"]
assert location["artifactLocation"]["uri"] == "port/openapi.yaml", location
assert "region" not in location
DRIFT_SARIF_PY
then
  failures=$((failures + 1))
  echo "FAIL $case_name: port SARIF assertions failed" >&2
fi

# 8f. Missing evidence has its own stable failure class and exit code.
begin_case port-gate-missing-evidence 4
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
rm "$case_repo/port/evidence.json"
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml
end_case
expect_in "$case_dir/outputs" "exit-code=4"
expect_in "$case_dir/outputs" "exit-code-class=missing-evidence"
expect_in "$case_dir/stdout" "::error::nasca: EVIDENCE-MISSING"

# 8g. Markdown-only port runs still produce a record table and stable class.
begin_case port-gate-markdown 3
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
replace_text "$case_repo/port/openapi.yaml" 'format: "uuid"' 'format: "int64"'
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml \
  INPUT_JSON=false
end_case
expect_in "$case_dir/outputs" "exit-code-class=drift"
expect_in "$case_dir/summary" "| Profile | port |"
expect_in "$case_dir/summary" "| PORT-DRIFT | schema_format_changed |"

# 8h. Without python3, the shell fallback still preserves class and findings.
begin_case port-gate-no-python 3
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
replace_text "$case_repo/port/openapi.yaml" 'format: "uuid"' 'format: "int64"'
mkdir -p "$case_dir/bin"
for tool in bash dirname basename mkdir tee cat head grep wc tr rm; do
  ln -s "$(command -v "$tool")" "$case_dir/bin/$tool"
done
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml \
  INPUT_JSON=false PATH="$case_dir/bin"
end_case
expect_in "$case_dir/outputs" "exit-code-class=drift"
expect_in "$case_dir/outputs" "findings=3"
expect_in "$case_dir/stdout" "python3 not found"
expect_in "$case_dir/stdout" "::error::nasca port gate failed with exit 3"

# 8h2. Without python3, the JSON-mode shell fallback still counts records.
begin_case port-gate-no-python-json 3
cp -R "${root}/examples/port-conformance/axum" "$case_repo/original"
cp -R "${root}/examples/port-conformance/fastapi" "$case_repo/port"
replace_text "$case_repo/port/openapi.yaml" 'format: "uuid"' 'format: "int64"'
mkdir -p "$case_dir/bin"
for tool in bash dirname basename mkdir tee cat head grep wc tr rm; do
  ln -s "$(command -v "$tool")" "$case_dir/bin/$tool"
done
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml INPUT_SPEC_B=port/openapi.yaml \
  PATH="$case_dir/bin"
end_case
expect_in "$case_dir/outputs" "exit-code=3"
expect_in "$case_dir/outputs" "exit-code-class=drift"
expect_in "$case_dir/outputs" "findings=3"
expect_in "$case_dir/stdout" "python3 not found"
expect_in "$case_dir/stdout" "::error::nasca port gate failed with exit 3"

# 8i. Port input validation is a usage error and also has a machine class.
begin_case port-gate-usage 2
run_action INPUT_PORT_GATE=true INPUT_SPEC_A=original/openapi.yaml
end_case
expect_in "$case_dir/stderr" "required together"
expect_in "$case_dir/outputs" "exit-code-class=usage"

# 9. json: false + fail-on-breaking: the gate reads the markdown summary.
begin_case changes-breaking-text 1
prepare_git_fixture
run_action INPUT_COMMAND=changes INPUT_FROM="$case_from" INPUT_FAIL_ON_BREAKING=true \
  INPUT_JSON=false
end_case
expect_in "$case_dir/stdout" "::error::nasca changes:"

# 10. The breaking-change gate also works when the summary cannot run (for
#     example python3 is missing or broken): the shell fallback reads the report.
begin_case changes-breaking-no-summary 1
prepare_git_fixture
mkdir -p "$case_dir/bin"
cat >"$case_dir/bin/python3" <<'EOF'
#!/usr/bin/env bash
exit 1
EOF
chmod +x "$case_dir/bin/python3"
run_action INPUT_COMMAND=changes INPUT_FROM="$case_from" INPUT_FAIL_ON_BREAKING=true \
  PATH="$case_dir/bin:$PATH"
end_case
expect_in "$case_dir/stdout" "::error::nasca changes:"

# 11. report renders the key metrics.
begin_case report 0
run_action INPUT_COMMAND=report
end_case
expect_in "$case_dir/summary" "| Route coverage | 2/2 |"
expect_in "$case_dir/summary" "| Drop rate | 12.5% |"

# 11b. SARIF export writes a valid SARIF 2.1.0 file and exposes sarif-file.
begin_case report-sarif 0
run_action INPUT_COMMAND=report INPUT_SARIF=true
end_case
expect_in "$case_dir/outputs" "sarif-file="
sarif_path="$(sed -n 's/^sarif-file=//p' "$case_dir/outputs" | tail -n1)"
expect_file "$sarif_path"
if ! python3 - "$sarif_path" <<'SARIF_PY'
import json
import sys

document = json.load(open(sys.argv[1], encoding="utf-8"))
assert document["version"] == "2.1.0", document.get("version")
run = document["runs"][0]
assert run["tool"]["driver"]["name"] == "nasca"
assert run["tool"]["driver"]["rules"], "rules present"
for result in run["results"]:
    assert result["ruleId"].startswith("nasca/")
    assert result["message"]["text"]
    assert result["partialFingerprints"]["nascaFinding/v1"]
SARIF_PY
then
  failures=$((failures + 1))
  echo "FAIL $case_name: SARIF export failed its structural assertions" >&2
fi
expect_in "$case_dir/summary" "| SARIF |"

# 11c. sarif is rejected for commands that produce no findings document.
begin_case sarif-unsupported 2
run_action INPUT_COMMAND=doctor INPUT_SARIF=true
end_case
expect_in "$case_dir/stderr" "sarif: not supported"

# 11. explain resolves a route target.
begin_case explain 0
run_action INPUT_COMMAND=explain INPUT_TARGET='GET /users/{id}'
end_case
expect_in "$case_dir/summary" "| Resolved | yes |"

# 12. json: false keeps the human output and still writes a summary.
begin_case report-text 0
run_action INPUT_COMMAND=report INPUT_JSON=false
end_case
expect_in "$case_dir/stdout" "route coverage:"
expect_in "$case_dir/summary" "| Exit code | 0 |"

# 13. check succeeds (degraded cleanly when vimanam is absent).
begin_case check 0
run_action INPUT_COMMAND=check
end_case
expect_in "$case_dir/summary" "| Status |"

# 14. probe succeeds generating a plan from the spec (no live requests).
begin_case probe-plan 0
run_action INPUT_COMMAND=probe INPUT_ARGS="--plan-from-spec --out probe-plan.toml --force"
end_case
expect_in "$case_dir/summary" "| Ready steps |"

# 15. refresh succeeds in dry-run mode against a git base.
begin_case refresh 0
prepare_git_fixture
run_action INPUT_COMMAND=refresh INPUT_FROM="$case_from" INPUT_DRY_RUN=true
end_case
expect_in "$case_dir/summary" "| Dry run | yes |"

# 16. doctor succeeds.
begin_case doctor 0
run_action INPUT_COMMAND=doctor
end_case
expect_in "$case_dir/summary" "| Checks |"

# 17. repo "." + working-directory: the workspace is still opened at the repo
#     root, not at src/.
begin_case working-dir-repo 0
run_action INPUT_COMMAND=verify INPUT_REPO=. INPUT_WORKING_DIRECTORY=src
end_case
expect_in "$case_dir/summary" "| Checked elements | 14 |"
expect_absent "$case_repo/src/.nasca"

# 18. absolute repo + working-directory: the policy at the repo root is still
#     found (a silent pass would be a gate bypass).
begin_case working-dir-policy 1
printf '[policy]\nmax_drop_rate_bps = 0\n' >"$case_repo/nasca.toml"
run_action INPUT_COMMAND=verify INPUT_REPO="$case_repo" INPUT_WORKING_DIRECTORY=src
end_case
expect_in "$case_dir/outputs" "policy-passed=false"

# 19. spec/evidence are resolved next to the caller, not the working directory.
begin_case working-dir-spec 0
run_action INPUT_COMMAND=verify INPUT_SPEC=openapi.yaml INPUT_EVIDENCE=evidence.json \
  INPUT_STRICT=true INPUT_WORKING_DIRECTORY=src
end_case
expect_in "$case_dir/summary" "| Valid elements | 14 |"

# 20. Unknown commands are rejected clearly.
begin_case bad-command 2
run_action INPUT_COMMAND=frobnicate
end_case
expect_in "$case_dir/stderr" "unsupported command"

# 21. Remote probe flags must be paired.
begin_case probe-pairing 2
run_action INPUT_COMMAND=probe INPUT_ALLOW_REMOTE=true
end_case
expect_in "$case_dir/stderr" "must be set together"

# 22. comment only makes sense with changes.
begin_case comment-requires-changes 2
run_action INPUT_COMMAND=report INPUT_COMMENT=true
end_case
expect_in "$case_dir/stderr" "only supported with command 'changes'"

# 23. Annotation and summary escaping: `%` becomes `%25`, newlines collapse,
#     and pipes in table cells are escaped.
begin_case summary-escaping 0
cat >"$case_dir/report.json" <<'JSON'
{"passed": false, "violations": [{"rule": "x", "message": "bad | value 50%\nsecond line"}], "current": {}}
JSON
GITHUB_OUTPUT="$case_dir/outputs" GITHUB_STEP_SUMMARY="$case_dir/summary" \
  NASCA_CMD=policy NASCA_EXIT=1 NASCA_JSON="$case_dir/report.json" \
  NASCA_EMIT_JSON=true NASCA_OUTDIR="$case_dir" \
  python3 "${root}/scripts/action/summarize.py" >"$case_dir/stdout" 2>"$case_dir/stderr"
case_code=$?
cat >"$case_dir/explain.json" <<'JSON'
{"target": "GET /x|y", "resolved": false, "task": null, "evidence": [], "drops": []}
JSON
GITHUB_OUTPUT="$case_dir/outputs" GITHUB_STEP_SUMMARY="$case_dir/summary" \
  NASCA_CMD=explain NASCA_EXIT=0 NASCA_JSON="$case_dir/explain.json" \
  NASCA_EMIT_JSON=true NASCA_OUTDIR="$case_dir" \
  python3 "${root}/scripts/action/summarize.py" >>"$case_dir/stdout" 2>>"$case_dir/stderr"
end_case
expect_in "$case_dir/stdout" "bad | value 50%25 second line"
expect_in "$case_dir/summary" 'GET /x\|y'

# 23b. A port record without a grade is not mislabeled as PORT-DRIFT.
case_name=summary-unknown-grade
case_dir="$tmp/cases/$case_name"
mkdir -p "$case_dir"
cat >"$case_dir/report.json" <<'JSON'
{"profile":"port","port_gate":{"passed":false,"added":0,"missing":0,"changed":1},"changes":[{"kind":"mystery_change","pointer":"/p"}]}
JSON
if GITHUB_OUTPUT="$case_dir/outputs" GITHUB_STEP_SUMMARY="$case_dir/summary" \
  NASCA_CMD=changes NASCA_EXIT=3 NASCA_JSON="$case_dir/report.json" \
  NASCA_EMIT_JSON=true NASCA_OUTDIR="$case_dir" NASCA_PORT_GATE=true \
  python3 "${root}/scripts/action/summarize.py" >"$case_dir/stdout" 2>"$case_dir/stderr"; then
  echo "ok   $case_name (exit 0)"
else
  failures=$((failures + 1))
  echo "FAIL $case_name: summarize.py failed" >&2
  cat "$case_dir/stderr" >&2
fi
expect_in "$case_dir/summary" "| UNKNOWN-GRADE | mystery_change |"
expect_not_in "$case_dir/summary" "PORT-DRIFT"
expect_not_in "$case_dir/stdout" "PORT-DRIFT"

# 24. The installer rejects an unsupported platform when prebuilt is forced.
case_name=install-unsupported
if RUNNER_OS=Plan9 RUNNER_ARCH=MIPS INPUT_INSTALL_METHOD=prebuilt INPUT_VERSION=v0.3.0 \
  bash "${root}/scripts/action/install-nasca.sh" >/dev/null 2>"$tmp/install.err"; then
  failures=$((failures + 1))
  echo "FAIL install-unsupported: expected a non-zero exit" >&2
else
  echo "ok   install-unsupported (exit 1)"
  expect_in "$tmp/install.err" "no prebuilt binary"
fi

# 25. install-method auto falls back to cargo when the prebuilt download fails.
case_name=install-auto-fallback
fallback="$tmp/install-auto-fallback"
mkdir -p "$fallback/bin"
cat >"$fallback/bin/cargo" <<EOF
#!/usr/bin/env bash
echo "cargo \$*" >>"$fallback/cargo.log"
EOF
cat >"$fallback/bin/nasca" <<'EOF'
#!/usr/bin/env bash
echo "nasca 9.9.9"
EOF
cat >"$fallback/bin/curl" <<'EOF'
#!/usr/bin/env bash
exit 22
EOF
chmod +x "$fallback/bin"/*
if PATH="$fallback/bin:$PATH" INPUT_INSTALL_METHOD=auto INPUT_VERSION=v0.0.0-nope \
  RUNNER_OS=Linux RUNNER_ARCH=X64 RUNNER_TEMP="$fallback/tmp" \
  bash "${root}/scripts/action/install-nasca.sh" >"$fallback/log" 2>&1; then
  echo "ok   install-auto-fallback (exit 0)"
  expect_in "$fallback/cargo.log" "install nasca --locked --force --version 0.0.0-nope"
  expect_in "$fallback/log" "falling back to cargo"
else
  failures=$((failures + 1))
  echo "FAIL install-auto-fallback: expected the cargo fallback to succeed" >&2
  cat "$fallback/log" >&2
fi

# 26. prebuilt mode still fails hard when the download fails.
case_name=install-prebuilt-failure
prebuilt="$tmp/install-prebuilt-failure"
mkdir -p "$prebuilt/bin"
cat >"$prebuilt/bin/curl" <<'EOF'
#!/usr/bin/env bash
exit 22
EOF
chmod +x "$prebuilt/bin/curl"
if PATH="$prebuilt/bin:$PATH" INPUT_INSTALL_METHOD=prebuilt INPUT_VERSION=v0.0.0-nope \
  RUNNER_OS=Linux RUNNER_ARCH=X64 RUNNER_TEMP="$prebuilt/tmp" \
  bash "${root}/scripts/action/install-nasca.sh" >"$prebuilt/log" 2>&1; then
  failures=$((failures + 1))
  echo "FAIL install-prebuilt-failure: expected a non-zero exit" >&2
else
  echo "ok   install-prebuilt-failure (exit 1)"
  expect_in "$prebuilt/log" "failed to install the prebuilt Nasca release"
fi

if [ "$failures" -ne 0 ]; then
  echo "${failures} action test(s) failed" >&2
  exit 1
fi
echo "all action tests passed"
