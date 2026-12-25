#!/usr/bin/env python3
"""Render the Nasca action summary, annotations and outputs from a CLI report.

Called by run-nasca.sh after the command finishes. Reads the captured JSON (or
markdown) report and appends a table to $GITHUB_STEP_SUMMARY, writes action
outputs to $GITHUB_OUTPUT, prints GitHub annotations, and records a forced
failure for `fail-on-breaking` in $NASCA_OUTDIR/.action-fail.
"""

import json
import os
import re


def get(value, *keys, default=None):
    for key in keys:
        if isinstance(value, dict) and key in value:
            value = value[key]
        else:
            return default
    return value


def as_int(value):
    try:
        return int(value)
    except (TypeError, ValueError):
        return 0


def rate_bps(value):
    if isinstance(value, dict):
        return as_int(value.get("basis_points"))
    return as_int(value)


def pct(basis_points):
    return f"{basis_points / 100:.1f}%"


def one_line(message, limit=1000):
    message = " ".join(str(message).split())
    return message if len(message) <= limit else message[: limit - 3] + "..."


def escape_annotation(message):
    """Escape a GitHub Actions annotation message (workflow command rules)."""
    return (
        str(message)
        .replace("%", "%25")
        .replace("\r", "%0D")
        .replace("\n", "%0A")
    )


def escape_table(value):
    """Keep one markdown table row per value: no newlines, escaped pipes."""
    return " ".join(str(value).split()).replace("|", "\\|")


# `nasca changes` prints markdown by default; its summary line carries the
# counts the fail-on-breaking gate and the findings output need.
CHANGES_MARKDOWN_SUMMARY = re.compile(
    r"\*\*Summary:\*\*\s*(\d+)\s*breaking\s*·\s*(\d+)\s*non-breaking\s*·\s*(\d+)\s*review"
)
PORT_MARKDOWN_SUMMARY = re.compile(
    r"\*\*Port gate:\*\*\s*(pass|fail)\s*\(exit\s*(\d+)\)\s*·\s*added\s*(\d+)"
    r"\s*·\s*missing\s*(\d+)\s*·\s*changed\s*(\d+)"
)
PORT_MARKDOWN_RECORD = re.compile(
    r"^-\s*\*\*(PORT-DRIFT|PORT-ADDED|PORT-MISSING|EVIDENCE-MISSING|"
    r"FINGERPRINT-SKEW|OUT-OF-SCOPE)\*\*\s+(\S+)\s+at\s+`([^`]+)`",
    re.MULTILINE,
)


def exit_code_class(code):
    return {
        0: "pass",
        3: "drift",
        4: "missing-evidence",
        5: "fingerprint-skew",
        2: "usage",
    }.get(code, "error")


def original_citation(item):
    citation = get(item, "evidence_before", "citation", default={}) or {}
    file = citation.get("file")
    if not file:
        return "none recorded"
    start = as_int(citation.get("start_line"))
    end = as_int(citation.get("end_line"))
    return f"{file}:{start}" if start == end else f"{file}:{start}-{end}"


def stale_message(item):
    pointer = item.get("pointer") or item.get("target_key") or "?"
    reason = item.get("drop_reason") or item.get("reason") or "stale"
    detail = item.get("detail") or ""
    return f"stale citation {pointer}: {reason}" + (f" - {detail}" if detail else "")


def main():
    cmd = os.environ.get("NASCA_CMD", "verify")
    code = as_int(os.environ.get("NASCA_EXIT", "0"))
    json_path = os.environ.get("NASCA_JSON", "")
    emit_json = os.environ.get("NASCA_EMIT_JSON", "true") == "true"
    fail_on_breaking = os.environ.get("NASCA_FAIL_ON_BREAKING", "false") == "true"
    port_gate = os.environ.get("NASCA_PORT_GATE", "false") == "true"
    version = os.environ.get("NASCA_VERSION", "")
    outdir = os.environ.get("NASCA_OUTDIR", "")
    sarif = os.environ.get("NASCA_SARIF", "")

    data = None
    if emit_json and json_path and os.path.isfile(json_path) and os.path.getsize(json_path):
        try:
            with open(json_path, encoding="utf-8") as handle:
                data = json.load(handle)
        except (OSError, ValueError):
            data = None
    # CLI errors go to stderr as a JSON envelope even with --json.
    err_path = os.environ.get("NASCA_ERR_FILE", "")
    if data is None and err_path and os.path.isfile(err_path):
        try:
            with open(err_path, encoding="utf-8") as handle:
                text = handle.read().strip()
            if text.startswith("{"):
                data = json.loads(text)
        except (OSError, ValueError):
            data = None

    outputs = {
        "policy-passed": "",
        "violations": "",
        "findings": "",
        "spec": "",
        "evidence": "",
    }
    rows = []
    record_rows = []
    annotations = []
    fail_reason = ""

    if isinstance(data, dict) and isinstance(data.get("error"), dict):
        error = data["error"]
        annotations.append(("error", f"{error.get('code', 'error')}: {error.get('message', '')}"))

    elif isinstance(data, dict) and "passed" in data and "violations" in data:
        # PolicyReport from `policy check` or `verify --policy`.
        passed = bool(data.get("passed"))
        violations = data.get("violations") or []
        outputs["policy-passed"] = "true" if passed else "false"
        outputs["violations"] = str(len(violations))
        outputs["findings"] = str(len(violations))
        rows.append(("Policy", "passed" if passed else "failed"))
        rows.append(("Violations", str(len(violations))))
        current = data.get("current") or {}
        if isinstance(current, dict) and current:
            rows.append(("Route coverage", pct(rate_bps(current.get("route_coverage")))))
            rows.append(("Drop rate", pct(rate_bps(current.get("drop_rate")))))
            rows.append(
                ("Response schema coverage", pct(rate_bps(current.get("response_schema_coverage"))))
            )
            for key, label in (
                ("stale_citations", "Stale citations"),
                ("type_mismatches", "Type mismatches"),
                ("semantic_findings", "Semantic findings"),
                ("hygiene_requeues", "Hygiene requeues"),
                ("unknown_completeness", "Unknown completeness"),
                ("unresolved_mounts", "Unresolved mounts"),
                ("observed_evidence", "Observed evidence"),
            ):
                rows.append((label, str(as_int(current.get(key)))))
        for violation in violations[:20]:
            annotations.append(
                ("error", f"policy {violation.get('rule', '?')}: {violation.get('message', '')}")
            )

    elif isinstance(data, dict) and cmd == "verify":
        if data.get("mode") == "standalone":
            checked = as_int(data.get("checked"))
            valid = as_int(data.get("valid"))
            stale = data.get("stale") or []
            missing = data.get("missing_evidence") or []
            orphan = data.get("orphan_evidence") or []
            resets = data.get("observed_resets") or []
            errors = data.get("evidence_errors") or []
            outputs["spec"] = str(data.get("spec") or "")
            outputs["evidence"] = str(data.get("evidence") or "")
            outputs["findings"] = str(len(stale) + len(missing) + len(orphan) + len(errors))
            rows.extend(
                [
                    ("Mode", "standalone"),
                    ("Spec", outputs["spec"]),
                    ("Evidence", outputs["evidence"]),
                    ("Checked elements", str(checked)),
                    ("Valid elements", str(valid)),
                    ("Stale citations", str(len(stale))),
                    ("Missing evidence", str(len(missing))),
                    ("Orphan evidence", str(len(orphan))),
                    ("Observed resets", str(len(resets))),
                    ("Evidence errors", str(len(errors))),
                ]
            )
            level = "warning" if code == 0 else "error"
            for item in stale[:10]:
                annotations.append((level, stale_message(item)))
            for item in errors[:10]:
                annotations.append(("error", f"evidence error: {one_line(item)}"))
        else:
            checked = as_int(data.get("checked_elements"))
            valid = as_int(data.get("valid_elements"))
            stale = data.get("stale") or []
            resets = data.get("observed_resets") or []
            requeued = data.get("requeued_tasks") or []
            outputs["findings"] = str(len(stale))
            rows.extend(
                [
                    ("Checked elements", str(checked)),
                    ("Valid elements", str(valid)),
                    ("Stale citations", str(len(stale))),
                    ("Observed resets", str(len(resets))),
                    ("Requeued tasks", str(len(requeued))),
                ]
            )
            level = "warning" if code == 0 else "error"
            for item in stale[:10]:
                annotations.append((level, stale_message(item)))

    elif isinstance(data, dict) and cmd == "assemble":
        stale = data.get("stale") or []
        path_findings = data.get("path_findings") or []
        counts = data.get("counts") or {}
        outputs["spec"] = str(data.get("openapi_path") or "")
        outputs["evidence"] = str(data.get("evidence_path") or "")
        outputs["findings"] = str(len(stale) + len(path_findings))
        rows.extend(
            [
                ("Spec", outputs["spec"]),
                ("Evidence", outputs["evidence"]),
                ("Paths", str(as_int(data.get("paths")))),
                ("Operations", str(as_int(data.get("routes")))),
                ("Schemas", str(as_int(data.get("schemas")))),
                ("Evidence elements", str(as_int(counts.get("evidence_elements")))),
                ("Stale citations dropped", str(len(stale))),
                ("Path findings", str(len(path_findings))),
            ]
        )
        for item in stale[:10]:
            annotations.append(("warning", stale_message(item)))

    elif isinstance(data, dict) and cmd == "check":
        findings = data.get("findings") or []
        outputs["findings"] = str(len(findings))
        rows.extend(
            [
                ("Status", str(get(data, "status", "state", default="?"))),
                ("Vimanam", str(data.get("version") or "unavailable")),
                ("Findings", str(len(findings))),
                ("Requeues enqueued", str(as_int(data.get("requeues_enqueued")))),
            ]
        )
        for finding in findings[:10]:
            annotations.append(
                (
                    "warning",
                    f"{finding.get('kind', 'finding')} {finding.get('pointer', '')}: "
                    f"{finding.get('detail', '')}",
                )
            )

    elif isinstance(data, dict) and cmd == "report":
        route = data.get("route_coverage") or {}
        drop = data.get("drop_rate") or {}
        mix = data.get("evidence_mix") or {}
        hygiene = data.get("hygiene") or {}
        type_mismatches = data.get("type_mismatches") or {}
        semantic = data.get("semantic_findings") or {}
        totals = get(data, "completeness", "totals", default={}) or {}
        unknown = as_int(totals.get("unknown"))
        findings = (
            as_int(type_mismatches.get("total"))
            + as_int(semantic.get("total"))
            + as_int(hygiene.get("hygiene_findings"))
            + unknown
        )
        outputs["findings"] = str(findings)
        rows.extend(
            [
                (
                    "Route coverage",
                    f"{as_int(route.get('done'))}/{as_int(route.get('total'))}",
                ),
                ("Drop rate", pct(rate_bps(drop.get("rate")))),
                (
                    "Evidence mix",
                    f"static {as_int(mix.get('static'))} · cited {as_int(mix.get('cited'))} · "
                    f"inferred {as_int(mix.get('inferred'))} · observed {as_int(mix.get('observed'))}",
                ),
                ("Hygiene findings", str(as_int(hygiene.get("hygiene_findings")))),
                ("Type mismatches", str(as_int(type_mismatches.get("total")))),
                ("Semantic findings", str(as_int(semantic.get("total")))),
                ("Unknown completeness", str(unknown)),
            ]
        )

    elif isinstance(data, dict) and cmd == "changes" and data.get("profile") == "port":
        gate = data.get("port_gate") or {}
        changes = data.get("changes") or []
        outputs["findings"] = str(len(changes))
        rows.extend(
            [
                ("Profile", "port"),
                ("Port gate", "passed" if gate.get("passed") else "failed"),
                ("Exit class", exit_code_class(code)),
                ("Added", str(as_int(gate.get("added")))),
                ("Missing", str(as_int(gate.get("missing")))),
                ("Changed", str(as_int(gate.get("changed")))),
                ("Evidence missing", "yes" if gate.get("evidence_missing") else "no"),
                (
                    "Port citations",
                    "not checked"
                    if gate.get("evidence_stale") is None
                    else f"checked, {as_int(gate.get('evidence_stale'))} stale",
                ),
                ("Fingerprint skew", "yes" if gate.get("fingerprint_skew") else "no"),
            ]
        )
        if gate.get("briefs"):
            rows.append(("Brief scope", str(gate["briefs"])))
            rows.append(("Scoped operations", str(as_int(gate.get("scope_operations")))))
        for item in changes:
            grade = str(item.get("grade") or "UNKNOWN-GRADE")
            kind = str(item.get("kind") or "change")
            pointer = str(item.get("pointer") or "?")
            citation = original_citation(item)
            before = str(item.get("before") or "")
            after = str(item.get("after") or "")
            values = " → ".join(value for value in (before, after) if value)
            record_rows.append((grade, kind, pointer, values, citation))
            allowed = (
                (grade == "PORT-ADDED" and gate.get("allowed_added"))
                or (grade == "PORT-MISSING" and gate.get("allowed_missing"))
                or (grade == "EVIDENCE-MISSING" and gate.get("skip_evidence"))
                or (grade == "FINGERPRINT-SKEW" and gate.get("accepted_skew"))
            )
            level = "notice" if grade == "OUT-OF-SCOPE" else ("warning" if allowed or code == 0 else "error")
            detail = f"; {item.get('detail')}" if item.get("detail") else ""
            annotations.append(
                (level, f"{grade} {kind} at {pointer}; original citation: {citation}{detail}")
            )

    elif isinstance(data, dict) and cmd == "changes":
        summary = data.get("summary") or {}
        breaking = as_int(summary.get("breaking"))
        non_breaking = as_int(summary.get("non_breaking"))
        review = as_int(summary.get("review"))
        outputs["findings"] = str(breaking + non_breaking + review)
        rows.extend(
            [
                (
                    "From",
                    f"{get(data, 'from', 'reference', default='?')} "
                    f"({str(get(data, 'from', 'commit', default=''))[:7]})",
                ),
                (
                    "To",
                    f"{get(data, 'to', 'reference', default='?')} "
                    f"({str(get(data, 'to', 'commit', default=''))[:7]})",
                ),
                ("Engine", str(data.get("engine") or "?")),
                ("Breaking", str(breaking)),
                ("Non-breaking", str(non_breaking)),
                ("Review", str(review)),
                (
                    "Operations",
                    f"+{as_int(summary.get('operations_added'))} / "
                    f"-{as_int(summary.get('operations_removed'))} / "
                    f"~{as_int(summary.get('operations_changed'))}",
                ),
            ]
        )
        if fail_on_breaking and breaking:
            fail_reason = f"nasca changes: {breaking} breaking contract change(s) detected"

    elif cmd == "changes" and json_path and os.path.isfile(json_path):
        # Markdown report (comment, or json: false): parse the summary line so
        # the fail-on-breaking gate and the findings output still work.
        try:
            with open(json_path, encoding="utf-8") as handle:
                text = handle.read()
        except OSError:
            text = ""
        port_match = PORT_MARKDOWN_SUMMARY.search(text) if port_gate else None
        match = CHANGES_MARKDOWN_SUMMARY.search(text)
        if port_match:
            added, missing, changed = (as_int(port_match.group(i)) for i in (3, 4, 5))
            records = list(PORT_MARKDOWN_RECORD.finditer(text))
            outputs["findings"] = str(len(records))
            rows.extend(
                [
                    ("Profile", "port"),
                    ("Port gate", port_match.group(1)),
                    ("Exit class", exit_code_class(code)),
                    ("Added", str(added)),
                    ("Missing", str(missing)),
                    ("Changed", str(changed)),
                ]
            )
            for record in records:
                grade, kind, pointer = record.groups()
                record_rows.append((grade, kind, pointer, "", "see report"))
                level = "notice" if grade == "OUT-OF-SCOPE" else ("warning" if code == 0 else "error")
                annotations.append((level, f"{grade} {kind} at {pointer}"))
        elif match:
            breaking, non_breaking, review = (as_int(match.group(i)) for i in (1, 2, 3))
            outputs["findings"] = str(breaking + non_breaking + review)
            rows.extend(
                [
                    ("Breaking", str(breaking)),
                    ("Non-breaking", str(non_breaking)),
                    ("Review", str(review)),
                ]
            )
            if fail_on_breaking and breaking:
                fail_reason = f"nasca changes: {breaking} breaking contract change(s) detected"
        else:
            rows.append(("Output", json_path))

    elif isinstance(data, dict) and cmd == "explain":
        drops = data.get("drops") or []
        evidence = data.get("evidence") or []
        outputs["findings"] = str(len(drops))
        rows.extend(
            [
                ("Target", str(data.get("target") or "")),
                ("Resolved", "yes" if data.get("resolved") else "no"),
                ("Task status", str(get(data, "task", "status", default="?"))),
                ("Evidence elements", str(len(evidence))),
                ("Drops", str(len(drops))),
            ]
        )

    elif isinstance(data, dict) and cmd == "probe":
        if "ready_steps" in data:
            rows.extend(
                [
                    ("Base URL", str(data.get("base_url") or "")),
                    ("Steps", str(as_int(data.get("steps")))),
                    ("Ready steps", str(as_int(data.get("ready_steps")))),
                    ("Commented steps", str(as_int(data.get("commented_steps")))),
                    ("Auth configured", "yes" if data.get("auth_configured") else "no"),
                ]
            )
        else:
            steps = data.get("steps") or []
            errors = [step for step in steps if isinstance(step, dict) and step.get("error")]
            outputs["findings"] = str(len(errors))
            rows.extend(
                [
                    ("Base URL", str(data.get("base_url") or "")),
                    ("Steps", str(len(steps))),
                    ("Statuses matched", "yes" if data.get("all_statuses_matched") else "no"),
                    ("Step errors", str(len(errors))),
                    ("Auth configured", "yes" if data.get("auth_configured") else "no"),
                ]
            )
            for step in errors[:10]:
                annotations.append(("error", f"probe {step.get('name', '?')}: {step.get('error')}"))

    elif isinstance(data, dict) and cmd == "refresh":
        changed = data.get("changed_files") or []
        requeued = data.get("tasks_requeued") or []
        enqueued = data.get("tasks_enqueued") or []
        removed = data.get("tasks_removed") or []
        invalidated = as_int(data.get("invalidated_citations"))
        outputs["findings"] = str(invalidated)
        rows.extend(
            [
                ("Since", str(data.get("since") or "")),
                ("Changed files", str(len(changed))),
                ("Invalidated citations", str(invalidated)),
                ("Tasks requeued", str(len(requeued))),
                ("Tasks enqueued", str(len(enqueued))),
                ("Tasks removed", str(len(removed))),
                ("Dry run", "yes" if data.get("dry_run") else "no"),
            ]
        )

    elif isinstance(data, dict) and cmd == "doctor":
        checks = data.get("checks") or []
        summary = data.get("summary") or {}
        failures = [check for check in checks if check.get("status") == "fail"]
        warnings = [check for check in checks if check.get("status") == "warn"]
        outputs["findings"] = str(len(failures))
        rows.extend(
            [
                ("Checks", str(len(checks))),
                ("OK", str(as_int(summary.get("ok")))),
                ("Warnings", str(as_int(summary.get("warn")))),
                ("Failures", str(as_int(summary.get("fail")))),
            ]
        )
        for check in failures[:10]:
            annotations.append(("error", f"{check.get('id', '?')}: {check.get('message', '')}"))
        for check in warnings[:10]:
            annotations.append(("warning", f"{check.get('id', '?')}: {check.get('message', '')}"))

    else:
        rows.append(("Output", json_path or "(none)"))

    if sarif and os.path.isfile(sarif):
        rows.append(("SARIF", sarif))
    effective_code = 1 if fail_reason else code
    rows.append(("Exit code", str(effective_code)))

    # Console view (the JSON itself is kept in the report file).
    print(f"nasca {cmd}: exit {code}")
    for label, value in rows:
        print(f"  {label}: {value}")

    # Annotations, de-duplicated and capped so a noisy report cannot flood.
    seen = set()
    emitted = 0
    for level, message in annotations:
        message = one_line(message)
        if not message or message in seen or emitted >= 30:
            continue
        seen.add(message)
        print(f"::{level}::nasca: {escape_annotation(message)}")
        emitted += 1

    # Outputs.
    output_path = os.environ.get("GITHUB_OUTPUT", "")
    if output_path:
        with open(output_path, "a", encoding="utf-8") as handle:
            for key, value in outputs.items():
                if value:
                    handle.write(f"{key}={value}\n")

    # Job summary.
    summary_path = os.environ.get("GITHUB_STEP_SUMMARY", "")
    if summary_path:
        effective_code = 1 if fail_reason else code
        status = "failed" if effective_code else "passed"
        lines = [
            f"### Nasca `{cmd}`",
            "",
            f"**Result:** {status} (exit {effective_code})"
            + (f" · `{version}`" if version else ""),
            "",
        ]
        if rows:
            lines.extend(["| Metric | Value |", "| --- | --- |"])
            lines.extend(
                f"| {escape_table(label)} | {escape_table(value)} |" for label, value in rows
            )
            lines.append("")
        if record_rows:
            lines.extend(
                [
                    "| Grade | Record | Pointer | Before → after | Original citation |",
                    "| --- | --- | --- | --- | --- |",
                ]
            )
            lines.extend(
                "| "
                + " | ".join(escape_table(value) for value in record)
                + " |"
                for record in record_rows
            )
            lines.append("")
        if json_path and os.path.isfile(json_path):
            lines.append(f"Report: `{json_path}`")
            lines.append("")
        with open(summary_path, "a", encoding="utf-8") as handle:
            handle.write("\n".join(lines) + "\n")

    if fail_reason and outdir:
        with open(os.path.join(outdir, ".action-fail"), "w", encoding="utf-8") as handle:
            handle.write(fail_reason + "\n")


if __name__ == "__main__":
    main()
