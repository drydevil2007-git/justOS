#!/usr/bin/env bash
# Runs LiveTest (the phone's Link and Protocol code on the desktop JDK)
# against a real justOS: a VM with port 47801 forwarded, e.g.
#   -nic user,hostfwd=tcp:127.0.0.1:57801-:47801
# Usage: run-live.sh <host> <port> <file the pairing code is written to> <file to send> [seconds to wait for a file from the computer]
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
app="$(dirname "$(dirname "$here")")"
json="${JSON_JAR:-$(find ~/.gradle ~/.m2 -name 'json-2*.jar' 2>/dev/null | head -1)}"
out="$app/build/live"
rm -rf "$out" && mkdir -p "$out"
javac --release 17 -cp "$json" -d "$out" "$app/src/dev/justos/connect/Protocol.java" "$app/src/dev/justos/connect/Link.java" "$here/LiveTest.java"
java -cp "$out:$json" dev.justos.connect.LiveTest "$@"
