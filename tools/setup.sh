#!/usr/bin/env bash
# Prepares this copy of the repository on a new computer of the owner. Changes only settings of this copy.
set -euo pipefail
cd "$(dirname "$0")/.."
email="30208567+v2d27@users.noreply.github.com"
[[ "$(git config user.name || true)" == v2d27 ]] || git config user.name v2d27
[[ "$(git config user.email || true)" == "$email" ]] || git config user.email "$email"
git config core.hooksPath .githooks
words="$(git rev-parse --git-path info/private-words)"
if [[ ! -e "$words" ]]; then
  : > "$words"
fi
echo "Commits are made as $(git config user.name) <$(git config user.email)>, checked by .githooks."
[[ -s "$words" ]] || echo "Write the words that must never be published into $words, one per line."
for tool in cargo gh python3; do
  command -v "$tool" > /dev/null || echo "Missing: $tool"
done
gh auth status > /dev/null 2>&1 || echo "Sign in to GitHub as v2d27: gh auth login"
