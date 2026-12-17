# P8 Submission Package — Nasca

> Prepared 2026-12-17 for T8.1 (#79), T8.2 (#80), and T8.3 (#81).
> Ready-to-paste drafts, recording plan, evidence checklists, and a source audit.
> Committed to the repo (`0d8b929`) but not pushed; the user owns submission
> and any publication decision.

**Snapshot verified on 17 Dec 2026 (IST):**

| Fact | Value | How checked |
|---|---|---|
| Repo / branch | `noemaforge/nasca`, `main` at `0d8b929` | `git log -1` |
| Remote tip | `origin/main` at `7c588a4` | `git log -1 origin/main` |
| Local commits not yet pushed | **30** as of `0d8b929` (`origin/main..HEAD`); **31** once the pending remediation commit is committed | `git rev-list --count origin/main..HEAD` |
| Total commits | **64** as of `0d8b929`; **65** once the pending remediation commit is committed | `git rev-list --count HEAD` |
| `docs/submission.md` | Committed in `0d8b929` (tracked, not untracked) | `git ls-files docs/submission.md` |
| Docs site | <https://vimanam.dev/nasca/> live (HTTP 200) | `curl -sI` |
| Benchmark pages | <https://vimanam.dev/nasca/benchmarks/kindread/> and <https://vimanam.dev/nasca/benchmarks/home-assistant/> (HTTP 200) | `curl -o /dev/null -w '%{http_code}'` |
| Vimanam binary used for benchmark evidence | `/home/nryn/work/vimanam/target/debug/vimanam` (`vimanam 2.7.1`, `main` at `b0cab19`) | `vimanam --version`; benchmark provenance |
| Submission deadline | **Mon 21 Dec 2026, 13:29 IST** (07:59 UTC; Sun 20 Dec 23:59 PT) | Private external brief (not in repo); **not stated in repo docs** |
| Nexus Pro billing | Free until Tue 22 Dec 2026, 23:59 UTC, then $8/mo unless cancelled | Private external brief (not in repo) — user decision |

---

## 1. HackerSquad field drafts (ready to paste)

### 1.1 Project name, tagline, repo, links

- **Project name:** Nasca
- **Tagline / one-liner:** Point it at a codebase with no API spec. Get an OpenAPI 3.1.0 spec where every line points at the code it came from.
- **Brand line:** Nasca draws the lines on the ground; Vimanam flies over them.
- **Public GitHub repo:** <https://github.com/noemaforge/nasca>

> **Before submitting:** the public repo must include the local commits. `main`
> is **30 commits ahead** of `origin/main` (`7c588a4`) as of `0d8b929` (31 once
> the pending remediation commit lands). See §5.1. Do not submit until the push
> is complete and the repo page shows `0d8b929` (or newer).
>
> **crates.io:** the crate `nasca` 0.1.0 is published on crates.io
> (`cargo search nasca` lists `nasca = "0.1.0"`, checked 17 Dec 2026), and
> `cargo install nasca --locked` is the documented install (`README.md`,
> `docs/installation.mdx`). Only the source crate is published, and the v0.1.0
> GitHub release has a single Linux x86_64 binary: no packaged archives or
> installers (the cargo-dist workflow applies to releases after v0.1.0).

### 1.2 Project overview (paste draft, ~150 words)

Nasca is for builders of vibecoded and fast-growing apps, and maintainers of older codebases, who have a working HTTP API but no trustworthy machine-readable contract. Hand-written OpenAPI drifts from the source, while model-generated specs rarely show where each field came from. Nasca closes that gap with provenance. Built-in framework adapters (`rust-axum`, `python-ha`) discover routes and shared schemas; a coding agent claims leased tasks over stdio MCP or the CLI and submits typed `DraftFragment` JSON, never raw YAML. A deterministic Rust core verifies every repo-relative `file:line` citation and verbatim snippet, drops failing elements with exact `proposed = kept + dropped` accounting, and emits clean OpenAPI 3.1.0 plus a JSON Pointer `evidence.json` sidecar. Optional live probing upgrades confirmed fields from `cited` to `observed` while preserving citations; the external Vimanam CLI adds hygiene findings and drift diffs. A Lean 4 proof suite mirrors the trust boundary.

### 1.3 Track

**Indie**

(Solo builder; see the private external brief, not in repo.)

### 1.4 Builder, coding agent, and model option

- **Contributors / builder:** Narayan SS (`@nrynss`; solo — one builder, one dashboard screenshot). Confirm the display name/handle the HackerSquad profile expects; do not put an email address in a public field.
- **Track:** Indie
- **Coding agent used (honest mixed draft):**
  > Fireworks Nexus (Nexus Auto) for the initial build session on 15–16 Dec 2026; OpenCode (OpenCode Go, DeepSeek/Savant models) for the later session from 16 Dec 14:39 IST onward.
- **Model option:** **USER MUST CONFIRM / SELECT:** `Open only` vs `Open + closed`. Do not pick `Open only` unless the Nexus dashboard's models list confirms every model used was open-weight. If Nexus Auto routed any turn to a closed model, or if any later OpenCode Go model is closed, select `Open + closed`. The private external brief (not in repo) says the two options are "Open + closed" (closed models through your own subscription/keys) or "Open only".

**Honest provider split (paste into a disclosure/notes field if one is available; otherwise use in the dashboard activity note):**

> Fireworks Nexus Auto was used for the first build session: commit `a20731c` (2026-12-15 23:49 IST) through `bfe8c1a` (2026-12-16 00:27 IST), 22 commits total. That session produced the repository bootstrap, architecture blueprint and task index, the Lean 4.37.0 proof suite and differential oracle (T1.1–T1.11), the pure Rust core mirror (T2.1–T2.7), and the SQLite WAL state store and leases (T3.1). From commit `c854d97` (2026-12-16 14:39 IST) through `0d8b929` (2026-12-17 10:26 IST), the remaining 42 commits (adapters, CLI, stdio MCP, probing, Vimanam integration, benchmarks, docs/site, and T3.10) were built in an OpenCode session using OpenCode Go models (DeepSeek/Savant), plus the pending remediation commit once committed (43 total from `c854d97`). We do not claim the whole repository was authored 100% inside Nexus.

**Evidence boundary flag:** the commit timestamps, task IDs, and counts above are from `git log`; the provider attribution (Nexus Auto early, OpenCode Go DeepSeek/Savant later) comes from the build session record/user, not from git metadata. The repo blueprint's earlier "100% authored through Fireworks Nexus Auto" wording was corrected in commit `0d8b929`; `docs/implementation.md` lines 5 and 13 now record the mixed build. Do not claim 100% Nexus in the submission.

### 1.5 Demo video field

Upload after recording (§2–§3). Paste the HackerSquad video URL here once uploaded. Requirements from #79 and the brief: problem; how it was built with Nexus; a working run on real input; the exact line "My favorite feature about Fireworks Nexus is…" with a real example from the build.

### 1.6 AI-assistance disclosure (paste draft)

> AI assistance disclosure: Nasca was built with AI coding agents. The early foundation (repo bootstrap, blueprint, Lean 4 proofs/oracle, Rust core mirror, SQLite store) was built in Fireworks Nexus Auto on 15–16 Dec 2026. The later work (adapters, CLI/MCP, probing, Vimanam integration, benchmarks, docs/site) was built in OpenCode using OpenCode Go models (DeepSeek/Savant) on 16–17 Dec 2026. Code, tests, documentation, and benchmark write-ups were generated and reviewed with AI agents under human direction; benchmark numbers were measured by running the built `nasca` binary and external tools, not estimated. No human-only authorship is claimed.

### 1.7 Prior-work credit (paste draft)

> Prior work credit: Vimanam (<https://github.com/noemaforge/vimanam>) is the builder's own published prior work, used as an external, configurable CLI dependency (v2.7.1 during the recorded benchmarks). Nasca is not a wrapper or bundled copy: it does not depend on Vimanam as a Rust crate and works standalone without it. When a compatible `vimanam` binary is selected (`--vimanam`, `NASCA_VIMANAM_BIN`, or `vimanam` on `PATH`), Nasca calls `vimanam surface` for structural-hygiene findings/requeues; downstream deliverables use the same binary for skill trees (`vimanam --output-mode skill`) and breaking-change diffs/history (`vimanam diff` / `vimanam history`). Vimanam's Lean-first formal discipline and adapter patterns also informed Nasca's architecture. Nasca's benchmark targets — Kindread (`nrynss/ai-ville`) and Home Assistant (`home-assistant/core`) — are external repositories, not bundled code.

### 1.8 Links (paste into submission/end card)

- **Repo:** <https://github.com/noemaforge/nasca>
- **Live docs:** <https://vimanam.dev/nasca/>
- **Kindread benchmark:** <https://vimanam.dev/nasca/benchmarks/kindread/>
- **Home Assistant benchmark:** <https://vimanam.dev/nasca/benchmarks/home-assistant/>
- **Vimanam (prior work / external dependency):** <https://github.com/noemaforge/vimanam>
- **Kindread target:** <https://github.com/nrynss/ai-ville> (local `/home/nryn/work/ai-ville`; benchmarked at `b2895739f575935fedf0779d819f536673036874`)
- **Home Assistant target:** <https://github.com/home-assistant/core> (benchmarked at `974e452dfbf6fea1a497b79173a9abb4c988dcf7`)

---

## 2. Demo video script and shot list

**Target:** ~3 min 30 s (range 3–4 min). **Format:** 1920×1080 or 2560×1440, screen capture + voiceover (or captions if no mic), terminal dark theme, zoomed text.

**Required exact line:** "My favorite feature about Fireworks Nexus is…" (must begin with these words; complete the sentence with one concrete example from this build). Two candidate completions are below; **Candidate A is the one to use**, Candidate B is a fallback.

### 2.1 Scene-by-scene table

| Time | Visuals / commands | Narration |
|---|---|---|
| 0:00–0:20 | Title card: **Nasca** — "Point it at a codebase with no API spec. Get an OpenAPI 3.1.0 spec where every line points at the code it came from." Then a split screen: a real handler snippet (`sim/src/server.rs` route/guard lines) beside an `openapi.yaml` operation and its `evidence.json` citation. | "Vibecoded and fast-growing apps ship with working HTTP APIs but no contract. Docs drift, model-written specs can't be trusted, and agents need something exact. Nasca turns source code into OpenAPI 3.1.0 where every element cites the file and line it came from." |
| 0:20–0:45 | Terminal: `nasca --version` -> `nasca 0.1.0`; `nasca --help` briefly; show `docs/tasks.md` and `formal/` tree, then `README.md` quickstart. | "Nasca has two halves. A deterministic Rust binary with zero LLM calls discovers routes, verifies citations, and emits the spec. The agent only drafts typed JSON fragments — never raw YAML. A Lean 4.37.0 proof suite mirrors the trust boundary, and tests replay Lean oracle vectors." |
| 0:45–1:20 | Terminal: `git log --oneline --since='2026-12-15 23:45' --until='2026-12-16 00:30'` (scroll the 22 early commits); cut to a slide of the three-layer build loop: Lean specs -> Rust core -> MCP drafting/requeue loops; then show issue numbers `#26`–`#82` in commit subjects. | "How it was built: task-by-task from the blueprint and task index in `docs/tasks.md` — implementation, review, and remediation (RnR) loops, with each task landing as an issue-linked commit and CI checking Rust stable, MSRV, package layout, and the Lean proofs. The early foundation — blueprint, Lean proofs and oracle, Rust core mirror, and SQLite store — was built in Fireworks Nexus Auto on 15–16 December. The later adapters, CLI/MCP, probing, benchmarks, and docs continued in OpenCode with OpenCode Go DeepSeek/Savant models. The drafting loop Nasca exposes to Nexus agents is MCP-native: claim a leased task, read its `source_spans`, submit a citation-gated `DraftFragment`, and retry drops under the same claim." |
| 1:20–2:05 | **Live run on the Kindread bench copy** (`/tmp/opencode/kindread-bench`). Commands: `$NASCA --repo /tmp/opencode/kindread-bench report`; `$NASCA --repo /tmp/opencode/kindread-bench assemble`; `sed -n '1,40p' /tmp/opencode/kindread-bench/openapi.yaml`; `python3`/`jq` snippet of `evidence.json` showing `cited` + `observed:1` entries with citations. | "Here's the real Kindread run at commit `b2895739`: 25 of 28 route tasks covered, 3 excluded, 156 schemas drafted, 1,970 elements kept with 6 citation-gate drops — a 0.30% drop rate, all anchor mismatches. After two live probe runs against a local Kindread server, 257 of 1,970 elements are `observed:1`, including `POST /api/runs`' 201 response and `RunSummary.id`, while every original `file:line` citation stays intact. This is `openapi.yaml` — 127,475 bytes, 24 paths, 25 operations, 156 schemas — and the `evidence.json` sidecar that says where each piece came from." |
| 2:05–2:30 | **Citation drop/retry beat.** Show `sqlite3 .nasca/state.db "select task_id, element_kind, drop_reason from drops;"` (6 rows) and the `T6.1` drop table in `docs/benchmarks/kindread.mdx`. Optional small cut: `nasca report` highlighting `dropped=6 kept=1970 proposed=1976 (30 bp)`. | "The gate is not decorative. Six elements were proposed with citations that didn't anchor — for example `GET /api/runs/{id}/lives` cited the handler signature, which has no implicit-OK `Json(` marker. The gate dropped it and kept the task claimed; the agent re-read source, cited `Ok(Json(lives))` at line 1313, and resubmitted under the same claim. All six were fixed, with `proposed = kept + dropped` accounted in SQLite." |
| 2:30–3:00 | **Probe + Vimanam check + drift.** Show `report` lines for evidence mix (`observed=257`) and probes (`runs=2`); run `$NASCA --repo /tmp/opencode/kindread-bench --json check --vimanam /home/nryn/work/vimanam/target/debug/vimanam` (or show its tail/summary: `findings: 145`, 142 `unused-component-schema`, 3 `missing-response-schema`). Then `$VIM diff /tmp/opencode/kindread-drift-specs/old.yaml /tmp/opencode/kindread-drift-specs/new.yaml --fail-on-breaking` -> exit 3, Markdown "2 breaking". | "Vimanam closes the loop downstream. `nasca check` runs `vimanam surface` and turns 145 hygiene findings into requeue tasks — 142 unreferenced whole-repo schemas and 3 real missing-response-schema gaps. Across two Kindread commits, Nasca regenerated both specs and `vimanam diff` caught 2 breaking changes — `RunMetrics.rumors_true_by_model` and `rumors_false_by_model` removed — and exited 3, ready for CI. Probe confirmed 257 elements live, and mismatches — like three `RunMetrics` map fields typed as strings — were requeued instead of silently upgraded." |
| 3:00–3:25 | **Required Nexus line + real example.** Show the 15–16 Dec git log again (22 early commits, `23:49`–`00:27`; the 19-commit `1bf8123`–`bfe8c1a` subset is `00:11`–`00:27`) and highlight the Lean proof files + Rust core modules + `formal/oracle/*.json` oracle replay under `cargo test`. Optionally show `formal/README.md` theorem table. | **"My favorite feature about Fireworks Nexus is…"** (beat) "Nexus Auto's turn-by-turn model selection let one continuous session take Nasca from an empty repo to a proved Lean 4.37.0 trust boundary, the differential oracle, and the matching pure-Rust core — 19 commits in 16 minutes late on 16 December, from `1bf8123` at 00:11 to `bfe8c1a` at 00:27, including citation-gate soundness and `proposed = kept + dropped` conservation. I didn't have to stop and pick a model between proofs, core code, and tests; Nexus routed each turn and the whole formal foundation landed in one pass." |
| 3:25–3:40 | End card: repo, live docs, benchmark pages, tagline; small note "Built with Fireworks Nexus Auto (early) + OpenCode Go (later) — see disclosure". | "Nasca is at github.com/noemaforge/nasca, with the live docs and both reproducible benchmarks at vimanam.dev/nasca. Nasca draws the lines on the ground; Vimanam flies over them." |

> **Timing note:** the exact 19-commit / 16-minute span is `1bf8123` (2026-12-16 00:11:37) through `bfe8c1a` (2026-12-16 00:27:28): T2.1, T1.1–T1.11, T2.2–T2.7, and T3.1 = 19 commits. The full early Nexus session including the two docs commits and repo bootstrap is 22 commits from `a20731c` (15 Dec 23:49) through `bfe8c1a` (16 Dec 00:27). Verify this count/range with `git log --oneline 1bf8123^..bfe8c1a | wc -l` -> 19, and see §6 for the provider-affiliation caveat.

### 2.2 The "favorite feature" candidates

| Candidate | Script text | Evidence / support | Verdict |
|---|---|---|---|
| **A (use this)** | "My favorite feature about Fireworks Nexus is… Nexus Auto's turn-by-turn model selection. It let one continuous session take an empty repo to the proved Lean 4.37.0 trust-boundary models, the differential oracle vectors, and the matching pure-Rust core — 19 commits in about 16 minutes on 16 Dec 2026 (00:11–00:27 IST), including T1.1–T1.11, T2.1–T2.7, and T3.1." | Git history proves the 19 commits and timestamps: `git log --oneline 1bf8123^..bfe8c1a`; the repo docs describe Lean-first proofs/oracle/core (`docs/implementation.md` §3, §12; `formal/README.md`). Build-session attribution to Nexus Auto is from the user/session record, **not** encoded in git commits. | **Best supported.** Concrete, time-stamped, and directly tied to Nexus Auto's defining feature. Flag: say "built in Nexus Auto" only if the user confirms the early session attribution (§6 rows 15–16). |
| **B (fallback)** | "My favorite feature about Fireworks Nexus is… how cleanly it meets the agent over stdio MCP. Nasca's `nasca_spec_repo` prompt and nine tools plug into `nexus claude`/`codex`/`opencode` with a one-line `nasca mcp --repo .` config, so the same Nexus agent can claim tasks, submit citation-gated fragments, handle requeues, and assemble the Kindread spec — 156 schemas and 25 routes went through that loop." | `README.md` lines 105–126 (MCP config/tools/prompt), `skills/nasca/SKILL.md`, `docs/implementation.md` §7, `docs/benchmarks/kindread.mdx` Method lines 41–48 & TL;DR. Caveat: the Kindread benchmark drafting method describes MCP stdio calls, but the repo does not record which model/provider served those specific drafting calls. | **Viable fallback**, but this is really a Nasca feature that works with Nexus, not a feature of Nexus that helped build Nasca. Use only if A's provider attribution cannot be confirmed. |

**Claims that cannot be evidenced and must not be added:** "100% of the repo was built in Nexus"; a specific Nexus model name for any commit; "Nexus saved $X" (leave that to the private dashboard screenshot); "prebuilt archives / `cargo binstall` packages"; "Vimanam is bundled"; or "zero human involvement."

### 2.3 Fallback shorter cut plan (~75–90 seconds)

Use if the recording runs long or HackerSquad imposes a tighter limit:

| Time | Visuals | Narration |
|---|---|---|
| 0:00–0:12 | Title + one `evidence.json` citation on screen | "Working APIs without contracts. Nasca turns source code into OpenAPI 3.1.0 where every element cites its file and line." |
| 0:12–0:32 | Early git log (22 commits) + `formal/` tree + one line on the later OpenCode work | "Built task-by-task with Lean 4.37.0 proofs first, mirrored in Rust. Early foundation in Fireworks Nexus Auto; later work in OpenCode Go. Agents draft typed fragments over MCP; Rust verifies and emits." |
| 0:32–1:05 | Live: `report`, then `assemble`, then `head openapi.yaml` and selected `evidence.json` entries | "Real Kindread run: 25/28 routes, 156 schemas, 1,970 kept elements, 6 drops — 0.30%. Probing observed 257 elements while preserving citations. Vimanam check found 145 findings, and drift caught 2 breaking changes." |
| 1:05–1:25 | Early git log again, Lean files highlighted | **"My favorite feature about Fireworks Nexus is…"** Nexus Auto's turn-by-turn model selection: it took an empty repo to the Lean 4.37.0 proof suite, oracle, and Rust core in 19 commits in 16 minutes on 16 Dec. |
| 1:25–1:35 | End card with links | "github.com/noemaforge/nasca and vimanam.dev/nasca. Nasca draws the lines on the ground; Vimanam flies over them." |

---

## 3. Recording checklist

### 3.1 Pre-flight state (prepare before recording)

Artifacts already present from the benchmark runs (verified 17 Dec 2026):

- Nasca binary: `/home/nryn/work/nasca/target/debug/nasca` (`nasca 0.1.0`). Rebuild if absent: `cd /home/nryn/work/nasca && cargo build --locked`.
- Kindread bench copy: `/tmp/opencode/kindread-bench` — includes `.nasca/state.db` (156 schemas + 25 routes drafted, 2 probe runs, 145 hygiene findings), `openapi.yaml` (127,475 bytes), `evidence.json` (426,186 bytes after probing), `nasca.probe.toml`, and `nasca.probe.gated.toml`. `docs/benchmarks/kindread.mdx` says this workspace was intentionally left in place.
- Kindread server binary (only if doing an optional live probe): `/tmp/opencode/kindread-bench/sim/target/debug/kindread-sim`.
- Drift specs: `/tmp/opencode/kindread-drift-specs/{old,new}.yaml` plus `diff.json`, `diff-markdown.md`, `diff-report.json`.
- Vimanam binary: `/home/nryn/work/vimanam/target/debug/vimanam` (`vimanam 2.7.1`).
- Optional Home Assistant B-roll: `/tmp/opencode/home-assistant-core` with `openapi.yaml`, `evidence.json`, and `ha-skill/`.

**Decision: show stored probe/report outputs live; do not re-run probing on the canonical bench copy.** Re-running `probe` would append a third run and change observed counts/grades. `report` is read-only; `assemble` rewrites the same deterministic `openapi.yaml`/`evidence.json`; `check` is safe on this workspace (it returns the same 145 findings/requeues and preserves existing pending/claimed rows, as verified). If you want a live probe beat, do it on a disposable copy only:

```bash
# Disposable copy without the 213 MB sim/target build tree (keeps state.db/openapi/evidence)
mkdir -p /tmp/opencode/kindread-demo
rsync -a --exclude 'sim/target' /tmp/opencode/kindread-bench/ /tmp/opencode/kindread-demo/
# Pre-record or record a fresh probe against a throwaway SQLite DB (ungated on loopback):
mkdir -p /tmp/opencode/kindread-t62-demo
/tmp/opencode/kindread-bench/sim/target/debug/kindread-sim serve \
  --host 127.0.0.1 --port 8788 \
  --db /tmp/opencode/kindread-t62-demo/ungated.db \
  --workspace /tmp/opencode/kindread-demo --disable-mcp-http &
NASCA_REPO=/tmp/opencode/kindread-demo /home/nryn/work/nasca/target/debug/nasca \
  --repo "$NASCA_REPO" --json probe --config nasca.probe.toml
# Stop kindread-sim before moving on.
```

**If the bench workspace is wiped:** init/discover + MCP drafting of 156 schemas + 25 routes + probing + check is far too long for the video. Recreate it **offline** before recording using `docs/benchmarks/kindread.mdx` → **Reproduction** (steps 1–7): copy `ai-ville` at commit `b2895739...` without `.git`/`target`/`node_modules`, `nasca init`, `nasca discover`, drive `nasca mcp` / CLI for all schema and route tasks, assemble, probe with `nasca.probe.toml`, and run `nasca check --vimanam /home/nryn/work/vimanam/target/debug/vimanam`. Only record the fast `report`/`assemble`/inspection/`check`/`diff` beats live.

**Pre-record housekeeping:**

1. Reset terminal font/size and clear scrollback/history (`clear`; do not show `~/.bash_history` or secrets).
2. `export NASCA=/home/nryn/work/nasca/target/debug/nasca` and `export VIM=/home/nryn/work/vimanam/target/debug/vimanam`.
3. Verify: `$NASCA --version`; `$VIM --version`; `ls /tmp/opencode/kindread-bench/{openapi.yaml,evidence.json}`.
4. Close email/chat/notifications; hide browser tabs with account info; do not open any token/passcode env file.
5. No tokens or `GATE_PASSCODE` are needed for the on-camera commands. The ungated Kindread probe works on loopback without a passcode, and the recorded probe runs are already in `state.db`. Do not record the gated probe's environment setup or any passcode.

### 3.2 Exact on-camera command runbook

Run from a clean terminal with a large monospace font. Commands are grouped by scene; paste/narrate in this order:

```bash
# --- Scene: setup / versions ---
export NASCA=/home/nryn/work/nasca/target/debug/nasca
export VIM=/home/nryn/work/vimanam/target/debug/vimanam
$NASCA --version
$VIM --version

# --- Scene: how it was built (early Nexus session) ---
cd /home/nryn/work/nasca
git log --oneline --reverse --since='2026-12-15 23:40' --until='2026-12-16 00:30'
git log --oneline 1bf8123^..bfe8c1a | wc -l
ls formal/NascaProofs formal/oracle

# --- Scene: live Kindread scorecard + assemble ---
$NASCA --repo /tmp/opencode/kindread-bench report
$NASCA --repo /tmp/opencode/kindread-bench assemble

# --- Scene: show generated spec + provenance sidecar (relevant excerpts) ---
sed -n '1,30p' /tmp/opencode/kindread-bench/openapi.yaml
sed -n '/"\/api\/runs":/,/^  "\/api\/runs\/{id}/p' /tmp/opencode/kindread-bench/openapi.yaml | head -70
jq '.elements | with_entries(select(.key == "/paths/GET ~1api~1runs" or .key == "/paths/POST ~1api~1runs/responses/201" or .key == "/components/schemas/RunSummary/properties/id" or .key == "/components/schemas/RunConfig/properties/dry_run"))' \
  /tmp/opencode/kindread-bench/evidence.json

# --- Scene: citation drop/retry beat (live SQLite audit trail) ---
sqlite3 -header -column /tmp/opencode/kindread-bench/.nasca/state.db \
  "select task_id, element_kind, drop_reason from drops;"
# Optional: show the retry table in the benchmark page
sed -n '140,156p' docs/benchmarks/kindread.mdx

# --- Scene: probe summary + Vimanam hygiene check ---
$NASCA --repo /tmp/opencode/kindread-bench --json report | jq '{drop_rate, evidence_mix, hygiene: {hygiene_findings: .hygiene.hygiene_findings, by_hygiene_finding: .hygiene.by_hygiene_finding}, probes}'
$NASCA --repo /tmp/opencode/kindread-bench --json check \
  --vimanam "$VIM" | jq '{status, version, findings: (.findings | length), requeues_enqueued, spec_path}'

# --- Scene: two-commit drift with the external Vimanam binary ---
$VIM diff /tmp/opencode/kindread-drift-specs/old.yaml \
            /tmp/opencode/kindread-drift-specs/new.yaml --fail-on-breaking \
  | head -20
echo "vimanam diff exit: $?"

# --- Scene: favorite Nexus feature + end card ---
git log --oneline --reverse 1bf8123^..bfe8c1a
git log --no-walk --format='%h %ad %s' --date=iso 1bf8123 bfe8c1a
```

> Note: `set -o pipefail` / `PIPESTATUS` is needed if you want the drift scene to visibly print exit code 3 after a pipe; simpler is to run `$VIM diff ... --fail-on-breaking > /tmp/opencode/demo-diff.md; echo "exit=$?"; head -20 /tmp/opencode/demo-diff.md`.

### 3.3 Terminal and capture suggestions

- 1920×1080 minimum (2560×1440 preferred), 16–18 pt monospace font (JetBrains Mono, Berkeley Mono, or similar), dark high-contrast theme, zoom so 90–110 columns fit.
- Hide desktop panels/notifications and browser bookmarks; use one terminal window + one browser window for the docs site end card only.
- Keep paths readable: `cd /home/nryn/work/nasca` once; use `$NASCA`/`$VIM` variables and `--repo /tmp/opencode/kindread-bench` so commands fit on one line.
- If the terminal prompt shows a username/hostname you would rather not publish, set a simple `PS1='$ '` for the recording.
- Do not record the dashboard screenshot into the public video; it is a private submission field (§4).
- End card: **Nasca** · github.com/noemaforge/nasca · vimanam.dev/nasca · Kindread + Home Assistant benchmarks · tagline "Nasca draws the lines on the ground; Vimanam flies over them."

### 3.4 Redaction / secrets for recording

- **Tokens:** none needed on camera. Do not open `nasca.probe.gated.toml`'s environment setup, any `GATE_PASSCODE`, API keys, `.env`, `*.db` secrets, or shell history.
- **GATE_PASSCODE:** not needed; do not echo or show it. The benchmark record used a throwaway passcode that was never persisted.
- Blur/avoid any personal email, browser profile, or filesystem paths beyond the demo paths if you prefer; `/home/nryn/...` workspace paths are not secrets but can be replaced with `$NASCA`/`$VIM`.
- Check screen-recording metadata before upload; verify no notification popups captured.

---

## 4. Dashboard screenshot checklist (T8.2, #80)

### 4.1 Where and what to capture

- **Where:** <https://app.fireworks.ai/nexus> (sign in as the builder; find the usage/billing/activity dashboard where Nexus session models, usage window, and savings are shown; if the view is split across panels, capture the one view that includes all three or compose a single image without hiding the values).
- **Must be visible in the single screenshot:**
  1. **Models used** in the Nexus session(s) (the actual model names).
  2. **Usage in the window** (dates/times covering the Nexus build window — expected 15–16 Dec 2026 IST; use the actual window shown by the dashboard, and state IST/UTC in the note if ambiguous).
  3. **Savings** figure shown by the dashboard.
- **Solo builder:** one screenshot total (no per-teammate screenshots needed).
- **Capture method:** browser full-page or cropped panel screenshot at readable resolution; prefer PNG. Verify all three required elements are legible after redaction.

### 4.2 Redaction rules

- **Remove/black out:** email address, account name/ID/avatar if identifying, API keys/tokens (even masked ones if avoidable), billing/card details, organization/workspace IDs, browser URL bar/account switcher, any other open tabs, and any unrelated project names.
- **Do not redact:** the models-used list, usage dates/amounts, and savings value — those are the required evidence.
- **Crop** to the dashboard content (no desktop chrome, no browser bookmarks). Use a solid black rectangle, not blur, for redactions.
- **Strip metadata** (EXIF/screenshot metadata) before upload if your editor supports it; re-open the final PNG and verify no hidden/uncropped account info remains.
- **Do not commit** the screenshot or activity note to the public `nasca` repo if it contains account details. Store it in a private local folder, e.g. `/tmp/opencode/nasca-submission/`.

### 4.3 File naming

- `nasca-nexus-dashboard-redacted.png` (suggested; or `nasca-nexus-dashboard-2026-12-17-redacted.png`).
- Optional companion text file: `nasca-nexus-activity-note.md` (private upload / paste into form).

### 4.4 Draft activity note (tie to git-log window)

> **How this Nexus activity built Nasca**
>
> Nexus usage window reflected in the screenshot: **15–16 Dec 2026 (IST)** (verify against the dashboard's exact dates/timezone). In that session, the first 22 commits of `noemaforge/nasca` landed between `a20731c` (2026-12-15 23:49 IST) and `bfe8c1a` (2026-12-16 00:27 IST): the repository bootstrap, the architecture blueprint and task index (`docs/implementation.md`, `docs/tasks.md`), the complete Lean 4.37.0 proof suite and differential oracle (T1.1–T1.11: `Evidence`, `Citation`, `Discovery`, `Merge`, `Probe`, `Audit`, `OracleExport`, and drift/oracle check scripts), the pure-Rust core mirror with oracle replay tests (T2.1–T2.7), and the SQLite WAL state store and leases (T3.1). Those are the trust boundary and state foundation that every later adapter, CLI, MCP, probe, and benchmark builds on. Work after `bfe8c1a` (from commit `c854d97`, 2026-12-16 14:39 IST onward) continued in OpenCode with OpenCode Go DeepSeek/Savant models; this note does not claim the whole repository was built in Nexus. The screenshot is the single-builder (solo) Nexus dashboard evidence for the Nexus portion of the build.

**If the dashboard window differs** (e.g. only shows 15–16 Dec UTC or a 7-day range): replace the parenthetical with the exact displayed range and keep the git commit range unchanged; do not claim Nexus usage outside the period shown.

---

## 5. Pre-submit verification checklist

### 5.1 Push local commits (user action — blocked on this)

Verified 17 Dec 2026:

- `origin/main` is `7c588a4` ("formal: re-anchor model read_against after core spelling helpers", 2026-12-16 20:02 +0530).
- `HEAD` is `0d8b929` ("P8: submission package (fields, video script, checklists) and build-method correction", 2026-12-17 10:26 +0530).
- **`git rev-list --count origin/main..HEAD` = 30 as of `0d8b929`** (31 once the pending remediation commit is committed).
- Local work is not on GitHub yet; do not submit the repo link until pushed. `docs/submission.md` is committed (tracked in `0d8b929`), not untracked. Re-check after committing any further work.

```bash
cd /home/nryn/work/nasca
git status --short
git rev-list --count origin/main..HEAD     # 30 as of 0d8b929 (31 after remediation commit)
git push origin main
git log -1 --oneline origin/main           # must show 0d8b929 or newer
```

### 5.2 Confirm CI green on GitHub after push

Workflows in `.github/workflows/`:

- **`ci.yml`** runs on every push/PR:
  - `test`: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` (stable). On pushes, and on PRs that touch release configuration, it first runs the release packaging check (`scripts/generate-release.py --check`, `dist plan`).
  - `package`: `cargo package --allow-dirty`, unpack `.crate`, `cargo test --locked` inside it.
  - `msrv`: Rust `1.96`, `cargo build --locked`.
  - `formal`: Lean `lake build --wfail` (pinned `leanprover/lean4:v4.37.0`), axiom audit, oracle vector check, model-drift check.
- **`release.yml`** (cargo-dist, generated) runs only on `v*` tag pushes; no release has been cut with it yet (v0.1.0 was released by hand, see `RELEASING.md`), so it is not part of the post-push CI check.
- **`docs.yml`** triggers on `docs/**`, `site/**`, `.github/workflows/docs.yml`:
  - Builds the Starlight site (`npm ci`, `npm run build`).
  - Deploys to Cloudflare Worker `nasca-docs` **only when** `github.ref == 'refs/heads/main'`, repository variable `vars.CLOUDFLARE_ACCOUNT_ID != ''`, **and** secret `CLOUDFLARE_API_TOKEN != ''` (the workflow sets `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` at job env level and gates the deploy step on both, since GitHub does not allow `secrets` in `if:`).
  - **Flag:** if the `CLOUDFLARE_ACCOUNT_ID` variable or `CLOUDFLARE_API_TOKEN` secret is missing/empty, the deploy step is skipped and the job can look green while `vimanam.dev/nasca` stays stale. Confirm the Actions log actually ran "Deploy to Cloudflare Workers" (not skipped) and verify the live site after push. Commit `0d8b929` (which adds `docs/submission.md`) triggers this workflow, though `site/scripts/sync-docs.mjs` only copies the named `.mdx` pages so this file will not be published to the site.
  - Live check after deploy: `curl -sI https://vimanam.dev/nasca/` and spot-check one updated page.

### 5.3 crates.io / publish status

- `Cargo.toml` package name is `nasca` version `0.1.0`, published on crates.io; `README.md` and `docs/installation.mdx` document `cargo install nasca --locked`.
- `cargo search nasca` on 17 Dec 2026 lists `nasca = "0.1.0"`. The crates.io release may be cited; do not claim packaged archives or `cargo binstall` support, and do not run `cargo publish` as part of submission.

### 5.4 Vimanam cross-link patch (separate repo; user decision)

- `/home/nryn/work/vimanam` has **uncommitted** modification to `site/cloudflare/home/index.html` adding Nasca links in the nav and footer:
  - `+ <a href="https://vimanam.dev/nasca/">Nasca</a>` (nav and footer; 2 insertions).
- Not committed and not deployed (`git -C /home/nryn/work/vimanam status --short` -> ` M site/cloudflare/home/index.html`). The Nasca docs site is already live at `vimanam.dev/nasca/` without this homepage cross-link.
- **User decision:** commit/deploy in the Vimanam repo if you want the homepage link live before judging; not required for the Nasca submission. Do not include this change in the Nasca repo commit.

### 5.5 Deadline and platform timing

- **Deadline:** **Mon 21 Dec 2026, 13:29 IST** (07:59 UTC; Sun 20 Dec 2026 23:59 PT) — from the private external brief (not in repo). **Not stated in the repo docs**; repo docs only say "submit on HackerSquad" (`docs/tasks.md`, `docs/implementation.md` §12).
- **HackerSquad intake opens 18 Dec 2026** (private external brief, not in repo). If the form is not open yet on 17 Dec, prepare everything and submit as soon as intake opens; do not wait until the deadline.
- **Nexus Pro:** free until Tue 22 Dec 2026 23:59 UTC, then $8/month unless cancelled (private external brief, not in repo). Cancel after the build if not keeping it — user decision.

### 5.6 HackerSquad field mapping

| HackerSquad field | Draft / artifact | Status / owner |
|---|---|---|
| Project name / tagline | §1.1 | Ready to paste |
| Project overview (who/problem/approach) | §1.2 | Ready to paste |
| Public GitHub repo URL | §1.1; push first per §5.1 | **Blocked on user push (30 commits as of `0d8b929`; 31 after remediation commit)** |
| Demo video | §2 script + §3 recording checklist | **To record/upload (T8.1)** |
| Builder / contributors | §1.4 (Narayan SS, solo) | Confirm profile display name |
| Track | §1.3 (Indie) | Ready |
| Coding agent | §1.4 mixed draft (Nexus early + OpenCode later) | **User confirm wording/field format** |
| Model option | §1.4 (`Open only` vs `Open + closed`) | **User must confirm against dashboard models** |
| Private dashboard screenshot per builder | §4 (one PNG, solo) | **To capture/redact (T8.2)** |
| Note on how Nexus activity built project | §4.4 draft activity note | Fill exact dashboard window; upload privately |
| AI-assistance disclosure | §1.6 | Ready to paste |
| Prior-work credit (Vimanam) | §1.7 | Ready to paste |
| Links | §1.8 | Ready (site verified live) |

### 5.7 Automated test confirmation

The remediation changes touch Rust sources (`src/mcp/tools.rs`, `src/mcp/server.rs`, `src/app.rs`, tests) and docs. `cargo test --locked` was run on 2026-12-17 after these changes and passed: 583 library tests, 26 CLI integration tests, 4 MCP stdio tests, 1 real-binary test (skipped pass when `NASCA_TEST_VIMANAM_BIN` is unset), 0 failures; 2 doc-tests ignored. `cargo +1.96 test --locked` and the unpacked-crate `cargo test --locked` also passed with the same counts. Do not commit/push from the remediation agent.

---

## 6. Honest-claims audit

Every number, link, and factual claim in the drafts above maps to a source. Items marked **external** are outside the repo (private external brief, not in repo); confirm they are acceptable to rely on. Items marked **session record** are not derivable from git metadata and require user confirmation.

| # | Claim in drafts | Source | Caveat / verification |
|---|---|---|---|
| 1 | Tagline "Point it at a codebase with no API spec..." and brand line | `README.md` lines 1–13; `docs/implementation.md` line 3 | Text copy, not a measurement |
| 2 | Zero LLM calls in binary / no API key | `README.md` lines 15, 211–209 table; `docs/implementation.md` line 14 | Architecture claim; Cargo has no model client |
| 3 | 25 covered / 28 route tasks; 25 operations across 24 paths; 3 excluded (`route_service` 2, `operation_citation_exceeds_span_cap` 1) | `docs/benchmarks/kindread.mdx` TL;DR line 21, route table lines 77–103, exclusions lines 105–118, verbatim report lines 162–217 | Measured 2026-12-17 on bench copy |
| 4 | 156 schemas discovered/drafted; 14 referenced by routes / 16 operations | `docs/benchmarks/kindread.mdx` TL;DR line 22, schema section lines 119–138 | Flat component schemas caveat documented |
| 5 | 1,976 proposed / 1,970 kept / 6 dropped; 0.30% / 30 bp; all `anchorMismatch` | `docs/benchmarks/kindread.mdx` TL;DR line 23, drafting section lines 140–155, report lines 175–192 | Live `nasca report` on 17 Dec confirms identical |
| 6 | Evidence mix after probing: 1,467 static, 220 cited, 26 inferred, 257 observed (report total 1,970); evidence.json total 1,971 | `docs/benchmarks/kindread.mdx` TL;DR line 24, probing lines 412–463, Assembly lines 219–233 | Report excludes one securityScheme entry present in evidence.json |
| 7 | 7 of 25 operations probed; 2 probe runs; 257 elements at `observed:1` (not `observed:2`) | `docs/benchmarks/kindread.mdx` TL;DR line 25, probing lines 375–463; live `nasca report` | Do not re-run probe on canonical bench before video |
| 8 | 145 hygiene findings: 142 `unused-component-schema`, 3 `missing-response-schema`; `requeues_enqueued: 145` | `docs/benchmarks/kindread.mdx` TL;DR line 26, Hygiene lines 526–641; live `nasca check` 17 Dec | 142 are unreferenced whole-repo schema inventory, 3 real gaps; caveat documented |
| 9 | 6 drop examples and retry detail (`GET /api/runs/{id}/lives` fixed to `sim/src/server.rs:1313`, etc.) | `docs/benchmarks/kindread.mdx` lines 142–155; live `sqlite3 ... drops` table | Retry fixed under same `claim_id` |
| 10 | Drift old `7f58f54...` -> new `b2895739...`; 2 breaking changes (`rumors_true_by_model`, `rumors_false_by_model` removed); diff exits 3 | `docs/benchmarks/kindread.mdx` Drift lines 734–895; live `$VIM diff ... --fail-on-breaking` on 17 Dec | Contract v2 JSON counts **4 breaking records** because each removed field appears as `component_schema_changed` + `surface_changed` alias; `vimanam history` de-duplicates to **2**; Markdown says 2 breaking. Say "2 breaking changes" if showing Markdown/history, and note alias count if showing v2 JSON. Also 3 operations added. |
| 11 | OpenAPI 127,475 bytes, `openapi.yaml` 5,322 lines; `evidence.json` 426,186 bytes after probing | `docs/benchmarks/kindread.mdx` Assembly lines 223–226, probing lines 458–463; file inspection | `assemble` on camera regenerates same deterministic files |
| 12 | Home Assistant numbers (if used in end card/overview): 12/12 routes, 18/18 schemas, 185/178/7 drops (3.78%/378 bp), mix 92/69/13/4, 24 findings, skill tree 21 files / 12 operations | `docs/benchmarks/home-assistant.mdx` TL;DR lines 20–31, Method 33–102, Probing 525–543, Hygiene 630–656, Skill tree 698–731 | 10 excluded routes; caveats documented |
| 13 | Lean 4.37.0, zero Mathlib, zero `sorry`, no `native_decide`, axiom audit, differential oracle replayed under `cargo test` | `README.md` lines 244–249; `formal/README.md`; `docs/implementation.md` §3; `.github/workflows/ci.yml` formal job; `formal/lean-toolchain` | Claim is about formal/ proof suite; no need to overclaim specific theorem names in video beyond ones in `formal/README.md` |
| 14 | Vimanam 2.7.1 external configurable binary, not bundled crate dependency, standalone works without it; hygiene/skill/diff commands | `docs/implementation.md` line 16, §8; `README.md` lines 22–23, 227–243; benchmark provenance lines 57, 538–543; live `$VIM --version` | Vimanam `b0cab19` main; binary path is run record, not hardcoded requirement |
| 15 | Provider split: Nexus Auto early 15 Dec 23:49–16 Dec 00:27 (22 commits, `a20731c`..`bfe8c1a`); OpenCode Go DeepSeek/Savant later (`c854d97` 16 Dec 14:39–`0d8b929` 17 Dec 10:26, 42 commits, plus the remediation commit once committed) | Git log timestamps/counts (`git rev-list --count`, `git log --format`); **provider attribution from session record/user** | **Not verifiable from repo metadata.** Confirm before submitting/video. Do not say "100% Nexus". `docs/implementation.md` lines 5 and 13 were corrected to the mixed build in `0d8b929`. |
| 16 | Favorite-feature Candidate A: 19 commits in 16 min, `1bf8123` 00:11:37 to `bfe8c1a` 00:27:28 (T1.1–T1.11, T2.1–T2.7, T3.1) | Git log; `docs/implementation.md` §3/§12; `formal/` tree | Time-span/count verified (`git log --oneline 1bf8123^..bfe8c1a \| wc -l` = 19). "Nexus Auto routed the turns" is session-record attribution |
| 17 | Candidate B: nine MCP tools + `nasca_spec_repo` prompt; config for `nexus claude`/`codex`/`opencode`; Kindread drafting over MCP stdio | `README.md` lines 105–126; `skills/nasca/SKILL.md`; `docs/implementation.md` §7; `kindread.mdx` lines 41–48 | "Nine tools" listed in README; `nasca_spec_repo` prompt is tenth surface/prompt, not a tool. Do not claim which model served Kindread drafting |
| 18 | Live docs URL / benchmark URLs HTTP 200 | `curl -sI` 17 Dec 2026; `site/wrangler.toml` routes `vimanam.dev/nasca`, `/nasca/*`; `docs/implementation.md` §11 | Site is live; future CI deploy depends on Cloudflare vars (§5.2) |
| 19 | Local ahead count 30 as of `0d8b929` (31 after remediation commit); `origin/main` `7c588a4`; `HEAD` `0d8b929`; total commits 64 as of `0d8b929` (65 after remediation commit) | `git rev-list --count origin/main..HEAD`; `git log -1` | `docs/submission.md` is committed in `0d8b929` (not untracked) |
| 20 | Published on crates.io as `nasca` 0.1.0 | `README.md` install section; `docs/installation.mdx`; `cargo search nasca` 17 Dec 2026 | Source crate only; no packaged archives or `cargo binstall` metadata |
| 21 | Vimanam cross-link patch uncommitted/undeployed | `git -C /home/nryn/work/vimanam status --short` -> ` M site/cloudflare/home/index.html`; diff adds 2 links | User decision; not in Nasca repo |
| 22 | Deadline Mon 21 Dec 2026 13:29 IST; intake opens 18 Dec; Nexus Pro free until 22 Dec 23:59 UTC | **External** private external brief (not in repo) | **Not in repo docs**; verify on HackerSquad/official page before relying on it |
| 23 | Track Indie; solo builder; prior-work credit framing | **External** private external brief (not in repo); `Cargo.toml` author `Narayan SS`; `README.md`/`docs/implementation.md` | User confirm HackerSquad builder profile details |
| 24 | T8.1/T8.2/T8.3 requirements (video contents, screenshot contents, submission fields) | GitHub issues #79, #80, #81 (`gh issue view 79..81 -R noemaforge/nasca`); `docs/tasks.md` P8 rows lines 117–125 | Requirements draft aligns with issue bodies |
| 25 | No tokens/GATE_PASSCODE needed on camera; ungated loopback probe used throwaway dry-run run | `docs/benchmarks/kindread.mdx` boot/plan lines 271–307, 494–524 | Do not show gated env or secret handling on camera |

---

## 7. Open items requiring the user

1. **Push** the 30 local commits as of `0d8b929` (31 after the remediation commit; `docs/submission.md` is already committed in `0d8b929`) to `origin/main`; then verify CI (`ci.yml` all 4 jobs; `docs.yml` deploy actually ran, not skipped) and that GitHub shows `0d8b929` or newer.
2. **Confirm model option** (`Open only` vs `Open + closed`) from the Nexus dashboard models list; adjust the coding-agent/mixed-provider wording if the form wants one option.
3. **Record/upload the demo video** using §2–§3; make sure the exact line "My favorite feature about Fireworks Nexus is…" is audible/visible and Candidate A's attribution is acceptable (or use Candidate B).
4. **Capture the private redacted dashboard screenshot** + fill the exact dashboard date window in the §4.4 note; keep it out of the public repo.
5. **Decide on the Vimanam homepage cross-link** (uncommitted in `/home/nryn/work/vimanam`) and whether to cancel Nexus Pro before 22 Dec 23:59 UTC billing.
6. **Submit on HackerSquad** when intake opens (18 Dec per external brief; deadline 21 Dec 13:29 IST) with all fields from §1 and §5.6.
7. The repo blueprint's "100% authored through Fireworks Nexus Auto" wording was corrected in `0d8b929` (`docs/implementation.md` lines 5/13 now record the mixed build). Only private external briefs outside the repo could still carry pre-build wording; no repo doc claims 100% Nexus Auto.
