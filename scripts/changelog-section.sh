#!/usr/bin/env bash
# Prints the body of the "## [<version>]" section of CHANGELOG.md (Keep a Changelog).
# Usage: scripts/changelog-section.sh 0.1.0
set -euo pipefail
v="${1:?version}"
file="$(dirname "$0")/../CHANGELOG.md"
awk -v v="$v" '
  /^## \[/ { if (on) exit; on = index($0, "## [" v "]") == 1; next }
  on && !/^\[[^]]+\]: / { print }
' "$file" | sed -e '/./,$!d' | sed -e ':a' -e '/^\n*$/{$d;N;ba' -e '}'
