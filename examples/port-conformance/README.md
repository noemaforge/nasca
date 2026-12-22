# Port conformance fixture

A small node service implemented in axum (`axum/`) and FastAPI (`fastapi/`).
Both sides have a committed deterministic `openapi.yaml` and `evidence.json`
for end-to-end gate tests and the porting walkthrough.

The axum manifest ships as `Cargo.toml.fixture` (so Cargo does not package the
fixture as a nested workspace package); copy it to `Cargo.toml` before running
`nasca init`/`nasca discover` inside that directory.

The contract exercises:

- `GET /nodes`, `POST /nodes`, and `GET /nodes/{id}`;
- shared `NodeList` and `Error` schemas;
- recursive `Node.children.items -> Node` references;
- a required JSON request body and UUID-bearing fields/path parameter;
- the `X-Request-Id` response header and bearer security.

Run the clean gate from the repository root:

```bash
nasca changes --profile port \
  --spec-a examples/port-conformance/axum/openapi.yaml \
  --spec-b examples/port-conformance/fastapi/openapi.yaml
```

Add `--json` for the stable drift report or `--sarif port-gate.sarif` for code
scanning. The composite Action exposes the same gate with `port-gate: true`;
see `examples/action/port-gate.yml`. A clean pair exits `0`; structural drift,
missing evidence, and fingerprint skew exit `3`, `4`, and `5` respectively.

`tests/issue143.rs` proves the clean pair passes, checks removed-field,
added-operation, and format mutations, verifies missing-evidence behavior,
runs discovery through both adapters, re-runs the full `init -> discover ->
next -> submit -> assemble` pipeline on both source trees (submitting and
assembling fragments through the pipeline) to assert the assembled contracts
and evidence match the committed artifacts, and exports a cycle-marked brief
from the axum contract. `tests/issue140.rs` covers workspace
brief generation and manifest-scoped staged ports. See `docs/porting.mdx` for
the workflow.
