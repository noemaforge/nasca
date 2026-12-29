#!/usr/bin/env python3
"""Generate the cargo-dist release workflow with pre-release verification and a green-commit guard.

dist owns .github/workflows/release.yml, but five local adjustments are kept
here instead of being hand-edited into the generated file:

* five parallel pre-release verification jobs (`verify-rust`, `verify-package`,
  `verify-action`, `verify-msrv`, `verify-formal`) run with read-only
  permissions before `plan`, which declares `needs:` on all five;
* the guard below, run before any dist command, requires green lightweight CI
  for the exact release commit on `main` (see scripts/require-green-ci.py);
* dist refuses to regenerate CI that its own config marks `allow-dirty`, so the
  snapshot drops that exemption (the real dist-workspace.toml keeps it);
* the release workflow only runs for `v*` tags, not every semver-looking tag;
* a `publish-crate` job publishes the tagged version to crates.io after the
  GitHub release succeeds (skipped when that version is already published), so
  a release does not need a manual `cargo publish`.

Generation happens in an isolated snapshot of the tracked and unignored files,
so `--check` never edits the worktree.
"""

import argparse
import difflib
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = Path(".github/workflows/release.yml")
DIST_TAG_PATTERN = "      - '**[0-9]+.[0-9]+.[0-9]+*'\n"
TAG_PATTERN = "      - 'v*'\n"
RUST_TOOLCHAIN_ACTION = (
    "uses: dtolnay/rust-toolchain@d915a31d3cb64096b97269d1c7dd6373c82e7d31 # master 2026-12-10"
)
RUST_CACHE_ACTION = (
    "uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3"
)
LEAN_ACTION = (
    "uses: leanprover/lean-action@841eaf6e2f0625d0822542fb7d8c2ebde453927c # v1.8.0"
)
# dist's host job permits skipped builds, but requires the plan job to succeed.
GUARD = """      - name: Require successful CI for the exact release commit
        env:
          GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}
        run: python3 scripts/require-green-ci.py
"""
VERIFY_JOB_IDS = (
    "verify-rust",
    "verify-package",
    "verify-action",
    "verify-msrv",
    "verify-formal",
)


def extract_checkout_action(workflow):
    checkout = next(
        (
            line.strip().removeprefix("- ")
            for line in workflow.splitlines()
            if "uses: actions/checkout@" in line
        ),
        None,
    )
    if checkout is None:
        raise RuntimeError(
            "cargo-dist template changed; could not find actions/checkout pin"
        )
    return checkout


def insert_release_verification_jobs(workflow, checkout):
    """Insert the five parallel pre-release verification jobs before `plan`."""
    template = """  verify-rust:
    name: Format, lint, test (stable)
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - __CHECKOUT__
        with:
          persist-credentials: false

      - name: Setup Rust
        __RUST_TOOLCHAIN__
        with:
          toolchain: stable
          components: rustfmt, clippy

      - name: Cache Rust dependencies and build outputs
        __RUST_CACHE__

      - run: cargo fmt --check
      - run: cargo clippy --locked --all-targets -- -D warnings
      - run: cargo test --locked
      - name: Release gate regression tests
        run: python3 scripts/test_require_green_ci.py

  verify-package:
    name: Published crate layout (package + test in the unpacked crate)
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - __CHECKOUT__
        with:
          persist-credentials: false

      - name: Setup Rust
        __RUST_TOOLCHAIN__
        with:
          toolchain: stable

      - name: Cache Rust dependencies and build outputs
        __RUST_CACHE__

      # `cargo package` runs its own verification build of the packaged
      # sources; --allow-dirty keeps the check usable from a dirty working
      # tree (the published layout is what is under test, not the tree state).
      - run: cargo package --allow-dirty

      # Unpack the .crate and run the full test suite inside it: this is what
      # `cargo install nasca` / a crates.io consumer sees. The packaged layout
      # ships formal/oracle/*.json (embedded by src/core/formal_oracle.rs via
      # include_str!) but not the Lean proofs or scripts/formal tooling.
      - name: Unpack the packaged crate and run its tests
        run: |
          rm -rf pkg && mkdir pkg
          tar xzf target/package/nasca-*.crate -C pkg --strip-components=1
          cd pkg
          cargo test --locked

  verify-action:
    name: GitHub Action self-test
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - __CHECKOUT__
        with:
          persist-credentials: false

      - name: Setup Rust
        __RUST_TOOLCHAIN__
        with:
          toolchain: stable

      - name: Cache Rust dependencies and build outputs
        __RUST_CACHE__

      - name: Build nasca
        run: cargo build --locked --bin nasca

      - name: Action shell harness (success and failure paths)
        run: bash ./scripts/action/test.sh

      - name: Create demo fixture workspace
        id: fixture
        run: |
          target/debug/nasca demo --keep --json > "$RUNNER_TEMP/demo.json"
          repo="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["workspace"] + "/repo")' "$RUNNER_TEMP/demo.json")"
          printf '[policy]\\nmax_drop_rate_bps = 10000\\n' > "$repo/nasca.toml"
          printf '[policy]\\nmax_drop_rate_bps = 0\\n' > "$repo/nasca-strict.toml"
          echo "repo=$repo" >> "$GITHUB_OUTPUT"

      - name: "Portable verify against the fixture (uses: ./)"
        uses: ./
        with:
          nasca: target/debug/nasca
          repo: ${{ steps.fixture.outputs.repo }}
          command: verify
          spec: ${{ steps.fixture.outputs.repo }}/openapi.yaml
          evidence: ${{ steps.fixture.outputs.repo }}/evidence.json
          strict: true

      - name: "Policy gate passes (uses: ./)"
        uses: ./
        with:
          nasca: target/debug/nasca
          repo: ${{ steps.fixture.outputs.repo }}
          command: policy

      - name: "Policy gate fails (uses: ./)"
        id: policy-failure
        continue-on-error: true
        uses: ./
        with:
          nasca: target/debug/nasca
          repo: ${{ steps.fixture.outputs.repo }}
          command: policy
          policy: ${{ steps.fixture.outputs.repo }}/nasca-strict.toml

      - name: Assert the policy gate failed the step
        if: steps.policy-failure.outcome != 'failure'
        run: |
          echo "::error::the Nasca action did not fail on a policy violation"
          exit 1

      - name: Prepare clean and mutated port conformance fixtures
        run: |
          mkdir -p "$RUNNER_TEMP/port-gate"
          cp -R examples/port-conformance/axum "$RUNNER_TEMP/port-gate/original"
          cp -R examples/port-conformance/fastapi "$RUNNER_TEMP/port-gate/port"
          cp -R examples/port-conformance/fastapi "$RUNNER_TEMP/port-gate/drift"
          python3 - "$RUNNER_TEMP/port-gate/drift/openapi.yaml" <<'PY'
          import sys
          path = sys.argv[1]
          text = open(path, encoding="utf-8").read()
          assert 'format: "uuid"' in text
          open(path, "w", encoding="utf-8").write(text.replace('format: "uuid"', 'format: "int64"', 1))
          PY

      - name: "Port gate passes on the faithful pair (uses: ./)"
        id: port-clean
        uses: ./
        with:
          nasca: target/debug/nasca
          port-gate: true
          spec-a: ${{ runner.temp }}/port-gate/original/openapi.yaml
          spec-b: ${{ runner.temp }}/port-gate/port/openapi.yaml
          sarif: true

      - name: "Port gate fails red as drift on a mutated port (uses: ./)"
        id: port-drift
        continue-on-error: true
        uses: ./
        with:
          nasca: target/debug/nasca
          port-gate: true
          spec-a: ${{ runner.temp }}/port-gate/original/openapi.yaml
          spec-b: ${{ runner.temp }}/port-gate/drift/openapi.yaml
          sarif: true

      - name: Assert clean and drift port-gate outcomes and classes
        env:
          CLEAN_OUTCOME: ${{ steps.port-clean.outcome }}
          DRIFT_OUTCOME: ${{ steps.port-drift.outcome }}
          DRIFT_CODE: ${{ steps.port-drift.outputs.exit-code }}
          DRIFT_CLASS: ${{ steps.port-drift.outputs.exit-code-class }}
          DRIFT_SARIF: ${{ steps.port-drift.outputs.sarif-file }}
        run: |
          [ "$CLEAN_OUTCOME" = success ] || { echo "::error::clean port gate did not pass"; exit 1; }
          [ "$DRIFT_OUTCOME" = failure ] || { echo "::error::mutated port gate did not fail"; exit 1; }
          [ "$DRIFT_CODE" = 3 ] || { echo "::error::expected drift exit 3, got $DRIFT_CODE"; exit 1; }
          [ "$DRIFT_CLASS" = drift ] || { echo "::error::expected drift class, got $DRIFT_CLASS"; exit 1; }
          [ -s "$DRIFT_SARIF" ] || { echo "::error::drift SARIF was not written"; exit 1; }

  verify-msrv:
    name: Build and test (MSRV 1.96)
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - __CHECKOUT__
        with:
          persist-credentials: false

      - name: Setup Rust (MSRV)
        __RUST_TOOLCHAIN__
        with:
          toolchain: "1.96"

      - name: Cache Rust dependencies and build outputs
        __RUST_CACHE__

      - run: cargo build --locked
      - run: cargo test --locked

  verify-formal:
    name: Lean proofs, axiom audit, oracle, model drift
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - __CHECKOUT__
        with:
          persist-credentials: false

      # Installs elan and builds the Lean package (toolchain pinned by
      # formal/lean-toolchain = leanprover/lean4:v4.37.0); caches formal/.lake.
      - name: Build Lean proofs (lake build --wfail)
        __LEAN_ACTION__
        with:
          lake-package-directory: formal
          auto-config: "false"
          build: "true"
          build-args: "--wfail"
          use-github-cache: "true"

      - name: Axiom audit (no sorry / native_decide; standard axioms only)
        run: ./scripts/formal/check-axiom-audit.sh

      - name: Oracle vectors match the Lean models
        run: ./scripts/formal/check-oracle.sh

      - name: Model drift (Rust core in step with the Lean models)
        run: python3 -I scripts/formal/check-model-drift.py

"""
    jobs_block = (
        template.replace("__CHECKOUT__", checkout)
        .replace("__RUST_TOOLCHAIN__", RUST_TOOLCHAIN_ACTION)
        .replace("__RUST_CACHE__", RUST_CACHE_ACTION)
        .replace("__LEAN_ACTION__", LEAN_ACTION)
    )
    plan_header = (
        "  # Run 'dist plan' (or host) to determine what tasks we need to do\n"
        "  plan:\n"
    )
    if workflow.count(plan_header) != 1:
        raise RuntimeError(
            "cargo-dist template changed; review pre-release verification job insertion"
        )
    return workflow.replace(plan_header, jobs_block + plan_header, 1)


def generate():
    if shutil.which("dist") is None:
        raise SystemExit("dist not found on PATH; install cargo-dist 0.34.0")
    files = (
        subprocess.check_output(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
            cwd=ROOT,
        )
        .decode()
        .split("\0")
    )
    with tempfile.TemporaryDirectory(prefix="nasca-release-") as scratch:
        snapshot = Path(scratch)
        for name in set(files) - {""}:
            source = ROOT / name
            if source.is_file():
                destination = snapshot / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, destination)
        config = snapshot / "dist-workspace.toml"
        config.write_text(
            config.read_text().replace('allow-dirty = ["ci"]', "allow-dirty = []")
        )
        # The snapshot has no .git of its own. If TMPDIR is inside this
        # repository, git would otherwise discover the real repository above
        # it and dist could rewrite the worktree instead of the snapshot.
        # A ceiling at the snapshot's parent stops discovery there (git never
        # searches the ceiling directory itself).
        env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(snapshot.parent)}
        subprocess.run(
            ["dist", "generate", "--mode", "ci"], cwd=snapshot, check=True, env=env
        )
        workflow = (snapshot / WORKFLOW).read_text()
    checkout = extract_checkout_action(workflow)
    workflow = insert_release_verification_jobs(workflow, checkout)
    anchor = "      - name: Install dist\n"
    if workflow.count(anchor) != 2:
        raise RuntimeError(
            "cargo-dist template changed; review the pre-plan guard insertion"
        )
    workflow = workflow.replace(anchor, GUARD + anchor, 1)
    plan_permissions = "  plan:\n    runs-on: \"ubuntu-22.04\"\n"
    if workflow.count(plan_permissions) != 1:
        raise RuntimeError(
            "cargo-dist plan job changed; review the guard permissions"
        )
    needs_block = "".join(f"      - {job_id}\n" for job_id in VERIFY_JOB_IDS)
    workflow = workflow.replace(
        plan_permissions,
        "  plan:\n"
        "    needs:\n"
        f"{needs_block}"
        "    permissions:\n"
        "      actions: read\n"
        "      contents: write\n"
        "    timeout-minutes: 15\n"
        "    runs-on: \"ubuntu-22.04\"\n",
    )
    if workflow.count(DIST_TAG_PATTERN) != 1:
        raise RuntimeError(
            "cargo-dist tag trigger changed; review the v* tag narrowing"
        )
    workflow = workflow.replace(DIST_TAG_PATTERN, TAG_PATTERN)
    workflow = insert_publish_crate_job(workflow, checkout)
    return "# Regenerate with: python3 scripts/generate-release.py\n" + workflow


def insert_publish_crate_job(workflow, checkout):
    """Append the crates.io publish job after the cargo-dist jobs.

    The version check makes retries safe: a re-run after a partial failure
    skips an already-published version instead of failing on it.
    """
    job = f"""
  publish-crate:
    needs:
      - host
    # The GitHub release must exist first, and a failed build must not publish
    # a crate. The version check below makes re-runs idempotent.
    if: ${{{{ always() && needs.host.result == 'success' }}}}
    runs-on: "ubuntu-22.04"
    permissions:
      contents: read
    steps:
      - {checkout}
        with:
          persist-credentials: false
      - {RUST_TOOLCHAIN_ACTION}
        with:
          toolchain: stable
      - name: Publish to crates.io
        env:
          CARGO_REGISTRY_TOKEN: ${{{{ secrets.CARGO_REGISTRY_TOKEN }}}}
        run: |
          version=$(sed -n 's/^version = "\\(.*\\)"/\\1/p' Cargo.toml | head -1)
          if curl -fsS -o /dev/null "https://crates.io/api/v1/crates/nasca/${{version}}"; then
            echo "nasca ${{version}} is already on crates.io; nothing to publish"
          else
            cargo publish --locked
          fi
"""
    return workflow.rstrip("\n") + "\n" + job


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    workflow = generate()
    path = ROOT / WORKFLOW
    if args.check:
        existing = path.read_text()
        if existing != workflow:
            print(
                "".join(
                    difflib.unified_diff(
                        existing.splitlines(True),
                        workflow.splitlines(True),
                        fromfile=str(WORKFLOW),
                        tofile="expected release workflow",
                    )
                ),
                end="",
            )
            parser.exit(1, "Run python3 scripts/generate-release.py\n")
    else:
        path.write_text(workflow)


if __name__ == "__main__":
    main()
