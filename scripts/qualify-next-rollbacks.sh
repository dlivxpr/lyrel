#!/usr/bin/env bash
set -euo pipefail

usage() {
  printf '%s\n' 'Usage: bash scripts/qualify-next-rollbacks.sh OUT N_REVISION N_PLUS_1_REVISION N_PLUS_2_REVISION' >&2
  exit 2
}

[[ $# == 4 ]] || usage
case "$(uname -s)" in
  Linux|Darwin) ;;
  *) printf '%s\n' 'This qualification runner requires a Unix PTY.' >&2; exit 2 ;;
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
  snapshot "$revision" "$dest/source"
  mkdir "$dest/artifact"
  cd "$dest/source"
  if ! CARGO_TARGET_DIR="$dest/target" cargo build --locked -p lyrel-runtime -p lyrel-holder \
    -p lyrel-client -p lyrel-server "$@" >"$dest/build.log" 2>&1; then
    cat "$dest/build.log" >&2
    exit 1
  fi
  local compiled="$dest/target/debug"
  # Some local build accelerators materialize the binaries inside the source checkout.
  [[ -f "$compiled/lyrel-runtime" ]] || compiled="$PWD/target/debug"
  for binary in lyrel-runtime lyrel-holder lyrel-client lyrel-server; do
    cp "$compiled/$binary" "$dest/artifact/"
  done
  cd "$dest/artifact"
  {
    printf 'class=local-candidate\nstage=%s\nrevision=%s\n' "$stage" "$revision"
    printf 'build_args=%s\n' "$*"
    rustc -vV
  } > identity
  hashes lyrel-client lyrel-holder lyrel-runtime lyrel-server > SHA256SUMS
  tar -czf "$dest/$stage-local-candidate.tar.gz" identity SHA256SUMS lyrel-client lyrel-holder lyrel-runtime lyrel-server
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
