# Updates

A downloaded OpenVaffel (the signed Mac app, or the Windows Setup install)
finds a newer release on GitHub, downloads it, checks it, and installs it
when the person presses **Restart**. A copy built from source never updates
itself (`git pull` and `install.sh` / `install.ps1` do that), and neither does
a test setup (`OPENVAFFEL_ROOT`).

## Who does what

Nothing of it is in the Runner, so no made app carries update code.

- `core/src/update.rs`: the check, the signed manifest, the download, the
  staged update and its state. No platform code.
- The Helper (`cli/src/helper.rs`): checks while it runs (the loop that
  brings apps up to date), at most about once a day, and answers three
  requests from OpenVaffel's own window: `update_status`, `update_install`,
  `updates_set`.
- `openvaffel update-apply <pid>` (`cli/src/update.rs`): a short process the
  Helper starts for Restart. It waits for the window (`pid`) to close,
  checks the staged update again from the start, and installs it.
- `platform`: swapping a folder in place on a Mac (the same `renamex_np`
  swap made apps use), starting the Windows installer detached.
- `runner/pages/manager.html`: the notice and the setting.

## The check

1. `GET https://api.github.com/repos/openvaffel/openvaffel/releases/latest`
   (GitHub's latest release that is neither a draft nor a prerelease). Its
   `tag_name` only decides whether to look further: `v0.1.1` newer than the
   running version (`CARGO_PKG_VERSION`), compared as semver.
2. The release's assets `OpenVaffel-<platform>.json` and
   `OpenVaffel-<platform>.json.minisig2` (`mac` or `windows`). A release
   without them is no update, quietly. Every asset address must be under
   `https://github.com/openvaffel/openvaffel/releases/download/`.
3. The signature is checked before the manifest is read: minisign 2's
   post-quantum SLH-DSA (SLH-DSA-SHA2-128s, via the `minisign` crate by
   minisign's author), with the public key compiled into OpenVaffel
   (`core/update-key.pub`, read by `update::public_key`). There is no
   setting or environment variable that changes the key or skips the check.
   Only SLH-DSA is accepted: an Ed25519 key or signature, or minisign's
   legacy format, is refused. A signature is about 10.5 KB; checking one
   takes well under a millisecond.
   The crate is pinned to an exact version (`=0.11.0`, new in December
   2026) and updated only by hand. It brings its signing and key code
   (scrypt and friends) along, which OpenVaffel never calls; no verify-only
   crate does SLH-DSA yet. A test checks a signature made by the minisign
   2.0.1 command line (`core/testdata/minisign-2.0.1`), so the crate and
   the tool releases are signed with can't drift apart unnoticed.
   While that file holds no key, updates are off.
4. The manifest, once trusted:

       { "product": "openvaffel", "platform": "mac", "version": "0.1.1",
         "file": "OpenVaffel-mac.zip", "size": 24000000, "sha256": "…" }

   The platform must be this one, the version newer than the running one
   (no downgrades, no prereleases) and the same as the release's tag, the
   file the expected name.
5. The file is downloaded into `updates/<version>/` (in the data folder on
   a Mac, in `%LOCALAPPDATA%\OpenVaffel` on Windows; this user's own;
   `.part` until its size and SHA-256 match the manifest), next to the
   manifest and its signature. A download with the right size but other
   bytes, or more bytes than signed, is not tried again for that manifest;
   one cut short is tried again at the next check.
6. A staged version newer than GitHub's latest release (one that was
   pulled) is removed at the check, so it's never installed.

Checking, tidying, downloading and installing each hold one lock file in
the updates folder. The download is not work the Helper waits for: if it
exits midway, the cut-off folder is removed next time.

No network, a GitHub error, or a release without update files: nothing
happens, and it's tried again in an hour. A good check waits 20 hours.
The check sends nothing about the person or their apps: a plain HTTPS
request with `User-Agent: OpenVaffel/<version>`. It can be turned off in
OpenVaffel's Settings (**Updates**, at the bottom), kept in
`<root>/updates.json` (not `settings.json`, whose presence means a model
was chosen). **Check now** beside it (`update_check`) asks at once, on or
off, and downloads as the daily check does.

## Installing

Pressing **Restart** (not while an app is being made): the window asks the
Helper (`update_install`), which starts no new work from then on, waits up
to 3 s for what it is doing, checks the staged update (signature, version,
size, hash: never a stored "checked" flag), starts `update-apply` with the
window's process id, steps aside, and answers. The window then quits.

`update-apply` waits up to a minute for the lock, checks the update again
and installs it. Whatever happens, OpenVaffel opens again: the new one, or
the old one if anything failed (on Windows, Setup opens the new one).
A failure is counted with its reason (shown on the notice); after three
for one version the notice points to the website instead of Restart. A
window that wouldn't quit isn't counted.

### Mac

`update-apply`, from the Helper inside the old OpenVaffel.app:

1. Checks the staged update again (as above) and that OpenVaffel.app can be
   replaced where it is: not on the disk image or translocated (then the
   person is told to move it to Applications), and its folder writable by
   this user with the app their own (else: get the new version from
   openvaffel.com). These are checked before downloading too.
2. Unpacks the zip with `ditto` into `.OpenVaffel.app.unpack` beside the
   app (the same volume, so the swap is one rename); it must hold exactly
   one app.
3. Checks the unpacked app: `codesign --verify --deep --strict` against a
   Developer ID requirement for team `27TN756V8D`, for the app, its Helper
   and its Runner.app; the same bundle id; `CFBundleShortVersionString`
   equal to the manifest's version. Then moves it to
   `.OpenVaffel.app.update`.
4. Waits up to 20 s for the window to close, then asks any other copy of
   it to quit.
5. Swaps the two folders in one step (`renamex_np` with `RENAME_SWAP`): at
   every moment there is a whole OpenVaffel.app at its path, old or new.
   The old one, now at `.OpenVaffel.app.update`, is removed.
6. Opens OpenVaffel again.

Any failure before the swap leaves the old app as it was and removes what
was unpacked. Leftovers from a crash are removed the next time the Helper
starts.

After the swap the existing handover does the rest: the new window finds
the running Helper's file changed (`handover::ensure`) and replaces it; the
new Helper records the new app's code hash (`own_shipped`); and its loop
brings every made app's copy of Runner.app up to date (`refresh_all`, since
`copy_key` changes with the Runner), open ones once they close. Made apps
keep working in between: their Helper path (inside OpenVaffel.app) is the
same.

### Windows

Only an install made by Setup updates: the Helper is
`%LOCALAPPDATA%\Programs\OpenVaffel\openvaffel.exe`, beside Setup's
`unins000.exe`. `update-apply` waits for the window to close, opens the
staged `OpenVaffel-Setup.exe` so no one can write to it, checks its hash
from that handle, and starts it detached:
`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL`. Setup closes the
Helper (`CloseApplications=force`), replaces the files (rolling back if it
fails), and runs `openvaffel setup`, which makes the window again, brings
the apps up to date and opens it. Setup outlives `update-apply`, so whether
it finished is seen later: if OpenVaffel is still the old version ten
minutes after Setup started, that is a failed install ("Setup didn't
finish"; Setup's own log is `setup.log` beside the download). If Setup
fails, the window doesn't open by itself: the person opens it from Start.

## Releasing

Both platforms sign their own manifest with the same minisign 2 (SLH-DSA)
key, given
as the contents of its secret key file in `OPENVAFFEL_UPDATE_KEY`.

- **Mac**: `scripts/release_mac.sh` with `OPENVAFFEL_UPDATE_KEY` set (it
  is read before the script clears `OPENVAFFEL_*` and never reaches cargo)
  zips the stapled app (`OpenVaffel-mac.zip`), writes and signs
  `OpenVaffel-mac.json`, and checks the signature with the Helper it just
  built (`openvaffel update-verify`), so a release signed with a key the
  app doesn't have can't go out. The files land in `dist/update-<version>/`;
  upload them with the dmg, `dist/v<version>/OpenVaffel-mac.dmg` (the name
  the website's download link asks for; the script prints the upload line). It makes them only for a signed release.
- **Windows**: the release workflow fails a tag whose version isn't the one
  in Cargo.toml (or the app would update to itself forever). Its `release`
  job (on Ubuntu, only for tags) writes `OpenVaffel-windows.json`, signs
  it in one step that alone sees the secret, checks it with
  `core/update-key.pub` (`minisign -V`), and uploads both. Ubuntu's
  minisign is too old for SLH-DSA, so the job installs minisign 2.0.1 from
  its author's release, pinned by its SHA-256, in a step before the one
  that sees the secret.
- Tag the Mac release with the same version: the Mac script takes it from
  Cargo.toml too.

### The key (once, by the owner)

    brew install minisign            # 2.0 or later
    minisign -G -W -p openvaffel-update.pub -s openvaffel-update.key

minisign 2 makes an SLH-DSA key by default (its public key starts `U0`;
`-E` would make an Ed25519 key, which OpenVaffel refuses).

`-W`: no password, so CI can use it. Keep `openvaffel-update.key` in a
password manager, never in the repository.

1. Copy `openvaffel-update.pub` over `core/update-key.pub` (both lines, as
   minisign wrote it), commit, and release that. Versions before it can't
   update themselves (0.1.0 has no updater); from then on every release
   needs the update files (both release paths refuse to go without them).
2. GitHub: Settings, Environments: the environment `update-signing` (the
   release job names it), with required reviewers and deployments allowed
   only from `v*` tags; in it, the secret `OPENVAFFEL_UPDATE_KEY` holding
   the whole of `openvaffel-update.key`. Not a repository secret: those
   every workflow run can read. Protect `v*` tags too (Settings, Rules).
3. On the Mac that builds releases:
   `OPENVAFFEL_UPDATE_KEY="$(cat openvaffel-update.key)" SIGN_IDENTITY=… NOTARY_PROFILE=… scripts/release_mac.sh`
   (or read it from the Keychain with `security find-generic-password -w`).

Losing the key means shipping a new one in a release people install by
hand; a leaked key means the same, plus a word on the website.

## What it guards against, and what not

- A changed download or a GitHub account or CDN serving other bytes: the
  manifest's signature and hash.
- An older, signed release served as new: the version in the signed
  manifest must be newer than the running one.
- Mac: a release signed with the update key but not built by OpenVaffel's
  developer: the Developer ID check.
- Windows: the update key is the only check. The releases aren't
  Authenticode-signed yet; once they are, `update-apply` should also check
  Setup's signature and signer (WinVerifyTrust). Until then, anyone who can
  run the `update-signing` job (push a `v*` tag past its reviewers) can
  ship code to every Windows install.
- Not: malware running as the same user (it could change the app directly),
  or a leaked update key together with the developer's signing identity.
- A GitHub that withholds releases can keep people on an older version;
  it can't give them anything not signed.
