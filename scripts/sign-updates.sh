#!/bin/sh
# Signs and publishes the index of updates of a release: takes what the
# Release workflow built (its artifact "updates-input": the system slot and
# the store), signs it with the private key here (UPDATES_KEY, never on
# GitHub) and publishes it with scripts/publish-updates.sh.
#
# Usage: scripts/sign-updates.sh <release run id>
set -eu
RUN=${1:?usage: sign-updates.sh <release run id>}
KEY=${UPDATES_KEY:-$HOME/.justos-keys/updates.key}
URL=${UPDATES_URL:-https://raw.githubusercontent.com/justapps-it/justOS/updates}
JUSTTOOL=${JUSTTOOL:-tools/target/release/justtool}
GH=${GH:-gh}
[ -f "$KEY" ] || { echo "no key $KEY" >&2; exit 1; }
mkdir -p build/tmp
T=$(mktemp -d build/tmp/sign-updates.XXXXXX)
trap 'rm -rf "$T"' EXIT
"$GH" run download "$RUN" -R justapps-it/justOS -n updates-input -D "$T"
tar -C "$T" -xf "$T/updates-input.tar"
SLOT=$(ls "$T"/justos-*.slot)
VERSION=$(basename "$SLOT" .slot | sed 's/^justos-//')
rm -rf build/updates
"$JUSTTOOL" updates "$T/live-root/store" build/updates --key "$KEY" --base-url "$URL" --system "$VERSION" --slot "$SLOT"
scripts/publish-updates.sh build/updates
