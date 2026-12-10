#!/bin/bash
# Builds OpenVaffel for download: dist/v<version>/OpenVaffel-mac.dmg (the name
# the website links, releases/latest/download/OpenVaffel-mac.dmg), holding the
# one app people drag to Applications (no Rust, git or Xcode tools needed).
#
#   OpenVaffel.app/Contents/MacOS/OpenVaffel     the OpenVaffel window
#   OpenVaffel.app/Contents/Helpers/openvaffel   the Helper
#   OpenVaffel.app/Contents/Helpers/Runner.app   what every made app is a copy of
#
# SIGN_IDENTITY="Developer ID Application: <name> (<team>)" \
# NOTARY_PROFILE=<a `xcrun notarytool store-credentials` profile> scripts/release_mac.sh
#
# Without SIGN_IDENTITY it signs ad hoc and skips notarization (for trying
# the layout on this Mac). Always universal: Apple silicon and Intel
# (rustup target add aarch64-apple-darwin x86_64-apple-darwin).
#
# Built from what is committed: the checkout must be clean. ALLOW_DIRTY=1
# builds what is there now, for trying it out; never with SIGN_IDENTITY.
#
# Updates (docs/updates.md): with OPENVAFFEL_UPDATE_KEY holding the update
# key's secret key file (minisign, made without a password), it also makes
# dist/update-<version>/: OpenVaffel-mac.zip (the stapled app),
# OpenVaffel-mac.json and its SLH-DSA signature OpenVaffel-mac.json.minisig2, to
# upload with the dmg. Once the app carries an update key, a signed release
# needs them.
set -euo pipefail
# The update key, kept in this script only: not exported, so it never
# reaches cargo or anything the build runs.
update_key="${OPENVAFFEL_UPDATE_KEY:-}"
# A test setup's settings must not reach the build or the programs it runs.
for var in $(compgen -e | grep -E '^(OPENVAFFEL|OPENAS)_' || true); do unset "$var"; done
root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"
identity="${SIGN_IDENTITY:--}"
dist="$root/dist"
stage="$dist/stage"
app="$stage/OpenVaffel.app"
# Named as the website links it: any other name is a 404 once this is the
# latest release.
dmg="$dist/v$version/OpenVaffel-mac.dmg"
triples=(aarch64-apple-darwin x86_64-apple-darwin)

fail() { echo "$*" >&2; exit 1; }
if [ -n "$(git -C "$root" status --porcelain --untracked-files=no)" ]; then
  [ "${ALLOW_DIRTY:-}" = 1 ] || fail "The checkout has changes that aren't committed (ALLOW_DIRTY=1 builds them anyway, unsigned)."
  [ "$identity" = - ] || fail "A signed release is built only from a clean checkout: ALLOW_DIRTY can't be used with SIGN_IDENTITY."
  echo "Building with changes that aren't committed (ALLOW_DIRTY=1)." >&2
fi

# The app checks updates with the key compiled into it: once there is one,
# a signed release without update files would leave everyone behind.
key_in_app=0
# SLH-DSA (post-quantum) keys only: minisign 2's base64 starts "U0".
grep -Eq '^[[:space:]]*U0' "$root/core/update-key.pub" && key_in_app=1
if [ -n "$update_key" ]; then
  # Signed update files for an app only this Mac signed would be offered to
  # everyone, and refused by every Mac.
  [ "$identity" != - ] || fail "OPENVAFFEL_UPDATE_KEY needs SIGN_IDENTITY: update files are only made for a signed release."
  [ "$key_in_app" = 1 ] || fail "OPENVAFFEL_UPDATE_KEY is set, but the app has no update key yet (core/update-key.pub)."
  command -v minisign >/dev/null || fail "Signing the update needs minisign 2: brew install minisign"
  case "$(minisign -v 2>&1)" in
    "minisign "[2-9]*) ;;
    *) fail "Signing the update needs minisign 2 or later (SLH-DSA): brew upgrade minisign" ;;
  esac
elif [ "$key_in_app" = 1 ] && [ "$identity" != - ]; then
  fail "Set OPENVAFFEL_UPDATE_KEY to the update key's secret key file (see docs/updates.md)."
fi

installed="$(rustup target list --installed)"
for t in "${triples[@]}"; do
  grep -qx "$t" <<<"$installed" || { echo "Missing Rust target $t: rustup target add $t" >&2; exit 1; }
done

# Built from a copy of the tree in a new folder of this user's own (Cargo
# reads build settings from .cargo in every folder above where it builds,
# so a shared place like /tmp could steer the build), with a fresh target
# folder each time. Paths are remapped to neutral ones, so nothing names the
# build machine, its user or the checkout. Only files git tracks go (no
# .env, nothing ignored, nothing new).
#
# Tauri writes the Runner's config folder into it as it is (no remap
# reaches it), so Cargo is given the source through a link with a neutral
# name, /private/tmp/openvaffel-release, while it runs in the folder of our
# own (where it looks for settings): the link is made new, must be ours,
# and can't be moved or replaced by anyone else in /tmp.
work="$(mktemp -d "$(getconf DARWIN_USER_TEMP_DIR)openvaffel-release.XXXXXX")"
work="$(cd -P "$work" && pwd)"
link=/private/tmp/openvaffel-release
cleanup() {
  [ ! -L "$link" ] || [ "$(readlink "$link")" != "$work" ] || rm -f "$link"
  rm -rf "$work"
}
trap cleanup EXIT
[ "$(stat -f '%u %Lp' "$work")" = "$(id -u) 700" ] || fail "$work isn't this user's alone."
dir="$work"
while [ "$dir" != / ]; do
  dir="$(dirname "$dir")"
  [ ! -e "$dir/.cargo" ] || fail "There are Cargo settings in $dir/.cargo, above the build folder: remove them first."
done
{ [ ! -e "$link" ] && [ ! -L "$link" ]; } || fail "$link is there already (from another build?): remove it first."
ln -s "$work" "$link"
{ [ -L "$link" ] && [ "$(readlink "$link")" = "$work" ] && [ "$(stat -f %u "$link")" = "$(id -u)" ]; } ||
  fail "$link isn't the link this build made."
for dir in /private/tmp /private /; do
  [ ! -e "$dir/.cargo" ] || fail "There are Cargo settings in $dir/.cargo: remove them first."
done
src="$work/src"
mkdir "$src"
git -C "$root" ls-files -z --cached |
  rsync -a --from0 --files-from=- "$root/" "$src/"
# Only these settings steer the build (not a wrapper, linker or rustc from
# the environment).
for var in $(compgen -e | grep -E '^CARGO_(BUILD|TARGET)_' || true); do unset "$var"; done
export CARGO_TARGET_DIR="$work/target"
export MACOSX_DEPLOYMENT_TARGET=11.0
unset RUSTFLAGS RUSTC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER
# The most specific last: the source is openvaffel, the rest of the build
# folder (the target, with generated code) openvaffel-release, by either path.
remap=("$HOME=~" "$work=openvaffel-release" "$link=openvaffel-release" "$src=openvaffel" "$link/src=openvaffel")
CARGO_ENCODED_RUSTFLAGS="$(printf -- "--remap-path-prefix=%s\x1f" "${remap[@]}")"
export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS%$'\x1f'}"
for t in "${triples[@]}"; do
  (cd "$src" && cargo build --release --locked --target "$t" -p runner -p openvaffel \
    --manifest-path "$link/src/Cargo.toml")
done
rm -rf "$stage"
mkdir -p "$stage/bin"
for bin in runner openvaffel; do
  parts=()
  for t in "${triples[@]}"; do parts+=("$CARGO_TARGET_DIR/$t/release/$bin"); done
  lipo -create "${parts[@]}" -output "$stage/bin/$bin"
done

# The window is a Runner copy made the manager, with nothing of a setup in it.
"$root/runner/scripts/bundle_mac.sh" "$stage/bin/runner" "$stage" >/dev/null
"$stage/bin/openvaffel" ship "$stage/Runner.app" "$app"
mkdir -p "$app/Contents/Helpers"
cp "$stage/bin/openvaffel" "$app/Contents/Helpers/openvaffel"
/usr/bin/ditto "$stage/Runner.app" "$app/Contents/Helpers/Runner.app"
for plist in "$app/Contents/Info.plist" "$app/Contents/Helpers/Runner.app/Contents/Info.plist"; do
  plutil -replace CFBundleShortVersionString -string "$version" "$plist"
  plutil -replace CFBundleVersion -string "$version" "$plist"
done
# The window opens openvaffel:// links from the website (`ship` writes them
# in); the Runner every app is copied from opens none.
scheme="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleURLTypes:0:CFBundleURLSchemes:0' "$app/Contents/Info.plist" 2>/dev/null || true)"
[ "$scheme" = openvaffel ] || { echo "OpenVaffel.app doesn't open openvaffel:// links" >&2; exit 1; }
if /usr/libexec/PlistBuddy -c 'Print :CFBundleURLTypes' "$app/Contents/Helpers/Runner.app/Contents/Info.plist" >/dev/null 2>&1; then
  echo "Runner.app mustn't open openvaffel:// links" >&2
  exit 1
fi
# `ship` registered the staged app with Launch Services; it isn't an install.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$app" 2>/dev/null || true

# Signed inside out, each with the hardened runtime. The window and the
# Runner show app pages, which may ask for the camera or the microphone
# (the usage strings are in their Info.plist); the Helper needs nothing.
cat > "$stage/app.entitlements" <<'E'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>com.apple.security.device.camera</key><true/>
<key>com.apple.security.device.audio-input</key><true/>
</dict></plist>
E
sign=(codesign --force --options runtime --sign "$identity")
[ "$identity" = - ] || sign+=(--timestamp)
"${sign[@]}" --entitlements "$stage/app.entitlements" "$app/Contents/Helpers/Runner.app"
"${sign[@]}" --identifier com.openvaffel.helper "$app/Contents/Helpers/openvaffel"
"${sign[@]}" --entitlements "$stage/app.entitlements" "$app"
codesign --verify --deep --strict --verbose=2 "$app"

# Every slice of every program, checked for the builder's home, name,
# checkout and build folder.
programs=("$app/Contents/MacOS/OpenVaffel" "$app/Contents/Helpers/openvaffel"
  "$app/Contents/Helpers/Runner.app/Contents/MacOS/Runner")
for program in "${programs[@]}"; do
  for arch in $(lipo -archs "$program"); do
    lipo -thin "$arch" "$program" -output "$stage/slice"
    found="$(LC_ALL=C grep -a -c -e "$HOME" -e "$(whoami)" -e open-apps -e "$work" -e "${work#/private}" -e "$(basename "$work")" "$stage/slice" || true)"
    echo "${program#"$app/"} ($arch): $found build-machine strings"
    [ "$found" = 0 ] || { echo "The build machine's paths are in $program" >&2; exit 1; }
  done
done

notarize() {
  local out id status
  out="$(xcrun notarytool submit "$1" --keychain-profile "$NOTARY_PROFILE" --wait --output-format json)"
  id="$(plutil -extract id raw - <<<"$out")"
  status="$(plutil -extract status raw - <<<"$out")"
  if [ "$status" != Accepted ]; then
    echo "Notarizing $1: $status" >&2
    xcrun notarytool log "$id" --keychain-profile "$NOTARY_PROFILE" >&2
    exit 1
  fi
  echo "Notarized $(basename "$1")"
}
if [ "$identity" != - ]; then
  : "${NOTARY_PROFILE:?set NOTARY_PROFILE to a notarytool keychain profile}"
  # The app itself first, so it opens offline once it's out of the disk image.
  /usr/bin/ditto -c -k --keepParent "$app" "$stage/OpenVaffel.zip"
  notarize "$stage/OpenVaffel.zip"
  xcrun stapler staple "$app"
fi

rm -rf "$stage/dmg" "$dmg"
mkdir -p "$stage/dmg" "$(dirname "$dmg")"
/usr/bin/ditto "$app" "$stage/dmg/OpenVaffel.app"
ln -s /Applications "$stage/dmg/Applications"
hdiutil create -volname OpenVaffel -srcfolder "$stage/dmg" -format UDZO -ov "$dmg" >/dev/null
if [ "$identity" != - ]; then
  # Gatekeeper treats the disk image as the download: it is signed too.
  codesign --force --sign "$identity" --timestamp "$dmg"
  notarize "$dmg"
  xcrun stapler staple "$dmg"
  xcrun stapler validate "$app"
  xcrun stapler validate "$dmg"
  spctl -a -vv "$app"
  spctl -a -t open --context context:primary-signature -vv "$dmg"
fi

# The update: the stapled app as GitHub serves it, and a manifest signed with
# the update key, checked with the Helper just built (so it has this key).
updates=""
if [ -n "$update_key" ]; then
  updates="$dist/update-$version"
  rm -rf "$updates"
  mkdir -p "$updates"
  /usr/bin/ditto -c -k --keepParent "$app" "$updates/OpenVaffel-mac.zip"
  printf '{"product":"openvaffel","platform":"mac","version":"%s","file":"OpenVaffel-mac.zip","size":%s,"sha256":"%s"}\n' \
    "$version" "$(stat -f %z "$updates/OpenVaffel-mac.zip")" \
    "$(shasum -a 256 "$updates/OpenVaffel-mac.zip" | cut -d' ' -f1)" >"$updates/OpenVaffel-mac.json"
  (umask 077 && printf '%s\n' "$update_key" >"$work/update.key")
  minisign -S -s "$work/update.key" -m "$updates/OpenVaffel-mac.json" \
    -x "$updates/OpenVaffel-mac.json.minisig2" -t "OpenVaffel $version mac" </dev/null
  rm -f "$work/update.key"
  "$stage/bin/openvaffel" update-verify "$updates/OpenVaffel-mac.json" \
    "$updates/OpenVaffel-mac.json.minisig2" "$updates/OpenVaffel-mac.zip"
fi
rm -rf "$stage"
echo "$dmg"
if [ -n "$updates" ]; then
  echo "$updates"
  echo "Upload: gh release upload v$version \"$dmg\" $updates/*" >&2
else
  echo "Upload: gh release upload v$version \"$dmg\"" >&2
fi
