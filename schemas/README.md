# JSON Schemas

`evidence-v1.schema.json` is the JSON Schema (Draft 2020-12) for the
`evidence.json` sidecar that `nasca assemble` writes next to `openapi.yaml`.

`fingerprint-v1.schema.json` is the JSON Schema (Draft 2020-12) for the
versioned structural fingerprint document (`"fingerprint": 1`) produced by
`src/core/fingerprint.rs` for the port conformance gate (issues #138/#139).

`bundle-v1.schema.json` is the JSON Schema (Draft 2020-12) for `manifest.json`,
`source-map.json` and `operations.json` in the bundle that `nasca export` writes
(issues #136 and #146). It is validated in `tests/issue136.rs` and
`tests/issue146.rs`.

`security-dictionary-v1.json` is not a schema but data: the names and formats that
`nasca review-security` takes for sensitive (issue #145). `version` is
`MAJOR.MINOR`: new or changed rules bump the minor version, and a change of the
file's shape bumps the major version and the file name. The Lean model has the same
data (`dictionary` in `formal/NascaProofs/Security.lean`), and the oracle test fails
when the two differ.

The fingerprint schema:

- `$id` / stable URL: <https://vimanam.dev/nasca/schemas/fingerprint-v1.schema.json>
- The document ignores prose fields (`summary`, `description`,
  `example`/`examples`, `externalDocs`, `tags`, `title`, `$schema`, `$id`,
  `$comment`) and compares structural fields (paths, path-item refs, methods,
  operation ids, parameters, request-body requiredness, statuses,
  case-insensitive headers, normalized content types, security requirements,
  schema keywords, retained unknown keywords, and `$ref` targets).
- Schema shapes model `const`, `oneOf`/`anyOf`/`allOf`/`not`,
  `patternProperties`, `prefixItems`, `discriminator`, and `xml`; unknown
  keywords are retained under `x-fingerprint-unsupported`; path-item `$ref`s
  are recorded in `path_item_refs`; and depth-capped subtrees keep a
  `x-fingerprint-truncated-sha256` digest so hidden drift cannot compare equal.
- Ordering is deterministic (BTree maps and sorted arrays), so identical
  contracts serialize byte-identically.
- The schema is shipped in the crate (`schemas/` is not excluded by
  `Cargo.toml`) and validated in `tests/fingerprint_schema.rs`.

The evidence schema:

- `$id` / stable URL: <https://vimanam.dev/nasca/schemas/evidence-v1.schema.json>
- Format version: `format_version` is `MAJOR.MINOR` (`1.2` today).
- Compatibility policy: additive changes bump the minor version and update
  this document in place; breaking changes bump the major version and publish
  a new `evidence-v{N}.schema.json` with a new `$id`.
- The schema is shipped in the crate (`schemas/` is not excluded by
  `Cargo.toml`) and served by the docs site under `/nasca/schemas/`.
- The inline `x-evidence` extension written by `--inline-evidence` is
  described by `$defs.inlineEvidence`, not by the root of the schema.

Nasca's typed emitter (`src/io/openapi_emit.rs`) is the source of truth for
the format. Runtime emission performs cheap structural sanity checks and fails
closed with `EmitError::InvalidSidecarEntry`; full JSON Schema validation is
test-only (the `jsonschema` crate is a dev-dependency), so the crate adds no
runtime dependency for it.
