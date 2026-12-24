#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=13.0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/rust/target}"
export CARGO="${CARGO:-cargo}"
out="$CARGO_TARGET_DIR/mac"
mkdir -p "$out"
work=$(mktemp -d "$out/build.XXXXXXXX")
app="$work/DSPBridge.app"
contents="$app/Contents"
mkdir -p "$contents"/{MacOS,Helpers,Resources} "$work/AppIcon.iconset"
for arch in arm64 x86_64; do
    target="${arch/arm64/aarch64}-apple-darwin"
    CARGO_BUILD_TARGET="$target" make build
    swiftc -O -target "$arch-apple-macos13.0" -module-cache-path "${SWIFT_MODULE_CACHE:-$out/modules}" \
        macos/{Bridge,App}.swift -o "$work/gui-$arch"
done
lipo -create "$work/gui-arm64" "$work/gui-x86_64" -output "$contents/MacOS/DSPBridge"
lipo -create "$CARGO_TARGET_DIR"/{aarch64,x86_64}-apple-darwin/release/dspbridge-rust \
    -output "$contents/Helpers/dspbridge"
swift -module-cache-path "${SWIFT_MODULE_CACHE:-$out/modules}" macos/Icon.swift "$work/AppIcon.iconset"
iconutil -c icns "$work/AppIcon.iconset" -o "$contents/Resources/AppIcon.icns"
cp macos/Info.plist "$contents/"
cp LICENSE rust/LICENSE-ConvoProxy "$contents/Resources/"
camilla=$(cd rust && "$CARGO" metadata --locked --format-version 1 --features embedded \
    --filter-platform aarch64-apple-darwin | python3 -c 'import json,sys
from pathlib import Path
print(next(Path(p["manifest_path"]).parent for p in json.load(sys.stdin)["packages"] if p["name"]=="camilladsp"))')
cp "$camilla/LICENSE.txt" "$contents/Resources/LICENSE-CamillaDSP"
codesign --force -s - --identifier io.github.kstirman.dspbridge.engine "$contents/Helpers/dspbridge"
codesign --force -s - "$app"
codesign --verify --deep --strict "$app"
ditto -c -k --keepParent --norsrc "$app" "$work/DSPBridge-Mac.zip"
echo "$work/DSPBridge-Mac.zip"
