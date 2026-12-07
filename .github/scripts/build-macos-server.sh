#!/usr/bin/env bash
set -euo pipefail

target=aarch64-apple-darwin
runtime="target/$target/release/lyrel-runtime"
holder="target/$target/release/lyrel-holder"

cargo build --release --locked -p lyrel-runtime -p lyrel-holder --target "$target"
# arm64 requires a signature. Ad-hoc signing needs no credentials.
codesign --force --sign - "$runtime"
codesign --force --sign - "$holder"
bash .github/scripts/assert-macho.sh "$runtime" arm64
bash .github/scripts/assert-macho.sh "$holder" arm64
