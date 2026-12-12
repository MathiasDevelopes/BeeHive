#!/usr/bin/env bash
# Print the tag of our Wine build: a hash of everything that goes into the Dockerfile's
# wine-src stage. CI publishes that build as ghcr.io/<owner>/beehive-wine:<this>, and
# builds Wine again only when this changes.
set -euo pipefail
cd "$(dirname "$0")/.."

{
    # the pins it is built from (base image, Wine tag and commit)
    grep -E '^ARG (PYTHON_IMAGE|WINE_REPO|WINE_TAG|WINE_COMMIT)=' docker/Dockerfile | sed 's#^ARG WINE_REPO=.*#ARG WINE_REPO#'
    # the stages themselves, from the Wine header to the wine-out stage
    sed -n '/^# ---- Wine:/,/^FROM scratch AS wine-out/p' docker/Dockerfile
    cat docker/build/netenv.sh docker/natro/wine-modules.txt patches/wine/*.patch
} | sha256sum | cut -c1-16
