#!/usr/bin/env bash
# Pure helpers for the Release workflow. Sourcing this file defines functions
# and runs nothing. Each function prints to stdout and changes no file. Works
# in bash 3.2 (macOS) and with BSD or GNU awk.
#
# CHANGELOG text reaches awk only as input lines, never through `awk -v`
# (which turns `\` sequences into escapes) or a program text.

# changelog_section FILE VERSION: prints the body of `## [VERSION]`. Exit 1
# when there is no such section.
changelog_section() {
    awk -v heading="## [$2]" '
        function blank(s) { return s ~ /^[ \t]*$/ }
        state == 0 && index($0, heading) == 1 { state = 1; next }
        state == 1 && ($0 == "---" || index($0, "## [") == 1) { state = 2; next }
        state == 1 { body[++n] = $0 }
        END {
            if (state == 0) exit 1
            first = 1; last = n
            while (first <= n && blank(body[first])) first++
            while (last >= first && blank(body[last])) last--
            for (i = first; i <= last; i++) print body[i]
        }
    ' "$1"
}

# cargo_version FILE: prints the [package] version of a Cargo.toml.
cargo_version() {
    awk '
        /^\[/ { in_package = ($0 == "[package]"); next }
        in_package && /^version[ \t]*=/ {
            v = $0
            sub(/^version[ \t]*=[ \t]*"/, "", v)
            sub(/".*$/, "", v)
            print v
            exit
        }
    ' "$1"
}
