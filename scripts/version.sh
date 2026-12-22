#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

v="${1:-}"
if [ -z "$v" ]; then
  week="$(date +%G).$(date +%V | sed 's/^0//')"
  last=$(git tag -l "v$week" "v$week.*" | sed -E "s/^v$week\.?//; s/^$/0/" | sort -n | tail -1)
  if [ -z "$last" ]; then n=0; else n=$((last + 1)); fi
  v="$week.$n"
fi
[[ "$v" =~ ^[0-9]{4}\.[1-9][0-9]?\.[0-9]+$ ]] || { echo "geen JJJJ.W.N (zonder voorloopnul in de week): $v" >&2; exit 1; }

for f in Cargo.toml gis/Cargo.toml civiel/Cargo.toml plugin.toml civiel/plugin.toml; do
  sed -i -E "0,/^version = \"[^\"]+\"/s//version = \"$v\"/" "$f"
done
awk -v v="$v" '/^name = "open-infra(-gis|-civiel)?"$/ { print; getline; sub(/"[^"]+"/, "\"" v "\""); print; next } { print }' Cargo.lock > Cargo.lock.tmp
mv Cargo.lock.tmp Cargo.lock
sed -i -E "s/^VERSION = \"[^\"]+\"/VERSION = \"$v\"/" mcp/open_infra_mcp.py
echo "$v"
