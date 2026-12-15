#!/usr/bin/env bash
# The server's desktop gate (web spec 5.2 item 1): skopos-server builds skopos-core without its
# `desktop` feature, so the server's dependency tree holds none of the crates that only that
# feature brings in (crates/skopos-core/Cargo.toml, [features] desktop; the script test keeps
# the list below equal to it). A workspace build turns `desktop` on for every member, so the
# tree is the server's alone. With a file argument the tree is read from that file.
set -euo pipefail
desktop_only='agent-client-protocol|portable-pty|rmcp|shell-words|tar|zip'
if [ "$#" -gt 0 ]; then
  tree="$(cat "$1")"
else
  command -v cargo >/dev/null || { echo "web-desktop-gate: cargo is not installed" >&2; exit 1; }
  cd "$(git rev-parse --show-toplevel)"
  tree="$(cargo tree -p skopos-server -e normal --prefix none --locked)"
fi
found="$(printf '%s\n' "$tree" | grep -E "^(${desktop_only}) v" | sort -u || true)"
if [ -n "$found" ]; then
  printf '%s\n' "$found" >&2
  echo "web-desktop-gate: skopos-server depends on the desktop-only crates above" >&2
  exit 1
fi
echo "web-desktop-gate: no desktop-only crate in skopos-server's tree"
