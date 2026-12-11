# shellcheck shell=sh
# Sourced at the start of RUN steps that download things.
#
# Normal builds need nothing from this file except `curl_or_python`. It only
# changes behaviour when the build is behind a TLS-intercepting proxy and
# `just build` mounted that proxy's CA as the `build_ca` secret: then apt, pip
# and urllib are pointed at it for this RUN step only. Nothing is written into
# the image, and the CA is never trusted by anything that runs later.

BEEHIVE_BUILD_CA=/run/secrets/build_ca

if [ -s "$BEEHIVE_BUILD_CA" ]; then
    # apt downloads as the unprivileged _apt user, which can't read the 0400 secret mount
    install -m 0644 "$BEEHIVE_BUILD_CA" /tmp/beehive-build-ca.pem
    BEEHIVE_BUILD_CA=/tmp/beehive-build-ca.pem
    export SSL_CERT_FILE="$BEEHIVE_BUILD_CA"
    export PIP_CERT="$BEEHIVE_BUILD_CA"
    export REQUESTS_CA_BUNDLE="$BEEHIVE_BUILD_CA"
    export CURL_CA_BUNDLE="$BEEHIVE_BUILD_CA"
    export CARGO_HTTP_CAINFO="$BEEHIVE_BUILD_CA"
    # Such proxies usually only tunnel HTTPS, so fetch Debian over HTTPS too.
    # (apt still verifies every package against the signed Release files.)
    if [ -f /etc/apt/sources.list.d/debian.sources ]; then
        sed -i 's#http://deb.debian.org#https://deb.debian.org#g' /etc/apt/sources.list.d/debian.sources
    fi
    printf 'Acquire::https::CAInfo "%s";\n' "$BEEHIVE_BUILD_CA" > /etc/apt/apt.conf.d/99beehive-build-ca
    trap 'rm -f /etc/apt/apt.conf.d/99beehive-build-ca /tmp/beehive-build-ca.pem; sed -i "s#https://deb.debian.org#http://deb.debian.org#g" /etc/apt/sources.list.d/debian.sources 2>/dev/null || true' EXIT
fi

# Download $1 to $2 without needing curl in the image.
curl_or_python() {
    python3 - "$1" "$2" <<'PY'
import sys, urllib.request
url, dest = sys.argv[1], sys.argv[2]
if not url.startswith("https://"):
    sys.exit(f"refusing non-HTTPS download: {url}")
with urllib.request.urlopen(url, timeout=60) as r, open(dest, "wb") as f:
    f.write(r.read())
PY
}
