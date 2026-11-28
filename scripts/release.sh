#!/usr/bin/env bash
# Cuts a release: bumps the version everywhere, commits, tags and pushes.
# The tag push starts .github/workflows/release.yml, which builds and publishes.
#
#   scripts/release.sh 0.2.0
#
# Before running, describe the changes under "## [<version>] - <date>" in
# CHANGELOG.md (or under "## [Unreleased]" — it is renamed automatically).
set -euo pipefail
cd "$(dirname "$0")/.."

v="${1:?usage: scripts/release.sh <version>  (e.g. 0.2.0 or 0.3.0-beta.1)}"
v="${v#v}"
[[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || { echo "not a semver version: $v"; exit 1; }
tag="v$v"

[ -z "$(git status --porcelain)" ] || { echo "working tree is not clean"; exit 1; }
[ "$(git rev-parse --abbrev-ref HEAD)" = main ] || { echo "release from main"; exit 1; }
git fetch -q origin main --tags
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || { echo "main is not in sync with origin/main"; exit 1; }
! git rev-parse -q --verify "refs/tags/$tag" >/dev/null || { echo "tag $tag already exists"; exit 1; }

# CHANGELOG: promote [Unreleased] to this version if it has no section yet.
if ! grep -q "^## \[$v\]" CHANGELOG.md; then
  body=$(awk '/^## \[Unreleased\]/{on=1;next} /^## \[/{on=0} on' CHANGELOG.md | tr -d '[:space:]')
  [ -n "$body" ] || { echo "CHANGELOG.md: add notes under ## [Unreleased] or ## [$v]"; exit 1; }
  today=$(date +%Y-%m-%d)
  awk -v v="$v" -v d="$today" '
    /^## \[Unreleased\]/ { print; print ""; print "## [" v "] - " d; next } { print }
  ' CHANGELOG.md > CHANGELOG.md.tmp && mv CHANGELOG.md.tmp CHANGELOG.md
fi
notes=$(scripts/changelog-section.sh "$v")
[ -n "$notes" ] || { echo "CHANGELOG.md: section [$v] is empty"; exit 1; }

# Versions: package.json (+lock), tauri.conf.json, Cargo.toml (+lock).
node -e '
  const fs = require("fs"), v = process.argv[1];
  for (const f of ["package.json", "src-tauri/tauri.conf.json"]) {
    const j = JSON.parse(fs.readFileSync(f, "utf8")); j.version = v;
    fs.writeFileSync(f, JSON.stringify(j, null, 2) + "\n");
  }
  const lf = "package-lock.json", l = JSON.parse(fs.readFileSync(lf, "utf8"));
  l.version = v; if (l.packages && l.packages[""]) l.packages[""].version = v;
  fs.writeFileSync(lf, JSON.stringify(l, null, 2) + "\n");
' "$v"
perl -0pi -e 's/(\[package\]\nname = "pippo"\nversion = ")[^"]*"/${1}'"$v"'"/' src-tauri/Cargo.toml
perl -0pi -e 's/(\[\[package\]\]\nname = "pippo"\nversion = ")[^"]*"/${1}'"$v"'"/' src-tauri/Cargo.lock
grep -q "^version = \"$v\"" src-tauri/Cargo.toml || { echo "failed to bump Cargo.toml"; exit 1; }

git add CHANGELOG.md package.json package-lock.json src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock
git commit -q -m "Release $tag"
git tag -a --cleanup=verbatim "$tag" -m "Pippo $v" -m "$notes"
git push -q origin main "$tag"
echo "Pushed $tag. Follow the build: gh run watch \$(gh run list -w release -L1 --json databaseId -q '.[0].databaseId')"
