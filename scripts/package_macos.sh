#!/usr/bin/env bash
set -euo pipefail

SKIP_BUNDLE=0
TARGET_ARCH=""

for arg in "$@"; do
  case "$arg" in
    --skip-bundle|--no-bundle)
      SKIP_BUNDLE=1
      ;;
    --target=*)
      TARGET_ARCH="${arg#*=}"
      ;;
    *)
      echo "Unknown option: $arg" >&2
      echo "Usage: $0 [--skip-bundle] [--target=aarch64-apple-darwin|x86_64-apple-darwin|universal-apple-darwin]" >&2
      exit 1
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

if [[ -d "$HOME/.cargo/bin" ]]; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "Error: cargo not found. Install Rust toolchain first (https://rustup.rs)." >&2
  exit 1
fi

if ! command -v npm >/dev/null 2>&1; then
  echo "Error: npm not found. Install Node.js 20+ first." >&2
  exit 1
fi

if [[ ! -d "$REPO_ROOT/node_modules" ]]; then
  echo "==> Installing frontend dependencies..."
  npm ci
fi

echo "==> [1/4] Building zero-tokio release hook CLI (tracka-hook)..."
if [[ -n "$TARGET_ARCH" && "$TARGET_ARCH" != "universal-apple-darwin" ]]; then
  cargo build --release --target "$TARGET_ARCH" -p tracka-hook
  cp "$REPO_ROOT/target/$TARGET_ARCH/release/tracka-hook" "$REPO_ROOT/target/release/tracka-hook" 2>/dev/null || {
    mkdir -p "$REPO_ROOT/target/release"
    cp "$REPO_ROOT/target/$TARGET_ARCH/release/tracka-hook" "$REPO_ROOT/target/release/tracka-hook"
  }
else
  cargo build --release -p tracka-hook
fi

HOOK_BIN="$REPO_ROOT/target/release/tracka-hook"
if [[ ! -f "$HOOK_BIN" ]]; then
  echo "Error: Expected $HOOK_BIN not found" >&2
  exit 1
fi
chmod +x "$HOOK_BIN"

echo "==> [2/4] Running full Rust workspace verification tests..."
cargo test --workspace

echo "==> [3/4] Verifying TypeScript & Vite production bundle..."
npm run build

BUNDLE_CONFIG="$REPO_ROOT/src-tauri/tauri.bundle.macos.json"

if [[ "$SKIP_BUNDLE" -eq 1 ]]; then
  echo "==> [4/4] Building TrackA macOS binary (--no-bundle)..."
  if [[ -n "$TARGET_ARCH" ]]; then
    npx tauri build --no-bundle --target "$TARGET_ARCH" --config "$BUNDLE_CONFIG"
  else
    npx tauri build --no-bundle --config "$BUNDLE_CONFIG"
  fi
else
  echo "==> [4/4] Packaging TrackA macOS .app and .dmg..."
  if [[ -n "$TARGET_ARCH" ]]; then
    npx tauri build --target "$TARGET_ARCH" --config "$BUNDLE_CONFIG"
  else
    npx tauri build --config "$BUNDLE_CONFIG"
  fi
fi

echo ""
echo "macOS release artifacts ready:"
if [[ "$SKIP_BUNDLE" -eq 0 ]]; then
  if [[ -n "$TARGET_ARCH" ]]; then
    echo "  Bundle dir: $REPO_ROOT/target/$TARGET_ARCH/release/bundle/macos/"
    echo "  DMG dir:    $REPO_ROOT/target/$TARGET_ARCH/release/bundle/dmg/"
  else
    echo "  Bundle dir: $REPO_ROOT/target/release/bundle/macos/"
    echo "  DMG dir:    $REPO_ROOT/target/release/bundle/dmg/"
  fi
else
  echo "  Binary:     $REPO_ROOT/target/release/tracka-desktop"
fi
