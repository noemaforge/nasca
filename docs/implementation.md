# Nasca Architecture & Build Blueprint

> **Nasca draws the lines on the ground; Vimanam flies over them.**

Build-ready specification for **`github.com/noemaforge/nasca`** (crate/binary `nasca`). The project was built with an agentic Implementation/Review/Remediation loop driven from OpenCode sessions (Fireworks Nexus Auto for the opening phase, then OpenCode Go models); see `docs/submission.md` for the honest provider breakdown.

---

## 1. Overview & Design Principles

- **Goal:** Point Nasca at a codebase with no API spec and produce an **OpenAPI 3.1.0** document (`openapi.yaml`) where every operation, parameter, header, schema field, status code, and auth requirement cites the `file:line` it came from — and optional live probing upgrades fields from `cited` to `observed`.
- **Repo & crate:** `noemaforge/nasca` (crate/binary `nasca`; 0.1.0 published to crates.io).
- **Build method:** agentic Implementation/Review/Remediation loops from OpenCode (Nexus Auto opening phase, then OpenCode Go models; see `docs/submission.md`).
- **Zero LLM calls in the binary:** `nasca` contains no model client and requires no API key. Reading handlers and drafting descriptions runs in the user's coding agent (`nexus claude`, `nexus codex`, `nexus opencode`) over **MCP** or **CLI**.
- **Output format:** Clean **OpenAPI 3.1.0** (`openapi.yaml`) + JSON Pointer–indexed **`evidence.json`** sidecar by default (`--inline-evidence` adds `x-evidence` extensions on request).
- **Vimanam integration:** External CLI dependency on a **configurable `vimanam` binary** (explicit `--vimanam` / MCP `vimanam` argument, else `NASCA_VIMANAM_BIN`, else `vimanam` on `PATH`; not bundled as a Rust crate dependency and no version is hardcoded — readiness is capability-probed via `vimanam surface`; current release line is 2.7.1 from `main`). Nasca remains useful standalone if `vimanam` is absent, and uses `vimanam surface` for structural hygiene (`#167`, `#238`, `#241`), skill trees (`#239`), and multi-commit breaking-change diffs (`#246`, `#209`).

---

## 2. Three-Layer Architecture & Repository Layout

```
┌───────────────────────────────────────────────────────────────────────┐
│  1. formal/  (Lean 4.37.0, pure, zero Mathlib)                        │
│     Proves trust-boundary invariants; emits formal/oracle/*.json      │
└──────────────────────────────────┬────────────────────────────────────┘
                                   │ differential oracle (cargo test)
                                   ▼
┌───────────────────────────────────────────────────────────────────────┐
│  2. nasca binary  (Rust, NO LLM calls)                                │
│     src/core/     — 100% pure, rule-for-rule mirror of Lean models    │
│     src/adapters/ — FrameworkAdapter trait (rust-axum, python-ha)     │
│     src/io/       — citation reader, SQLite WAL, YAML/JSON, probe,    │
│                     vimanam CLI runner                          │
│     src/app.rs    — shared service layer over .nasca/state.db         │
│       ├── src/cli/ — human + --json CLI (`clap`)                      │
│       └── src/mcp/ — stdio MCP server (`rmcp`, co-equal from day 1)   │
└──────────────────────────────────┬────────────────────────────────────┘
                                   │ .nasca/state.db (SQLite WAL)
                                   ▼
┌───────────────────────────────────────────────────────────────────────┐
│  3. Nexus Agent  (`nexus claude` / `codex` / `opencode`)              │
│     Connects via `nasca mcp` (or CLI `--json`)                        │
│     Built-in MCP prompt `nasca_spec_repo` + thin skills/nasca/SKILL.md│
└───────────────────────────────────────────────────────────────────────┘
```

The canonical JSON Pointer identity seam (`src/io/pointer.rs`) maps RFC 6901
pointer strings to `core::merge`'s opaque `Pointer = u64` through a
collision-checked bidirectional registry; the single canonical spelling is
defined in §5 ("Canonical JSON Pointer identity").

### Repository Tree (`noemaforge/nasca`)

```text
nasca/
├── Cargo.toml
├── README.md
├── LICENSE
├── formal/
│   ├── lean-toolchain               # leanprover/lean4:v4.37.0
│   ├── lakefile.toml
│   ├── models.toml                  # maps each Lean module to src/core/*.rs
│   ├── README.md                    # theorem table, model boundaries, audit commands
│   ├── NascaProofs.lean
│   ├── NascaProofs/
│   │   ├── Evidence.lean
│   │   ├── Citation.lean
│   │   ├── Discovery.lean
│   │   ├── Merge.lean
│   │   ├── Probe.lean
│   │   └── Audit.lean               # #print axioms for every theorem
│   ├── OracleExport/
│   │   ├── Gen.lean                 # shared input generators for the oracle
│   │   ├── EvidenceVectors.lean
│   │   ├── CitationVectors.lean
│   │   ├── DiscoveryVectors.lean
│   │   ├── MergeVectors.lean
│   │   ├── ProbeVectors.lean
│   │   └── Main.lean                # `lake exe oracle` -> formal/oracle/*.json
│   └── oracle/
│       ├── Evidence.json
│       ├── Citation.json
│       ├── Discovery.json
│       ├── Merge.json
│       └── Probe.json
├── scripts/formal/
│   ├── check-axiom-audit.sh
│   ├── check-oracle.sh
│   └── check-model-drift.py
├── src/
│   ├── main.rs
│   ├── lib.rs
│   ├── app.rs                       # shared service layer backing CLI & MCP
│   ├── core/                        # 100% pure: zero I/O, zero HTTP, zero fs
│   │   ├── mod.rs
│   │   ├── evidence.rs
│   │   ├── citation.rs
│   │   ├── discovery.rs
│   │   ├── fragment.rs              # typed DraftFragment contract + validation
│   │   ├── merge.rs
│   │   ├── probe.rs
│   │   └── formal_oracle.rs         # replays formal/oracle/*.json under cargo test
│   ├── adapters/
│   │   ├── mod.rs                   # FrameworkAdapter trait + registry
│   │   ├── rust_axum.rs             # Kindread / axum + serde
│   │   ├── python_ha.rs             # Home Assistant / aiohttp HomeAssistantView
│   │   ├── fallback.rs              # citation-gated register-route fallback
│   │   └── glob.rs                  # std-only --include glob matching
│   ├── io/
│   │   ├── mod.rs
│   │   ├── store.rs                 # .nasca/state.db (SQLite WAL)
│   │   ├── citation_reader.rs       # repo-confined snippet & anchor checks
│   │   ├── pointer.rs               # canonical RFC 6901 pointer identity seam
│   │   ├── openapi_emit.rs          # sole OpenAPI 3.1.0 YAML + evidence.json writer
│   │   ├── vimanam.rs               # shells out to the configurable `vimanam` CLI
│   │   └── probe_runner.rs          # ordered HTTP runner + variable capture + verdict reconciliation
│   ├── cli/
│   │   ├── mod.rs
│   │   └── commands.rs
│   └── mcp/
│       ├── mod.rs
│       ├── server.rs                # rmcp stdio server + nasca_spec_repo prompt
│       └── tools.rs                 # typed tool wrappers over App
├── skills/nasca/SKILL.md            # thin skill wrapper for skill-driven agents
├── docs/                            # first-class MDX documentation
│   ├── quickstart.mdx
│   ├── evidence-and-citations.mdx
│   ├── adapters.mdx
│   ├── probing.mdx
│   ├── cli-and-mcp.mdx
│   ├── nasca-hearts-lean.mdx
│   └── benchmarks/
│       ├── kindread.mdx
│       └── home-assistant.mdx
└── site/                            # Astro Starlight site for vimanam.dev/nasca
```

---

## 3. Formal Specification First (`formal/NascaProofs/`)

Follow Vimanam's formal verification discipline:

- **Toolchain:** `formal/lean-toolchain` pinned to `leanprover/lean4:v4.37.0`.
- **No Mathlib, no Lake dependencies:** pure Lean 4 standard library only.
- **Proof hygiene:** `lake build --wfail` must pass with **zero `sorry`**, **no `native_decide`**, and every theorem verified by `#print axioms` in `Audit.lean` to depend only on standard axioms (`propext`, `Classical.choice`, `Quot.sound`).
- **Open-model-friendly proof style:** Keep Lean types finite or shallowly inductive (tables, `decide`, `omega`, shallow `List` induction). Never pull raw strings, `HashMap`, or recursive JSON ASTs into Lean proofs — Rust computes the boolean/enum facts and `src/core/` mirrors the Lean decision functions rule-for-rule.

### The Five Lean Modules

| Lean Module | Mirrors Rust | Core Model | Proved Guarantees |
|---|---|---|---|
| **`Evidence.lean`** | `src/core/evidence.rs` | `Evidence` (`inferred \| cited \| static \| observed (n : Nat)`), `ElementKind` (`operation \| param \| requestField \| responseField \| statusCode \| header \| security \| description`), `mergeEvidence`, `isAdmissible`, `applyProbe` | `merge_comm`, `merge_assoc`, `merge_idem` (join-semilattice: order-independent parallel assembly); `structural_never_inferred` (no structural element may be `inferred`); `observed_positive` (`n >= 1`); `probe_confirm_monotone`; `probe_mismatch_never_upgrades`. |
| **`Citation.lean`** | `src/core/citation.rs` | `CitationFacts` (`fileExists`, `rangeValid`, `spanWithinCap`, `snippetMatches`, `anchorMatches` : `Bool`), `SourceKind` (`llmDraft \| deterministicStatic`), `DropReason`, `verifyElement`, `filterBatch` | `kept_implies_valid` (gate soundness: nothing enters `kept` unless every citation check holds or source is `deterministicStatic`); `accounting_conservation` (`proposed.length = kept.length + dropped.length`); `citation_never_observed` (citation check alone never fabricates `observed`); `counts_perm_invariant`. |
| **`Discovery.lean`** | `src/core/discovery.rs` | Canonical `(Method, Path)` route identity, `DiscoverySource` (`adapterStatic \| agentRegistered`), `Transport` (`http \| sse \| websocket \| staticFallback`), `mergeDiscovered` | Deterministic `adapterStatic` takes precedence over `agentRegistered` without double-counting; merge is order-independent across adapters; **trust isolation**: no adapter can bypass the citation gate or emit `observed` evidence. |
| **`Merge.lean`** | `src/core/merge.rs` | Flat canonical pointer table (`pointer : Nat`, `kind : ElementKind`, `evidence : Evidence`, `refTarget : Option Nat`), `assembleSpec` | `assemble_subset_of_verified` (no fabrication: every emitted pointer traces to a verified input); `every_spec_element_has_evidence` (100% sidecar provenance coverage); `resolved_refs_closed` (every `$ref` target resolves inside `components/schemas`, no dangling pointers). |
| **`Probe.lean`** | `src/core/probe.rs` | Finite `PrimType` (`null \| bool \| int \| number \| string \| array \| object`), `ObservedPresence` (`missing \| present PrimType`), `ProbeVerdict` (`confirmed \| typeMismatch \| missingRequired \| undocumentedField \| unexpectedStatus`), `reconcile` | `mismatch_emits_task` (every non-confirmed verdict emits a requeue task); `mismatch_not_observed` (mismatches never upgrade evidence to `observed`); `confirmed_preserves_citation` (live confirmation strengthens evidence while keeping the original `file:line` citation); `confirmed_no_requeue` (clean runs terminate). |

### Differential Oracle & Drift Checks

- **`OracleExport/Main.lean`** (`lake exe oracle`): evaluates `Evidence`, `Citation`, `Discovery`, `Merge`, and `Probe` over exhaustive/representative generated inputs and writes `formal/oracle/*.json`.
- **`src/core/formal_oracle.rs`**: `cargo test --lib formal_oracle` replays every vector in `formal/oracle/*.json` through the Rust `src/core/` functions and asserts exact equality.
- **`formal/models.toml` + `scripts/formal/check-model-drift.py`**: pins hashes/fingerprints of `src/core/*.rs` against the Lean modules so any core edit flags model review.

---

## 4. Pluggable Framework Adapters (`src/adapters/`)

Nasca separates framework-specific scanning from the Lean-verified core via a clean trait modeled on Vimanam's format adapters:

```rust
pub trait FrameworkAdapter: Send + Sync {
    /// Stable adapter identifier (e.g. "rust-axum", "python-ha").
    fn id(&self) -> &'static str;

    /// Cheap auto-detection on a target repository.
    fn detect(&self, repo: &Path) -> bool;

    /// Deterministically discover Phase 1.5 shared schemas and Phase 2 routes.
    fn discover(&self, repo: &Path, includes: &[GlobPattern]) -> Result<AdapterDiscovery>;

    /// Framework symbol spellings accepted for an HTTP status code (including 200).
    fn status_symbols(&self, code: u16) -> &'static [&'static str];

    /// Return-expression markers that justify an implicit 200 OK citation.
    fn implicit_ok_markers(&self) -> &'static [&'static str];
}
```

### Built-in v1 Adapters

1. **`rust-axum` (`src/adapters/rust_axum.rs`)** — primary target: **Kindread (`ai-ville`)**
   - **Route discovery:** Balanced-token scanner for `.route(...)` (handles multiline calls such as `.route(\n "/api/operator/presets/{name}",\n delete(delete_operator_preset),\n)` and chained handlers like `get(get_runs).post(post_run)`), plus detection of `.fallback(...)` (`static_fallback`) and merged routers (`.merge(...)`).
   - **Transport classification:** Marks SSE endpoints (`Sse<...>`) as `sse`, WebSocket upgrades (`WebSocketUpgrade`) as `websocket`, and SPA/asset fallbacks as `static_fallback`.
   - **Shared schema discovery (Phase 1.5):** Scans `#[derive(..., Serialize, ...)]` / `#[derive(..., Deserialize, ...)]` structs and enums (recording `#[serde(rename = "...")]` / `#[serde(default)]` attributes), producing `schema` tasks eligible for `static` evidence. Each schema surfaces per-property `AdapterProperty` metadata keyed by effective wire name (`rust_name`, `wire_name`, `schema_type`, `required`, optional `item_type`/`type_name`) alongside declaration/property spans; task/claim payloads carry it in `source_spans.property_metadata`, and schema submission anchors `rename_all` wire properties on `rust_name` while emitting the wire name.
   - **Status & OK markers:** `StatusCode::OK`, `StatusCode::CREATED`, `StatusCode::NO_CONTENT`, `StatusCode::BAD_REQUEST`, `StatusCode::UNAUTHORIZED`, `StatusCode::FORBIDDEN`, `StatusCode::NOT_FOUND`, `StatusCode::CONFLICT`, `StatusCode::UNPROCESSABLE_ENTITY`, `StatusCode::INTERNAL_SERVER_ERROR`, etc.; implicit `200` markers `Json(`, `IntoResponse`, `(StatusCode::OK`.

2. **`python-ha` (`src/adapters/python_ha.rs`)** — primary target: **Home Assistant (`home-assistant/core`)**
   - **Scoped scanning:** Respects `--include` globs (e.g. `homeassistant/components/{api,history,logbook,config,calendar,camera,intent,search}/**`) so huge monorepos don't scan 2,000 unrelated integrations.
   - **Route discovery:** Scans `class *View(HomeAssistantView):` subclasses, extracting `url`, `extra_urls`, `requires_auth` (default `True`), and `async def get|post|put|patch|delete` methods, classifying `HomeAssistantWebSocket` / `/api/websocket` as `websocket` and `camera_proxy` binary responses as `http` (non-JSON media type).
   - **Shared schema discovery (Phase 1.5):** Scans `TypedDict`, `@dataclass`, and `vol.Schema` helper definitions inside the included components, surfacing per-property `AdapterProperty` metadata keyed by wire name (`rust_name == wire_name` for Python) alongside declaration/property spans.
   - **Status & OK markers:** `HTTPStatus.OK`, `HTTPStatus.CREATED`, `HTTPStatus.BAD_REQUEST`, `HTTPStatus.UNAUTHORIZED`, `HTTPStatus.FORBIDDEN`, `HTTPStatus.NOT_FOUND`, `HTTPStatus.UNPROCESSABLE_ENTITY`, `HTTPStatus.INTERNAL_SERVER_ERROR`, etc.; implicit `200` markers `self.json(`, `self.json_message(`, `web.Response(`.

3. **Fallback (`nasca_register_route` / `nasca register-route`)**
   - Always available for unsupported frameworks (Express, Next.js, FastAPI, Rails, Go) or dynamically computed routes. Requires a valid code citation and never overrides an identical `(Method, Path)` already discovered by a deterministic adapter (`Discovery.lean`); existing routes are checked against fresh adapter discovery merged with stored route tasks, and duplicate agent registrations are rejected (see §7).

---

## 5. `DraftFragment` Contract & Deterministic Citation Gate

**Models never write raw OpenAPI 3.1 YAML.** Agents submit a typed `DraftFragment` JSON payload; `nasca` verifies every citation deterministically and Rust (`src/io/openapi_emit.rs`) is the sole emitter of OpenAPI 3.1.0 YAML.

### `DraftFragment` JSON Contract (two variants)

#### Variant A: `schema` (Phase 1.5 — shared `components/schemas`)

```json
{
  "kind": "schema",
  "task_id": "schema:RunSummary",
  "name": "RunSummary",
  "source_kind": "deterministic_static",
  "citation": {
    "file": "sim/src/domain.rs",
    "start_line": 120,
    "end_line": 132,
    "snippet": "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}"
  },
  "description": "Summary metadata for a simulation run.",
  "properties": {
    "id": {
      "schema_type": "string",
      "required": true,
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 121,
        "end_line": 121,
        "snippet": "    pub id: String,"
      }
    },
    "seed": {
      "schema_type": "integer",
      "required": true,
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 122,
        "end_line": 122,
        "snippet": "    pub seed: u64,"
      }
    }
  }
}
```

#### Variant B: `route` (Phase 2 — per-operation fragment referencing schemas via `$ref`)

```json
{
  "kind": "route",
  "task_id": "route:POST /api/runs",
  "method": "POST",
  "path": "/api/runs",
  "transport": "http",
  "operation_citation": {
    "file": "sim/src/server.rs",
    "start_line": 334,
    "end_line": 334,
    "snippet": ".route(\"/api/runs\", get(get_runs).post(post_run))"
  },
  "handler_citation": {
    "file": "sim/src/server.rs",
    "start_line": 480,
    "end_line": 484,
    "snippet": "async fn post_run(\n    State(state): State<AppState>,\n    Json(req): Json<CreateRunRequest>,\n) -> Result<(StatusCode, Json<RunSummary>), Response>"
  },
  "summary": "Create a new simulation run.",
  "security": {
    "scheme": "bearer",
    "name": "operatorPasscode",
    "citation": {
      "file": "sim/src/server.rs",
      "start_line": 485,
      "end_line": 487,
      "snippet": "if let Err(resp) = require_write_gate(&state, &headers, addr) {"
    }
  },
  "parameters": [],
  "request_body": {
    "content_type": "application/json",
    "schema_ref": "CreateRunRequest",
    "citation": {
      "file": "sim/src/server.rs",
      "start_line": 482,
      "end_line": 482,
      "snippet": "    Json(req): Json<CreateRunRequest>,"
    }
  },
  "responses": {
    "201": {
      "content_type": "application/json",
      "schema_ref": "RunSummary",
      "headers": {},
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 505,
        "end_line": 505,
        "snippet": "Ok((StatusCode::CREATED, Json(summary)))"
      }
    }
  }
}
```

*(Inline object fields are also permitted on `request_body` / `responses` when no shared struct exists — e.g., `serde_json::json!{}` or Python dict literals — with each property carrying its own `citation`, verified as `cited` rather than `static`. A `request_body` must pick exactly one shape: `schema_ref` **or** non-empty inline properties, never both and never neither; a response may pick either shape (never both) or have neither for a status-only entry.)*

*A route `security` requirement may also carry an optional `"header_name"` string (for `api_key` schemes) naming the header that carries the key, e.g. `"header_name": "X-API-Key"`; when absent, the emitter falls back to the scheme `name` as the OpenAPI `apiKey` header name.*

### Citation Gate Rules (`src/io/citation_reader.rs`)

1. **Repo confinement:** Reject absolute paths, `..` traversal, and symlinks resolving outside `repo_root`.
2. **Range & anti-gaming span cap:** Require `1 <= start_line <= end_line <= total_lines` and `end_line - start_line <= 15` (so a model cannot cite an entire 300-line handler to smuggle a substring match).
3. **Snippet normalization:** Trim trailing whitespace per line and compare `[start_line..=end_line]` verbatim against `citation.snippet`.
4. **Comment stripping:** Strip `//` and `#` line comments before running anchor checks so field names mentioned in comments never pass as code evidence.
5. **Element-aware anchor checks:**
   - **`Operation`:** Matches the discovered router declaration or canonical route path/method.
   - **`Field` / `Parameter` / `Header`:** Identifier-boundary regex (`\b<ident>\b`), also accepting explicit serialization renames (`#[serde(rename = "<name>")]` or Python dict key strings `"<name>"` in key position). A request-body `$ref` target is identifier-anchored at its extraction site; a response `$ref` rides on its status element, whose citation anchors as a status code.
   - **`StatusCode`:**
     - **`200`:** May cite either an explicit `200`/status symbol **or** an adapter `implicit_ok_marker` (`Json(`, `self.json(`, etc.).
     - **Non-`200` (`201`, `204`, `400`, `401`, `404`, `422`, ...):** MUST match the numeric literal OR an adapter-declared symbol (`StatusCode::NOT_FOUND`, `HTTPStatus.NOT_FOUND`, etc.).
   - **`Security`:** Matches cited auth guard, middleware call, or `requires_auth` declaration; `nasca assemble` lifts verified schemes into `components.securitySchemes`.
   - **`Description`:** Permitted with `Evidence::Inferred` **only** when attached to a parent element that passed verification.

Every failed element is dropped, logged to `.nasca/state.db` (`drops` table) with its exact `DropReason`, and returned immediately in the tool/CLI response so the agent sees what failed and why.

**Drop-heavy submissions stay claimed (retry loop).** When `dropped > 0`, `submit` still stores the partial verified fragment and its drops atomically, but it does **not** mark the task `done`: the task stays `claimed` under the same `claim_id`/lease and `SubmitResult.task_status` is `"claimed"`. The agent can therefore fix the dropped citations and resubmit the corrected fragment for the same claimed task with the **same** `claim_id` without re-claiming (a fresh `next` cannot re-claim this task because it is not pending; submitting with a different or expired claim id fails with `task_not_claimed`). If the agent dies mid-retry, the ordinary stale-lease reclaim resets the task to `pending` for the next claimer. Only a clean submission (`dropped == 0`) marks the task `done` (`task_status: "done"`). Assembling a workspace that still holds such partial fragments is safe: stored drafts are pruned to the kept pointer set (see §5 "Canonical JSON Pointer identity" and `App::assemble_into`), so dropped elements — including a schema whose declaration was dropped (also excluded from the verified `$ref` schema index) — never reach `openapi.yaml`/`evidence.json`.

### Canonical JSON Pointer identity (`src/io/pointer.rs`)

`core::merge` treats `Pointer = u64` as opaque; `io::pointer` defines the ONE
canonical RFC 6901 pointer spelling that T4.1 (assembly) and T4.3 (submit)
share, with every reference token escaped (`~` → `~0`, `/` → `~1`):

- **Schemas:** `/components/schemas/{name}` for the declaration,
  `/components/schemas/{name}/description` for its description,
  `/components/schemas/{name}/properties/{property}` for a property, with
  nested object fields appending `/properties/{property}` and array item
  schemas appending `/items`.
- **Security schemes:** `/components/securitySchemes/{name}` for lifted
  scheme components.
- **Routes:** `/paths/{METHOD} {path}` where the operation target key (for
  example `POST /api/runs`) is a single escaped reference token, so
  `POST /api/runs` becomes `/paths/POST ~1api~1runs`; sub-pointers append
  `/parameters/{index}`, `/requestBody`, `/responses/{status}`,
  `/responses/{status}/headers/{header}`, `/security`, `/summary`, and
  `/description`. Inline request/response object fields extend the pointer
  with `/properties/{property}` (and nested `/properties/...` / `/items`)
  beneath `/requestBody` or `/responses/{status}`, and nested header fields
  extend `/responses/{status}/headers/{header}` the same way. The axum
  `.fallback(...)` catch-all is reported under the literal path `/*` with
  transport `static_fallback` — a nasca convention, not OpenAPI path
  templating — so its operation pointer is `/paths/GET ~1*`.

`pointer_id(pointer)` is FNV-1a over the canonical spelling (same discipline as
the route-path identity). Because a 64-bit hash is not collision-free, any
caller mapping pointer strings to `Pointer` and back keeps a bidirectional
`PointerRegistry` for the run and rejects a collision between two different
spellings instead of silently merging elements. `flatten_fragment` /
`flatten_schema_fragment` / `flatten_route_fragment` turn a verified
`DraftFragment` into ordered pointer entries, including route element kinds
and `$ref` targets. During T4.3 assembly, stored drafts are pruned to the kept
pointer set before emission; dropped parameters are compacted and surviving
route parameter evidence pointers (including nested `/description`) are
remapped to their new indices. Assembly also validates stored row metadata
(`task_id`, `kind`, `target_key`) against the parsed fragment and evidence,
and schema submission resolves `source_kind` from the claimed task's stored
payload rather than trusting the submitted fragment.

---

## 6. SQLite State Schema (`.nasca/state.db`, WAL Mode)

Single SQLite database in WAL mode lets `nasca mcp` (including parallel subagents) and human CLI invocations run concurrently against the same repo without race conditions:

1. **`meta`**: `repo_path TEXT`, `git_commit TEXT`, `adapters_json TEXT`, `created_at TEXT`.
2. **`tasks`**: `id TEXT PRIMARY KEY`, `kind TEXT` (`schema` | `route` | `requeue`), `target_key TEXT`, `transport TEXT`, `discovery_source TEXT`, `status TEXT` (`pending` | `claimed` | `done` | `excluded`), `claim_id TEXT`, `claimed_at TEXT`, `payload_json TEXT`.
   - Lease TTL (e.g. 5 minutes) allows safe stale-claim recovery if an agent crashes mid-batch.
3. **`verified_fragments`**: `task_id TEXT PRIMARY KEY`, `kind TEXT`, `target_key TEXT`, `fragment_json TEXT`, `evidence_json TEXT`, `updated_at TEXT`, `kept_element_count INTEGER NOT NULL DEFAULT 1` (schema v2, so kept-element conservation is counted separately from fragment rows).
4. **`drops`**: `id INTEGER PRIMARY KEY`, `task_id TEXT`, `element_kind TEXT`, `pointer TEXT`, `drop_reason TEXT`, `citation_json TEXT`, `created_at TEXT` (append-only audit trail ensuring `proposed == kept + dropped`).
5. **`probe_runs`**: `id INTEGER PRIMARY KEY`, `base_url TEXT`, `started_at TEXT`, `finished_at TEXT`, `summary_json TEXT`.

---

## 7. Co-Equal CLI & Stdio MCP Surface

Both interfaces delegate to `src/app.rs` (`App`) and return the same structured payloads.

All CLI subcommands accept the global flags `--json` and `--repo PATH` (default `.`); `init` and `discover` also accept an optional positional `REPO`, which takes precedence over `--repo` when both are supplied.

| Operation | CLI Subcommand (`--json` supported on all) | MCP Tool (`nasca mcp`) | Purpose |
|---|---|---|---|
| Init workspace | `nasca init [REPO]` | `nasca_init` | Initialize `.nasca/state.db` and pin repo root + git SHA |
| Discover | `nasca discover [REPO] [--include GLOB...]` | `nasca_discover` | Run adapters, enqueue Phase 1.5 schemas + Phase 2 routes + exclusions |
| Claim batch | `nasca next [--kind schema\|route\|requeue] [--batch N]` | `nasca_next` | Lease next batch with source spans + verified `$ref` schema index |
| Register fallback | `nasca register-route --method M --path P --file F --start-line N --end-line N --snippet S [--handler-file F --handler-start-line N --handler-end-line N --handler-snippet S] [--transport http\|sse\|websocket\|static-fallback]` | `nasca_register_route` | Add missed/dynamic route (citation-gated) |
| Submit fragment | `nasca submit <FILE\|-> --claim-id ID` | `nasca_submit` | Verify citations, store kept elements, log drops, return counts + `task_status` (drops keep the task claimed for same-claim resubmit; clean submit marks it done) |
| Assemble spec | `nasca assemble [--inline-evidence]` | `nasca_assemble` | Emit OpenAPI 3.1 `openapi.yaml` + `evidence.json` sidecar |
| Hygiene check | `nasca check [--spec PATH] [--vimanam PATH]` | `nasca_check` | Run `vimanam surface`, ingest Contract v2 JSON, enqueue `requeue` tasks |
| Live probe | `nasca probe --config nasca.probe.toml [--allow-remote] [--confirm-remote] [--check-unauthenticated] [--timeout-secs N]` | `nasca_probe` | Execute probe plan, persist `probe_runs`, upgrade kept `cited`/`static` → `observed(n)`, enqueue mismatches |
| Scorecard | `nasca report` | `nasca_report` | Output route coverage, drop rate, evidence mix, hygiene & probe stats |
| MCP server | `nasca mcp [--repo PATH] [--allow-remote-probes] [--vimanam-bin PATH]` | *(server entrypoint)* | Serve tools and the `nasca_spec_repo` MCP prompt over `rmcp` stdio |

### MCP tool behavior (T4.6)

- **Transport:** `nasca mcp [--repo PATH] [--allow-remote-probes]
  [--vimanam-bin PATH]` serves `rmcp` over stdio using
  newline-delimited JSON-RPC 2.0 (one JSON object per line, no
  `Content-Length` headers). The repository root configured at startup
  (`--repo`, default `.`) is used by every tool. Stdout carries only protocol
  frames; logs and startup errors go to stderr.
- **Workspace lifecycle:** `nasca_init` is the explicit initialization
  entrypoint and calls `App::init` on the configured root or on an optional
  `repo` path argument. `repo` must be a relative path confined to the
  configured repository root (absolute paths, `..` traversal, and escaping
  symlinks are rejected with `invalid_arguments`). Nested relative paths are
  allowed and initialize a workspace below the configured root, but every
  other tool always opens the configured root, so a nested `repo` initializes
  a separate workspace that the other tools do not target. Every other tool
  calls `App::open` against the existing `.nasca/state.db` and does not
  auto-init; when the workspace is missing it returns a structured
  `workspace_not_initialized` tool error telling the caller to run
  `nasca_init`. Connections are opened per call (SQLite WAL + busy timeout),
  so concurrent tool calls are safe.
  - **CLI difference:** unlike the MCP server, CLI subcommands other than
    `nasca init` call `App::open` (via `Store::open_workspace`), which creates
    `.nasca/state.db` and its schema on demand without a `meta` row, so CLI
    commands can operate on a repo before `nasca init`; only `nasca init` pins
    the workspace metadata. The MCP path instead requires an existing
    `.nasca/state.db` and returns `workspace_not_initialized` until
    `nasca_init` runs.
- **Tool results:** Success results place the exact CLI `--json` payload in
  `structuredContent` and its JSON text in `content[0].text`. Malformed tool
  arguments, `App` failures, and missing workspaces return tool-level MCP
  errors (`isError: true`) with the shared
  `{"error":{"code":"<kind>","message":"<message>"}}` JSON envelope; they never
  crash or tear down the server. Unknown tool names return a protocol
  `invalidParams` error.
- **Wired tools:** All nine tools from issue #58 are advertised.
  `nasca_probe` is wired to `App::probe` and returns the same structured
  `ProbeAppResult` as `nasca probe --json` (default config
  `nasca.probe.toml` resolved against the configured repository root).
  Unless the server was started with `nasca mcp --allow-remote-probes`, a
  `nasca_probe` call that sets `allow_remote` or `confirm_remote` fails with
  `remote_not_permitted` before the plan is read or any request is sent;
  with the flag, both arguments are still required for a remote base URL.
  `nasca_check` is wired to `App::check` and returns the same `CheckResult` as
  `nasca check --json`; its optional arguments are `spec` (a relative path
  confined to the configured root, absolute paths and `..` rejected; defaults
  to `openapi.yaml` assembled on demand), `vimanam` (only exactly `vimanam` or
  exactly the server-configured `nasca mcp --vimanam-bin` / `NASCA_VIMANAM_BIN`
  value; defaults to `--vimanam-bin`, then `NASCA_VIMANAM_BIN`, then `vimanam`
  resolved through absolute `PATH` entries), and
  `timeout_secs` (must be >= 1). A missing or incompatible `vimanam` returns a
  successful structured result with `status.state = "degraded"` and no
  requeues; a missing explicit spec returns `io_error`, and surface/parse
  failures return `check_error`. Both CLI and MCP
  return `probe_error` for plan load/validation failures (including a remote
  host refused without both `--allow-remote` and `--confirm-remote`) and
  `probe_run_error` for preflight failures such as a missing `[auth]`
  environment variable.

### MCP prompt `nasca_spec_repo` (T4.7)

- **Capability:** `initialize` advertises the `prompts` capability alongside
  `tools` (rmcp 3.15.0 `server` feature; no extra Cargo feature). `prompts/list`
  returns the `nasca_spec_repo` descriptor.
- **Arguments:** two optional string arguments, both `required: false`:
  - `include` — comma- or whitespace-separated `nasca_discover` include globs
    (for example `src/api/**,src/routes/**`); when supplied, the prompt renders
    the exact `{"include":[...]}` call for the agent.
  - `max_tasks` — positive integer cap on task fragments drafted and submitted
    in one run; omit to process pending tasks until none remain.
  Malformed arguments (non-string values, empty `include`, non-positive
  `max_tasks`, unknown keys) return a protocol `invalidParams` error.
- **Messages:** `prompts/get` returns one `user` `PromptMessage` walking the
  agent from `nasca_init` (when `workspace_not_initialized`) and
  `nasca_discover` through the `nasca_next` -> read `source_spans`/`schema_index`
  -> draft typed `DraftFragment` JSON (schema then route) -> `nasca_submit` with
  `claim_id` -> fix `drops[]` loop (a drop-heavy submission stays claimed under
  the same `claim_id`; the corrected fragment is resubmitted with that claim,
  without a new `nasca_next`), with `nasca_register_route` for missed or
  dynamic routes, `nasca_assemble` (optionally `inline_evidence: true`), and
  `nasca_report`, plus optional `nasca_check` (hygiene loop) and
  `nasca_probe` (live probing). It also documents the downstream external
  `vimanam` CLI commands (not Nasca MCP tools): `vimanam openapi.yaml
  --output-mode skill -o ./<skill-out>` for a redistributable skill tree, and
  `vimanam diff` / `vimanam history` for breaking-change drift and dated
  timelines. It restates the §5 citation rules (repo-relative `file:line`,
  span cap (`end_line - start_line <= 15`, up to 16 lines), verbatim snippet, comment stripping, identifier anchors,
  implicit-OK markers only for 200 vs explicit symbols for non-200, inferred
  description parent rule, schema `source_kind` matching the task payload) and
  forbids writing raw OpenAPI YAML. Unknown prompt names return a protocol
  `invalidParams` error.
- **Thin skill wrapper:** `skills/nasca/SKILL.md` carries YAML frontmatter
  (`name: nasca`, trigger description), a generic `nasca mcp --repo .` stdio
  MCP config snippet, the same workflow outline, citation rules, evidence
  grades (`static` / `cited` / `observed` / `inferred`), a short downstream
  `vimanam --output-mode skill` / `vimanam diff` / `vimanam history` section
  (external CLI commands, not Nasca tools), and pointers to
  `docs/implementation.md` and `docs/*.mdx`.

### `register-route` and `report` semantics

- **Fallback registration:** `App::register_route` / `nasca register-route` validates the
  method and path, checks the operation citation with the full rule-5 gate anchored on
  `METHOD /path` (the optional handler citation is checked for rules 1–4 only), and
  checks for route conflicts against the merge of (a) a fresh built-in adapter
  discovery pass over the repository (ignoring includes) and (b) stored `route` tasks.
  `adapter_static` wins over `agent_registered`, so an identical deterministic route is
  refused (`OverridesDeterministicRoute`); an identical prior agent route is refused as
  `DuplicateAgentRegisteredRoute` rather than treated as an idempotent upsert. On any
  failure the structured error contains the exact `DropReason`/failure and nothing is
  enqueued. On success the route is enqueued as a pending `route` task with
  `discovery_source = agent_registered`, the verified citations as source spans, and
  the current verified schema index. `--transport` defaults to `http` and accepts
  `http`, `sse`, `websocket`, and `static-fallback` (alias `static_fallback`).
  `--handler-file`, `--handler-start-line`, `--handler-end-line`, and
  `--handler-snippet` must be supplied together.
- **Scorecard:** `App::report` / `nasca report` reads `state.db` only and is serialized
  as a deterministic `Report` struct (`--json` or human lines). Sections:
  - `route_coverage`: `done`/`pending`/`claimed`/excluded counts for `route` tasks plus
    adapter exclusions (stored as `kind = requeue`, `status = excluded`, id
    `exclude:METHOD /path`), with `total = done + pending + claimed + excluded` and a
    sorted `excluded_reasons` map parsed from requeue payloads (`unknown` when absent).
  - `drop_rate`: `dropped` (all `drops` rows), `kept` (sum of
    `verified_fragments.kept_element_count`), `proposed = kept + dropped`, an exact
    `Rate` (`numerator`, `denominator`, `basis_points` rounded half-up as an integer, or
    `0` basis points when the denominator is zero — no floating point/NaN), and sorted
    `by_element_kind` / `by_drop_reason` breakdowns.
  - `evidence_mix`: counts of `static`/`cited`/`inferred`/`observed` grades parsed from
    kept elements in every `verified_fragments.evidence_json`, plus `total`.
  - `hygiene`: counts of `requeue` task rows by status (excluding adapter route-exclusion rows, which are counted only under route coverage), sorted
    `by_reason` and `by_hygiene_finding` maps, and `hygiene_findings` (payloads
    carrying a vimanam finding code). Adapter route exclusions (`exclude:*`,
    `status = excluded`) are counted only under `route_coverage.excluded`, never
    as hygiene requeue work.
  - `probes`: `probe_runs` count split into `finished`/`unfinished` plus per-run entries
    with optional parsed `summary_json`. Empty workspaces report all zeros.

### Why Stdio Is Default (and How HTTP Remains Additive)

- **Zero daemon lifecycle:** Nexus spawns `nasca mcp --repo .` on session start and closes it on exit — no background processes or port collisions across repos.
- **Zero auth / Origin-guard surface:** Local stdio pipes cannot be hit by cross-origin browser requests.
- **Universal Nexus support:** Works out-of-the-box with `nexus claude`, `nexus codex`, and `nexus opencode`.
- **Future HTTP:** Because handlers live in `App` and `rmcp` separates service handlers from transports, adding `nasca mcp --http 127.0.0.1:<port>` later is a pure transport swap.

---

## 8. Vimanam Integration (`nasca check` + Downstream)

Nasca integrates with the external **Vimanam** CLI through runtime capability probing; it does not hardcode a binary path or expected version:

1. **OpenAPI 3.1.0 native support (`#167`):** `nasca assemble` emits `openapi: "3.1.0"` with JSON Schema 2020-12 (`type: ["string", "null"]` rather than `nullable: true`).
2. **Hygiene loop (`nasca check` via `#238` + `#241`):**
   - **CLI/MCP:** `nasca check [--spec PATH] [--vimanam PATH]` (with global `--json`/`--repo`) and MCP `nasca_check` (`spec`, `vimanam`, `timeout_secs` optional) both delegate to `App::check(&VimanamOptions)`. Exit `0` on success or clean degradation, `1` on runtime/IO failures, `2` on usage errors. Under `--json`, a missing explicit spec is `io_error` (`AppError::Io`), whereas `vimanam` invocation, Contract v2 JSON, or surface/parse failures are `check_error` (`AppError::Check`).
   - **Binary selection:** Precedence is explicit option (`--vimanam PATH`, MCP `vimanam`, `VimanamOptions.binary`) > `NASCA_VIMANAM_BIN` environment variable > `vimanam` resolved through `PATH`. `VimanamOptions::default()` (used by CLI and MCP when no explicit binary is given and by `App::check_default`) applies the env/`PATH` fallback.
   - **Contract v2 invocation (`#238`):** Runs `<binary> --version`, probes `<binary> surface --help`, then invokes `<binary> surface <spec>` (the verified upstream CLI shape) for single-spec Contract v2 JSON (`schema_version == 2`, `contract.format == "openapi"`). No user-controlled extra arguments are passed. Every invocation has a 30 second default timeout; on Unix each child runs in its own process group, a timeout kills the entire group (SIGKILL), and reader-thread joins are bounded by the same overall deadline (detached rather than hanging if descendants keep pipes open). `surface` stdout is capped at 16 MiB and stderr excerpts are bounded/sanitized.
   - **Version/capability policy:** The version is parsed dynamically from the configured binary's `--version` output and only reported; it never gates readiness. Capability gating is behavioral: `surface --help` must exit 0 and its combined output must be empty or mention `surface` (functional help), so stale legacy top-level help without a `surface` subcommand is rejected. Outcomes are `Ready { version }`, `Missing`, `TooOld { version }`, or `SurfaceUnavailable { version, reason }`. `Missing`/`TooOld`/`SurfaceUnavailable` degrade cleanly: `CheckResult.status` is `Degraded { reason }`, findings/requeues are empty/zero, the CLI/MCP reports a clear warning and exits successfully, and standalone `assemble`/`probe`/`report` remain unblocked. Only a failed `surface` execution or invalid/unsupported JSON is an error.
   - **Spec assembly on demand:** With no explicit spec, the target is `<repo>/openapi.yaml`; if missing, `App::check` runs `App::assemble(false)` first (emitting `openapi.yaml` + `evidence.json`). An explicit `--spec` resolves relative to the repository root and must already exist (missing spec is an `io_error`, not a `check_error`).
   - **Findings (`#241` dedup):** Pure `derive_hygiene_findings(ContractSurface)` produces `HygieneFinding { kind, task_id, target_key, pointer, element_kind, detail, dedup_key, expected, observed }` for:
     - `missing-operation-description`: operation with neither non-blank `summary` nor non-blank `description` (summary-only or description-only counts as described); `task_id = route:<METHOD> <path>`, pointer = canonical route pointer, `element_kind = operation`.
     - `unresolved-ref`: result/argument with `attributes.$ref` or `attributes.schema.$ref` naming `#/components/schemas/<X>` that has no `type` entity named `<X>`, or `references[]` containing an id absent from the surface entity ids; owning route task, pointer `/paths/<METHOD path>/responses/<status>` (result, `element_kind = statusCode`) or `/requestBody` (argument, `element_kind = requestField`).
     - `missing-response-schema`: result with 2xx status other than `204` whose attributes are null/empty or lack all of `$ref`, `type`, `schema`, `properties`; pointer `/responses/<status>`, `element_kind = statusCode`.
     - `unused-component-schema`: `type` entity whose id never appears in another entity's `references[]` (self-references do not count); `task_id = schema:<name>`, pointer `/components/schemas/<name>`, `element_kind = requestField` (matching the app's schema-declaration kept-element convention).
     Findings are sorted deterministically by `(kind, task_id, pointer, element_kind, detail)` and deduplicated by `(kind, task_id, pointer)` (`dedup_key = "<kind>|<task_id>|<pointer>"`).
   - **Requeue mapping:** One `requeue:<target_key>` task per distinct affected canonical `route:...`/`schema:...` task. Findings for a task are sorted by `(kind, pointer, element_kind, detail)`; the first is representative and its `kind` becomes both `RequeuePayload.reason` and `hygiene_finding`. `canonical_task_id`, `canonical_kind` (`route`/`schema`), `pointer`, `element_kind`, `expected`, and `observed` come from that finding; `http_status`/`response_json` are `None`; canonical task source spans/schema index (and schema `source_kind`) are copied when the task row exists. Existing terminal (`done`/`excluded`) requeue rows reopen to `pending` with lease cleared; pending/claimed rows keep status and lease. `CheckResult` is serialized identically by CLI `--json` and MCP.
   - **Real-binary integration test:** `tests/vimanam_real_binary.rs` runs `App::check` against a real `vimanam` binary selected by the `NASCA_TEST_VIMANAM_BIN` environment variable (never a hardcoded path or expected version). When the variable is unset or blank the test returns early as a skipped pass; when set it asserts ready status, a non-empty dynamically parsed version, a `missing-operation-description` finding for a bare operation, and at least one hygiene requeue. CI runs the test suite without `NASCA_TEST_VIMANAM_BIN` set (so this test is a skipped pass); real-binary verification is run locally with `NASCA_TEST_VIMANAM_BIN=<path-to-vimanam> cargo test --locked`.
3. **Downstream deliverables (external `vimanam` CLI commands, not Nasca tools):**
   - **Agent skill tree (`#239`):** `vimanam openapi.yaml --output-mode skill -o ./<skill-out>` writes an agent-navigable `SKILL.md` tree into that output directory from Nasca's verified spec (for example `-o ./ha-skill` for the Home Assistant skill). It uses the same configured `vimanam` binary as `nasca check` (explicit `--vimanam` / MCP `vimanam` argument > `NASCA_VIMANAM_BIN` > `PATH`); Nasca does not hardcode its path or version.
   - **Breaking-change diff (`#246` + `#209`):** `vimanam diff <old> <new>` compares two spec files and classifies changes as breaking, non-breaking, or needing review; `--fail-on-breaking` exits 3 when non-accepted breaking changes exist, and `--accept <FILE>` (or `.vimanam/accept.toml`) accepts known changes. In vimanam 2.7.x the Git-ref form is `vimanam diff --from-ref <old-ref> --to-ref <new-ref> --spec <path>`. For a dated timeline across refs with per-step changes and first-seen refs, use `vimanam history --from-ref <ref> --to-ref <ref> --spec <path>` (JSON contract 2 in 2.7.x; `--refs commits` walks commits touching the spec, `--refs tags` is the default), not `vimanam diff`. Run Nasca on two historical commits (for example via `git worktree`) and feed the two `openapi.yaml` files or refs to these commands.

---

## 9. Live Probing Specification (`nasca.probe.toml`)

```toml
base_url = "http://127.0.0.1:8080"
# Refuses non-localhost unless BOTH `--allow-remote` and `--confirm-remote` are passed.

[auth]
# Optional header expansion from environment variables only (never hardcoded secrets)
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "create-run"
method = "POST"
path = "/api/runs"
json = { seed = 42 }
expect_status = [200, 201]
save = { run_id = "$.id" }

[[steps]]
name = "get-run-config"
method = "GET"
path = "/api/runs/{{run_id}}/config"
expect_status = [200]

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
```

### Probe Rules

- **Localhost safety lock:** Only `127.0.0.1`, `localhost`, and `[::1]` are allowed by default; remote hosts require both `--allow-remote` and `--confirm-remote`.
- **Origin-only `base_url`:** `base_url` must be an origin with no path component other than empty or `/` (for example `http://127.0.0.1:8080` or `http://127.0.0.1:8080/`); any other path such as `/base` is rejected with `InvalidBaseUrl` so step paths are always joined at the origin root instead of silently discarding a base path. Plans can only be built through constructors that validate `base_url` against the stored policy, and the runner revalidates that policy before sending any request.
- **Sanitized output:** Run and step summaries, `Serialize` output, and `Debug` formatting never include expanded `[auth]` values, response bodies, or saved variable values.
- **Unauthenticated auth check:** For routes citing `security` (e.g. `bearer`), optionally run an unauthenticated probe first to confirm `401`/`403` and upgrade the security element to `observed`.
- **`$ref` traversal:** When a response references `#/components/schemas/RunSummary`, field confirmations upgrade `observed(n)` on the shared schema itself while preserving its original `file:line` citation.
- **App/CLI/MCP persistence semantics (`App::probe`):**
  - A validated plan runs through `ProbeRunner` against kept, pruned verified
    fragments only; dropped elements are never reconciled or upgraded. Stored
    fragments are validated and pruned **before** any HTTP request, so a
    malformed stored row fails fast with `invalid_stored_fragment`, sends no
    live traffic, and writes no `probe_runs` row.
  - Steps are matched to stored routes by method + canonicalized path
    template only (`ProbeTarget::matches_route`) when selecting a route; the
    step-name shortcut is never used for route selection.
  - Plan load/validation failure (including remote refusal) returns a
    structured `probe_error` and writes **no** `probe_runs` row. A preflight
    failure after plan acceptance (missing auth env var, invalid expanded
    header) writes a finished `probe_runs` row whose sanitized `summary_json`
    carries the structured error, then returns `probe_run_error`.
  - Every successful run persists one `probe_runs` row with sanitized step
    summaries, upgrades existing kept evidence records in place (grade only;
    citation, element kind, and ordering preserved; missing fragment rows or
    pointers are skipped and counted, never appended), and enqueues one
    requeue task per unique `requeue:<target_key>`. The fixture is rebuilt and
    reconciliation runs inside the `IMMEDIATE` persistence transaction (after
    HTTP execution), so concurrent probe runs accumulate observed counts from
    the latest committed evidence instead of overwriting them. Existing
    evidence and updates use the same route-parameter compaction remap as the
    pruned draft, with the inverse remap applied to stored rows on write-back.
    When multiple mismatches share a target, the first witness's payload is
    kept and later mismatches fold into that single task. Terminal
    (`done`/`excluded`) requeue rows are reopened to `pending` with
    `claim_id`/`claimed_at` cleared; existing pending or claimed rows preserve
    their status and lease. Requeue payloads copy canonical task source
    spans/schema index and (for schema tasks) `source_kind`.
  - `nasca probe` exits `0` even when steps mismatch or requeues are enqueued;
    mismatches are structured result data, not runtime failures. Runtime and
    preflight errors exit `1` (with the shared JSON error envelope under
    `--json`).
- **Verdicts (`src/core/probe.rs`):**
  - `confirmed` → increments `observed` count; never requeues.
  - `typeMismatch` / `missingRequired` / `undocumentedField` / `unexpectedStatus` → never sets `observed`; creates a `requeue` task containing the real HTTP status and sanitized response JSON so the Nexus agent can fix the draft with real code + live evidence.
  - Body-level mismatches that requeue the `/responses/{status}` pointer — invalid/empty JSON when a body is expected, non-object JSON bodies, and dangling `$ref` responses — emit **no** status `EvidenceUpdate` for that pointer (a mismatch never also confirms it).
- **Non-JSON routes:** `sse` (`text/event-stream`) and binary responses (e.g. `image/jpeg`) are verified on status code + `Content-Type` header only, without attempting JSON parsing.

---

## 10. Target Verification Plans

### Target A: Kindread (`nrynss/ai-ville`, local repo `/home/nryn/work/ai-ville`)

- **Surface:** Rust `axum` + SQLite in `sim/src/server.rs` (20 `.route(` registrations yielding 21 operations across `/api/runs/*`, `/api/operator/*`, `/healthz`, `/api/health`, plus SSE `/api/runs/{id}/replay/stream` and WebSocket `/ws/runs/{id}`, 1 static fallback, 2 MCP routes, and 1 test-fixture route; measured in `docs/benchmarks/kindread.mdx`: 25 route tasks / 25 operations across 24 paths, plus 3 exclusions).
- **Evidence mix:** Typed `serde` structs (`domain.rs`, `protocol.rs`, `operator.rs`) give `static` schemas alongside inline `serde_json::json!{}` payloads (`cited`).
- **Live probing:** Boots in <1s against a throwaway SQLite DB using `MockBrain` and `allow_ungated_writes` (plus a gated run to probe `401` auth rejection on `/api/operator/*`).
- **Drift demo:** Run Nasca against an earlier commit and `HEAD` (160 commits total) and diff with a current `vimanam`.

### Target B: Home Assistant (`home-assistant/core`)

- **Surface:** Scoped core REST API (`--include "homeassistant/components/{api,history,logbook,config,calendar,camera,intent,search}/**"`, ~25–40 `HomeAssistantView` endpoints over Python `aiohttp`).
- **Live probing:** Local Home Assistant core instance on SQLite with the built-in `demo:` integration (`light.bed_light`, sensors, climate, history) + long-lived access token in `${HA_TOKEN}`.
- **Spot-check & skill output:** Compare generated operations/fields against <https://developers.home-assistant.io/docs/api/rest/> and package the verified spec into an agent skill tree using `vimanam --output-mode skill`.

---

## 11. Documentation as First-Class Citizen & `vimanam.dev/nasca`

Documentation lives inside `noemaforge/nasca` and is written alongside each build stage — never left to the end:

- **`README.md`:** Problem statement, 30-second quickstart (CLI + `nasca mcp` config for `nexus claude` / `codex` / `opencode`), evidence grades (`static` / `cited` / `observed` / `inferred`), and live Kindread + Home Assistant scorecards.
- **`formal/README.md`:** Vimanam-style specification: theorem table, model boundaries (what Lean proves vs. what Rust/HTTP handles), and reproducible check commands.
- **`skills/nasca/SKILL.md`:** thin skill wrapper delegating to the `nasca_spec_repo` MCP prompt and tools (setup snippet, workflow outline, citation rules, evidence grades, docs pointers).
- **`docs/*.mdx`:**
  - `quickstart.mdx`
  - `evidence-and-citations.mdx`
  - `adapters.mdx`
  - `probing.mdx`
  - `cli-and-mcp.mdx`
  - `nasca-hearts-lean.mdx`
  - `benchmarks/kindread.mdx` & `benchmarks/home-assistant.mdx`
- **Starlight site & `vimanam.dev/nasca`:** `site/` inside `noemaforge/nasca` builds an Astro Starlight site matching Vimanam's doc quality, deployed to Cloudflare as Worker `nasca-docs` and exposed at **`vimanam.dev/nasca/`** via Worker routes `vimanam.dev/nasca` and `vimanam.dev/nasca/*` (`site/wrangler.toml`, `base: '/nasca'`, assets from `dist/nasca`, `workers_dev = false`). The rest of `vimanam.dev` keeps being served by the existing `vimanam-docs` Pages project. `npm run build` in `site/` syncs docs, builds `dist/nasca/`, and packages `dist/_worker.js` via `site/cloudflare/package.mjs`; `npm run deploy` (or CI `.github/workflows/docs.yml` with `CLOUDFLARE_ACCOUNT_ID` / `CLOUDFLARE_API_TOKEN`) publishes it. The cross-link from the Vimanam homepage lives in the separate `vimanam` repo (`site/cloudflare/home/index.html` nav/footer) and is deployed with that repo's Pages docs workflow.

---

## 12. Build Order (Nexus Auto opening phase, then OpenCode Go)

1. **Lean 4.37.0 Specs & Oracle (`formal/`):**
   Initialize `noemaforge/nasca`, write `Evidence`, `Citation`, `Discovery`, `Merge`, `Probe`, `Audit`, `OracleExport`, and `formal/README.md`. Pass `lake build --wfail`, axiom audit, and generate `formal/oracle/*.json`.
2. **Rust Core, State, Adapters, CLI, MCP & Core Docs:**
   Implement `src/core/` passing `cargo test --lib formal_oracle`, `.nasca/state.db` (SQLite WAL), `rust-axum` and `python-ha` adapters, citation gate, OpenAPI 3.1 + `evidence.json` emitter, `src/app.rs`, `clap` CLI, `rmcp` stdio MCP server (`nasca mcp`), and initial `README.md` + `docs/*.mdx`.
3. **End-to-End Kindread (`ai-ville`) Verification:**
   Connect `nexus claude` to `nasca mcp`, spec all Kindread routes, run `nasca probe` with `MockBrain`, run `nasca check` against a current `vimanam`, and produce a 2-commit `vimanam diff` drift report.
4. **End-to-End Home Assistant Verification:**
   Run `nasca` on scoped Home Assistant core REST views, probe locally against `demo:` integration, spot-check against official REST docs, and generate the Vimanam agent skill tree.
5. **Benchmarks, Site & Submission:**
   Publish benchmark MDX pages + Starlight `site/` at `vimanam.dev/nasca`, record demo video (including *"My favorite feature about Fireworks Nexus is…"* with a real example from the build), capture redacted Nexus dashboard screenshot, and submit on HackerSquad.
