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
if [[ "$TARGET_ARCH" == "universal-apple-darwin" ]]; then
  cargo build --release --target aarch64-apple-darwin -p tracka-hook
  cargo build --release --target x86_64-apple-darwin -p tracka-hook
  mkdir -p "$REPO_ROOT/target/release"
  lipo -create \
    "$REPO_ROOT/target/aarch64-apple-darwin/release/tracka-hook" \
    "$REPO_ROOT/target/x86_64-apple-darwin/release/tracka-hook" \
    -output "$REPO_ROOT/target/release/tracka-hook"
elif [[ -n "$TARGET_ARCH" ]]; then
  cargo build --release --target "$TARGET_ARCH" -p tracka-hook
  mkdir -p "$REPO_ROOT/target/release"
  cp "$REPO_ROOT/target/$TARGET_ARCH/release/tracka-hook" "$REPO_ROOT/target/release/tracka-hook"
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
  echo "==> [4/4] Packaging TrackA macOS .app and deterministic .dmg..."
  if [[ -n "$TARGET_ARCH" ]]; then
    npx tauri build --bundles app --target "$TARGET_ARCH" --config "$BUNDLE_CONFIG"
    BUNDLE_BASE="$REPO_ROOT/target/$TARGET_ARCH/release/bundle"
  else
    npx tauri build --bundles app --config "$BUNDLE_CONFIG"
    BUNDLE_BASE="$REPO_ROOT/target/release/bundle"
  fi

  APP_BUNDLE="$BUNDLE_BASE/macos/TrackA.app"
  if [[ ! -d "$APP_BUNDLE" ]]; then
    echo "Error: Expected $APP_BUNDLE not found" >&2
    exit 1
  fi

  # Strip quarantine metadata and ad-hoc sign embedded hook binary + outer .app bundle
  xattr -cr "$APP_BUNDLE" 2>/dev/null || true
  if [[ -f "$APP_BUNDLE/Contents/Resources/bin/tracka-hook" ]]; then
    codesign --force --sign - "$APP_BUNDLE/Contents/Resources/bin/tracka-hook"
  fi
  codesign --force --deep --sign - "$APP_BUNDLE"

  # Build compressed UDZO .dmg directly from a staging directory without mounting an RW
  # disk image in Finder (eliminates Spotlight `hdiutil: Resource busy` failures on macOS).
  APP_VERSION="$(node -e 'const c = require("./src-tauri/tauri.conf.json"); console.log(c.version || "0.3.0");')"
  if [[ -n "$TARGET_ARCH" ]]; then
    DMG_ARCH="${TARGET_ARCH%%-*}"
  else
    DMG_ARCH="$(uname -m)"
    [[ "$DMG_ARCH" == "arm64" ]] && DMG_ARCH="aarch64"
  fi
  DMG_DIR="$BUNDLE_BASE/dmg"
  mkdir -p "$DMG_DIR"
  DMG_PATH="$DMG_DIR/TrackA_${APP_VERSION}_${DMG_ARCH}.dmg"

  STAGING_DIR="$(mktemp -d "${TMPDIR:-/tmp}/tracka-dmg-stage.XXXXXX")"
  cleanup_staging() {
    rm -rf "$STAGING_DIR"
  }
  trap cleanup_staging EXIT

  ditto "$APP_BUNDLE" "$STAGING_DIR/TrackA.app"
  ln -s /Applications "$STAGING_DIR/Applications"
  touch "$STAGING_DIR/.metadata_never_index"

  rm -f "$DMG_PATH"
  hdiutil create \
    -volname "TrackA" \
    -srcfolder "$STAGING_DIR" \
    -ov \
    -format UDZO \
    -imagekey zlib-level=9 \
    "$DMG_PATH" >/dev/null

  echo "    Created DMG: $DMG_PATH"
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
  if [[ -n "$TARGET_ARCH" ]]; then
    echo "  Binary:     $REPO_ROOT/target/$TARGET_ARCH/release/tracka-desktop"
  else
    echo "  Binary:     $REPO_ROOT/target/release/tracka-desktop"
  fi
fi
