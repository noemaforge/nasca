---
name: nasca
description: Generate a citation-backed OpenAPI 3.1.0 specification from a repository with Nasca over MCP. Use when asked to spec a codebase, document its REST API, draft OpenAPI operations or schemas, or fix citation-gate drops. Triggers on Nasca, "spec this repo", "generate openapi", "api spec from code", and OpenAPI 3.1 documentation tasks.
---

# Nasca

Thin skill wrapper over the Nasca MCP server. The server exposes the
`nasca_spec_repo` MCP prompt and twenty tools (`nasca_init`,
`nasca_discover`, `nasca_refresh`, `nasca_next`, `nasca_register_route`,
`nasca_submit`, `nasca_renew`, `nasca_assemble`, `nasca_check`, `nasca_probe`,
`nasca_report`, `nasca_explain`, `nasca_find_operation`, `nasca_impact`,
`nasca_unknowns`, `nasca_changes`, `nasca_evidence`, `nasca_find_schema`,
`nasca_usages`, `nasca_citations`). Read the prompt
or follow the workflow below. Never hand-write OpenAPI YAML yourself: Nasca
emits `openapi.yaml` and `evidence.json` only from verified `DraftFragment`
submissions.

## When to use

- The user wants an OpenAPI 3.1.0 spec for a repository that has none.
- You need to document routes, parameters, schemas, status codes, or auth with
  `file:line` provenance.
- A Nasca task batch needs drafting, or `nasca_submit` returned dropped
  elements that need corrected citations.

Do not use for editing an existing hand-written OpenAPI file or for calling a
model from inside Nasca (the binary makes zero LLM calls).

To see the pipeline end to end without a repository, run `nasca demo`
(offline; a bundled axum fixture with prerecorded drafts, a loopback probe,
and a stale-citation report of what `assemble` would requeue).
`nasca demo --keep` leaves the workspace in place so
`nasca explain GET /users/{id}` can be run against it.

## MCP setup

Add a stdio MCP server entry for the target repository. The generic shape
(mapped into `nexus claude`, `nexus codex`, and `nexus opencode` MCP config):

```json
{
  "mcpServers": {
    "nasca": {
      "command": "nasca",
      "args": ["mcp", "--repo", "."]
    }
  }
}
```

`nasca mcp --repo PATH` serves newline-delimited JSON-RPC over stdio on the
repository root configured at startup; stdout carries protocol frames only.

## Workflow

If the client supports MCP prompts, fetch `nasca_spec_repo` (optional string
arguments: `include` — comma/space-separated globs for `nasca_discover`;
`max_tasks` — positive cap on submitted tasks). Otherwise follow the same
order:

1. `nasca_init` if any tool reports `workspace_not_initialized`. Check its
   `git_location`: a monorepo service is `subdirectory` (commits come from the
   enclosing repository; every `file` you cite stays relative to the
   configured root). `ignored` means the root sits inside another
   repository that ignores it (a scratch copy): no commit is pinned and
   commit-reading tools fail with `repo_root_untracked`, so tell the user to
   run `git init` there or point the server at a tracked directory rather than
   working around it. `unindexed` (nothing under the root in the index, not
   ignored) can still be read at revisions that contain it, never the working
   tree. `uninitialized_submodule` needs `git submodule update --init` in the
   superproject; `tracking_unknown` (`repo_root_unknown`: git cannot read the
   index) needs the repository repaired. Never work around a refusal by
   citing paths from the enclosing repository.
2. `nasca_discover` with `{"include": [...]}` (empty list scans everything).
3. Loop on `nasca_next` (optional `lease_secs`, default 300, range
   1..=86400): claim schema tasks before route tasks; read the self-contained
   `source_spans`, `schema_index`, and `lease_expires_at`; draft a typed
   `DraftFragment` JSON object (`kind: "schema"` or `kind: "route"`).
4. `nasca_submit` with the returned `claim_id` and the fragment. The result
   reports `proposed == kept + dropped`, `task_status`, `lease_expires_at`,
   `kept_elements`, and `drops[]` with exact `drop_reason`s. Every submit
   refreshes `claimed_at` with the task's lease. When `dropped > 0`,
   `task_status` is `"claimed"`: the task stays claimed under the same
   `claim_id` (the partial verified fragment and drops are stored), so fix the
   citations against real source and resubmit the corrected fragment with the
   **same** `claim_id` — no re-claim. For long drafting, call `nasca_renew`
   with the `claim_id` (optional `lease_secs`) to heartbeat the lease. Only if
   the lease expired and the resubmit fails with `task_not_claimed`, claim the
   task again. `dropped == 0` marks the task `done` (`task_status: "done"`).
   Never fabricate citations or elements.
5. For routes missed by adapters (unsupported frameworks or dynamic paths),
   call `nasca_register_route` with a citation-gated operation span, then
   claim and draft the enqueued route task normally.
6. Repeat until no pending schema, route, or requeue tasks remain.
   After source changes, `nasca_refresh` (`{"since": "<ref>"}`, defaulting to
   the workspace pin) reconciles the workspace instead of a blind
   re-discovery: it retires removed routes/schemas as excluded
   `removed_since`, enqueues new ones, re-verifies only affected fragments
   (relocating moved citations and requeuing stale ones), and fans changed
   schemas out to dependent routes. It never touches tasks under an active
   lease, and `{"dry_run": true}` reports without mutating. Use
   `{"repin": true}` to move the workspace pin to `HEAD` afterwards.
7. `nasca_assemble` (optionally `{"inline_evidence": true}`) emits
   `openapi.yaml` + `evidence.json`; `nasca_report` prints coverage, drop
   rate, evidence mix, hygiene, and probe stats. To investigate one
   operation, schema property, task, or drop, call `nasca_explain` with
   `{"target": "<pointer | route key | schema name/property | task id>"}`
   (optional `kind` element-kind filter, `json: false` for human text): it
   returns the task's status/claim/lease, evidence grades with stored
   citations and source stages, attributed probe runs, drops with exact
   reasons, findings, completeness, and any requeue chain.
8. Optional: `nasca_probe` with `{"plan_from_spec": true}` (optional
   `out` relative path, default `nasca.probe.toml`, and `force` to overwrite;
   an existing plan otherwise fails with `output_exists`) generates a
   reviewable probe-plan skeleton from the assembled spec — ready GET steps,
   chained path parameters, auth env-template block, and commented
   state-changing steps with generated bodies — without executing requests.
   Then `nasca_probe` (default plan `nasca.probe.toml` under the repo root)
   runs a local probe, returns the same summary as `nasca probe --json`,
   upgrades confirmed kept elements to `observed(n)`, and enqueues requeue
   tasks for mismatches. Remote hosts require both `allow_remote` and
   `confirm_remote`, and the server must have been started with
   `nasca mcp --allow-remote-probes`; otherwise the call fails with
   `remote_not_permitted`. Report that to the user: only they can restart the
   server with that flag.

`nasca_check` runs `vimanam surface` on `openapi.yaml` (assembled on demand)
and enqueues requeue tasks for hygiene findings. When vimanam is missing or
does not provide a working `surface` subcommand, it returns a
successful degraded status with a warning and zero requeues; report that
rather than inventing findings. Leave its optional `vimanam` argument out:
it only accepts exactly `vimanam` or exactly the server-configured binary
(`nasca mcp --vimanam-bin PATH` or `NASCA_VIMANAM_BIN`); any other program name
or path is rejected with `invalid_arguments`.

## Querying an existing workspace

These eight tools are read-only: they answer questions from stored state and
never claim, submit, or write. Every list is bounded by `limit` (max 200),
pages with `offset`, and reports totals plus `truncated`. All use typed JSON
filters, never a query DSL.

- `nasca_find_operation` - which endpoint handles a behaviour. Filter by
  `query` (free text), `method`, `path`, `pattern` (glob), `handler`,
  `summary`, `tag`, or `service`; page with `limit`/`offset`.
- `nasca_find_schema` - schema-centric lookup by schema/property name, type,
  format, or grade/observed status. Returns schema/property pointers, matched
  properties, and their citations.
- `nasca_usages` - every operation referencing a schema directly or
  transitively through `$ref` chains, with the reference path; cycles
  terminate and nesting is capped.
- `nasca_citations` - inverse of `nasca_evidence`: every kept evidence element
  citing a file and optional line range, with canonical pointers.
- `nasca_impact` - what depends on a pointer, task, schema, route, or file
  (`target`, optional `line`; `limit`/`offset` page every section). Returns
  dependent routes with their reasons and attributed probe runs, dependency
  edges (#103), matching citations, requeues, and unknown completeness rows.
- `nasca_unknowns` - what is still unknown, absent, parked, or unresolved,
  from the completeness report plus parked schemas, unresolved mounts, and
  seed-unknown routes (`capability`/`subject` filters, `limit`/`offset`).
- `nasca_changes` - contract changes between committed revisions (`from`
  defaults to the workspace pin, `to` to `HEAD`; optional root-confined
  `spec`; `limit`/`offset` page the change list). The report is classified as
  breaking/review/non-breaking with evidence from both sides.
- `nasca_evidence` - how strongly one target is supported: grade, stored
  citation, source stage, observed probe runs, drops, and findings
  (`target`, optional `kind`, `limit`, `offset`).

Example: "I'm changing `User` - which endpoints break, and which were
exercised?" Call `nasca_impact` with `{"target":"User"}`; routes with
`observed_runs > 0` were exercised by a stored probe run, the rest are
citation-only. Follow up with `nasca_find_operation` for `/users` operations,
`nasca_evidence` for one route, and `nasca_unknowns` with
`{"subject":"schema:User"}` for what is still unreviewed.

## Downstream vimanam commands

The only vimanam integration exposed as a Nasca tool is `nasca_check`. Two
follow-on deliverables are external `vimanam` CLI commands (not Nasca tools),
run with the same configured binary (explicit `--vimanam`, `NASCA_VIMANAM_BIN`,
or `vimanam` on `PATH`):

- **Skill tree:** `vimanam openapi.yaml --output-mode skill -o ./<skill-out>`
  writes an agent-navigable `SKILL.md` tree into that output directory from
  the verified spec.
- **Breaking-change diff and timeline:** `vimanam diff <old> <new>` compares
  two spec revisions and classifies breaking, non-breaking, and review
  changes (`--from-ref`/`--to-ref`/`--spec` compare Git refs;
  `--fail-on-breaking` exits 3 on breaking changes). In vimanam 2.7.x,
  `vimanam history --from-ref <ref> --to-ref <ref> --spec <path>` emits a
  dated JSON timeline (`--refs tags` by default; use `--refs commits` to walk
  commits touching the spec).

## Citation rules

Every cited element carries
`{"file", "start_line", "end_line", "snippet"}`:

- `file` relative to the workspace root (the configured `--repo`, even when
  it is a subdirectory of a larger repository), `1 <= start_line <= end_line`, and spans of at most
  16 lines (`end_line - start_line <= 15`).
- `snippet` is the verbatim source at `[start_line..=end_line]` (trailing
  whitespace per line trimmed when compared). Keep indentation intact.
- Comments (`//`, `#`) are stripped before anchor checks; identifiers must
  appear on an identifier boundary in real code (or via an explicit
  serialization rename).
- `200` may cite an explicit status symbol or an adapter implicit-OK marker
  (`Json(`, `IntoResponse`, `(StatusCode::OK`, `self.json(`, `web.Response(`).
  Non-`200` codes must cite the numeric literal or framework status symbol
  (e.g. `StatusCode::CREATED`).
- `security` cites the auth guard, middleware, or `requires_auth` declaration.
- `summaries`/`descriptions` are inferred free text, kept only under a
  verified parent.
- For schema fragments, `source_kind` (`deterministic_static` vs `llm_draft`)
  must exactly match the claimed task payload.

## Evidence grades

- `static` — adapter-derived schema with `source_kind: deterministic_static`.
- `cited` — verified citation-bearing element drafted by the agent.
- `observed(N)` — upgraded only by live probing; never fabricated by a draft.
- `inferred` — summaries/descriptions under a verified parent (descriptions
  only; no structural element may be inferred).

## Reference

- Guides: [`docs/cli-and-mcp.mdx`](../../docs/cli-and-mcp.mdx),
  [`docs/evidence-and-citations.mdx`](../../docs/evidence-and-citations.mdx),
  [`docs/adapters.mdx`](../../docs/adapters.mdx), and
  [`docs/probing.mdx`](../../docs/probing.mdx).
