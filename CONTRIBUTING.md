# Contributing

Thanks for looking. OpenVaffel is small on purpose; changes that keep it that way
are the easiest to take.

## Building

    ./install.sh          # build everything and install OpenVaffel in ~/Applications

To work without touching your own apps, give the build a separate setup:

    OPENVAFFEL_ROOT=/tmp/oa OPENVAFFEL_INSTALL_DIR=/tmp/oa/apps OPENVAFFEL_ID_PREFIX=com.openvaffel.dev. \
      target/release/openvaffel setup

## Before a pull request

    cargo fmt --all
    cargo clippy --all-targets -- -D warnings
    cargo test
    scripts/page-checks.sh

CI runs the same four on macOS.

`scripts/page-checks.sh` checks how OpenVaffel's own window behaves
(`runner/pages/manager.html`): it loads the page unchanged in WebKit, headless,
with a stand-in for the Helper (`runner/pages/tests/stub.js`, which answers each
`op` the way `cli/src/helper.rs` does), once per check in
`runner/pages/tests/checks/`, and fails if any check does. It needs macOS and
Xcode's command line tools; `--only <name>` runs some, `--verbose` lists all.
A change to the window comes with checks for it; a new Helper request needs
its fields in `stub.js` too.

## Where things are

- The builder's instructions: `core/prompts/builder.md`.
- What an app's page can call: `runner/src/api.rs` and `runner/src/powers/`.
- What the Helper accepts: the `Request` enum in `cli/src/helper.rs`.

Anything that widens what an app may do (a new power, a new Helper request)
needs a note in SECURITY.md in the same pull request.
