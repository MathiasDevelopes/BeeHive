# syntax=docker/dockerfile:1.10
#
# Test image: BeeHive + Natro Macro under headless, patched Wine. Not the product
# image: nothing in the hub knows about Natro yet. See docs/natro.md.
#
#   just natro-build              builds beehive:dev first if needed, then this as beehive:natro
#   BEEHIVE_IMAGE=beehive:natro just up
#   docker compose exec -it beehive natro-test check <account>
#
# Pinned like the main image: base by digest, Wine and Natro by commit, our changes as patches.

ARG BASE_IMAGE=beehive:dev
ARG BUILD_IMAGE=mirror.gcr.io/library/python:3.12-slim-trixie@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016
# Wine from WineHQ's own git, by release tag, checked against the tag's commit before anything is built.
ARG WINE_REPO=https://gitlab.winehq.org/wine/wine.git
ARG WINE_TAG=wine-11.23
ARG WINE_COMMIT=6a4bd25bb98dd0a840bef4a5ee8e8f4e07f3a987
ARG NATRO_REPO=https://github.com/NatroTeam/NatroMacro.git
ARG NATRO_COMMIT=094f9c7b97e27f05e23f04beebecb7396bff5fd9

# ---- Wine: only what Natro needs (no display, GL, Vulkan, sound, media; see wine-modules.txt)
FROM ${BUILD_IMAGE} AS wine
ARG WINE_REPO
ARG WINE_TAG
ARG WINE_COMMIT
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update && apt-get install -y --no-install-recommends \
      git ca-certificates gcc libc6-dev make flex bison pkg-config \
      gcc-mingw-w64-i686 gcc-mingw-w64-x86-64 libfreetype-dev libgnutls28-dev
ADD --keep-git-dir=true ${WINE_REPO}#${WINE_TAG} /src/wine
COPY patches/wine/ /src/patches/
COPY docker/natro/wine-modules.txt /src/wine-modules.txt
WORKDIR /src/wine
RUN commit=$(git rev-parse HEAD^{commit}) \
 && { [ "$commit" = "${WINE_COMMIT}" ] || { echo "${WINE_TAG} is $commit, not the pinned ${WINE_COMMIT}" >&2; exit 1; }; } \
 && rm -rf .git \
 && for p in /src/patches/*.patch; do \
      echo "applying $(basename "$p")"; \
      git apply --whitespace=nowarn "$p" || { echo "patch $(basename "$p") does not apply to ${WINE_COMMIT}" >&2; exit 1; }; \
    done
WORKDIR /src/build
# Only the ~150 modules in wine-modules.txt are built; every other dll, program and library is
# disabled. New WoW64: 32-bit Windows programs (Natro is 32-bit AutoHotkey) need no 32-bit Linux libraries.
RUN keep=$(grep -v '^#' /src/wine-modules.txt | tr -s ' ' '\n' | grep . | sort -u) \
 && disable=$(for d in ../wine/dlls/* ../wine/programs/* ../wine/libs/*; do \
      n=$(basename "$d"); \
      case "$n" in *16|*.vxd|c++|c++abi) continue ;; esac; \
      grep -qxF "$n" <<<"$keep" || echo "--disable-$n"; \
    done) \
 && ../wine/configure --prefix=/opt/wine --enable-archs=i386,x86_64 --disable-tests --disable-win16 \
      --without-x --without-wayland --without-vulkan --without-opengl --without-pulse --without-alsa \
      --without-oss --without-gstreamer --without-cups --without-sane --without-v4l2 --without-usb \
      --without-pcap --without-dbus --without-sdl --without-capi --without-krb5 --without-netapi \
      --without-gphoto --without-udev --without-xinerama \
      $disable \
 && make -j"$(nproc)" \
 && make install-lib DESTDIR=/out \
 && find /out -type f \( -name '*.so' -o -name '*.dll' -o -name '*.exe' -o -name '*.drv' -o -name '*.sys' \) \
      -exec strip --strip-debug {} + 2>/dev/null; \
    rm -rf /out/opt/wine/share/man /out/opt/wine/include

# ---- Natro at its pin + patches/natro, and our bridge
FROM wine AS natro
ARG NATRO_REPO
ARG NATRO_COMMIT
# with .git: Natro checks .ahk files out as CRLF (.gitattributes), and git apply needs that to match our LF patches
ADD --keep-git-dir=true ${NATRO_REPO}#${NATRO_COMMIT} /src/natro
COPY patches/natro/ /src/natro-patches/
COPY docker/natro/beehive-natro.c /src/bridge/
WORKDIR /src/natro
RUN for p in /src/natro-patches/*.patch; do \
      echo "applying $(basename "$p")"; \
      git apply --whitespace=nowarn "$p" || { echo "patch $(basename "$p") does not apply to ${NATRO_COMMIT}" >&2; exit 1; }; \
    done \
 && rm -rf .git START.bat submacros/update.bat \
 && mkdir -p /out/bin \
 && i686-w64-mingw32-gcc -municode -mwindows -O2 -s -Wall -o /out/bin/beehive-natro.exe /src/bridge/beehive-natro.c -luser32 \
 && cp /out/bin/beehive-natro.exe /out/bin/RobloxPlayerBeta.exe

FROM ${BASE_IMAGE}
USER root
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update && apt-get install -y --no-install-recommends libfreetype6 libgnutls30t64
COPY --from=wine /out/opt/wine /opt/wine
COPY --from=natro /src/natro /opt/natro/app
COPY --from=natro /out/bin/ /opt/natro/bin/
COPY docker/natro/check.ahk /opt/natro/bin/check.ahk
COPY --chmod=0755 docker/natro/natro-test /usr/local/bin/natro-test
RUN chmod -R a+rX,go-w /opt/wine /opt/natro
USER bee
