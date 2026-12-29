# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.0] - 2026-12-30

### Added

- **CLI + config contract profile (#217, #218, #219):** Lean 4 models
  (`CliContract`, `CliFingerprint`, `CliPortGate`), Rust core mirror, CLI
  citation anchoring (`src/io/citation_reader/cli_anchors.rs`), `rust-clap` and
  `go-cli` adapters, `nasca discover --profile cli`, `nasca register-command`,
  deterministic per-command `nasca port brief --profile cli`,
  `nasca changes --profile cli-port`, and differential `nasca port compare-cli`.

- **SSE / streaming event contract extension (#222):** Lean 4 model
  (`SseContract`), `ResponseDraft.sse` emitting OpenAPI `x-nasca-sse` on
  `text/event-stream` responses, Go/Rust/JS/Python/Blood SSE anchors
  (`src/io/citation_reader/sse_anchors.rs`), `PortGate` diffing, and fenced
  two-phase `Last-Event-ID` live differential prober `nasca port compare-sse`.

- **SQLite / SQL schema and migration contract profile (#221):** Lean 4 model
  (`SqliteContract`), pure SQLite DDL & migration parser (`STRICT`,
  `WITHOUT ROWID`, inline/table-level foreign keys, partial indexes,
  `ALTER TABLE ADD COLUMN`, `PRAGMA`), anti-spoofed SQL/PRAGMA citation anchors
  with strict code-language allowlist and PRAGMA value verification, read-only
  `rusqlite` cross-runtime prober (`PRAGMA integrity_check`,
  `foreign_key_check`, forward/reverse row equality), `nasca register-sqlite`,
  `nasca port compare-sqlite`, `nasca port brief --profile sqlite`, and
  `nasca changes --profile sqlite-port` (`--ledger-mode exact|prefix`).

- **Golden / structured file-format contract verification (#223):** Lean 4 model
  (`FileContract`), pure normalizers and differs for JSON, YAML, TOML (with
  RFC 6901 `~1`/`~0` pointer redaction), UTF-8/BOM/CRLF-aware `.srt`/`.vtt`
  captions, `WireText` regex redactions, and `RawBytes` SHA-256 comparison,
  lightweight JSON Schema subset validator, anti-spoofed citation anchors,
  symlink-confined `nasca register-file`, `nasca port verify-files`,
  `nasca port compare-files` (directory and direct-argv plan modes),
  `nasca port brief --profile file`, and `nasca changes --profile file-port`.

- **Cookie parameters, `in: cookie` security, `Set-Cookie`, and dual-auth
  (#232):** Go and Blood cookie readers with cross-file constant bindings,
  Go `http.SetCookie`, `ApiKeyLocation::Cookie` (`cookie_name`), dual-auth OR
  `security_alternatives` (indexed at `/security/<i>`), and
  `SecuritySchemeFingerprint`.

- **Go stdlib range and redirect anchors (#231, #233):**
  `http.ServeContent` and `http.ServeFile` anchor `200`/`206`/`304`/`416`,
  `Range`/`If-None-Match` request headers, and `Accept-Ranges`/`Content-Range`
  response headers; `http.Redirect` anchors `Location`.

- **Tracked local git hooks (#240):** `.githooks/pre-commit`,
  `.githooks/pre-push`, and `scripts/install-hooks.sh` (using `scratch/tmp` as
  `TMPDIR`).

### Changed

- Generalized `src/adapters/python_ha.rs` into generic `aiohttp` submodules
  under `src/adapters/aiohttp/` (#216).
- Slimmed PR/push CI to a single `Lightweight CI` job (model drift, release-gate
  tests, hook syntax, conditional release-config check) and moved all five full
  verification jobs (`verify-rust`, `verify-package`, `verify-action`,
  `verify-msrv`, `verify-formal`) into `.github/workflows/release.yml` on `v*`
  tag pushes (#240).
- Expanded Blood and multi-profile documentation across `docs/adapters.mdx`,
  `docs/framework-support.mdx`, `docs/evidence-and-citations.mdx`,
  `docs/porting.mdx`, `docs/nasca-hearts-lean.mdx`, and `README.md` (#238).
- Lean formal totals increased from 23 models / 764 theorems / 136 oracle
  functions (80,837 cases) to **29 models / 920 audited public theorems / 29
  oracle files / 169 functions (81,265 cases)** using standard axioms only.

### Fixed

- Blood `@derive(http.Api)` typed handler signatures and `@http.<verb>`
  annotations anchor implicit `200` with anti-spoofing checks across the cited
  span, implicit-unit rejection, and fail-closed ambiguous-service handling
  (#236).
- Blood inline `fails`/`needs` return-type slicing tracks generic/tuple depth
  so multi-argument generic and tuple return types (`Map<str, PieceView>`,
  `Result<PieceView, ApiError>`, `(PieceView, u64)`) preserve schema seeds
  (#237).

## [0.10.0] - 2026-12-29

### Added

- Top-level array request bodies: `RequestBodyDraft` now accepts `items` (instead
  of `schema_ref` or `properties`), mirroring list responses from #209 across
  citation anchoring, pruning, OpenAPI emission, standalone strict verification,
  completeness, explorer references, semantic checks, probe-plan example
  generation, and the port gate.

- `register-route` and standalone `verify` now accept Gleam segment-list
  pattern arms (`Get, ["nodes"] -> ...`, `http.Get, ["nodes", id] -> ...`,
  `["nodes"], Post -> ...`), Next.js App Router file-path + top-level export
  handlers (`app/.../route.ts`), and Django inline wrappers plus repo-confined
  `urls.py` -> `views.py` resolution (decorated function views and CBV
  `.as_view()` classes). Modeled and proved in `formal/NascaProofs/RouteAnchor.lean`
  (764 audited theorems total).

- Built-in `blood` framework adapter for `nasca discover` (#212). Discovers HTTP
  routes from `http.RouterBuilder` (`add` / `add_with_plan`, including `Route.of`
  dispatch resolution and handler `schema_seeds`) and `@derive(http.Api)`
  services (`@http.get` .. `@http.options` with `layer` handler resolution), and
  discovers `@derive(std.Json)` shared schemas with `@std.Json(...)` field
  attributes (`rename` / `name`, `omit_empty`, `skip`, `raw: true`) using the
  formally proved Blood lexical scanner. Excludes `*_tests.blood`,
  `*_test.blood`, `tests/`, and `testdata/` by default unless
  `--include-tests` is passed.

### Changed

- Refactored oversized source modules and consolidated the integration test suite
  (#215), and refreshed README, crate metadata, CLI help, and documentation
  positioning around citation verification, OpenAPI 3.1 generation, and
  cross-language API port gating.

### Fixed

- Blood `Header { name: "<literal>", value: ... }` struct literals now anchor
  response headers (`HeaderUse::Set`) in either field order, including
  qualified `wire.Header { ... }` forms and multiline literals without a
  trailing comma (#210). Missing or empty `value:` fields, non-`Header`
  structs, nested/shadowed fields, and unbound identifiers are refused, and
  response literals never leak into `HeaderUse::Read` or `ApiKey` anchoring.
  Modelled as `Shape.labelledWith` in `formal/NascaProofs/ParamKey.lean`.

- Request header and `api_key` anchoring now resolves unambiguous constant and
  config-default header-name bindings (including Go `const` / `var` / empty-check
  defaults and Blood `const` / field defaults / simple `str` getters) across the
  cited span, file, non-test siblings, and referenced same-repo packages (#211),
  including Go conditional `New()` self-alias defaults and standalone
  `matches_target_in` header binding checks (#214).
  Binding resolution is repo-confined, symlink-safe, and bounded, and fails
  closed on ambiguity, cycles, runtime expressions, foreign requests, and
  setters. Modelled with `BindingRhs`, `resolve`, and `keyAnchorsWith` in
  `formal/NascaProofs/ParamKey.lean`.

## [0.9.0] - 2026-12-27

### Added

- A route draft can describe a response whose body is a list. `items` on the response
  says what an entry is, by `schema_ref` or inline, and is emitted as `type: array`.
  Until now such a response had no body schema, so its shared schema was in the
  contract without a use, and `nasca changes --profile port` failed on a port that
  returns the same list from an unnamed type. The citation of the entries has to show
  the name of their shared schema, or the response's status for inline ones.
  `nasca verify`, live probes, completeness and the schema queries read them too.

### Fixed

- Request parameters are recognised in Blood source. A header cited at
  `let last = req.header("Last-Event-ID")` was dropped with `anchorMismatch`, so
  `nasca changes --profile port` failed on a correct port to Blood. The lookups of
  its `pkg/http` for headers, cookies, query and path parameters now anchor the key
  that they read, and so do the attributes that bind one, such as
  `@http.headers(tenant: "X-Tenant")`, which also shows an API key's header.
  `docs/evidence-and-citations.mdx` lists them. **As in the other languages, the
  variable that holds the value no longer does: an existing contract that names a
  parameter after it now fails `nasca verify` with `anchorMismatch`.** A call with a
  value, `req.header("X-Key", value)`, sets a header and is no longer evidence that a
  route reads an API key. `http.Request.header(req, "X-Key")` is such evidence, and so
  is `r.req.header("X-Key")` in a mounted handler. A call that is given another
  request, such as `http.header_str(resp.req, rx, "X-Key")`, is not.

- Blood's string literals are read by Blood's own rules, over several lines and inside
  each other. The backslash in `r"C:\"` was taken
  for an escape, so the string ran on to the next quote and code and text changed
  places in the rest of the line: a lookup there could be dropped, and one that was
  only text, as in `f(r"\", r#"req.header("X-Max")"#)`, was accepted. The same holds
  inside an expression, as in `"${f(r"\")}"`, and for the `${` in `r"${"` and `b"${"`,
  which starts no expression, as `"$${"` does not. Any string that spans lines is
  blank, like such strings in other languages, so its text is no longer evidence. No
  other language is read differently. Modelled and proved in `formal/NascaProofs/Lexical.lean`.

- In Blood, `http.ResponseHead.ok()` is evidence of status 200. A response cited there
  was dropped with `anchorMismatch`, so a correct port failed the gate. The other
  functions of `pkg/http` that fix a status count too, such as
  `http.Response.no_content()` for 204. An `.ok()` on any other value does not.

## [0.8.0] - 2026-12-26

### Added

- `nasca serve` lets an agent call an API over MCP by its contract (issue #150). Only
  `GET` operations are offered unless you start it with `--allow-mutations`, and only
  this machine is reached unless you give both `--allow-remote` and `--confirm-remote`.
  Each operation has a tool with typed arguments and its source, and above
  `--tool-threshold` there is one tool for all. `nasca_api` lists the operations, also
  those that are withheld. It serves the workspace, or with `--bundle` an exported
  contract without a repository; a changed or untrusted bundle is refused. Probe steps,
  negative steps and tool calls now ask one fence, which is modelled and proved in
  `formal/NascaProofs/Serve.lean`.

- Captured examples (issue #148). `nasca probe --capture-examples` keeps the bodies
  of successful JSON responses in the workspace, and `nasca assemble --examples
  redact|skip|drop` decides what the contract shows of them. Values that the security
  review flags are replaced or keep the whole response out, values that the contract
  does not name are left out, and the result lists every decision. The sidecar
  (format version `1.2`) records each example as `observed-example`, which is not an
  evidence grade. The fingerprint does not change. The bodies are stored unfiltered in
  `.nasca/state.db`, and `--examples drop` deletes them, together with the response
  excerpts that probe mismatches leave in requeue tasks. The workspace schema is now
  version 6. The filter is modelled and proved in `formal/NascaProofs/Evidence.lean`.

- `nasca export --out DIR` writes a self-contained contract bundle (issue #136):
  `openapi.yaml`, `evidence.json`, a source map from every contract element to
  its cited lines, an operation index, a manifest with hashes, and a README. It
  exports the workspace, or an existing pair with `--spec`/`--evidence`. An export
  fails when the contract and its evidence disagree. The index gives each
  operation the parameters and security that apply to it, including those stated
  for its path or the whole document. The JSON files are versioned
  and described by `schemas/bundle-v1.schema.json`. What a bundle may claim is
  modelled and proved in `formal/NascaProofs/Bundle.lean`.

- `nasca lock` pins the contract, its evidence and the fingerprint version in
  `nasca.lock` (issue #146). `nasca verify` and `nasca check` enforce the file
  when it exists and exit `3`, `4` or `5` on drift; `--locked` also fails when it
  does not exist. The evidence hash leaves out the sidecar's `provenance`, so
  assembling an unchanged contract is not drift.

- Signed bundles (issue #146). `nasca export` and `nasca port brief` take
  `--sign-key`, `nasca keygen` makes a key, and `nasca verify --bundle` accepts a
  bundle only when a trusted key signed it and no file was changed, added or
  removed. Manifests now list the SHA-256 of every file. `docs/cli-and-mcp.mdx`
  states what a signature does and does not protect. The rules are modelled and
  proved in `formal/NascaProofs/Lock.lean` and
  `formal/NascaProofs/BundleTrust.lean`.

- The port gate accepts a port that writes out the schemas that the original
  refers to, if they say the same (issue #190). A schema that differs, a rename
  and a `$ref` that the port does not declare are still reported. The rules are
  modelled and proved in `formal/NascaProofs/SchemaInline.lean`.

- `changes --profile port --briefs` and the bundle's `operations.json` follow
  schema references in every keyword, such as `allOf`. They used to follow only
  `items`, `properties` and `additionalProperties` (issue #190).

- `nasca register-route` accepts a route whose method is an enum case, such as
  Blood's `b.add(.Get, "/nodes", 0)` (issue #191).

- The security of an `api_key` route may cite the call that reads the key's
  header, whatever the guard is called (issue #192).

- A draft can state the allowed values (`enum`), the bounds (`minimum`,
  `max_length`, ...) and the pattern of a field, a header, a parameter or a
  schema, each with its own citation (issue #159). A default or a clamp is no
  evidence of a bound, and an `enum` is dropped as a whole when one of its values
  fails. A schema fragment can have another `schema_type` than `object`. The
  rules are modelled and proved in `formal/NascaProofs/Constraint.lean`.

- A response header may cite the call that sets it, such as Go's
  `w.Header().Set("Retry-After", "1")` or Blood's `with_header` (issue #193).

- `nasca export --format agent [--budget N]` prints one Markdown view of the
  contract's operations and schemas, each with its evidence and `file:line`, at
  most `N` characters long (issue #147). Operations are always listed, and markers count exactly what
  is left out. The `nasca_spec_repo` MCP prompt ends with the same view when the
  workspace has verified operations, and takes a `budget` argument. The rules are
  modelled and proved in `formal/NascaProofs/Context.lean`.

- Probe replay for ports (issue #142). `nasca port check-plan` rejects a probe plan
  that uses an operation, parameter, status or body missing from the port's
  contract, and names the step. `nasca port compare-probes` compares the latest
  probe runs of two workspaces per step, element and operation. A step without a
  response counts as unobserved, not as an agreement. It is advisory and
  does not replace the port gate. Probe runs now record what they observed at each
  element, without values, so runs made by earlier versions must be repeated before
  they can be compared. The rules are modelled and proved in
  `formal/NascaProofs/ProbeReplay.lean`.

- `nasca assemble` and workspace `nasca verify` end with what the contract still
  leaves open: the documented share and the unknown elements of each capability,
  from the rows of `nasca report` (issue #163). Operations confirmed by a live
  probe are counted apart. The same numbers are in `completeness` of the `--json`
  output and of the `nasca_assemble` result. `verify --policy` prints its policy
  report instead. Exit codes do not change. The rules
  are modelled and proved in `formal/NascaProofs/GapSummary.lean`.

- Negative probe steps (issue #149). `nasca probe --plan-from-spec --negative
  [--seed N]` writes steps that send input which breaks one rule of the contract
  and expect a refusal. A server that accepts it, or fails on it, is reported and
  requeued with the rule. A refusal never raises a grade. Steps that can change
  data are commented out and need `allow_negative_mutations = true` in the plan.
  Plans with these steps have `version = 2`; older plans load unchanged. The
  rules are modelled and proved in `formal/NascaProofs/Probe.lean`.

- `nasca verify-citations` says when a search of the repository was incomplete
  (issue #177). Files above a size limit and binary files were skipped without a
  word, so a symbol or snippet that is only in such a file looked gone.
  `searches` now counts and lists the skipped files per commit, and an `absent`
  symbol or a failed snippet whose own search skipped files has
  `search_skipped`. A failed snippet that is longer than `--max-span` allows was
  never searched for, and now has `snippet_over_max_span`. `--max-file-bytes N`
  sets the limit (default 1 MiB, `0` for none), and `--help` names both limits.

- The docs and `--help` explain `nasca citations --changed NEW..OLD`, for claims
  that cite the newer commit, and what each `reason` means in that direction
  (issue #178).

- `nasca review-security` names the parameters, headers and fields that look like
  they carry secrets, personal, financial or health data (issue #145). Every finding
  has a pointer, a confidence and the rule that matched, and a citation unless it is
  listed as uncited. `security-overrides.toml` corrects findings and adds rules, and
  the report says where an override was applied. Output is text, JSON or SARIF. The
  review is advisory: it changes no contract, evidence or fingerprint, and gates
  nothing. The rules are modelled and proved in `formal/NascaProofs/Security.lean`.

### Fixed

- Operations and `parameters` beside the `$ref` of a path item (OpenAPI 3.1) are no
  longer ignored by the fingerprint, `nasca changes`, the port gate, `nasca export` and
  `nasca verify --strict`, and `--strict` now also asks for evidence of the operations
  behind the `$ref`. What is beside the `$ref` wins. A path item that leads through more
  than 64 references is refused. Only contracts with such a `$ref`
  are affected; Nasca itself never writes one.

- A probe step now finds a stored route whose parameter has a constraint, such as
  `/items/{id:[0-9]+}`. A step whose path is that of several stored routes, such as
  `/items/{slug}` and `/items/{id:[0-9]+}`, confirmed the first one, which need not be
  the one that answered. It now confirms none and is listed in `ambiguous_steps`, and `nasca report`,
  `nasca explain` and `nasca port compare-probes` do not count it. Runs recorded before
  this version still count.

- `nasca explain` lists the probe runs whose step has a `{{variable}}` or a query in
  its path. It only listed steps with a fixed path.

- A colon after a path parameter is literal: `/v1/{name}:cancel` stays as it is in the
  contract and is no longer written as `/v1/{name}{cancel}`.

- `nasca citations --claims --changed A..B` no longer counts a claim as
  `unchanged` when its file or lines do not exist at `A` (issue #176). Such a
  claim is returned with `status: "not_found"` and the reason `fileMissing` or
  `rangeInvalid`, and counted in `summary.not_found`:
  `checked = matched + not_comparable + not_found + unchanged + filtered`. The
  human summary line also shows the unchanged and filtered counts.

- `nasca verify-citations` skips a large or binary file in every search, also
  when another claim in the list cites it. The answer for one claim no longer
  depends on the others.

- A converter in a path, such as FastAPI's `{file:path}` or `{id:int}`, no longer
  becomes a `pattern` in the contract that accepts only the converter's name.

- Completeness rows use the pointers of `openapi.yaml` and `evidence.json`, such as
  `/paths/GET ~1items~1{id}`, also where the source writes `/items/:id` (issue
  #158). The spelling that the workspace stores is in `stored_pointer`. `spec_pointer`
  of `nasca_find_operation` is corrected as well, and `nasca explain` and
  `nasca_impact` accept both spellings. The SARIF fingerprints of completeness
  results for such routes change once.
- The members of a Python `Enum`, `StrEnum` or `IntEnum`, and the variants of a
  Rust enum without payloads, are the allowed values of a string or a number
  (issue #164). They used to become the properties of an object, which is wrong,
  and `nasca verify --spec` then rejected members such as `FAST = "Extreme Speed"`.
  Schema tasks list them in `source_spans.enum_values`, and a draft that lists
  other values is refused with `enum_mismatch`. **Such a schema has to be drafted
  again: `nasca discover` adds a `requeue` task for it.**
- A `requeue` task from `nasca refresh` for a schema whose source changed carries
  the spans of the current source, not those of the old one (issue #164).
- A parameter is anchored by the key that the code reads, not by the variable
  that holds the value (issue #162). `limit := r.URL.Query().Get("max")` was
  evidence for a parameter `limit`, which the service does not have, and often not
  for `max`, which it does. The usual lookups of Rust, Go, JavaScript,
  TypeScript, Python, Java, Kotlin, C#, PHP and Ruby are recognised, in the
  parameter's own location; `docs/evidence-and-citations.mdx` lists them.
  **An existing contract that names a parameter after such a variable now fails
  `nasca verify` with `anchorMismatch`.** `AnchorTarget` gains a `Parameter`
  variant. The rule is modelled and proved in
  `formal/NascaProofs/ParamKey.lean`.
- A cited span that ends inside a string before a character that is not ASCII, or
  that has such a character right after a JavaScript regular expression, no longer
  makes Nasca panic.
- `register-route` accepts ordinary route declarations from frameworks without
  an adapter (issue #185): Spring, Rails, Phoenix, Sinatra, Erlang, Zig,
  ASP.NET, Ktor, Laravel and Blood, and Flask's `methods=[...]`. One declaration
  must name both the path, as a whole string literal, and the method. A list of
  paths, such as `@GetMapping({"/nodes", "/nodes/"})`, declares each of them. A client
  call such as `client.get("/nodes")` is refused. Files in
  languages without a dedicated lexer no longer accept Rust- or Python-style
  shapes such as `.route("/x", get(h))`. Django, Next.js and Gleam routes are
  still refused, and `docs/adapters.mdx` now lists what is accepted. The rule is
  modelled and proved in `formal/NascaProofs/RouteAnchor.lean`.
- The port gate now checks that the port's `evidence.json` supports its
  contract, not only that the file exists (issue #186). An element in scope with
  no admissible, cited entry is an `EVIDENCE-MISSING` record and fails with exit
  4, so `{}` and an empty sidecar no longer pass. Neither does a malformed one,
  such as a citation without a file. The new `--port-source DIR`
  (Action input `port-source`) also verifies the port's citations against its
  source, which catches a sidecar copied from the original; without it the
  report says that citations were not checked. Two identical sidecars are
  reported as a warning. `port_gate` gains `evidence_uncovered`,
  `evidence_malformed` and `evidence_stale`. **A port that adds an endpoint
  without evidence now exits 4 instead of 3**, by the existing class priority;
  both records are still reported.
- Files in languages without a dedicated lexer are no longer read as Python
  (issue #184). Each file name or extension now selects its language's comment
  markers and quote rules, so an apostrophe in a comment no longer makes every later
  citation in a Java, Kotlin, Zig, Gleam, Blood or Erlang file fail, and
  `/* */`, `%`, `--` and `;` comments no longer pass as code evidence. Neither
  do Ruby `=begin`, Perl POD, levelled Lua comments and D `/+ +/` comments, nor
  text in a string that spans lines, in the languages where strings may do so.
  A PHP attribute (`#[Column]`) is code, not a comment. A comment or a string
  that spans lines opens only when its end occurs later in the file, and a quote
  inside an interpolation does not end the string around it, so a glob such as
  `"${base ?: "x"}/*"` or `dist/*` in a makefile does not hide the code below it.
  `AnchorLanguage` gains an `Other(Family)` variant. The rules are modelled
  and proved in `formal/NascaProofs/Lexical.lean`.

## [0.7.0] - 2026-12-22

### Added

- Typed query extensions (issue #144): three read-only MCP tools and CLI
  counterparts, with deterministic ordering, bounded `limit`/`offset` paging
  (default 20, max 200), `total`/`returned`/`truncated` metadata, and an
  explicit no-query-DSL rule. `nasca_find_schema` / `nasca find-schema`
  searches stored schemas by schema/property name substring, type, format, and
  grade/observed status, returning canonical pointers, matched properties, and
  their citations. `nasca_usages` / `nasca usages` resolves schema names or
  pointers to every operation referencing the schema directly or transitively
  through `$ref` chains, with `schema_chain`/`reference_path`, deterministic
  shortest paths, cycle termination, and a 32-hop nesting cap.
  `nasca_citations` / `nasca citations --file ...` is the exact inverse of
  `nasca_evidence` (file/range to kept evidence elements and canonical
  pointers). The CLI also widens `nasca citations` with a no-workspace
  `--claims` mode reading the same claims format as `verify-citations`:
  `--file PATH [--lines START-END]` filters claims by file/line overlap, and
  `--changed A..B [--context N]` reports claims whose lines at A changed,
  were removed, or moved to a renamed file (one `git diff --find-renames
  --raw -z --patch` process; raw NUL metadata preserves spaces/quotes and
  binary statuses, hunk bodies are parsed by line counts, binary
  modifications are file-level `binary` hits, a file <-> symlink type
  change reports its old lines as removed; absent `rev` compares at A, a
  different `rev` is reported as `not_comparable`, and malformed/unresolvable
  present `rev` is bad input), with direct vs `nearby` context hits and
  overlap-only reporting. Claims use the shared shape/symbol/path validation
  from `verify-citations` plus stricter claims-mode line-range sanity
  (`1 <= start_line <= end_line`; zero/reversed ranges are rejected as bad
  input); nested lists are bounded
  (`matched_properties`/`changed_ranges` at 200, `changed_lines` at 10,000)
  with total/truncation metadata, and workspace citations are built directly
  from loaded kept evidence. Docs include the tools, CLI modes,
  filters/paging/ordering, and no-DSL rationale.
- `verify-citations --per-claim-errors` (issue #173): malformed claims no
  longer reject the whole list; every claim gets a result with its zero-based
  `index`, and bad claims fail with `reason: "invalidClaim"` and the error in
  `detail` (duplicate ids fail every claim sharing them; malformed or unknown
  per-claim `rev` fails only that claim). Counts appear in `summary.failed` and
  `by_reason.invalidClaim`, exit code is `1`, and invalid JSON, a non-array top
  level, an empty array, or an invalid `--rev` still exit `2`. Default behavior
  and output are unchanged.
- `verify-citations --relocate-across-files` with optional `--from REV` and
  `--relocation-limit N` (issue #174): failed snippet citations still fail but
  gain cross-file relocation candidates naming `file`, line range, and
  `found_by` (`rename` or `search`), with a total count and a configurable cap
  (default 20). `--from` uses `git diff --find-renames` per target commit
  (falling back to search when not an ancestor/comparable), then whole-tree
  search shares one batch `git cat-file --batch` process and one tree pass with
  unresolved symbol scans. `suggested` appears only for a unique rename match
  (or existing unique same-file candidate); search matches are never suggested.
  Default output is unchanged.

### Changed

- Rust API note for #173/#174: `verify_citations::CitationResult` identity
  fields (`id`, `rev`, `commit`, `file`, `start_line`, `end_line`) are now
  `Option` so per-claim `invalidClaim` results can omit unavailable values;
  `ReasonCounts::invalid_claim` is an `Option<usize>` serialized as
  `invalidClaim` only with `--per-claim-errors`; `RelocatedSpan` gained
  optional `file` and `found_by`; `CitationRelocation` gained optional `total`.
  Existing JSON output without the new flags is unchanged.
- `verify-citations` and `citations --claims` read claim paths relative to
  the workspace/`--repo` root, not the git top level, when that root is a
  tracked subdirectory (issue #153). This reverses the 0.6.0 rule that
  claim paths were repository-relative; claims written against the top
  level from a subdirectory `--repo` must drop the prefix.

### Fixed

- Git repository resolution for workspace roots (issue #153). Every
  git-reading command used `git -C <root>`, so git read the nearest
  enclosing repository: `init` in an untracked copy inside another
  repository pinned that repository's `HEAD`, and `verify-citations`,
  `citations --claims --changed`, `refresh` and `changes` run from a
  monorepo subdirectory read claim paths at the repository top level
  (`fileMissing`, or every claim silently "unchanged"). The root is now
  resolved once, centrally: its own repository is read as before; a tracked
  subdirectory reads the enclosing repository's commits under its prefix,
  restricts tree scans, rename maps, diffs and status to that subtree, and
  reports root-relative paths; a root the enclosing repository does not
  track (decided from the index) never pins it or reads its working tree: `init` pins nothing and warns, `doctor` warns, and
  commit-reading commands fail with the new error code `repo_root_untracked`
  (exit `2` for `verify-citations`/`citations --claims`, `1` elsewhere).
  `init`/`nasca_init` report the classification as `git_location`.
  `refresh` and `changes` (both modes) now work from a tracked
  subdirectory instead of failing or reading the wrong paths. The decisions
  are modelled first in `formal/NascaProofs/RepoScope.lean` (theorems
  including `untracked_copy_never_pins_outer_head`, `pinned_only_if_tracked`,
  `subdir_claim_read_under_prefix`, `path_round_trip`,
  `scope_paths_inside`) and mirrored by `src/core/repo_scope.rs` with oracle
  replay.
- `nasca usages` / `nasca_usages` prefers an exact schema-name spelling over
  a case-insensitive match, so `user` no longer resolves to a distinct
  `User` schema that sorts first.
- `citations --claims` summary counts now add up:
  `checked = matched + not_comparable + unchanged + filtered`. Claims
  excluded by `--file`/`--lines` are counted in the new `filtered` field
  instead of `unchanged` (even when their lines changed), and `unchanged` is
  `0` for a `--file` query (`ClaimScan.lean`, `summary_conservation`,
  `filtered_never_unchanged`).
- The `verify-citations` repository-wide symbol scan never reports
  `elsewhere_in_repo` from prose or data files (markdown, text, JSON, YAML,
  ... unless the cited file has that extension) or extensionless files, so a
  symbol mentioned only in `README.md` prose is `absent` (`ClaimScan.lean`,
  `prose_never_eligible`).
- Security: working-tree git reads (`git diff <rev>` for `refresh` and the
  `verify`/`assemble` touched-file optimization, `git status` for `changes`,
  and the `changes` assembly checkout) ran
  repository-configured clean/smudge filters, i.e. commands from an
  untrusted repository's `.git/config` and `.gitattributes`. They now run
  with filters neutralized, as `doctor` already did.
- Review of the issue #153 fix (PR #175), modelled first in `RepoScope.lean`
  and `ClaimScan.lean`:
  - A work tree whose index (or prefix) git cannot read is refused with the
    new code `repo_root_unknown`; it used to fall back to "no repository"
    and read the enclosing repository's top level unprefixed
    (`never_reads_unprefixed_inside_work_tree`).
  - "Untracked" is split by why: an `ignored` root is never read; an
    `unindexed` root (removed from the index, files moved away) is read at
    revisions and diffs that contain it, so `verify-citations --rev <old>`
    and `citations --changed <old>..HEAD` work after a service moves
    (`unindexed_reads_only_revisions_with_root`); an
    `uninitialized_submodule` root is refused with a
    `git submodule update --init` hint instead of being read as a
    superproject subdirectory (`uninitialized_submodule_refused`).
  - `refresh` reports a refused root before a missing base, and refusals
    name the canonical root instead of `.`.
  - `verify-citations` symbol scan: eligibility is now a case-insensitive
    denylist of prose/data extensions, plus the cited file's own extension,
    so a symbol moved to a Java, Kotlin, C#, Ruby, ... sibling is found
    (`other_languages_eligible`, `prose_never_eligible`).
  - `citations --claims`: a claim excluded by `--file`/`--lines` no longer
    has its `rev` resolved, so a bad `rev` there does not abort the query
    (`filtered_ignores_rev`).
  - Security: filter drivers whose names contain `=` escaped the `-c`
    override; drivers are now listed with `git config -z` and overridden
    through `GIT_CONFIG_COUNT`, with `required=false`. A submodule's own
    filters no longer run during the superproject's diff/status
    (`--ignore-submodules=all`). `changes` assembly mode no longer creates
    linked worktrees (whose `includeIf gitdir:**/worktrees/**` config could
    enable a smudge filter); it exports only the root's subtree with
    `ls-tree` + `cat-file --batch`, and refuses a `.scratch` symbolic link.
    Every git call also sets `--no-pager`, `protocol.allow=never`,
    `submodule.recurse=false` and `GIT_NO_LAZY_FETCH=1`.
  - A globally installed LFS-style `process` + `required` driver no longer
    makes `refresh`/`changes` fail; LFS files read as their pointer text.
    `refresh` reports git failures as `git_error` with git's stderr instead
    of `invalid_git_ref`.
- Inherited `GIT_LITERAL_PATHSPECS`/`GIT_GLOB_PATHSPECS`/
  `GIT_NOGLOB_PATHSPECS`/`GIT_ICASE_PATHSPECS` no longer change how Nasca's
  literal path arguments are matched (a glob mode combined with
  `--literal-pathspecs` made git fail outright).
- `verify-citations` symbol results previously reported
  `elsewhere_in_repo` paths relative to the repository top level even when
  `--repo` named a subdirectory; they are root-relative now.
- `verify-citations` repository-wide symbol fallback now collects all
  unresolved symbols per resolved commit into one path-sorted scan and reads
  blobs through a persistent `git cat-file --batch` process (issue #172).
  Process count no longer grows with repository file count, repeated absent
  symbols do not rescan a commit, and symbol outcomes and deterministic
  file/line results are unchanged. Process-count wrapper tests run on Unix
  (Linux/macOS CI); batch protocol and result tests remain platform-independent.

## [0.6.0] - 2026-12-22

### Added

- Structural fingerprint module and published schema (issue #138):
  `src/core/fingerprint.rs` defines the versioned (`"fingerprint": 1`)
  deterministic structural-vs-prose split of an assembled OpenAPI 3.1 contract
  (`summary`, `description`, examples, `externalDocs`, `tags`, `title`,
  `$schema`, `$id`, and `$comment` ignored; paths, methods, operation ids,
  parameters, request-body required, statuses, headers, content types,
  security, schema keywords including composition/const/discriminator/xml,
  path-item `$ref`s, retained unknown keywords, and `$ref` targets compared),
  with per-operation
  views, a `schemas` map, depth-capped recursion, a version field changelog,
  and remove+add rename diffs with likely-rename hints.
  `schemas/fingerprint-v1.schema.json` is validated by
  `tests/fingerprint_schema.rs`.
- `nasca changes` plain-files comparison mode (issue #137):
  `--spec-a PATH --spec-b PATH [--evidence-a PATH] [--evidence-b PATH]`
  compares two standalone spec+evidence pairs read-only with no git
  subprocess, worktree, or workspace copy; evidence defaults to sibling
  `evidence.json`; `ChangeReport.mode` is `plain` and side provenance records
  paths plus `spec_sha256`/`evidence_sha256`; combining the flags with
  `--from`/`--to`/`--spec` is a usage error (exit `2`).
- `nasca changes --profile port` port conformance gate (issue #139): strict
  fingerprint equality with `--allow-added`, `--allow-missing`,
  `--skip-evidence`, and version-pair-scoped `--accept-fingerprint-skew X:Y`;
  works in git and plain-files modes, reports
  per-delta grades (`PORT-DRIFT`, `PORT-ADDED`, `PORT-MISSING`,
  `EVIDENCE-MISSING`, `FINGERPRINT-SKEW`), supports an optional
  `fingerprint.json` sidecar for skew testing, and uses distinct exit codes
  `3` (drift), `4` (missing evidence), and `5` (skew) with priority skew >
  evidence > drift while still printing the report. Standard profile output
  is unchanged.
- `nasca port brief [--operation SELECTOR]... [--probe-steps] --out DIR`
  (issue #140): deterministic per-operation JSON and complete Markdown briefs
  from re-verified workspace fragments, with revision pins, canonical pointers,
  full cited snippets, exact fingerprint acceptance checklists, transitive
  cycle-marked shared schemas, and optional per-operation probe steps.
  `nasca changes --profile port --briefs DIR` now scopes comparison to the
  manifest operations and their schema closure, reporting other operations as
  non-failing `OUT-OF-SCOPE` records for staged ports.
- Axum + FastAPI conformance fixture pair (issue #143) under
  `examples/port-conformance/`, with committed OpenAPI/evidence artifacts,
  recursive/shared schemas, request bodies, UUID formats, headers and security;
  end-to-end tests cover the clean gate, planted drift classes, evidence
  missing/skip behavior, real adapter discovery, and cycle-marked brief export.
  The new `docs/porting.mdx` walkthrough links source, briefs, self-test, and
  the staged gate.
- Port-gate CI ergonomics (issue #141): `changes --profile port --sarif [PATH]`
  exports one schema-valid SARIF result per unpaged record with stable
  `nasca/port/*` rules, relaxation-aware levels, port-spec locations, original
  citations, and stable fingerprints; plain-mode JSON now has committed clean
  and drift snapshots. The composite Action adds `port-gate`, `spec-a`,
  `spec-b`, `briefs`, allow/skip/skew inputs, SARIF upload support, port summary
  tables and annotations, and the stable `exit-code-class` output (`pass`,
  `drift`, `missing-evidence`, `fingerprint-skew`, `usage`, or `error`). The
  Action self-test and CI workflow exercise clean green and mutated red gates.
- `nasca verify-citations CLAIMS [--rev REF]` (issue #165): verify a JSON array
  of citations against committed git blobs without a spec, adapter, or
  `.nasca/` workspace. Paths are confined to repo-root-relative git tree
  entries (`ls-tree --full-tree`, blobs read by object id); failures use the
  existing drop reasons with nearest-first relocation candidates for
  `snippetMismatch`/`rangeInvalid`; bad input (including explicit `rev: null`)
  exits `2` and git runtime failures exit `1` with the structured error
  envelope (`git_error`).
- `verify-citations` symbol claims (issue #167): claims may name `symbols`
  instead of quoting a snippet (or supply both, validating both). Every symbol
  is matched as a code identifier after language-aware comment/string removal
  and reported as `in_span`, `elsewhere_in_file` (nearest line),
  `elsewhere_in_repo` (deterministic file/line), or `absent`; all must be in the
  cited span. Symbol-only failures use `symbolMismatch`.
- `verify-citations --max-span N` (issue #168): configure the line-difference
  cap (default `15`, `0` for unlimited) without changing the fixed submission
  and verification gate. Every result now reports inclusive `span_lines`.
- `verify-citations --ignore-indent` (issue #169): opt into leading-space/tab
  normalization for snippet matching and moved-code relocation. Results that
  pass only under this option report `matched_with: "ignore_indent"`; exact
  matching remains the default everywhere.

### Changed

- Port-conformance hardening from the port-gate/brief/fixture review:
  self-referential and cascading schema renames pair through normalized `$ref`
  targets and only actually vacated names can pair (suppressing rename-following
  ref deltas without hiding same-name drift); port-profile parameter delta
  pointers resolve to raw per-side contract pointers (including path-item
  `/paths/<path>/parameters/N` evidence); fingerprints model
  composition/const/pattern/prefix/discriminator/xml keywords, retain unknown
  keywords under `x-fingerprint-unsupported`, record path-item `$ref`s, hash
  depth-capped subtrees, normalize response-header case and sorted media-type
  parameters, and join evidence for all new schema keywords with header case
  folding scoped to the header-name token; `request_body.required` is modeled,
  validated, and emitted; `PropertyDraft` rejects `format`/`nullable` siblings
  on `schema_ref`; brief manifest pins (`spec_sha256` and git `commit`),
  original-side manifest operations, and sidecar trust warnings are validated;
  shared-schema filenames are case-insensitively unique; brief Markdown escapes
  pipes in every table cell while retaining full JSON-field coverage; `port
  brief` writes atomically via a sibling staging directory and rejects symlink
  outputs; plain-mode human output no longer duplicates `mode: plain`.
- The #143 axum/FastAPI conformance fixture is now discovered through the real
  adapters and submitted/assembled by the full `init -> discover -> next ->
  submit -> assemble` pipeline (reverse-fitted source markers removed), with an
  integration test asserting both assembled contracts/evidence still match the
  committed artifacts. The standard-profile
  report snapshot is a true regression capture from base `779e0ab`.
- Formal Brief model strengthened with fuel-sufficiency/fixed-point and
  membership-characterization proofs plus modelled cycle/backedge detection,
  expanded oracle vectors, and updated axiom audit. Added the Lean formal
  models for the #138 structural fingerprint (`formal/NascaProofs/Fingerprint.lean`,
  mirrored in `src/core/fingerprint.rs`: deterministic permutation-invariant
  sorting, prose-edit invariance, anchored rename as remove+add with
  cascade/swap reuse and ref-follows-rename suppression, structural
  completeness, plus a production/model bridge test) and the #139 port gate
  (`formal/NascaProofs/PortGate.lean`, mirrored in `src/core/port_gate.rs`:
  zero-flag pass iff equality, rename needs both allow flags, delta
  classification conservation, missing-evidence and version-skew rules),
  with axiom-audit entries, oracle vectors replayed by the Rust core, and
  model-drift entries; the formal README, porting docs, and this changelog
  now describe them as modelled.

### Fixed

- rust-axum implicit 200 anchors now accept the bare `Json` constructor passed
  to `.map(Json)`/`map(Json)` (issue #166), outside string literals. Non-200
  statuses still require an explicit numeric literal or `StatusCode::` symbol.

## [0.5.2] - 2026-12-21

### Fixed

- Rust parameters parsed by hand from the query string: the citation gate and
  portable verification now accept `.strip_prefix("<name>=")` as evidence for
  a parameter. Before, such a parameter was dropped with `anchorMismatch`
  unless a local variable happened to share its name, so renaming `limit=` to
  `max=` in an axum `RawQuery` handler left the parameter out of the refreshed
  spec. The rule needs the exact `<name>=` literal as the only argument, and
  never applies to schema fields or headers.

### Removed

- The internal implementation plan and task index (`docs/implementation.md`,
  `docs/tasks.md`), which had gone stale, and the references to them.

## [0.5.1] - 2026-12-21

### Fixed

- Portable verification of wire-renamed static properties (issue #154): the
  identifier anchor now accepts the wire name in Go `json:"<name>"` struct-tag
  position and in Pydantic `Field`/`Query`/`Path`/`Header`/`Cookie`/`Body`/
  `Form`/`File` `alias="<name>"` keyword arguments (including implicit
  adjacent-literal concatenation, raw prefixes, and triple-quoted literals),
  mirroring the serde rename rule. Go tags only count in struct-field
  position, and the `rename_all` case-spelling retry now splits
  camelCase/PascalCase words, so `verify --spec --evidence` no longer flags
  correct specs as `anchorMismatch` (140/3146 on the sagabreaker ingest).
- Route coverage accounting (issue #161): `route_coverage` counts exclusion
  rows once per canonical `(Method, path)` route and surfaces collapsed rows
  as a new `unaccounted` bucket, so `total + unaccounted` equals the stored
  route-operation rows; `test_code` exclusion rows never inflate coverage,
  `excluded_reasons` sums to `excluded`, and the completeness layer skips
  duplicate canonical exclusion rows. The human report line, demo narration,
  HTML explorer, and report JSON reference show `unaccounted`.

## [0.5.0] - 2026-12-21

### Fixed

- Go schema field extraction (issue #151): emit one property per declared name
  on multi-name fields, skip unexported fields unless explicitly JSON-tagged,
  and keep nested anonymous-struct tags scoped to the outer field
  (brace-depth-zero tag selection).
- Go handler spans (issue #152): resolve handler expressions to the declaration
  actually passed to the registration through receiver, binding, wrapper, and
  call-site analysis, with fail-closed fallbacks for constructs it cannot
  follow, so handler citations and dependencies point at the real handler.
- rust-axum const route paths (issue #155): fold `const`/`static` path
  expressions (including `concat!`, parentheses, and qualified
  `crate::`/`super::`/`self::` module paths), report unfoldable and invalid
  paths as `dynamic_url`/`invalid_url` exclusions instead of dropping them, and
  teach the operation anchor to resolve const path operands so folded
  registrations anchor at submission.
- rust-axum tagged serde enums (issue #156): project internally and adjacently
  tagged enums with a required tag property and optional variant fields/payload
  refs instead of always-required sibling properties; external and untagged
  projections keep their variant-key inventory, and the serde identifier anchor
  accepts tag/content wire names.
- Express literal unions and handler schema seeds (issue #157): map
  string/numeric literal-union aliases to `string`/`number` (resolving alias
  chains to a fixed point and clearing cyclic references), infer inline-handler
  schema seeds from `Request`/`Response` generics, receiver-aware response
  writes, `as` assertions, typed locals, class fields/constructors/destructuring,
  and called-function returns, and fail open with `schema_seed_unknown` only
  when a value cannot be resolved.
- python-ha payload seeds and constant URLs (issue #160): follow list/Optional
  wrapped and called-function return annotations plus annotated locals for
  handler `schema_seeds` (filtering framework types), discover
  `probatio.Schema` helpers (unwrapping `probatio.All`/`Any`/nested `Schema`),
  fold constant, concatenated, and f-string URLs including standard
  `homeassistant.const` `URL_API*` fallbacks, emit every method of multi-method
  views via an enclosing-class anchor fallback, and report multiple dynamic-URL
  views with distinct per-view exclusion paths.
- FastAPI app metadata and hidden operations (issue #135): seed
  `info.title`/`info.version` from `FastAPI(title=..., version=...)` (literal,
  uniquely bound dotted constant, or static f-string) and report
  `include_in_schema=False` routes (decorator, router/app, or `include_router`
  mount) as `hidden_from_schema` exclusions.
- FastAPI and Go hardening: resolve f-string prefixes, factory-returned
  routers, and auth-guard dependency hints in FastAPI, and struct-field
  routers, constant-folded patterns, and shadowing in Go; keep FastAPI route
  paths shadow-aware so a locally bound name never resolves through a module
  constant.

### Changed

- `discover` `exclusions` now equals the sum of `exclusions_by_reason`: it
  counts every adapter-reported exclusion including `test_code` file
  exclusions, while `test_code` exclusions still create no rows in `tasks` and
  `tasks_total` continues to report task rows.
- rust-axum tagged enum schemas now expose the required tag and optional
  variant fields (and a unioned optional `content` object for adjacent
  tagging) instead of always-required variant siblings or invented variant-key
  properties; the flat property model over-approximates every tagged union
  because the schema contract has no `oneOf`/`discriminator`.
- Express reachable-schema selection is now seeded by handler inference (typed
  annotations, response writes, class values, and called-function returns);
  routes are marked `schema_seed_unknown` only when inference genuinely cannot
  resolve them, so fully analyzed literal-response handlers no longer trigger
  fail-open selection.

## [0.4.0] - 2026-12-20

### Added

- FastAPI discovery adapter (issue #117): a `fastapi` adapter that discovers
  FastAPI/Starlette routes and `APIRouter` includes, normalizes path, query,
  header, and cookie parameters, and indexes Pydantic/SQLModel schemas so
  `response_model` and handler annotations become reachable schema tasks.
  Models are parked instead of enqueued when they are unreachable, and test
  code is excluded.

- Go discovery adapter (issue #118): a `go` adapter for `net/http` and `chi`
  routers that reads route registrations and `Route`/`Mount`/`Group` patterns
  (including `{name}` and `*` wildcards), resolves handler spans through Go
  source lexing, and excludes middleware-only and test registrations.

- Agent cost benchmark (issue #120): `scripts/bench/agent-cost.mjs` measures
  what an extraction loop costs per task - claim-payload bytes and
  approximated tokens, output tokens per kept element, submissions and
  resubmissions, retry overhead, round-trips, and requeues - over three public
  repositories. The JSON transcripts are checked in under
  `scripts/bench/data/`, and the generated report page is
  `docs/benchmarks/agent-cost.mdx`.

- Comparing API contract generation approaches (issue #127): a new
  `docs/contract-generation-approaches.mdx` page compares framework-native
  generation, annotation-first codegen, static source extraction, traffic
  capture, unverified agent drafting, and Nasca's citation-gated hybrid -
  what each needs, what it can guarantee, where it fails first, and when to
  choose it. The comparison is documented-capabilities only, with sources
  linked, and includes the cases where Nasca is the wrong tool.

- MCP query tools (issue #130): five read-only tools answer questions over
  stored workspace state - `nasca_find_operation` (which endpoint handles a
  behaviour, by method/path/pattern/handler/summary/tag/service),
  `nasca_impact` (what depends on a pointer, task, schema, route, or file),
  `nasca_unknowns` (still unknown, parked, mounted-unresolved, or
  seed-unknown work), `nasca_evidence` (grades, citations, stages, probe
  runs, drops, and findings for one target), and `nasca_changes` (contract
  changes between two committed revisions). Results are bounded and paged
  (`limit` max 200, `offset`), and the tools never mutate the workspace.

- Self-contained HTML evidence explorer (issue #116): `nasca report --html
  [PATH]` writes one offline HTML file (default `nasca-report.html`, `-` for
  stdout) with all CSS and vanilla JavaScript inlined and its data embedded as
  escaped JSON - no external assets, fonts, or network requests. It shows the
  scorecard summary, coverage and evidence mix, dependencies, an endpoint
  tree, a filterable/sortable evidence table (kept and dropped rows by grade,
  kind, task, status, and path search) with per-element explain-style detail
  panels (citations and snippets, drops, findings, requeue chain, completeness
  row, probe runs, `$ref` navigation), contract completeness, type/semantic
  findings, hygiene requeues, and probe runs. Output is deterministic for the
  same workspace, and every workspace string is escaped.

## [0.3.0] - 2026-12-19

### Added

- SARIF 2.1.0 export (issue #111): `nasca report|verify|check --sarif [PATH]`
  and `nasca policy check --sarif [PATH]` serialize findings for GitHub code
  scanning and SARIF-aware editors (`PATH` defaults to stdout). Results carry
  stable rule ids (`nasca/drop/<reason>`, `nasca/stale/<reason>`,
  `nasca/type-mismatch`, `nasca/semantic/<kind>`, `nasca/path/<kind>`,
  `nasca/policy/<rule>`, `nasca/hygiene/<kind>`, `nasca/exclusion/<reason>`,
  `nasca/completeness/<status>`, `nasca/standalone/<kind>`), repo-relative
  locations under `%SRCROOT%` only for real citations, and
  `partialFingerprints.nascaFinding/v1` (SHA-256 of the canonical finding
  identity). Only unresolved findings are exported: drops on done tasks,
  drops whose pointer is kept again, `removed_since` audit rows, and closed
  requeues are skipped. Portable verification also reports a
  `nasca/standalone/provenance-mismatch` result, and citation paths that are
  absolute or traverse (`..`) are rejected by sidecar validation and never
  become artifact locations. Rules and results are deterministically ordered,
  and the output validates against the vendored official SARIF 2.1.0 schema.
  The GitHub Action gained `sarif: true` and a `sarif-file` output for
  `github/codeql-action/upload-sarif`.

- Dependency evidence beyond the cited span (issue #103): every kept element
  records an optional `depends_on` set (`type_definition`, `helper`, `impl`,
  `schema_ref`, `module`) plus a `known`/`unknown` derivation status, derived at
  submit time only from adapter metadata (schema index including kept member
  spans, nearby schema spans, handler span/seeds, `$ref` targets). `verify`/
  `assemble` re-check each dependency: unchanged spans pass, a uniquely moved
  declaration relocates, and a changed/removed/ambiguous/missing one marks the
  element stale with reason `dependencyStale` (carrying the dependency and its
  `dependency_reason`) and requeues its task; empty unknown sets are
  re-derived during re-verification, and the touched-file optimization and
  `refresh` affected selection include dependency files. Dependencies are
  surfaced in `evidence.json` (format 1.1, `$defs.dependency` in the published
  schema), inline `x-evidence`, `nasca explain`, portable
  `nasca verify --spec`, and the `dependencies` section of `nasca report`.

- `nasca verify --spec openapi.yaml --evidence evidence.json [--strict]`
  (issue #110): portable verification of an assembled contract pair with no
  `.nasca/state.db`. The standalone report validates the evidence sidecar
  against the published schema invariants, cross-checks 100 % pointer coverage
  of the emitted OpenAPI elements in both directions
  (`missing_evidence`/`orphan_evidence`), re-verifies every citation's file,
  line range, span cap and element anchor against the checkout, compares the
  recorded provenance commit with `HEAD`, and reports `observed:N` grades it
  cannot reproduce with their recorded counts. Exit `0` reports findings;
  `--strict` exits `1` on stale, missing/orphan, or commit-mismatched claims.
- `nasca changes --from REF [--to REF] [--spec PATH] [--vimanam PATH]` (issue
  #107): an evidence-aware contract change report between two committed git
  revisions. Each structural change (operation added/removed/moved,
  parameter, request body, response status, media type, schema property
  type/requiredness/enum/rename, `$ref` target) is classified `breaking`,
  `review`, or `non_breaking` and joined to the `evidence.json` element and
  `file:line` citation on both sides. `--spec` reads a committed contract plus
  its sibling evidence; without it each revision is assembled in a throwaway
  worktree from a SQLite backup of the workspace. The configured `vimanam`
  binary's `diff` is used when available and the built-in Nasca diff otherwise.
  Output is a Markdown PR comment by default and a deterministic
  `ChangeReport` JSON with `--json`.

- Official GitHub Action (issue #108): `action.yml` is a composite action that
  installs a pinned Nasca release (checksum-verified cargo-dist archive, or
  `cargo install` when the runner has no archive), runs one command
  (`verify`, `assemble`, `check`, `policy`, `probe`, `changes`, `explain`,
  `report`, `refresh`, `doctor`), writes a job summary table with
  `::error::`/`::warning::` annotations, exposes report/policy/findings/paths
  as outputs, and can post a `changes` markdown report as a PR comment. It
  never calls a model. Documented in the README with copy-paste workflows
  under `examples/action/`, and exercised in this repository's CI against a
  demo fixture.

### Fixed

- Undeclared schema properties are gated as ordinary drafts, and the unchanged-file shortcut trusts a fragment only when every kept element is `gate_verified`; rows written before the flag are re-verified in full (issue #131).

## [0.2.0] - 2026-12-19

### Added

- `nasca policy check|show|baseline`, `nasca verify --policy PATH`, and
  `nasca report --write-baseline` (issue #106): CI policy thresholds with
  machine-readable failure reasons and a baseline. The `[policy]` table of
  `nasca.toml` expresses drop-rate, route-coverage, response-schema coverage,
  type-mismatch, semantic-finding, unknown-completeness, hygiene-requeue,
  observed-probe, stale-citation, and unresolved-mount rules. `policy check`
  prints a `PolicyReport { passed, violations[], baseline?, current }` where
  each violation carries its stable rule name, limit, actual value, source
  (`policy`/`baseline`), and message, and exits `1` on violations. A recorded
  baseline (commit, timestamp, metric snapshot) grandfathers existing
  imperfections while blocking regressions.
- `nasca refresh [--since REF] [--dry-run] [--repin]` (issue #105, MCP
  `nasca_refresh`): incremental contract maintenance after source changes.
  One run combines the git diff since a ref (default: the workspace pin),
  re-discovery, citation re-verification, and dependency fan-out: removed
  routes/schemas are retired as excluded with reason `removed_since` (kept
  elements audited in `drops`, fragment rows deleted), new work is enqueued,
  affected fragments are re-verified (moved declarations relocate, stale
  elements requeue), and a changed or removed schema requeues every dependent
  route. Active leases are never touched (a leased route still gets its
  separate requeue row), retired targets refuse further submissions with
  `task_retired`, `--dry-run` reports without mutating, and `--repin` moves the
  pin to `HEAD` only when nothing was skipped under an active lease.
- Versioned `evidence.json` format (issue #128): every sidecar now carries
  `format_version` (`MAJOR.MINOR`, `1.0` today) and `$schema`, the stable URL
  of the published JSON Schema (`schemas/evidence-v1.schema.json`, served at
  <https://vimanam.dev/nasca/schemas/evidence-v1.schema.json>). Additive
  changes bump the minor version; breaking changes publish a new major schema.
  Both fields are additive for existing consumers. The schema covers the
  sidecar root plus the inline `x-evidence` shape (`$defs.inlineEvidence`);
  the typed emitter keeps cheap runtime sanity checks that fail closed with
  `EmitError::InvalidSidecarEntry`, and full schema validation runs in the
  test suite.
- `nasca demo [--keep]` (issue #112): an offline, deterministic end-to-end
  tutorial over a small axum fixture embedded in the binary. It drives the
  real `init`, `discover`, `next`, `submit`, loopback `probe`, `assemble`,
  `report`, `verify` and `explain` machinery with prerecorded typed drafts,
  shows two deliberately invalid drafts rejected by the citation gate with
  their exact `DropReason`s, reaches `observed:N` through a local fixture
  server, and reports the stale citation that `assemble` would requeue after
  a source edit. `--json` emits
  the staged report; the temporary workspace is removed unless `--keep`.
- Contract completeness in `nasca report` (issue #102): a `completeness`
  section (CLI human/JSON and MCP) classifying route, schema, and adapter
  capabilities as `known`, `absent`, `unknown`, or `not_applicable` from
  stored state only, with per-capability/total tallies whose denominator
  excludes `absent` and `not_applicable`, an evidence-grade mix, and reason
  breakdowns. Route payloads now record handler `schema_seeds` and
  `schema_seed_unknown` so unrecorded seed analysis is reported as unknown.
- Accuracy benchmarks (issue #100): `tests/accuracy.rs` drives the real
  in-process pipeline over axum, Express, Home Assistant, and edge-case
  fixtures and scores the assembled contract against hand-written expected
  OpenAPI documents (never generated by Nasca), comparing operations,
  parameters, request and response bodies, component schemas, security
  alternatives, and evidence coverage. Misses are documented per case;
  `scripts/bench/score` runs the fast suite with floors and
  `scripts/bench/score --full` dumps per-metric JSON for the
  `docs/benchmarks/accuracy.mdx` report.
- Semantic consistency checks (issue #101): nullability, serialization
  rename, response status code, and request/response swap mismatches between
  a draft and its cited source are detected on `submit` (returned as
  `semantic_findings`, each with kind, element pointer, message, and source
  span) and surfaced in `nasca report` (`semantic_findings { total, by_kind,
  by_task, examples }`) and `nasca explain`. They are report-only phase 1
  checks: a finding requeues the affected canonical task but never drops the
  submitted element.
- Adversarial bad-draft scorecard (issue #104): `tests/bad_drafts.rs` runs
  deliberately bad drafts through the real citation gate, submission,
  assembly, re-verification, and probe reconciliation, asserting each
  expected keep, exact `DropReason`, downstream finding, prevented trust
  escalation, stale-citation requeue, or known miss. A known miss that
  becomes caught fails the suite until the table is updated, so the
  scorecard cannot silently improve or regress. The generated table is
  `docs/benchmarks/bad-drafts.mdx`.
- `nasca explain <TARGET> [--kind KIND]` and MCP `nasca_explain` (issue
  #109): stored provenance for one operation, schema, property, task, or
  drop, read from `.nasca/state.db` without re-reading source files. The
  payload includes evidence grades with stored citations and source stages,
  attributed probe runs, exact drop reasons, persisted hygiene, semantic,
  and type-mismatch findings, the matching completeness row, the requeue
  chain, and notes. `TARGET` accepts a canonical JSON Pointer, route key,
  schema name or property, or task id; an unmatched target returns
  `resolved: false` with suggestions instead of an error. The command is
  read-only.
- Documentation (issues #122, #124, #126, #129): an interactive
  source-to-contract demo and a data-generated benchmark dashboard with a
  benchmark index on the docs site (#122, #124), a timed five-minute
  walkthrough on a real public Express repository (#126), and downloadable
  example outputs with provenance for the quickstart, demo, and walkthrough
  runs (#129).

### Fixed

- Release builds: define the `dist` cargo profile (`inherits = "release"`,
  `lto = "thin"`) that cargo-dist uses, so tagged releases produce
  macOS/Linux/Windows artifacts instead of failing with
  `profile dist is not defined`.

## [0.1.1] - 2026-12-18

### Added

- `nasca doctor [--vimanam PATH]` workspace and environment diagnosis
  (issue #113): read-only checks for git/worktree state, workspace schema,
  metadata and pin, framework adapters, Vimanam availability, probe plan, and
  MCP configuration, with `ok`/`warn`/`fail` statuses in text and JSON.
- Probe-plan generation from the assembled spec (issue #88):
  `nasca probe --plan-from-spec [--out PATH] [--force]` (MCP `nasca_probe`
  with `plan_from_spec: true`) writes a `nasca.probe.toml` skeleton built from
  re-verified, pruned stored fragments instead of running a plan.
- Schema type-mismatch reporting (issue #89): stored verified schema
  properties are compared against adapter source-type metadata, surfaced in
  `nasca report` (`type_mismatches`) and on `nasca submit`, and enqueued as
  `type-mismatch` requeues.
- Express adapter (`express`) for JavaScript/TypeScript Express apps
  (issue #94): dependency-free lexical scanning, route and mount discovery,
  TypeScript `interface`/`type` schema discovery, Express status markers, and
  default test-code exclusion.
- `nasca completions <SHELL>` prints clap-generated completion scripts for
  bash, zsh, fish, PowerShell, and Elvish (`clap_complete`).
- `nasca mcp --allow-remote-probes`: server-start opt-in that lets
  `nasca_probe` honour `allow_remote` + `confirm_remote`.
- Configurable task leases and lease renewal (issue #87): `next --lease-secs N`
  (MCP `lease_secs`, 1..=86400 seconds, default 300) persists the chosen TTL
  on each claimed task (schema v5 `tasks.lease_secs`); stale checks use each
  task's own lease. Every `submit` under a valid claim (including drop-heavy
  submissions that leave the task claimed) refreshes `claimed_at` and returns
  `lease_expires_at`; `next` returns `lease_ttl_secs` and `lease_expires_at`.
  New `nasca renew --claim-id ID [--lease-secs N]` CLI command and
  `nasca_renew` MCP tool refresh active claim leases (or fail with
  `claim_not_active`).
- `nasca mcp --vimanam-bin PATH`: server-configured `vimanam` binary for
  `nasca_check`.
- `nasca init` adds `.nasca/` to the enclosing git repository's
  `info/exclude` file (worktree-aware, idempotent) and reports it as
  `git_exclude` in the init payload, with the file's absolute path, or
  `git_not_found` when no executable `git` is on an absolute `PATH` entry.
  A symlinked `info/` or `info/exclude` is refused (`failed`), never written
  through.
- cargo-dist release workflow: tagged releases after 0.1.0 attach archives for
  macOS (aarch64, x86_64), Linux (aarch64, x86_64), and Windows (x86_64), with
  SHA-256 checksums and shell/PowerShell installers. The workflow is set up
  to publish the Homebrew formula to `noemaforge/homebrew-tap`; the
  `HOMEBREW_TAP_TOKEN` is an organization secret shared with public repos. The release plan
  refuses to run unless
  the tagged commit has a green `CI` run on `main`.

### Changed

- Discovery now excludes test code by default (issue #86): `tests/`,
  `benches/`, `examples/`, and framework-specific test files are recorded as
  `test_code` exclusions, and `--include-tests` scans them as before. The
  canonical `GET /*` static fallback now assembles as a top-level
  `x-static-fallback` object instead of a normal operation.
- Schema discovery is reachable-first (issue #90): `discover --schemas
  reachable|all` (MCP `nasca_discover.schemas`) defaults to `reachable`,
  keeping only schemas in the closure seeded from route `schema_seeds` and
  parking unreachable ones as `excluded` tasks with reason
  `unreachable_schema`; `all` restores the pre-#90 behavior, and unknown
  handler seeds fail open to keeping every discovered schema.
- A bare `nasca` prints a getting-started block instead of the terse clap
  error (still exit `2`); human `init`/`discover`/empty-`next` output ends with
  next-step hints.
- MCP `nasca_probe` refuses `allow_remote`/`confirm_remote` with
  `remote_not_permitted` unless the server was started with
  `--allow-remote-probes`.
- MCP `nasca_check.vimanam` accepts only exactly `vimanam` or exactly the
  server-configured binary (`--vimanam-bin` / `NASCA_VIMANAM_BIN`); any other
  name or path returns `invalid_arguments`. Over MCP, bare names resolve only
  through absolute `PATH` entries. The CLI `--vimanam` is unchanged.
- `nasca init` / MCP `nasca_init` run `git` only from absolute `PATH`
  directories (never through an empty or `.` entry), with repository
  `core.fsmonitor` and hooks disabled and inherited `GIT_DIR`-style variables
  cleared (`GIT_CEILING_DIRECTORIES` is respected). Bare program names
  (`git`, the MCP default `vimanam`) skip PATH candidates this user cannot
  execute and, on Windows, resolve through `PATHEXT` (`git` -> `git.exe`),
  limited to the `.COM`, `.EXE`, `.BAT` and `.CMD` extensions that can be
  spawned, instead of matching extensionless files.
- Probe updates and requeues for shared `$ref` schema properties report
  `element_kind: "responseField"` instead of `requestField`.
- `--help` and MCP tool descriptions say "shared schema tasks" and "route
  tasks" instead of blueprint phase numbers.

### Fixed

- `nasca assemble` re-verifies every kept citation against the working tree
  before emitting (issue #84): relocated citations update to their new lines,
  stale citations are dropped from the spec, appended to `drops`, and requeue
  their canonical task by default, or fail with `stale_citations` under
  `--strict`. `evidence.json` records top-level provenance (`commit`,
  `nasca_version`, `generated_at`).
- `nasca assemble` output safety and metadata (issue #85): `--title`,
  `--api-version`, and repeatable `--server` persist assembly metadata and
  emit `servers`; emitted-output SHA-256 hashes are tracked so foreign
  `openapi.yaml`/`evidence.json` files fail with `foreign_output` instead of
  being overwritten, unless `--force` is given.
- Express router mounts resolve across files through static import/export
  bindings, and identical local paths under different mounts no longer merge
  into one operation (issue #98).
- Path templates are normalized to the OpenAPI `{name}` form and `in: path`
  parameters are enforced at assembly (issue #99): unexpressible templates or
  parameter mismatches skip the operation, report a path finding, and requeue
  the canonical route task.

## [0.1.0]

### Added

- Citation-backed OpenAPI 3.1.0 emission: a clean `openapi.yaml` plus an
  `evidence.json` sidecar mapping canonical JSON Pointers to `static`, `cited`,
  `observed:N`, or `inferred` grades, with optional inline `x-evidence`.
- Deterministic citation gate: repository confinement, line range and 16-line
  span cap, verbatim snippet, comment stripping, element-aware anchors, and
  `proposed = kept + dropped` accounting. Dropped tasks stay claimed under the
  same `claim_id` for corrected resubmission.
- `nasca` CLI (`init`, `discover`, `next`, `register-route`, `submit`,
  `assemble`, `check`, `probe`, `report`, `mcp`) and a stdio MCP server exposing
  the same service layer as `nasca_*` tools plus the `nasca_spec_repo` prompt.
- Framework adapters for Rust `axum` and Python Home Assistant views, with
  include globs, route exclusions, and a citation-gated `register-route`
  fallback.
- Live probing from explicit TOML probe plans: localhost-only by default, a
  two-flag remote lock, environment-only auth expansion, verdict
  reconciliation to `observed:N`, and sanitized requeue tasks for mismatches.
- Optional Vimanam `surface` hygiene checks through an external, configurable
  binary (`--vimanam`, `NASCA_VIMANAM_BIN`, or `PATH`), with a clean degraded
  path when no compatible binary is available.
- Deterministic `nasca report` scorecards (route coverage, drop rate, evidence
  mix, hygiene, probes) in text and JSON.
- Lean 4 models of the pure decision core with a committed differential oracle
  replayed by `cargo test --lib formal_oracle`.
- Documentation site at <https://vimanam.dev/nasca/> covering the quickstart,
  CLI and MCP reference, evidence and citations, adapters, probing, benchmarks,
  and the Lean proofs.

[Unreleased]: https://github.com/noemaforge/nasca/compare/v0.10.0...HEAD
[0.10.0]: https://github.com/noemaforge/nasca/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/noemaforge/nasca/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/noemaforge/nasca/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/noemaforge/nasca/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/noemaforge/nasca/compare/v0.5.2...v0.6.0
[0.5.2]: https://github.com/noemaforge/nasca/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/noemaforge/nasca/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/noemaforge/nasca/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/noemaforge/nasca/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/noemaforge/nasca/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/noemaforge/nasca/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/noemaforge/nasca/releases/tag/v0.1.1
[0.1.0]: https://github.com/noemaforge/nasca/releases/tag/v0.1.0
