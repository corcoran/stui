#!/usr/bin/env bash
# Tests for scripts/release-lib.sh. Run: bash scripts/test-release-lib.sh
set -uo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
# shellcheck source=scripts/release-lib.sh
source "$here/release-lib.sh"

failures=0
checks=0

check() {
    local name=$1 expected=$2 actual=$3
    checks=$((checks + 1))
    if [ "$expected" != "$actual" ]; then
        failures=$((failures + 1))
        printf 'FAIL: %s\n--- expected\n%s\n--- actual\n%s\n---\n' "$name" "$expected" "$actual"
    fi
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/release-lib-test.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

# ========================================
# cargo_version
# ========================================
cat > "$tmp/Cargo.toml" <<'EOF'
[package]
name = "stui"
version = "1.2.3"

[dependencies]
version-dep = { version = "9.9.9" }

[workspace.package]
version = "0.0.1"
EOF
check "package version" 1.2.3 "$(cargo_version "$tmp/Cargo.toml")"

cat > "$tmp/late.toml" <<'EOF'
[dependencies]
version = "9.9.9"

[package]
name = "stui"
version   =   "4.5.6" # trailing comment
EOF
check "package table after another table" 4.5.6 "$(cargo_version "$tmp/late.toml")"

# ========================================
# changelog_section
# ========================================
cat > "$tmp/released.md" <<'EOF'
# Changelog

## [Unreleased]

---

## [0.2.0] - 2026-12-10

### 🔄 Changed

- Hand item

### 🐛 Bug Fixes

- Fixed it

---

## [0.1.0] - 2026-12-01

### ✨ New Features

- Old
EOF
check "middle section" "$(printf '### 🔄 Changed\n\n- Hand item\n\n### 🐛 Bug Fixes\n\n- Fixed it')" \
    "$(changelog_section "$tmp/released.md" 0.2.0)"
check "last section" "$(printf '### ✨ New Features\n\n- Old')" \
    "$(changelog_section "$tmp/released.md" 0.1.0)"
check "empty unreleased section" "" "$(changelog_section "$tmp/released.md" Unreleased)"
out=$(changelog_section "$tmp/released.md" 0.9.9)
status=$?
check "missing section fails" 1 "$status"
check "missing section prints nothing" "" "$out"
changelog_section "$tmp/released.md" 0.1 > /dev/null
check "a prefix of a version does not match" 1 "$?"

cat > "$tmp/backslash.md" <<'EOF'
## [0.3.0] - 2026-12-11

- Path C:\new\tab
EOF
check "backslashes kept" '- Path C:\new\tab' "$(changelog_section "$tmp/backslash.md" 0.3.0)"

# ========================================
# The repository's own files
# ========================================
version=$(cargo_version "$root/Cargo.toml")
if [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then r=yes; else r=no; fi
check "Cargo.toml version is x.y.z" yes "$r"
notes=$(changelog_section "$root/CHANGELOG.md" "$version")
check "CHANGELOG.md has a section for the Cargo.toml version" 0 "$?"
if [[ $notes == "### "* ]]; then r=yes; else r=no; fi
check "that section starts with a group heading" yes "$r"
if printf '%s\n' "$notes" | grep -q -e '^## \[' -e '^---$'; then r=yes; else r=no; fi
check "that section holds no other section" no "$r"

if [ "$failures" -gt 0 ]; then
    echo "$failures of $checks checks failed"
    exit 1
fi
echo "all $checks checks passed"
