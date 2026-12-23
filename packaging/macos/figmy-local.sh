#!/bin/bash
# Developer bundle for this Mac. No upload, Developer ID or notarization.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_OPT_LEVEL=2 CARGO_INCREMENTAL=0
cargo build --release --locked -p figcraft
app=target/Figmy.app/Contents
mkdir -p "$app/MacOS" "$app/Resources" target/Figmy.iconset
for s in 16 32 128 256 512; do
  cp "packaging/macos/figmy/figcraft-$s.png" "target/Figmy.iconset/icon_${s}x${s}.png"
  cp "packaging/macos/figmy/figcraft-$((s*2)).png" "target/Figmy.iconset/icon_${s}x${s}@2x.png"
done
iconutil -c icns -o "$app/Resources/Figmy.icns" target/Figmy.iconset
cp target/release/figcraft "$app/MacOS/Figmy"
version=$(awk -F '"' '/^version = "/ {print $2; exit}' Cargo.toml)
sed -e "s/@VERSION@/$version/g" -e "s/@SHORT_VERSION@/$version/g" -e "s/@BUILD_SHA@/$(git rev-parse --short HEAD)-local/g" \
  -e 's|<string>FigCraft</string>|<string>Figmy</string>|g' -e 's|<string>ai.storyteller.figcraft</string>|<string>local.figmy.editor</string>|' \
  packaging/macos/Info.plist.in >"$app/Info.plist"
cp NOTICE LICENSE-MIT LICENSE-APACHE "$app/Resources/"
plutil -lint "$app/Info.plist"
codesign --force --sign - --timestamp=none target/Figmy.app
codesign --verify --deep --strict target/Figmy.app
