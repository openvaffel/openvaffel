#!/bin/bash
# Behaviour checks of OpenVaffel's main window page (runner/pages/manager.html),
# in WebKit, headless: runner/pages/tests/ has the stand-in Helper, the runner
# and the checks; tools/pagecheck/ loads the page once per check. macOS only.
#
#   scripts/page-checks.sh                 # all of them, as CI runs them
#   scripts/page-checks.sh --only signin/  # the checks whose name has this
#   scripts/page-checks.sh --verbose       # every check, passed or not
#
# The page it built stays in target/pagecheck/manager.html: open it in Safari
# with #<check name> (e.g. #build/the Build button builds too) to watch one.
set -euo pipefail
cd "$(dirname "$0")/.."
if [ "$(uname)" != Darwin ]; then echo "The page checks need macOS (they run in WebKit)." >&2; exit 2; fi
mkdir -p target/pagecheck
xcrun swiftc -O tools/pagecheck/pagecheck.swift -o target/pagecheck/pagecheck
exec target/pagecheck/pagecheck "$PWD" "$@"
