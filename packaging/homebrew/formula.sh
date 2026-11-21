#!/usr/bin/env bash
# Render the Homebrew formula for a release from its `.sha256` files.
#
#   packaging/homebrew/formula.sh 0.4.0 dist/ > Formula/cim-kit.rb
set -euo pipefail
version="${1:?usage: formula.sh <version> <dir with .sha256 files>}"
dir="${2:?usage: formula.sh <version> <dir with .sha256 files>}"
out="$(sed "s/@VERSION@/$version/g" "$(dirname "$0")/cim-kit.rb.in")"
for target in aarch64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu; do
  file="$dir/cim-$version-$target.tar.gz.sha256"
  sum="$(tr -d ' \r\n' < "$file" 2>/dev/null || true)"
  if ! [[ "$sum" =~ ^[0-9a-f]{64}$ ]]; then
    echo "formula: no checksum in $file" >&2
    exit 1
  fi
  out="${out//@SHA256_$target@/$sum}"
done
if grep -q '@[A-Za-z0-9_-]*@' <<<"$out"; then
  echo "formula: a placeholder was left" >&2
  exit 1
fi
printf '%s\n' "$out"
