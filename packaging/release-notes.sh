#!/usr/bin/env bash
# Prints what CHANGELOG.md says about a version, such as 0.1.0. Fails if that's
# nothing.
set -euo pipefail
cd "$(dirname "$0")/.."

awk -v version="$1" '
  /^## / { wanted = $2 == version; next }
  wanted && (found || NF) { print; found = 1 }
  END { exit !found }
' CHANGELOG.md
