#!/usr/bin/env bash
set -euo pipefail

# M3 <-> M4 bidirectional compatibility and rollback qualification gate (#630).
# Builds real M3 (193aa420) and M4 (HEAD) release binaries for lyrel-runtime,
# lyrel-holder, and lyrel-client, stages them into isolated directories, and
# executes the cross-version test suite covering both M3 -> M4 upgrade and
# M4 -> M3 rollback directions.

M3_BASELINE_DEFAULT="193aa42008b42663a1a3070407b511a56184e09e"
M3_COMMIT="$M3_BASELINE_DEFAULT"
TARGET=""
OUT_DIR=""
M3_BIN_DIR=""
M4_BIN_DIR=""

usage() {
  cat >&2 <<'EOF'
Usage: bash scripts/qualify-next-rollbacks.sh [OPTIONS]
  --out DIR          Write revisions, SHA256SUMS, and test log to DIR
  --target TRIPLE    Cargo target triple (optional)
  --m3-commit SHA    M3 baseline commit (default: 193aa42008b42663a1a3070407b511a56184e09e)
  --m3-bin-dir DIR   Use prebuilt M3 binaries in DIR instead of building
  --m4-bin-dir DIR   Use prebuilt M4 binaries in DIR instead of building
  -h, --help         Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out) OUT_DIR="$2"; shift 2 ;;
    --target) TARGET="$2"; shift 2 ;;
    --m3-commit) M3_COMMIT="$2"; shift 2 ;;
    --m3-bin-dir) M3_BIN_DIR="$2"; shift 2 ;;
    --m4-bin-dir) M4_BIN_DIR="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) printf 'Unknown argument: %s\n' "$1" >&2; usage; exit 2 ;;
  esac
done

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
m4_rev=$(git -C "$repo" rev-parse --verify HEAD)

ensure_m3_commit() {
  if git -C "$repo" rev-parse --verify "${M3_COMMIT}^{commit}" >/dev/null 2>&1; then
    return 0
  fi
  printf 'M3 baseline %s not present locally; attempting git fetch from origin...\n' "$M3_COMMIT"
  git -C "$repo" fetch --no-tags origin "$M3_COMMIT" || \
    git -C "$repo" fetch --no-tags origin lyrel-next || true
  git -C "$repo" rev-parse --verify "${M3_COMMIT}^{commit}" >/dev/null 2>&1 || {
    printf 'Error: M3 baseline commit %s is unavailable in git history.\n' "$M3_COMMIT" >&2
    exit 1
  }
}

hashes() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

find_release_dir() {
  local workdir=$1 preferred=$2
  local suffix="release"
  if [[ -n "$TARGET" ]]; then
    suffix="$TARGET/release"
  fi
  local candidates=()
  if [[ -n "$preferred" ]]; then
    candidates+=("$preferred/$suffix")
  fi
  local meta_dir=""
  meta_dir=$(cargo metadata --manifest-path "$workdir/Cargo.toml" --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null || true)
  if [[ -n "$meta_dir" ]]; then
    candidates+=("$meta_dir/$suffix")
  fi
  candidates+=("$workdir/target/$suffix")
  for dir in "${candidates[@]}"; do
    if [[ -x "$dir/lyrel-runtime" ]]; then
      printf '%s\n' "$dir"
      return 0
    fi
  done
  printf 'Error: could not locate built release binaries in: %s\n' "${candidates[*]}" >&2
  return 1
}

stage_bins() {
  local src=$1 dst=$2
  mkdir -p "$dst"
  for bin in lyrel-runtime lyrel-holder lyrel-client; do
    if [[ ! -x "$src/$bin" ]]; then
      printf 'Error: missing executable %s\n' "$src/$bin" >&2
      exit 1
    fi
    cp -f "$src/$bin" "$dst/$bin"
  done
}

tmp_root=$(mktemp -d "${TMPDIR:-/tmp}/lyrel-m3-m4-qual-XXXXXX")
m3_worktree=""
cleanup() {
  if [[ -n "$m3_worktree" && -d "$m3_worktree" ]]; then
    git -C "$repo" worktree remove --force "$m3_worktree" >/dev/null 2>&1 || true
  fi
  if [[ -n "$tmp_root" && -d "$tmp_root" ]]; then
    rm -rf "$tmp_root"
  fi
}
trap cleanup EXIT

target_args=()
if [[ -n "$TARGET" ]]; then
  target_args=(--target "$TARGET")
fi

# Resolve M3 commit and build real M3 release binaries if not prebuilt.
if [[ -z "$M3_BIN_DIR" ]]; then
  ensure_m3_commit
  m3_rev=$(git -C "$repo" rev-parse --verify "${M3_COMMIT}^{commit}")
  m3_worktree="$tmp_root/m3-src"
  m3_target_dir="$tmp_root/m3-target"
  printf 'Checking out M3 baseline %s into %s...\n' "$m3_rev" "$m3_worktree"
  git -C "$repo" worktree add --detach "$m3_worktree" "$m3_rev"
  printf 'Building M3 (%s) release binaries (lyrel-runtime, lyrel-holder, lyrel-client)...\n' "$m3_rev"
  (
    cd "$m3_worktree"
    cargo build --release --locked "${target_args[@]}" --target-dir "$m3_target_dir" \
      -p lyrel-runtime -p lyrel-holder -p lyrel-client
  )
  m3_out=$(find_release_dir "$m3_worktree" "$m3_target_dir")
  stage_bins "$m3_out" "$tmp_root/m3-bin"
  M3_BIN_DIR="$tmp_root/m3-bin"
else
  m3_rev="$M3_COMMIT"
  M3_BIN_DIR=$(cd "$M3_BIN_DIR" && pwd)
fi

# Build real M4 release binaries if not prebuilt.
if [[ -z "$M4_BIN_DIR" ]]; then
  printf 'Building M4 (%s) release binaries (lyrel-runtime, lyrel-holder, lyrel-client)...\n' "$m4_rev"
  (
    cd "$repo"
    cargo build --release --locked "${target_args[@]}" \
      -p lyrel-runtime -p lyrel-holder -p lyrel-client
  )
  m4_out=$(find_release_dir "$repo" "")
  stage_bins "$m4_out" "$tmp_root/m4-bin"
  M4_BIN_DIR="$tmp_root/m4-bin"
else
  M4_BIN_DIR=$(cd "$M4_BIN_DIR" && pwd)
fi

for dir in "$M3_BIN_DIR" "$M4_BIN_DIR"; do
  for bin in lyrel-runtime lyrel-holder lyrel-client; do
    if [[ ! -x "$dir/$bin" ]]; then
      printf 'Error: missing executable %s\n' "$dir/$bin" >&2
      exit 1
    fi
  done
done

if [[ -n "$OUT_DIR" ]]; then
  mkdir -p "$OUT_DIR"
  OUT_DIR=$(cd "$OUT_DIR" && pwd)
  printf 'M3=%s\nM4=%s\n' "$m3_rev" "$m4_rev" > "$OUT_DIR/revisions"
  (cd "$M3_BIN_DIR" && hashes lyrel-runtime lyrel-holder lyrel-client) > "$OUT_DIR/M3-SHA256SUMS"
  (cd "$M4_BIN_DIR" && hashes lyrel-runtime lyrel-holder lyrel-client) > "$OUT_DIR/M4-SHA256SUMS"
fi

export LYREL_M3_BIN_DIR="$M3_BIN_DIR"
export LYREL_M4_BIN_DIR="$M4_BIN_DIR"

printf 'Running M3 (%s) <-> M4 (%s) bidirectional qualification suite...\n' "$m3_rev" "$m4_rev"
cd "$repo"
if [[ -n "$OUT_DIR" ]]; then
  cargo test --locked "${target_args[@]}" -p lyrel-runtime --test m3_m4_compat -- --include-ignored --nocapture 2>&1 | tee "$OUT_DIR/m3_m4_compat.log"
else
  cargo test --locked "${target_args[@]}" -p lyrel-runtime --test m3_m4_compat -- --include-ignored --nocapture
fi
