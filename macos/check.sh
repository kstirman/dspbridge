#!/bin/bash
# Verify the actual bundle. Foreground by default. Optional jobs are temporary.
set -euo pipefail
app=$(cd "${1:?pass a DSPBridge.app directory}" && pwd -P)
cd "$(dirname "$0")/.."
export DSPBRIDGE_BIN="$app/Contents/Helpers/dspbridge"
codesign --verify --deep --strict "$app"
plutil -lint "$app/Contents/Info.plist"
for f in "$DSPBRIDGE_BIN" "$app/Contents/MacOS/DSPBridge"; do
    lipo "$f" -verify_arch arm64 x86_64
done
unset DSPBRIDGE_JOB_CHECK
python3 -B rust/test_settings.py
python3 -B rust/test_desktop.py
for suite in controller_check controller_overlap replacement_check; do
    python3 -B "rust/$suite.py" "$DSPBRIDGE_BIN" rust
done
if [[ ${2:-} == --jobs ]]; then
    temp=$(mktemp -d)
    trap 'rm -f "$temp/JobCheck"; rmdir "$temp"' EXIT
    swiftc -target "$(uname -m)-apple-macos13.0" macos/{Bridge,JobCheck}.swift -o "$temp/JobCheck"
    DSPBRIDGE_JOB_CHECK="$temp/JobCheck" python3 -B rust/test_desktop.py
fi
