# Releasing Nasca

Two paths exist today:

- **v0.1.0 (already shipped)** was released by hand: local build, manual
  crates.io publish, and a hand-made GitHub release with one Linux binary.
- **v0.1.1** was published to crates.io only: its cargo-dist release run
  failed on the missing `dist` cargo profile (now defined in `Cargo.toml`), so
  there is no GitHub release for it.
- **v0.2.0 and later** are built and published by the cargo-dist release
  workflow on tag push (v0.2.0 is the first successful cargo-dist release).
  v0.5.1 was the last crate published by hand; from v0.5.2 the
  workflow also publishes to crates.io.

## Automated releases (v0.2.0 and later)

### 0. Preconditions

- [ ] `version` in `Cargo.toml` is bumped and `Cargo.lock` is up to date
      (`cargo build --locked` succeeds).
- [ ] `CHANGELOG.md` has an entry for the version under its heading.
- [ ] `docs/release-notes/vX-Y-Z.mdx` covers features, fixes, and known limits
      (it is published at `https://vimanam.dev/nasca/release-notes/vX-Y-Z/`).
- [ ] `main` is up to date with `origin/main`, and the previous release's CI
      was green on the commit you are about to tag.
- [ ] `HOMEBREW_TAP_TOKEN` is available to this repo: the Noema org secret is
      granted to all public repositories, so no repo-level secret is needed
      (see below). Verify before tagging:

      ```bash
      gh api orgs/noemaforge/actions/secrets --jq '.secrets[].name' \
        | grep -qx HOMEBREW_TAP_TOKEN \
        && echo "HOMEBREW_TAP_TOKEN present" \
        || echo "MISSING: HOMEBREW_TAP_TOKEN (do not tag)"
      ```

      The check needs org admin access; without it the token cannot be
      verified from here, and the publish job is the first real proof.

### 0a. Start the Apple Silicon runner

`aarch64-apple-darwin` builds on the noemaforge organization's self-hosted
macOS runner, selected by its custom label `noemaforge-macos-arm64` (the hosted
macOS arm64 pool repeatedly never assigned a runner). The runner is shared by
every noemaforge repository that releases macOS binaries.

Organization settings it relies on (Org Settings > Actions):

- **Runner groups > Default:** "Allow public repositories" is on. Every
  noemaforge repository is public; without it, jobs queue forever.
- **General > Fork pull request workflows:** approval is required for all
  outside contributors, so a fork's workflow cannot reach the runner unreviewed.
- **Runners:** the runner carries the custom label `noemaforge-macos-arm64`
  (added after registration). A runner registered later needs the same label:
  `./config.sh ... --labels noemaforge-macos-arm64`.

Before pushing a release tag, start the runner on the Mac and leave it running
until the `build-local-artifacts (aarch64-apple-darwin)` job finishes:

```bash
cd ~/actions-runner
./run.sh                                     # "Listening for Jobs"
```

Check it is online before tagging:

```bash
gh api orgs/noemaforge/actions/runners \
  --jq '.runners[] | select(.labels[].name == "noemaforge-macos-arm64") | .status'
```

The release job writes `core.longpaths` to the runner user's global git config;
run the runner under a dedicated macOS user account if that matters.

### 1. Verify

Install the tracked git hooks once per clone so local commits and pushes run
lightweight checks and affected Rust/Lean verification (with full verification
enforced on `v*` tag pushes):

```bash
./scripts/install-hooks.sh
```

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo publish --dry-run --locked
cargo build --locked --profile dist           # exactly the v0.1.1 failure mode
(cd site && npm ci --no-audit --no-fund && npm run build)
python3 scripts/generate-release.py --check   # release workflow is current
dist plan                                    # optional local plan of the artifacts
```

`dist plan` needs cargo-dist 0.34.0 on `PATH`; it lists the five target
archives, the shell/PowerShell installers, and `nasca.rb` without building
anything.

### 2. Commit and tag

```bash
git add -A
git commit -m "release: v0.4.0"
git push origin main
# Wait until CI is green on that exact commit: the release plan job refuses
# to run otherwise and only polls for ten minutes.
git tag -a v0.4.0 -m "nasca 0.4.0"
git push origin v0.4.0
```

Pushing the tag is the release trigger: `.github/workflows/release.yml` runs
on `v*` tags.

### 3. What the release workflow does

- Runs five parallel pre-release verification jobs before `plan` and artifact
  builds: `verify-rust` (format, clippy, tests, release-gate tests),
  `verify-package` (package and test the unpacked crate), `verify-action`
  (GitHub Action self-test), `verify-msrv` (MSRV 1.96 build and test), and
  `verify-formal` (Lean proofs, axiom audit, oracle vectors, model drift).
- Builds and uploads archives for
  `aarch64-apple-darwin`, `x86_64-apple-darwin`,
  `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu`, and
  `x86_64-pc-windows-msvc`, with SHA-256 checksums.
- Generates the shell installer, the PowerShell installer, and the Homebrew
  formula (`nasca.rb`).
- Creates the GitHub release and attaches every artifact to it.
- Publishes the generated formula to `noemaforge/homebrew-tap` (the job is
  skipped for prereleases). After that, `brew install noemaforge/tap/nasca`
  installs the prebuilt binary.

It also publishes the crate to crates.io: the `publish-crate` job (added to the
generated workflow by `scripts/generate-release.py`) runs `cargo publish
--locked` once the GitHub release succeeds, and skips the upload when that
version is already on crates.io, so re-runs are safe. It requires the
`CARGO_REGISTRY_TOKEN` repository or organization secret.

> **Green-CI guard.** PR and push CI runs `Lightweight CI` only (model drift,
> release-gate regression tests, shell syntax, and release config validation
> when relevant). The release `plan` job waits for all five pre-release
> verification jobs (`verify-rust`, `verify-package`, `verify-action`,
> `verify-msrv`, `verify-formal`) and runs `scripts/require-green-ci.py` before
> any dist command, so the tagged commit must also have a successful
> `Lightweight CI` run on `main`.

### Required token

The Homebrew publish job authenticates with `HOMEBREW_TAP_TOKEN`. The Noema
organization stores it as an organization secret shared with all public
repositories, so `noemaforge/nasca` (public) inherits it automatically and no
repository-level secret is needed. `gh secret list -R noemaforge/nasca` lists
only repository-level secrets and will look empty; check the organization
settings instead.

If the org secret is ever removed, create a token with write access to
`noemaforge/homebrew-tap` (a fine-grained PAT scoped to that repository, or a
classic PAT with `repo`) and set it at the org level (preferred) or:

```bash
gh secret set HOMEBREW_TAP_TOKEN -R noemaforge/nasca
```

Without the token the build and GitHub release still succeed, but
`publish-homebrew-formula` fails, the `announce` job is skipped, and the tap
keeps the old formula.

### Docs deployment token

The docs site deploys from `.github/workflows/docs.yml`, which needs the
repository variable `CLOUDFLARE_ACCOUNT_ID` and the secret
`CLOUDFLARE_API_TOKEN` (a Cloudflare Workers-edit token). The account id is
set; the API token can only be created and pasted by a repository admin:

```bash
gh secret set CLOUDFLARE_API_TOKEN -R noemaforge/nasca
```

When the token is missing, the deploy step is skipped. On `main` the workflow
now emits a loud `::warning title=Docs deploy skipped::` annotation in the
Actions run, but it does not fail the job, so a green run does not prove the
site updated. After a release, check that the run actually executed "Deploy to
Cloudflare Workers" and spot-check `https://vimanam.dev/nasca/`.

### 4. Publish to crates.io (automatic; manual fallback)

The release workflow publishes the crate after the GitHub release succeeds, so
normally there is nothing to do here. `CARGO_REGISTRY_TOKEN` must exist as a
repository or organization secret; without it the job fails loudly.

If the job failed (or you are publishing a version the workflow never saw),
create a token at <https://crates.io/settings/tokens> (scopes: `publish-new`,
`publish-update`) and either run `cargo login` (stores it in
`~/.cargo/credentials.toml`) or export `CARGO_REGISTRY_TOKEN` for the session.
Never commit the token.

```bash
cargo publish --dry-run --locked
cargo publish --locked
```

Publishing is effectively irreversible: a published version cannot be
overwritten or reused, and yanking only hides it. Double-check the version and
the packaged file list (`cargo package --list --locked`) first.

### 5. After the release

- [ ] Check the GitHub release assets (all five targets, installers, `.rb`,
      checksums).
- [ ] Check the crates.io page and the docs.rs build.
- [ ] Check that the tap formula points at the new release:
      `gh api repos/noemaforge/homebrew-tap/contents/Formula/nasca.rb`.
- [ ] Check that the docs deployment picked up the release notes.
- [ ] Announce and close the tracking issue.

### Regenerating the release workflow

`.github/workflows/release.yml` is generated. Do not hand-edit it:

```bash
python3 scripts/generate-release.py          # rewrite
python3 scripts/generate-release.py --check  # CI check (`Lightweight CI` in `ci.yml` runs it for release/configuration changes)
```

The generator runs cargo-dist 0.34.0 in an isolated snapshot, then narrows the
tag trigger to `v*`. Configuration lives in `dist-workspace.toml`; a
`dist-workspace.toml` change is also a reason to regenerate.

## Manual release record (v0.1.0)

v0.1.0 predates the workflow: the binary was built locally, the crate was
published with `cargo publish`, and the GitHub release was created by hand:

```bash
cargo build --release --locked
# Plain-markdown notes (strip the MDX frontmatter).
sed '1,/^---$/d; /^---$/d; /^import /d' docs/release-notes/v0-1-0.mdx > /tmp/nasca-release-notes.md
gh release create v0.1.0 --title "Nasca 0.1.0" --notes-file /tmp/nasca-release-notes.md \
  target/release/nasca#nasca-x86_64-unknown-linux-gnu
```

The release notes file must be plain Markdown, not the MDX page: GitHub shows
MDX frontmatter as text and does not render `<Badge>` components. Do not repeat
this by hand for v0.2.0: push the tag and let the workflow do it.
