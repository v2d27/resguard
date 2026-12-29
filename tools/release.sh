#!/usr/bin/env bash
# Publishes the current commit: tags it with the time (YYYYMMdd-HHmm) and pushes the tag.
# GitHub then builds the package and creates the release, see .github/workflows/release.yml.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ -z "$(git status --porcelain)" ]] || { echo "There are changes that are not committed." >&2; exit 1; }
git fetch --quiet origin main
git merge-base --is-ancestor HEAD origin/main || { echo "Push this commit to main first." >&2; exit 1; }
tag="$(date +%Y%m%d-%H%M)"
git tag "$tag"
git push origin "refs/tags/$tag"
echo "Released $tag. Progress: gh run watch"
