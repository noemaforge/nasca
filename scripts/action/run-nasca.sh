#!/usr/bin/env bash
# Run one Nasca command for the Nasca composite GitHub Action.
#
# Reads the action inputs from INPUT_* environment variables (the composite
# action maps them), captures the output, writes action outputs and the job
# summary, and exits with the command's exit code (or 1 when fail-on-breaking
# trips). No model is ever called: this only runs the deterministic CLI.
set -uo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

fail() {
  printf '::error::%s\n' "$*" >&2
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    printf 'exit-code=2\nexit-code-class=usage\n' >>"$GITHUB_OUTPUT"
  fi
  exit 2
}

is_true() {
  case "${1:-}" in
    true | TRUE | True | 1 | yes) return 0 ;;
    *) return 1 ;;
  esac
}

nasca_bin="${INPUT_NASCA:-nasca}"
# Resolve to an absolute path before changing directories.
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
if ! command -v "$nasca_bin" >/dev/null 2>&1 && [ ! -x "$nasca_bin" ]; then
  fail "nasca binary not found: '$nasca_bin' (set the 'nasca' input or let the install step run)"
fi

cmd="${INPUT_COMMAND:-verify}"
port_gate=false
is_true "${INPUT_PORT_GATE:-false}" && port_gate=true
if $port_gate; then
  cmd=changes
fi

# Every relative path input is resolved against the caller's directory, before
# `working-directory` changes it. The repo, spec, evidence, policy, baseline,
# probe config and output directory therefore keep their meaning when a
# workflow runs the action from a subdirectory.
caller_pwd="$(pwd)"
absolute_path() {
  local path="$1"
  [ -n "$path" ] || return 0
  case "$path" in
    /*) printf '%s\n' "$path" ;;
    *)
      local dir base
      dir="$(dirname "$path")"
      base="$(basename "$path")"
      if dir="$(cd "$dir" 2>/dev/null && pwd)"; then
        printf '%s/%s\n' "$dir" "$base"
      else
        printf '%s/%s\n' "$caller_pwd" "$path"
      fi
      ;;
  esac
}

repo="$(absolute_path "${INPUT_REPO:-.}")"
workdir="$(absolute_path "${INPUT_WORKING_DIRECTORY:-$repo}")"
spec="$(absolute_path "${INPUT_SPEC:-}")"
evidence="$(absolute_path "${INPUT_EVIDENCE:-}")"
spec_a="$(absolute_path "${INPUT_SPEC_A:-}")"
spec_b="$(absolute_path "${INPUT_SPEC_B:-}")"
briefs="$(absolute_path "${INPUT_BRIEFS:-}")"
port_source="$(absolute_path "${INPUT_PORT_SOURCE:-}")"
config="$(absolute_path "${INPUT_CONFIG:-}")"
baseline="$(absolute_path "${INPUT_BASELINE:-}")"
policy_input="$(absolute_path "${INPUT_POLICY:-}")"
vimanam="${INPUT_VIMANAM:-}"
case "$vimanam" in
  */*) vimanam="$(absolute_path "$vimanam")" ;;
esac

[ -d "$repo" ] || fail "repository root does not exist: $repo"
[ -d "$workdir" ] || fail "working directory does not exist: $workdir"
outdir="$(absolute_path "${INPUT_OUTPUT_DIR:-${RUNNER_TEMP:-/tmp}/nasca-action}")"
cd "$workdir" || fail "cannot enter $workdir"
mkdir -p "$outdir" || fail "cannot create output directory $outdir"

json_mode=false
is_true "${INPUT_JSON:-true}" && json_mode=true
strict=false
is_true "${INPUT_STRICT:-false}" && strict=true
sarif=false
is_true "${INPUT_SARIF:-false}" && sarif=true

sub=("$cmd")
args=()
case "$cmd" in
  verify)
    if [ -n "$spec" ]; then
      [ -z "$policy_input" ] ||
        fail "verify: 'spec' (portable mode) and 'policy' (workspace mode) are mutually exclusive"
      args+=(--spec "$spec")
      [ -n "$evidence" ] && args+=(--evidence "$evidence")
      if $strict; then args+=(--strict); fi
    else
      policy="$policy_input"
      if [ -z "$policy" ] && [ -f "$repo/nasca.toml" ]; then
        policy="$repo/nasca.toml"
      fi
      [ -n "$policy" ] && args+=(--policy "$policy")
      if [ -n "$baseline" ]; then
        [ -n "$policy" ] || fail "verify: 'baseline' requires 'policy'"
        args+=(--baseline "$baseline")
      fi
    fi
    ;;
  policy)
    sub=(policy check)
    policy="$policy_input"
    if [ -z "$policy" ] && [ -f "$repo/nasca.toml" ]; then
      policy="$repo/nasca.toml"
    fi
    [ -n "$policy" ] && args+=(--policy "$policy")
    [ -n "$baseline" ] && args+=(--baseline "$baseline")
    ;;
  assemble)
    if $strict; then args+=(--strict); fi
    ;;
  check)
    [ -n "$spec" ] && args+=(--spec "$spec")
    [ -n "$vimanam" ] && args+=(--vimanam "$vimanam")
    ;;
  probe)
    [ -n "$config" ] && args+=(--config "$config")
    allow_remote=false
    confirm_remote=false
    is_true "${INPUT_ALLOW_REMOTE:-false}" && allow_remote=true
    is_true "${INPUT_CONFIRM_REMOTE:-false}" && confirm_remote=true
    if [ "$allow_remote" != "$confirm_remote" ]; then
      fail "probe: 'allow-remote' and 'confirm-remote' must be set together"
    fi
    $allow_remote && args+=(--allow-remote)
    $confirm_remote && args+=(--confirm-remote)
    ;;
  changes)
    if $port_gate; then
      args+=(--profile port)
      if [ -n "$spec_a" ] || [ -n "$spec_b" ]; then
        [ -n "$spec_a" ] && [ -n "$spec_b" ] ||
          fail "port-gate: 'spec-a' and 'spec-b' are required together"
        [ -z "${INPUT_FROM:-}" ] && [ -z "${INPUT_TO:-}" ] && [ -z "$spec" ] ||
          fail "port-gate: spec-a/spec-b are mutually exclusive with from/to/spec"
        args+=(--spec-a "$spec_a" --spec-b "$spec_b")
        [ -n "$port_source" ] && args+=(--port-source "$port_source")
      else
        [ -z "$port_source" ] || fail "port-gate: port-source requires spec-a + spec-b"
        [ -n "${INPUT_FROM:-}" ] ||
          fail "port-gate: provide spec-a + spec-b, or use git mode with 'from' (briefs only scopes the comparison)"
        args+=(--from "$INPUT_FROM")
        [ -n "${INPUT_TO:-}" ] && args+=(--to "$INPUT_TO")
        if [ -n "$spec" ]; then
          # `nasca changes --spec` requires a path relative to the repository root.
          repo_canon="$(cd "$repo" && pwd)"
          case "$spec" in
            "$repo_canon"/*) args+=(--spec "${spec#"$repo_canon"/}") ;;
            *) fail "port-gate: spec must be inside the repository root ($repo_canon)" ;;
          esac
        fi
      fi
      [ -n "$briefs" ] && args+=(--briefs "$briefs")
      is_true "${INPUT_ALLOW_ADDED:-false}" && args+=(--allow-added)
      is_true "${INPUT_ALLOW_MISSING:-false}" && args+=(--allow-missing)
      is_true "${INPUT_SKIP_EVIDENCE:-false}" && args+=(--skip-evidence)
      [ -n "${INPUT_ACCEPT_FINGERPRINT_SKEW:-}" ] &&
        args+=(--accept-fingerprint-skew "$INPUT_ACCEPT_FINGERPRINT_SKEW")
    else
      [ -n "${INPUT_FROM:-}" ] || fail "changes: the 'from' input is required"
      args+=(--from "$INPUT_FROM")
      [ -n "${INPUT_TO:-}" ] && args+=(--to "$INPUT_TO")
      if [ -n "$spec" ]; then
        # `nasca changes --spec` requires a path relative to the repository root.
        repo_canon="$(cd "$repo" && pwd)"
        case "$spec" in
          "$repo_canon"/*) args+=(--spec "${spec#"$repo_canon"/}") ;;
          *) fail "changes: spec must be inside the repository root ($repo_canon)" ;;
        esac
      fi
      [ -n "$vimanam" ] && args+=(--vimanam "$vimanam")
    fi
    ;;
  explain)
    [ -n "${INPUT_TARGET:-}" ] || fail "explain: the 'target' input is required"
    sub=(explain "$INPUT_TARGET")
    ;;
  report)
    ;;
  refresh)
    [ -n "${INPUT_FROM:-}" ] && args+=(--since "$INPUT_FROM")
    is_true "${INPUT_DRY_RUN:-false}" && args+=(--dry-run)
    ;;
  doctor)
    [ -n "$vimanam" ] && args+=(--vimanam "$vimanam")
    ;;
  *)
    fail "unsupported command '$cmd' (expected verify, assemble, check, policy, probe, changes, explain, report, refresh or doctor)"
    ;;
esac

# SARIF is supported where findings exist: verify (stale/policy), report
# (drops, type/semantic/path/hygiene/completeness/stale/policy), check
# (hygiene), policy check (violations), and the port gate (port records). The
# file is written to the output directory for upload-sarif via `sarif-file`.
sarif_file=""
if $sarif; then
  case "$cmd" in
    verify | report | check | policy) ;;
    changes)
      $port_gate || fail "sarif: changes requires port-gate: true"
      ;;
    *) fail "sarif: not supported for command '$cmd' (expected verify, report, check, policy or port-gate)" ;;
  esac
  sarif_file="${outdir}/nasca-${cmd}.sarif"
  args+=(--sarif "$sarif_file")
fi

comment=false
is_true "${INPUT_COMMENT:-false}" && comment=true
if $comment && [ "$cmd" != "changes" ]; then
  fail "comment: only supported with command 'changes'"
fi

emit_json=false
if $json_mode && ! { [ "$cmd" = "changes" ] && $comment; }; then
  emit_json=true
fi

# Extra raw CLI args, split on whitespace (no shell quoting).
if [ -n "${INPUT_ARGS:-}" ]; then
  read -r -a extra_args <<<"${INPUT_ARGS}"
  args+=("${extra_args[@]}")
fi
if $emit_json; then args+=(--json); fi
args+=(--repo "$repo")

printf '+ %s' "$nasca_bin"
printf ' %q' "${sub[@]}" "${args[@]}"
printf '\n'

if $emit_json; then
  out_file="${outdir}/nasca-${cmd}.json"
else
  out_file="${outdir}/nasca-${cmd}.md"
fi
err_file="${outdir}/nasca-${cmd}.err"

if $emit_json; then
  "$nasca_bin" "${sub[@]}" "${args[@]}" >"$out_file" 2>"$err_file"
  code=$?
else
  "$nasca_bin" "${sub[@]}" "${args[@]}" 2>"$err_file" | tee "$out_file"
  code=${PIPESTATUS[0]}
fi
if [ -s "$err_file" ]; then
  cat "$err_file" >&2
fi
if [ "$code" -ne 0 ] && [ -s "$out_file" ]; then
  printf -- '--- nasca output ---\n' >&2
  head -c 20000 "$out_file" >&2
  printf '\n' >&2
fi

append_output() {
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    printf '%s=%s\n' "$1" "$2" >>"$GITHUB_OUTPUT"
  fi
}

version="$("$nasca_bin" --version 2>/dev/null || true)"

fail_on_breaking=false
is_true "${INPUT_FAIL_ON_BREAKING:-false}" && fail_on_breaking=true
# The port gate already fails with its stable 3/4/5 classes; never collapse
# those to the standard profile's optional breaking-change exit 1.
if $port_gate; then fail_on_breaking=false; fi
rm -f "${outdir}/.action-fail"

if command -v python3 >/dev/null 2>&1; then
  NASCA_CMD="$cmd" \
    NASCA_EXIT="$code" \
    NASCA_JSON="$out_file" \
    NASCA_ERR_FILE="$err_file" \
    NASCA_EMIT_JSON="$emit_json" \
    NASCA_OUTDIR="$outdir" \
    NASCA_FAIL_ON_BREAKING="$fail_on_breaking" \
    NASCA_PORT_GATE="$port_gate" \
    NASCA_VERSION="$version" \
    NASCA_SARIF="$sarif_file" \
    python3 "${script_dir}/summarize.py" || true
  if [ -f "${outdir}/.action-fail" ]; then
    reason="$(cat "${outdir}/.action-fail")"
    rm -f "${outdir}/.action-fail"
    printf '::error::%s\n' "$reason"
    code=1
  fi
else
  printf '::warning::python3 not found; skipping the Nasca job summary\n'
  if $port_gate; then
    # Keep the machine outputs useful without Python. JSON records and Markdown
    # grade lines both have one entry per record, so either can supply the count.
    if $emit_json; then
      findings="$(grep -o '"grade"[[:space:]]*:' "$out_file" | wc -l | tr -d ' ' || true)"
    else
      findings="$(grep -c '^- \*\*\(PORT-DRIFT\|PORT-ADDED\|PORT-MISSING\|EVIDENCE-MISSING\|FINGERPRINT-SKEW\|OUT-OF-SCOPE\)\*\*' "$out_file" || true)"
    fi
    append_output "findings" "${findings:-0}"
    case "$code" in
      3 | 4 | 5) printf '::error::nasca port gate failed with exit %s; see %s\n' "$code" "$out_file" ;;
    esac
  fi
fi

# Shell fallback for the breaking-change gate: works without python3 and for
# markdown-only runs (comment: true or json: false), where the report has no
# JSON to parse. Reads the JSON summary or the markdown summary line.
if $fail_on_breaking && [ "$cmd" = "changes" ] && [ "$code" -eq 0 ]; then
  breaking=""
  if [ -s "$out_file" ]; then
    breaking="$(grep -o '"breaking": *[0-9][0-9]*' "$out_file" | head -n1 | grep -o '[0-9][0-9]*$' || true)"
    if [ -z "$breaking" ]; then
      breaking="$(sed -n 's/.*\*\*Summary:\*\* \([0-9][0-9]*\) breaking.*/\1/p' "$out_file" | head -n1 || true)"
    fi
  fi
  if [ -n "$breaking" ] && [ "$breaking" -gt 0 ]; then
    printf '::error::nasca changes: %s breaking contract change(s) detected\n' "$breaking"
    code=1
  fi
fi

case "$code" in
  0) exit_code_class=pass ;;
  3) exit_code_class=drift ;;
  4) exit_code_class=missing-evidence ;;
  5) exit_code_class=fingerprint-skew ;;
  2) exit_code_class=usage ;;
  *) exit_code_class=error ;;
esac
append_output "exit-code" "$code"
append_output "exit-code-class" "$exit_code_class"
append_output "command" "$cmd"
append_output "nasca-version" "$version"
append_output "report" "$out_file"
if [ -n "$sarif_file" ] && [ -f "$sarif_file" ]; then
  append_output "sarif-file" "$sarif_file"
fi
if [ "$cmd" = "changes" ] && $comment; then
  append_output "markdown" "$out_file"
fi

if $comment; then
  if [ -s "$out_file" ] && head -n1 "$out_file" | grep -q '^# Contract change report'; then
    if command -v gh >/dev/null 2>&1; then
      # shellcheck disable=SC2086 # optional PR number: expand only when set
      if ! GH_TOKEN="${INPUT_TOKEN:-}" gh pr comment ${INPUT_PR_NUMBER:+"$INPUT_PR_NUMBER"} \
        --body-file "$out_file"; then
        printf '::warning::failed to post the Nasca contract change comment\n'
      fi
    else
      printf '::warning::gh not found; cannot post the Nasca contract change comment\n'
    fi
  fi
fi

exit "$code"
