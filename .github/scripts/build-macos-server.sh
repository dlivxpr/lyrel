#!/usr/bin/env bash
set -euo pipefail

target=aarch64-apple-darwin
binary="target/$target/release/lyrel-server"

# Build only the server so Cargo does not enable the desktop's GSSAPI feature.
cargo build --release --locked -p lyrel-server --target "$target"
# arm64 requires a signature. Ad-hoc signing needs no credentials.
codesign --force --sign - "$binary"
bash .github/scripts/assert-macho.sh "$binary" arm64
