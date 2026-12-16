#!/usr/bin/env bash
# Build dist/DbRust.app (macOS bundle) from the release binary.
# Usage: scripts/build-app.sh [--open]     (--open launches it afterwards)
set -euo pipefail
cd "$(dirname "$0")/.."

app=dist/DbRust.app
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)

cargo build --release -p dbrust

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/dbrust "$app/Contents/MacOS/dbrust"

# Icon: Quick Look renders the SVG, sips scales it, iconutil packs the .icns.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
if qlmanage -t -s 1024 -o "$tmp" packaging/dbrust.svg >/dev/null 2>&1 && [[ -f $tmp/dbrust.svg.png ]]; then
  mkdir "$tmp/AppIcon.iconset"
  for s in 16 32 128 256 512; do
    sips -z "$s" "$s" "$tmp/dbrust.svg.png" --out "$tmp/AppIcon.iconset/icon_${s}x${s}.png" >/dev/null
    sips -z "$((s * 2))" "$((s * 2))" "$tmp/dbrust.svg.png" --out "$tmp/AppIcon.iconset/icon_${s}x${s}@2x.png" >/dev/null
  done
  iconutil -c icns "$tmp/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
else
  echo "warning: no icon (qlmanage failed on packaging/dbrust.svg)" >&2
fi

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
