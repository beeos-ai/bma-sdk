#!/usr/bin/env bash
# The published descriptions (READMEs, npm and PyPI descriptions, the Go
# package documentation) describe BMA's own API. They claim no compatibility
# with another vendor's product and do not present the SDK as another
# vendor's SDK with additions. Same rule as the BMA open-source export gate
# (third-party-api-claim), plus the "official ... Anthropic" phrasing.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

pattern='(?<!beeos )\bmanaged\s+agents\b|(?-i:\bCMA\b)|\bofficial\b[^.\n]{0,60}\banthropic|\banthropic\b[^.\n]{0,20}\bofficial\b'
files=(README.md v5/README.md typescript/README.md python/README.md rust/README.md
  typescript/package.json python/pyproject.toml rust/Cargo.toml)
# Go: the package documentation and the doc comments of the hand-written files.
gofiles=(v5/client.go v5/extensions.go v5/sessions.go v5/errors.go v5/request.go
  rust/src/lib.rs rust/src/client.rs rust/src/error.rs rust/src/events.rs rust/src/support.rs)
if git grep -nIiP "$pattern" -- "${files[@]}" || git grep -nIiP "^\s*//.*(?:$pattern)" -- "${gofiles[@]}"; then
  echo "check_wording: describe BMA's API without third-party product or SDK claims (see above)" >&2
  exit 1
fi
echo "wording: ok"
