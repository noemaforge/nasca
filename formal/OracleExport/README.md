# OracleExport

`lake exe oracle` (run from `formal/`) evaluates the ten executable Lean
models under `formal/NascaProofs/` and writes:

- `formal/oracle/Evidence.json`
- `formal/oracle/Citation.json`
- `formal/oracle/Discovery.json`
- `formal/oracle/Merge.json`
- `formal/oracle/Probe.json`
- `formal/oracle/Brief.json`
- `formal/oracle/Fingerprint.json`
- `formal/oracle/PortGate.json`
- `formal/oracle/RepoScope.json`
- `formal/oracle/ClaimScan.json`
- `formal/oracle/Lexical.json`
- `formal/oracle/RouteAnchor.json`
- `formal/oracle/Bundle.json`
- `formal/oracle/ProbeReplay.json`
- `formal/oracle/ParamKey.json`
- `formal/oracle/Lock.json`
- `formal/oracle/BundleTrust.json`
- `formal/oracle/Context.json`
- `formal/oracle/SchemaInline.json`
- `formal/oracle/Constraint.json`
- `formal/oracle/GapSummary.json`
- `formal/oracle/Security.json`
- `formal/oracle/Serve.json`

The generator is a pure function of the Lean model definitions: inputs are
enumerated exhaustively where the domain is finite/small and otherwise come
from fixed representative sets. There is no PRNG (`"seed": 0`), so rerunning
the command reproduces the files byte for byte. An optional single argument
overrides the output directory: `lake exe oracle /tmp/out`.

## Vector file schema

Each file is JSON with `model`, `lean`, `generator`, `seed`, `notes`, and
`functions`. Every `functions[]` entry has `lean` (the modelled name), `rust`
(the `src/core/` mirror it is compared with), and `cases[]`, where each case is
`{"input": ..., "output": ...}` on one line.

Value encoding (also repeated in each file's `notes`):

- Structs are JSON objects with the exact Lean field names
  (e.g. `CitationFacts.fileExists`, `PointerEntry.refTarget`).
- Nullary constructors are JSON strings using their exact Lean names
  (e.g. `"cited"`, `"requestField"`, `"adapterStatic"`, `"confirmed"`).
- Constructors with fields are JSON arrays `["constructor", field...]`
  (e.g. `["observed", 3]`, `["kept", "static"]`, `["present", "string"]`).
- `Option T` is `null` for `none`, otherwise the encoding of `T` (e.g. `Option Nat` is a JSON number or `null`; `Probe.expected` is a primitive-type string or `null`; Discovery `lookupRoute` is a route object or `null`).
- Lists are JSON arrays; `Bool` is JSON `true`/`false`.

The Rust replay in `src/core/formal_oracle.rs` (T2.7) decodes each case with
these rules, calls the corresponding `src/core/` function, and asserts exact
equality with `output`.

### Lean JSON name → Rust name mapping

Lean fields are lowerCamelCase and Rust fields are snake_case; Lean nullary
constructors are lowerCamelCase and Rust variants are UpperCamelCase. The
T2.7 decoder must map:

- Fields: `fileExists`→`file_exists`, `rangeValid`→`range_valid`,
  `spanWithinCap`→`span_within_cap`, `snippetMatches`→`snippet_matches`,
  `anchorMatches`→`anchor_matches`, `sourceKind`→`source_kind`,
  `refTarget`→`ref_target`, `statusOk`→`status_ok`.
- Constructors/variants: `llmDraft`→`LlmDraft`,
  `deterministicStatic`→`DeterministicStatic`, `adapterStatic`→`AdapterStatic`,
  `agentRegistered`→`AgentRegistered`, `staticFallback`→`StaticFallback`,
  `requestField`→`RequestField`, `responseField`→`ResponseField`,
  `statusCode`→`StatusCode`, `typeMismatch`→`TypeMismatch`,
  `missingRequired`→`MissingRequired`, `undocumentedField`→`UndocumentedField`,
  `unexpectedStatus`→`UnexpectedStatus`.
- Probe `citation` is an opaque numeric `Option Nat` token (`null`, `0`, `7`,
  `42`); the Rust mirror uses the same numeric token abstraction.
- Probe `Sent` is `"omitted"`, `"emptyArray"`, `"emptyObject"`,
  `["text", String]`, `["int", Int]` or `["bool", Bool]`; `Mutation` is
  `[Rule, Sent]`.
- Fingerprint `deltaClass` is `"added"` / `"missing"` / `"changed"`; `Shape`
  is `[[fieldId, valueId]]`; `likelyRename` is `null` or
  `{"fromName": Nat, "toName": Nat}`.
- PortGate `Flags.acceptSkew` is `null` or
  `{"fromVersion": Nat, "toVersion": Nat}`; `PortGrade` and
  `PortFailureClass` use their Lean constructor names; `GateDecision` is
  `{"failureClass": null or PortFailureClass, "exitCode": Nat, "passed": Bool}`;
  `PortEvidence.stale` is `null` when citations were not checked.

## Coverage

- **Evidence**: `ElementKind.isStructural` (8), `isAdmissible` (8 kinds x 7
  evidence values), `mergeEvidence` and `Evidence.le` (7 x 7 ordered pairs),
  `applyProbe` (2 x 7 transitions).
- **Citation**: `CitationFacts.all` (32-mask truth table), `verifyElement`
  (2 sources x 32 masks), `filterBatch` (12 representative batches including
  all 64 source x mask elements), `batchCounts` (including all 24
  permutations of a 4-element batch).
- **Discovery**: all rank tables, `RouteKey.lt`/`le` on 21 x 21 key pairs,
  `pick` on all 8 x 8 same-key pairs, `insertSorted`, `sourceGrade`,
  `Candidate.toRoute`, `mergeCandidates`/`mergeDiscovered` (including all 24
  permutations of a 4-claim set and a 56-claim all-method set), and
  `lookupRoute`.
- **Merge**: `kindRank`, `refRank`, `claimLt` (24 x 24 entries), `mergeEntry`
  (evidence/kind/ref/pointer cases), `insertEntry`, `canonicalize` (including
  all 24 permutations of a duplicate-pointer table), `admissibleEntry`,
  `resolves`, and `assembleSpec` (inadmissible, dangling-ref, duplicate,
  unsorted, comprehensive and permutation cases).
- **Probe**: `verdictOf` (all 256 observation combinations), `emitsTask`,
  `confirm`, `applyVerdict` (5 verdicts x 7 evidence x 3 citation tokens),
  and `reconcile` (all 256 observations against a fixed state plus every
  verdict x 21 states). For negative steps: `reconcileNegative` (4 places x
  statuses 100 to 599, plus named statuses and every state),
  `selectRoute` (up to four routes, each of which fits or not and is named or
  not), `fuzz` (4 places x 7 types x 26 sets of constraints x 5
  seeds), and `fuzzPattern`.
- **Brief**: `closure` (cyclic/acyclic fixed points), `checklist`,
  `manifestContains`, `closesCycle`, and `isBackedge`.
- **Fingerprint**: `isStructuralField` / `isProseField` (field ids 0..50),
  `fieldValue`, `canonicalShape`, `fingerprint` (ordering and prose-edit
  invariance), and `diffFingerprints` (prose-only, anchored rename with/without
  hints, cascade A->B/B->C, self-referential rename, swap/reuse/unanchored
  permutation, ref-follows-rename suppression, added/missing/changed schemas
  and operations, path-item-refs, ordering).
- **PortGate**: `classifyDelta` (3 classes x 4 allow-flag combos),
  `evidenceMissingFails` (4 booleans), `skewAccepted` / `skewFails`
  (4 accept-skew options x 5 version pairs), `deltasAllowed` (6 delta lists x
  4 flag combos including rename), `decideGate` (all 8 priority/exit-signal
  triples), `gatePass` (25 full-gate cases covering every semantics-table
  row), `uncovered` / `evidenceGap` (60 port sidecars: absent, empty, partial,
  complete, unchecked, stale and malformed), and `portGatePass` (those sidecars x
  skip-evidence x drift x original presence).
- **RepoScope**: `classify` (every git-runs x inside x unknown/empty/two
  prefixes x 4 track probes x ignored), `pinnedCommit` (every location
  shape, with and without a `HEAD`), `readScope` (every location x all 7 read
  targets: working tree, revision with/without the root, and the four diff
  combinations), `toGit` / `fromGit` (prefixes x paths including a
  `svc`/`svcx` sibling, the prefix itself and the empty path), `scopePaths`,
  and `readPath`.
- **ClaimScan**: `claimStatus` (both modes x all 16 claim-fact
  combinations), `summarize` (representative claim lists),
  `symbolScanEligible` (lexer languages, other languages, every prose/data
  extension, none, with and without cited extensions), and `firstSymbolHit` (markdown-only,
  prose-before-source, ineligible-only and multi-hit scans).
- **Lexical**: `familyOf` (every listed file name and extension plus unlisted
  ones and none) and `scanText` (33 families x 120 texts covering each comment
  style, nesting, unclosed comments, triple quotes, escapes, globs, whole-line
  sections, strings that span lines, heredocs, PHP tags, interpolation and raw
  strings).
- **RouteAnchor**: `anchorMatches` (84 declarations and near misses, and every
  token sequence of length two or less as call arguments, after a method, as
  later arguments, before a call, and after the path of a call on a value; each
  under both rules).
- **Bundle**: `gaps`, `orphans`, `sourceMap`, `operationPointers` (every pairing
  of 9 element lists and 11 entry lists), `effectiveParameters`, `member` (up to
  three layers of 6 parameter lists, and 4 keys),
  `effectiveSecurity`, and `operationKeys` (up to three operations whose ids are
  missing, unique, shared or equal to a route).
- **ProbeReplay**: `planProblems` (every plan of up to two of 10 steps against 4
  contracts), `classify` (every pairing of 7 observation lists), `compare`
  (every pairing of 11 runs, some with attempts that got no answer).
- **ParamKey**: `readKey` (every shape on every short token sequence),
  `accesses` (53 lookups, helpers, fallbacks and near misses in 3 locations) and
  `anchors` (each of them alone and after another, for every name and both
  answers of the older rule), and `keyAnchors` (each of them alone).
- **Lock**: `writeLock` and `checkLock` (every pairing of 18 lockfiles, 18 states
  of the working files, and `--locked`), `exitCode`, `combinedExit`.
- **BundleTrust**: `mismatched` and `extra` (every pairing of 27 directories),
  `judge` (3 manifests, 7 signatures, 5 trusted-key lists, 27 directories), and
  `exitCode`. A signature is valid when it equals a sum over the key and the whole
  manifest body.
- **Context**: `items`, `markers`, `cost`, `plan`, `smallest` and `citations`, for
  75 small contracts with every number of shown lines and every budget. The marker
  cost goes up and down with the number, so a longer view can cost less.
- **SchemaInline**: `align` and `replaced` (every pairing of 16 schemas, for 12
  pairs of declarations, with little fuel and with enough) and `alignContracts`
  (every pairing of 49 contracts, with and without schemas that a label mentions).
- **Constraint**: `valueAnchors` and `boundAnchors` (every span of up to
  three tokens, and of four from a smaller alphabet), `keptValues` and `keptBounds` (every list of up
  to four claims about two values), and `written` (up to three values).
- **GapSummary**: `summarize` (every list of up to three rows of three
  capabilities, one of them the probe, and some longer ones) and `rebase` (every
  pair of bases of up to two tokens with every pointer of up to three).
- **Security**: `dictionary` (the shipped one, and a small one for the tests),
  `words` (names in many spellings), `runs` (four targets in every name of up to
  three words, under three owners), `singular`, `classify` (every name of every
  rule, and names that are easy to get wrong, in every type and under nine
  owners; formats; every name of the small dictionary), `judge` and `review`
  (every list of up to two of six overrides over a contract of seven elements).
- **Serve**: `isLocal` (hosts that are easy to confuse with this machine), `fence`
  (every caller, host, grant and a list of methods), and `surface` and `call`
  (contracts of a few operations with names that clash, are reserved or are not
  usable, on both sides of the threshold).
