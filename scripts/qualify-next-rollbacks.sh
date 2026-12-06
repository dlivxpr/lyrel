#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 4 ]]; then
  printf '%s\n' 'Usage: bash scripts/qualify-next-rollbacks.sh OUT N_PACKAGE N_PLUS_1_PACKAGE N_PLUS_2_PACKAGE' >&2
  printf '%s\n' 'Each retained package must contain revision, SHA256SUMS and the native client, Holder and Runtime.' >&2
  exit 2
fi

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
pin() { git -C "$repo" rev-parse --verify "$1^{commit}"; }
is_predecessor() {
  [[ "$1" != "$2" ]] && git -C "$repo" merge-base --is-ancestor "$1" "$2"
}
case $(uname -s) in
  Linux|Darwin) ;;
  *) printf '%s\n' 'Use a native Linux or Darwin test runner for the split-byte PTY fixture.' >&2; exit 2 ;;
esac

n_package=$(cd "$2" && pwd)
n1_package=$(cd "$3" && pwd)
n2_package=$(cd "$4" && pwd)
n=$(pin "$(<"$n_package/revision")")
n1=$(pin "$(<"$n1_package/revision")")
n2=$(pin "$(<"$n2_package/revision")")
tested=$(pin HEAD)
if [[ "$n" != cbc90fd32951768e84842c2775b950128fedc9ce ]] ||
  ! is_predecessor "$n" "$n1" || ! is_predecessor "$n1" "$n2" || [[ "$n2" != "$tested" ]]; then
  printf '%s\n' 'Require the actual M1 baseline, its retained N+1 descendant and the N+2 checkout matching the test fixtures.' >&2
  exit 2
fi

mkdir "$1"
out=$(cd "$1" && pwd)
hashes() {
  if command -v sha256sum >/dev/null; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

verify() (
  cd "$2"
  hashes lyrel-client lyrel-holder lyrel-runtime | diff -u SHA256SUMS -
  cp SHA256SUMS "$out/$1-SHA256SUMS"
)
verify N "$n_package"
verify N+1 "$n1_package"
verify N+2 "$n2_package"
printf 'N=%s\nN+1=%s\nN+2=%s\nfixtures=%s\n' "$n" "$n1" "$n2" "$tested" > "$out/revisions"
export LYREL_ROLLBACK_N="$n_package"
export LYREL_ROLLBACK_N1="$n1_package"
export LYREL_ROLLBACK_N2="$n2_package"
export LYREL_ROLLBACK_EVIDENCE="$out"
cd "$repo"

run() {
  local label=$1 case_name=$2 result=0
  cargo test --locked -p lyrel-runtime --features cold-test-hooks --test local_terminal "$case_name" -- --ignored --nocapture > "$out/$label.log" 2>&1 || result=$?
  cat "$out/$label.log"
  printf '%s=%s\n' "$label" "$result" >> "$out/exit-codes"
  return "$result"
}
n1_result=0
n2_result=0
run N+1-to-N adjacent_n1_to_n_reads_newer_artifact_and_claims_live_holder || n1_result=$?
run N+2-to-N+1 production_cold_history_and_live_cut_roll_back_to_retained_n_plus_one || n2_result=$?
if ((n1_result != 0)); then exit "$n1_result"; fi
if ((n2_result != 0)); then exit "$n2_result"; fi
cd "$out"
hashes N+*-terminal.json N+1-to-N-planned-*.json > SHA256SUMS
