#!/usr/bin/env bash
set -euo pipefail

usage() {
  printf '%s\n' 'Usage: bash scripts/qualify-next-rollbacks.sh OUT N_REVISION N_PLUS_1_REVISION N_PLUS_2_REVISION' >&2
  exit 2
}

[[ $# == 4 ]] || usage
platform=$(uname -sm)
case "$platform" in
  'Linux x86_64') target=x86_64-unknown-linux-musl; asset=lyrel-server-linux-x86_64-musl ;;
  'Linux aarch64') target=aarch64-unknown-linux-musl; asset=lyrel-server-linux-aarch64-musl ;;
  'Darwin arm64') target=aarch64-apple-darwin; asset=lyrel-server-macos-aarch64 ;;
  *) printf 'Unsupported Unix release target: %s\n' "$platform" >&2; exit 2 ;;
esac

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
pin() { git -C "$repo" rev-parse --verify "$1^{commit}"; }
is_predecessor() {
  [[ "$1" != "$2" ]] && git -C "$repo" merge-base --is-ancestor "$1" "$2"
}

n=$(pin "$2")
n1=$(pin "$3")
n2=$(pin "$4")
tested=$(pin HEAD)
if ! is_predecessor "$n" "$n1" || ! is_predecessor "$n1" "$n2" ||
  ! git -C "$repo" merge-base --is-ancestor "$n2" "$tested"; then
  printf '%s\n' 'Candidate commits must be distinct ancestors in release order and included in the fixture revision.' >&2
  exit 2
fi

mkdir "$1"
out=$(cd "$1" && pwd)
mkdir "$out/evidence"

snapshot() {
  local commit=$1 dir=$2
  mkdir -p "$dir"
  git -C "$repo" archive "$commit" | tar -xf - -C "$dir"
}

hashes() {
  if command -v sha256sum >/dev/null; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

package() (
  local stage=$1 revision=$2
  shift 2
  local dest="$out/$stage"
  local archive="$stage-local-candidate.tar.gz"
  snapshot "$revision" "$dest/source"
  mkdir "$dest/staging" "$dest/artifact" "$dest/dist"
  cd "$dest/source"
  export RUSTFLAGS='-C strip=symbols'
  export CXXFLAGS_x86_64_unknown_linux_musl='-DSIMDUTF_IMPLEMENTATION_ICELAKE=0'
  local subcommand=build
  [[ "$target" != *-linux-musl ]] || subcommand=zigbuild
  local packages=(-p lyrel-runtime -p lyrel-holder -p lyrel-client -p lyrel-server)
  if ! CARGO_TARGET_DIR="$dest/target" cargo "$subcommand" --release --locked \
    --target "$target" "${packages[@]}" "$@" >"$dest/build.log" 2>&1; then
    cat "$dest/build.log" >&2
    exit 1
  fi
  local compiled="$dest/target/$target/release"
  # Some local build accelerators materialize the binaries inside the source checkout.
  [[ -f "$compiled/lyrel-runtime" ]] || compiled="$PWD/target/$target/release"
  if [[ "$target" == *-linux-musl ]]; then
    bash .github/scripts/assert-static.sh "$compiled/lyrel-server" >"$dest/package.log" 2>&1
  else
    codesign --force --sign - "$compiled/lyrel-server"
    bash .github/scripts/assert-macho.sh "$compiled/lyrel-server" arm64 >"$dest/package.log" 2>&1
  fi
  cp "$compiled/lyrel-server" "$dest/dist/$asset"
  chmod +x "$dest/dist/$asset"
  if [[ "$target" == *-linux-musl ]]; then
    bash .github/scripts/generate-checksums.sh "$dest/dist" >>"$dest/package.log" 2>&1
  else
    (cd "$dest/dist"; hashes "$asset" > checksums.txt)
  fi
  local bins=(lyrel-client lyrel-holder lyrel-runtime lyrel-server)
  cp "$compiled/lyrel-client" "$compiled/lyrel-holder" "$compiled/lyrel-runtime" "$dest/staging/"
  cp "$dest/dist/$asset" "$dest/staging/lyrel-server"
  cp LICENSE "$dest/staging/"
  cd "$dest/staging"
  {
    printf 'class=local-candidate\nstage=%s\nrevision=%s\ntarget=%s\n' "$stage" "$revision" "$target"
    printf 'build_args=%s\n' "$*"
    rustc -vV
  } > identity
  hashes LICENSE "${bins[@]}" > SHA256SUMS
  tar -czf "$dest/$archive" identity SHA256SUMS LICENSE "${bins[@]}"
  tar -xzf "$dest/$archive" -C "$dest/artifact"
  (cd "$dest/artifact"; hashes LICENSE "${bins[@]}" | diff -u SHA256SUMS -)
  (cd "$dest"; hashes "$archive" > SHA256SUMS)
)

package N "$n"
package N+1 "$n1"
package N+2 "$n2" --features lyrel-runtime/next-format-v2,lyrel-server/next-format-v2

export LYREL_ROLLBACK_N="$out/N/artifact"
export LYREL_ROLLBACK_N1="$out/N+1/artifact"
export LYREL_ROLLBACK_N2="$out/N+2/artifact"
export LYREL_ROLLBACK_EVIDENCE="$out/evidence"
snapshot "$tested" "$out/fixtures"
printf '%s\n' "$tested" > "$out/evidence/tested-revision"
cd "$out/fixtures"
terminal_result=0
workspace_result=0
cargo test --locked -p lyrel-runtime --test local_terminal recovery::rollback -- --ignored --nocapture \
  > "$out/evidence/terminal.log" 2>&1 || terminal_result=$?
cargo test --locked -p lyrel-server --test next_rollbacks -- --ignored --nocapture \
  > "$out/evidence/workspace.log" 2>&1 || workspace_result=$?
cat "$out/evidence/terminal.log" "$out/evidence/workspace.log"
printf 'terminal=%s\nworkspace=%s\n' "$terminal_result" "$workspace_result" > "$out/evidence/exit-codes"
if ((terminal_result != 0)); then exit "$terminal_result"; fi
if ((workspace_result != 0)); then exit "$workspace_result"; fi
cd "$out/evidence"
hashes N+*-terminal.json N+*-workspace.json > SHA256SUMS
