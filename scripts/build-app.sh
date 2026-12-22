#!/usr/bin/env bash
# Build dist/DbRust.app (macOS bundle) from the release binary.
# Usage: scripts/build-app.sh [--open]     (--open launches it afterwards)
#        UNIVERSAL=1 scripts/build-app.sh  arm64 + x86_64 in one binary (needs both rustup targets)
set -euo pipefail
cd "$(dirname "$0")/.."

app=dist/DbRust.app
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
if [[ -n ${UNIVERSAL:-} ]]; then
  cargo build --release -p dbrust --target aarch64-apple-darwin --target x86_64-apple-darwin
  lipo -create -output "$app/Contents/MacOS/dbrust" target/{aarch64,x86_64}-apple-darwin/release/dbrust
else
  cargo build --release -p dbrust
  cp target/release/dbrust "$app/Contents/MacOS/dbrust"
fi

# Icon: packaging/dbrust.png is pre-rendered (1024px, transparent ~10% margin per Apple's grid).
# ponytail: regenerate after editing the SVG:
#   rsvg-convert -w 824 -h 824 packaging/dbrust.svg | magick - -background none -gravity center -extent 1024x1024 packaging/dbrust.png
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/AppIcon.iconset"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" packaging/dbrust.png --out "$tmp/AppIcon.iconset/icon_${s}x${s}.png" >/dev/null
  sips -z "$((s * 2))" "$((s * 2))" packaging/dbrust.png --out "$tmp/AppIcon.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$tmp/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>DbRust</string>
  <key>CFBundleDisplayName</key><string>DbRust</string>
  <key>CFBundleExecutable</key><string>dbrust</string>
  <key>CFBundleIdentifier</key><string>com.edoaurahman.dbrust</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$ver</string>
  <key>CFBundleVersion</key><string>$ver</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST

# Ad-hoc sign so Gatekeeper and the keyring entitlement-less binary behave.
codesign --force --sign - "$app" >/dev/null 2>&1 || echo "warning: codesign failed (app still runs)" >&2

echo "built $app"
if [[ ${1:-} == --open ]]; then open "$app"; fi
