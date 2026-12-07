#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY="${1:?usage: build-macos-release.sh <binary> <version>}"
VERSION="${2:?usage: build-macos-release.sh <binary> <version>}"
ARCH="$(uname -m)"
if [[ "$ARCH" == "aarch64" ]]; then
  ARCH="arm64"
fi

if [[ ! -x "$BINARY" ]]; then
  echo "TDT binary not found at $BINARY" >&2
  exit 1
fi

ACTUAL_VERSION="$("$BINARY" --version)"
if [[ "$ACTUAL_VERSION" != "TDT $VERSION" ]]; then
  echo "Binary version '$ACTUAL_VERSION' does not match expected 'TDT $VERSION'." >&2
  exit 1
fi

STAGE_DIR="$(mktemp -d)"
DMG_DIR="$(mktemp -d)"
MOUNT_DIR="$(mktemp -d)"
cleanup() {
  if mount | grep -Fq "on $MOUNT_DIR "; then
    hdiutil detach "$MOUNT_DIR" -force >/dev/null 2>&1 || true
  fi
  rm -rf "$STAGE_DIR" "$DMG_DIR" "$MOUNT_DIR"
}
trap cleanup EXIT

bash "$ROOT_DIR/packaging/build-macos-app.sh" "$BINARY" "$STAGE_DIR"
APP_DIR="$STAGE_DIR/TDT.app"

if [[ "$("$APP_DIR/Contents/MacOS/TDT" --version)" != "TDT $VERSION" ]]; then
  echo "Packaged app binary version check failed." >&2
  exit 1
fi

codesign --verify --deep --strict "$APP_DIR"

DIST_DIR="$ROOT_DIR/dist"
mkdir -p "$DIST_DIR"

ZIP_NAME="TDT-${VERSION}-macos-${ARCH}.zip"
DMG_NAME="TDT-${VERSION}-macos-${ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
rm -f "$ZIP_PATH" "$DMG_PATH" "$DIST_DIR/SHA256SUMS-macos.txt"

ditto -c -k --sequesterRsrc --keepParent "$APP_DIR" "$ZIP_PATH"

cp -R "$APP_DIR" "$DMG_DIR/TDT.app"
ln -s /Applications "$DMG_DIR/Applications"
hdiutil create \
  -volname "TDT $VERSION" \
  -srcfolder "$DMG_DIR" \
  -ov \
  -format UDZO \
  "$DMG_PATH"

hdiutil attach "$DMG_PATH" -nobrowse -readonly -mountpoint "$MOUNT_DIR" >/dev/null
test -x "$MOUNT_DIR/TDT.app/Contents/MacOS/TDT"
test -L "$MOUNT_DIR/Applications"
test "$("$MOUNT_DIR/TDT.app/Contents/MacOS/TDT" --version)" = "TDT $VERSION"
hdiutil detach "$MOUNT_DIR" >/dev/null

(cd "$DIST_DIR" && shasum -a 256 "$DMG_NAME" "$ZIP_NAME" > SHA256SUMS-macos.txt)
cat "$DIST_DIR/SHA256SUMS-macos.txt"
