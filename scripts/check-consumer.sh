#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cargo tree --locked --target all -e normal,build,dev --prefix none --format '{p}' > "$tmp/tree"
if grep -E '^(clin-rs|ratatui[^ ]*|crossterm|gpui[^ ]*|clap|graf-rs|pinstar|draw-rs|graf-engine|pinstar-engine|draw-rs-engine) ' "$tmp/tree"; then
  echo 'Unexpected frontend dependency' >&2
  exit 1
fi

export CARGO_TARGET_DIR="$PWD/target"
cargo package --locked
version=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["packages"][0]["version"])')
mkdir -p "$tmp/client/src" "$tmp/vault"
tar -xzf "target/package/clin-core-$version.crate" -C "$tmp"
printf '%s\n' '[package]' 'name = "client"' 'version = "0.0.0"' 'edition = "2024"' 'rust-version = "1.90"' \
  '[dependencies]' "clin-core = { path = \"../clin-core-$version\" }" > "$tmp/client/Cargo.toml"
cp Cargo.lock "$tmp/client/"
cp examples/browse.rs "$tmp/client/src/main.rs"
printf '# Project\n[[Destination]]\n' > "$tmp/vault/demo.md"
touch "$tmp/config.toml"
cd "$tmp/client"
cargo run --quiet -- ../config.toml ../vault demo > ../output
grep -F 'demo.md:' ../output
grep -F '1: Project' ../output
grep -F 'Links: ["Destination"]' ../output
test "$(ls -A ../vault)" = demo.md
