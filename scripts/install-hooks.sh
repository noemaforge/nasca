#!/usr/bin/env bash
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"

chmod +x .githooks/pre-commit .githooks/pre-push
git config core.hooksPath .githooks

echo "Installed git hooks: core.hooksPath=$(git config --get core.hooksPath)"
echo "Enabled hooks: .githooks/pre-commit, .githooks/pre-push"
