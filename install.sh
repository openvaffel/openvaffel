#!/bin/bash
# Builds OpenVaffel from source and installs it in ~/Applications.
# Needs Rust (https://rustup.rs) and Apple's command line tools (xcode-select --install).
set -euo pipefail
cd "$(dirname "$0")"

[ "$(uname)" = Darwin ] || { echo "OpenVaffel runs on macOS for now."; exit 1; }
command -v cargo >/dev/null || { echo "Rust is missing. Install it from https://rustup.rs, then run this again."; exit 1; }
xcode-select -p >/dev/null 2>&1 || { echo "Apple's command line tools are missing. Run: xcode-select --install"; exit 1; }

echo "Building OpenVaffel (the first build takes a few minutes)…"
cargo build --release
runner/scripts/bundle_mac.sh >/dev/null 2>&1

"${CARGO_TARGET_DIR:-target}/release/openvaffel" setup
echo
echo "Done. OpenVaffel is opening now: choose a model, then describe an app."
echo
echo "To open it later: press Command-Space, type OpenVaffel, press Return."
echo "(It lives in ~/Applications/OpenVaffel.app)"
