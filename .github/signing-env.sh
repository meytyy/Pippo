#!/usr/bin/env bash
# Exports signing variables for the build step, skipping empty ones.
#  - TAURI_SIGNING_PRIVATE_KEY: signs auto-update bundles. Without it the build
#    still succeeds but produces no updater artifacts (fine for PRs / forks).
#  - APPLE_*: optional Developer ID signing + notarization (macOS).
set -euo pipefail
put() { # name value — multi-line safe
  local d="EOF_$RANDOM$RANDOM"
  { echo "$1<<$d"; echo "$2"; echo "$d"; } >> "$GITHUB_ENV"
}
if [ -n "${UPDATER_KEY:-}" ]; then
  put TAURI_SIGNING_PRIVATE_KEY "$UPDATER_KEY"
  put TAURI_SIGNING_PRIVATE_KEY_PASSWORD "${UPDATER_KEY_PASSWORD:-}"
  echo "updater signing: on"
elif [ "${REQUIRE_UPDATER_KEY:-}" = "1" ]; then
  echo "::error::TAURI_SIGNING_PRIVATE_KEY secret is not set: a release without it could never be installed as an update"
  exit 1
else
  put TAURI_EXTRA '--config {"bundle":{"createUpdaterArtifacts":false}}'
  echo "::warning::TAURI_SIGNING_PRIVATE_KEY secret is not set: building without auto-update bundles"
fi
for v in APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_SIGNING_IDENTITY APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID; do
  if [ -n "${!v:-}" ]; then put "$v" "${!v}"; fi
done
