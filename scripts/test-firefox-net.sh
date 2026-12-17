#!/bin/sh
# End-to-end Firefox networking over the Linux socket ABI in QEMU.
# The HTTPS page and stylesheet are served locally by this machine. The
# sslip.io name encodes QEMU's host address (10.0.2.2), so the guest must
# resolve it through QEMU's DHCP-provided DNS server before it can connect.
# DNS therefore needs outbound Internet access; the page itself does not.
#
# Usage: scripts/test-firefox-net.sh <Firefox-capable image>
#        (VERBOSE=1 prints the complete serial log)
set -eu
IMAGE=$(realpath "${1:?usage: test-firefox-net.sh <image>}")
HERE=$(cd "$(dirname "$0")" && pwd)
JUSTTOOL=${JUSTTOOL:-$HERE/../tools/target/release/justtool}
HOST=10.0.2.2
NAME=10-0-2-2.sslip.io
WORK=$(mktemp -d)
SERVER_PID=
cleanup() {
    if [ -n "$SERVER_PID" ]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT HUP INT TERM

[ -x "$JUSTTOOL" ] || { echo "  missing justtool: $JUSTTOOL" >&2; exit 2; }
cp --sparse=always "$IMAGE" "$WORK/justos.img"

# Fail early if the wildcard DNS service cannot map the guest's host address.
python3 - "$NAME" "$HOST" <<'PY'
import socket, sys
name, wanted = sys.argv[1:]
try:
    found = sorted({r[4][0] for r in socket.getaddrinfo(name, None, socket.AF_INET)})
except OSError as e:
    sys.exit(f"  DNS preflight failed for {name}: {e}")
if wanted not in found:
    sys.exit(f"  DNS preflight failed: {name} resolved to {', '.join(found)}, expected {wanted}")
PY

# A private CA lets Firefox exercise normal TLS validation without reaching
# an external HTTPS site. Firefox's managed policy imports it into a fresh profile.
openssl ecparam -name prime256v1 -genkey -noout -out "$WORK/ca.key"
openssl req -x509 -new -key "$WORK/ca.key" -days 2 \
    -subj "/CN=justOS Firefox Test CA" \
    -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -out "$WORK/ca.pem" 2>/dev/null
openssl ecparam -name prime256v1 -genkey -noout -out "$WORK/server.key"
openssl req -new -key "$WORK/server.key" -subj "/CN=$NAME" -out "$WORK/server.csr" 2>/dev/null
cat > "$WORK/server.ext" <<EOF
subjectAltName=DNS:$NAME
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=serverAuth
EOF
openssl x509 -req -in "$WORK/server.csr" -CA "$WORK/ca.pem" -CAkey "$WORK/ca.key" \
    -CAcreateserial -days 2 -extfile "$WORK/server.ext" -out "$WORK/server.pem" 2>/dev/null

cat > "$WORK/policies.json" <<'EOF'
{
  "policies": {
    "DefaultDownloadDirectory": "/home/Scaricati",
    "DisableAppUpdate": true,
    "DisableTelemetry": true,
    "DNSOverHTTPS": {"Enabled": false, "Locked": true},
    "Certificates": {
      "Install": ["/usr/share/firefox-esr/distribution/justos-firefox-test-ca.pem"]
    }
  }
}
EOF
"$JUSTTOOL" fs "$WORK/justos.img" put "$WORK/ca.pem" \
    /usr/share/firefox-esr/distribution/justos-firefox-test-ca.pem >/dev/null
"$JUSTTOOL" fs "$WORK/justos.img" put "$WORK/policies.json" \
    /usr/share/firefox-esr/distribution/policies.json >/dev/null

# Serve exactly one HTML document and a second, same-origin stylesheet. The
# access log checks both HTTPS requests, and a solid color in the screenshot
# proves that Firefox applied the stylesheet.
cat > "$WORK/server.py" <<'PY'
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import ssl, sys

cert, key, port_file, access_log = sys.argv[1:]
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/index.html":
            status, content_type = 200, "text/html; charset=utf-8"
            body = ("<!doctype html><meta charset=utf-8>"
                    "<link rel=stylesheet href=/secondary.css>"
                    "<main><div id=marker>Firefox HTTPS smoke test</div></main>").encode()
        elif path == "/secondary.css":
            status, content_type = 200, "text/css; charset=utf-8"
            body = b"#marker { width: 120px; height: 96px; background-color: #123456; }\n"
        else:
            status, content_type, body = 404, "text/plain", b"not found\n"
        with open(access_log, "a", encoding="utf-8") as log:
            log.write(f"GET {path} {status}\n")
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *_):
        pass

server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(cert, key)
server.socket = context.wrap_socket(server.socket, server_side=True)
Path(port_file).write_text(str(server.server_address[1]), encoding="ascii")
server.serve_forever()
PY
python3 "$WORK/server.py" "$WORK/server.pem" "$WORK/server.key" \
    "$WORK/port" "$WORK/https.log" > "$WORK/server.out" 2>&1 &
SERVER_PID=$!
tries=0
while [ ! -s "$WORK/port" ]; do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        cat "$WORK/server.out" >&2
        echo "  HTTPS fixture failed to start" >&2
        exit 2
    fi
    tries=$((tries + 1))
    [ "$tries" -lt 50 ] || { echo "  HTTPS fixture did not start" >&2; exit 2; }
    sleep 0.1
done
PORT=$(cat "$WORK/port")

# Reuse the standard first-boot setup, then launch the actual packaged Firefox
# desktop program. QEMU user networking supplies DHCP and its DNS forwarder.
sed '/^shot desk$/d' "$HERE/gui/setup.steps" > "$WORK/steps.txt"
cat >> "$WORK/steps.txt" <<EOF
wait 4
serial cd sys:/usr/bin
wait 1
serial ./firefox-esr --no-remote --new-instance https://$NAME:$PORT/index.html
until 120 justwl: window "Mozilla Firefox"
wait 45
find 123456
EOF

if MEMORY=${MEMORY:-2G} SCREEN=${SCREEN:-1024x768} QEMU_OPTS="${QEMU_OPTS:-}" \
    python3 "$HERE/gui-shots.py" "$WORK/justos.img" "$WORK/steps.txt" "$WORK/shots" \
    -smp 2 -netdev user,id=net0,ipv6=off -device e1000,netdev=net0 > "$WORK/qemu.out" 2>&1; then
    GUI_STATUS=0
else
    GUI_STATUS=$?
fi

FAILED=0
LOG="$WORK/shots/serial.log"
if [ "$GUI_STATUS" -ne 0 ]; then
    echo "  QEMU GUI test exited with status $GUI_STATUS"
    FAILED=1
fi
if ! grep -Fq 'find 123456 at' "$WORK/qemu.out" 2>/dev/null; then
    echo '  missing: CSS marker color #123456 rendered on screen'
    FAILED=1
fi
if ! grep -Fq 'GET /index.html 200' "$WORK/https.log" 2>/dev/null; then
    echo '  missing: successful HTTPS request for /index.html (DNS, TLS, or Firefox launch failed)'
    FAILED=1
fi
if ! grep -Fq 'GET /secondary.css 200' "$WORK/https.log" 2>/dev/null; then
    echo '  missing: successful HTTPS request for /secondary.css'
    FAILED=1
fi
if [ "$FAILED" -ne 0 ] || [ "${VERBOSE:-0}" = 1 ]; then
    [ ! -f "$WORK/qemu.out" ] || cat "$WORK/qemu.out"
    [ ! -f "$LOG" ] || cat "$LOG"
    [ ! -f "$WORK/https.log" ] || cat "$WORK/https.log"
fi
[ "$FAILED" -eq 0 ] || exit 1
echo "  ok    firefox-net (DNS $NAME -> $HOST, trusted HTTPS, Firefox/Linux ABI, rendered secondary CSS)"
