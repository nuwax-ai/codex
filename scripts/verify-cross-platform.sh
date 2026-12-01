#!/usr/bin/env bash
# Cross-platform verification for the fork's build path (#cross-platform, 2026-12-01).
#
# Reproduces, on any fresh Linux/macOS host, exactly what the release CI builds —
# `codex-cli` + `codex-code-mode-host` — plus the test compilation and the bridge
# suite that carries most of the protocol-level logic. It exists because the
# Windows CI leg once broke on a `#[cfg(unix)]` import that no local check caught;
# running this on Linux/macOS before pushing closes that gap.
#
# Usage:
#   scripts/verify-cross-platform.sh                # build + core-tests compile + bridge tests
#   scripts/verify-cross-platform.sh --workspace    # also `cargo check --workspace --all-targets`
#   scripts/verify-cross-platform.sh --no-test      # compile only
#   scripts/verify-cross-platform.sh --offline      # never touch the network
#
# Environment:
#   CARGO_TARGET_DIR   respected; defaults to <repo>/codex-rs/target
#   RUSTY_V8_ARCHIVE / RUSTY_V8_SRC_BINDING_PATH
#                      if set, the prefetch step is skipped
#
# Linux prerequisites (the release CI asserts the first two):
#   sudo apt-get install -y pkg-config libcap-dev
#   # `--workspace` additionally needs: libasound2-dev libssl-dev libgstreamer1.0-dev \
#   #   libgstreamer-plugins-base1.0-dev
# macOS needs Xcode command line tools only.

set -euo pipefail
started=$(date +%s)

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORKSPACE_DIR="$REPO_ROOT/codex-rs"
RUN_WORKSPACE_CHECK=0
RUN_TESTS=1
OFFLINE=0
V8_ENV_FILE=""

bold() { printf '\033[1m%s\033[0m\n' "$*"; }
info() { printf '  %s\n' "$*"; }
fail() { printf '\033[31m  ✗ %s\033[0m\n' "$*" >&2; exit 1; }
ok() { printf '\033[32m  ✓ %s\033[0m\n' "$*"; }

usage() {
    sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
}

while [ $# -gt 0 ]; do
    case "$1" in
        --workspace) RUN_WORKSPACE_CHECK=1 ;;
        --no-test) RUN_TESTS=0 ;;
        --offline) OFFLINE=1 ;;
        -h|--help) usage ;;
        *) fail "unknown argument: $1 (see --help)" ;;
    esac
    shift
done

[ -d "$WORKSPACE_DIR" ] || fail "codex-rs not found under $REPO_ROOT"

require() {
    command -v "$1" >/dev/null 2>&1 || fail "missing $1; see --help for prerequisites"
}

require cargo
require rustc
command -v git >/dev/null 2>&1 || info "note: git is not installed; the V8 prefetch may need it"

step() {
    local now; now=$(date +%s)
    if [ -n "${step_started:-}" ]; then
        info "previous step finished in $((now - step_started))s"
    fi
    step_started=$now
    bold "== $*"
}

step "Toolchain"
rustc --version
cargo --version
HOST_TARGET="$(rustc -vV | awk '/^host: /{print $2}')"
info "host target: $HOST_TARGET"

if [ "$(uname -s)" = "Linux" ]; then
    command -v pkg-config >/dev/null 2>&1 \
        || fail "pkg-config is required on Linux (sudo apt-get install -y pkg-config libcap-dev)"
    ok "pkg-config present"
fi

step "Rusty V8 artifacts"
if [ -n "${RUSTY_V8_ARCHIVE:-}" ] && [ -n "${RUSTY_V8_SRC_BINDING_PATH:-}" ]; then
    ok "RUSTY_V8_ARCHIVE already set; skipping prefetch"
else
    V8_ARGS=(--target "$HOST_TARGET" --env-file "$(mktemp "${TMPDIR:-/tmp}/nuwax-v8.XXXXXX")")
    V8_ENV_FILE="${V8_ARGS[3]}"
    [ "$OFFLINE" = 1 ] && V8_ARGS+=(--offline)
    bash "$REPO_ROOT/scripts/prefetch_rusty_v8.sh" "${V8_ARGS[@]}"
    # shellcheck disable=SC1090
    set -a; . "$V8_ENV_FILE"; set +a
    ok "prefetched for $HOST_TARGET"
fi

cd "$WORKSPACE_DIR"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$WORKSPACE_DIR/target}"
info "CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
CARGO=(cargo)
[ "$OFFLINE" = 1 ] && CARGO+=(--offline)

step "Build (release CI targets)"
"${CARGO[@]}" check \
    -p codex-cli --bin codex \
    -p codex-code-mode-host --bin codex-code-mode-host
ok "codex-cli + codex-code-mode-host compile"

step "Test compilation (codex-core)"
"${CARGO[@]}" check -p codex-core --tests
ok "codex-core tests compile"

if [ "$RUN_TESTS" = 1 ]; then
    step "Bridge tests"
    if command -v cargo-nextest >/dev/null 2>&1; then
        cargo nextest run -p codex-rust-rig-bridge --lib
    else
        info "cargo-nextest not installed; using cargo test"
        cargo test -p codex-rust-rig-bridge --lib
    fi
    ok "bridge suite passed"
fi

if [ "$RUN_WORKSPACE_CHECK" = 1 ]; then
    step "Whole workspace (extra system deps; see --help)"
    "${CARGO[@]}" check --workspace --all-targets
    ok "workspace compiles"
fi

step "Done"
now=$(date +%s)
info "total $((now - started))s"
