#!/bin/bash
# Build and sign the local agent. A stable signature keeps the Accessibility
# grant valid across rebuilds. Only publish the bundle after signing succeeds.
set -euo pipefail
[ "$#" -eq 0 ] || { echo "usage: $0" >&2; exit 2; }
cd "$(dirname "$0")/.."
identity='Orthant Dev Signing'
bundle_id=app.orthant.dev
ids="$(security find-identity -v -p codesigning)" || ids=""
if ! grep -qF "\"$identity\"" <<< "$ids"; then
  echo "No \"$identity\" signing identity available. Run tool/dev_signing.sh setup." >&2
  exit 1
fi

export CARGO_TARGET_DIR="$PWD/target"
cargo build --workspace --release --locked >&2
binary="$CARGO_TARGET_DIR/release/OrthantDev"
[ -x "$binary" ] || { echo "Missing executable at $binary" >&2; exit 1; }

stage="$(mktemp -d "$CARGO_TARGET_DIR/release/bundle.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
app="$stage/OrthantDev.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/OrthantDev"

icons=macos/Runner/Assets.xcassets/AppIcon.appiconset
iconset="$stage/AppIcon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
  cp "$icons/app_icon_${size}.png" "$iconset/icon_${size}x${size}.png"
  cp "$icons/app_icon_$((size * 2)).png" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns -o "$app/Contents/Resources/AppIcon.icns" "$iconset"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$bundle_id</string>
  <key>CFBundleName</key><string>OrthantDev</string>
  <key>CFBundleIconFile</key><string>AppIcon.icns</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key>
  <array>
    <string>en</string>
    <string>zh-Hans</string>
    <string>zh-Hant</string>
    <string>zh-HK</string>
  </array>
  <key>CFBundleExecutable</key><string>OrthantDev</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.0.0</string>
  <key>CFBundleVersion</key><string>0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"
digest="$(shasum -a 256 "$app/Contents/MacOS/OrthantDev" | awk '{print $1}')"
echo "cargo-binary=$digest" > "$app/Contents/Resources/build-identity.txt"
codesign --force --timestamp=none --sign "$identity" --identifier "$bundle_id" "$app"
codesign --verify --strict "$app"
rm -rf "$binary.app"
mv "$app" "$binary.app"
echo "$binary.app"
