# syntax=docker/dockerfile:1.10
# check=skip=SecretsUsedInArgOrEnv
# (CORDIAL_SECRET_STORE only names where Cordial keeps the session. It is not a secret.)
#
# BeeHive: one image, one container, every account.
#
#   hub        beehive (hub/, Rust): dashboard, accounts, Roblox builds  /usr/local/bin/beehive
#   Roblox     Cordial (the Android client, native), from its verified release
#              .deb, with cordial-run rebuilt from the same tag + patches/cordial
#   builds     beehive-fetch (fetch/): Cordial's own updater, no GUI
#   macros     one per account, chosen in the dashboard:
#              Fuzzy Macro at a pinned commit + patches/fuzzy, in its own
#              Python environment (docker/macro/requirements*.txt)      /opt/fuzzy/app
#              Natro Macro at a pinned commit + patches/natro, with our bridge
#              (docker/natro/beehive-natro.c)                           /opt/natro
#   Wine       for Natro only: WineHQ's release by tag + patches/wine, built with
#              only the modules Natro needs (docker/natro/wine-modules.txt), no display /opt/wine
#   desktop    sway (headless Wayland) per account, wayvnc for the live screen
#
# Nothing here is Roblox code: the hub downloads the Roblox build into /data
# after checking Roblox's own signing certificate.
#
# Everything is pinned: base images by digest, git sources by commit, Cordial's
# .deb by SHA-256 and its keyless Sigstore signature, Python packages by version,
# Rust crates by Cargo.lock, the UI's npm tarball by sha512.

ARG PYTHON_IMAGE=mirror.gcr.io/library/python:3.12-slim-trixie@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016
ARG RUST_IMAGE=mirror.gcr.io/library/rust:1.100-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578
ARG COSIGN_IMAGE=ghcr.io/sigstore/cosign/cosign:v3.1.6@sha256:7d08ec40d6f6fd9ced81a498c367ee6d4dd90d73218f58a791f78661bdbef769
# Bump these together (`just cordial-bump <version> <sha256> <commit>`); amd64 only.
# fetch/Cargo.toml pins cordial-update to the same commit.
ARG CORDIAL_VERSION=0.34.2
ARG CORDIAL_DEB_SHA256=8272a6bff0ca991e66284e9961528543fad9f9a8e4179058f5d1e4841646f705
ARG CORDIAL_RELEASES=https://github.com/luohoa97/cordial/releases/download
ARG CORDIAL_SRC_REPO=https://github.com/luohoa97/cordial.git
ARG CORDIAL_SRC_COMMIT=521f327460e8edbd49de2cb755f2b0e58eede1e3
ARG FUZZY_REPO=https://github.com/Fuzzy-Team/Fuzzy-Macro.git
ARG FUZZY_COMMIT=7174c8cc7cdaad04eab6901a7e3465bd8d561241
ARG NATRO_REPO=https://github.com/NatroTeam/NatroMacro.git
ARG NATRO_COMMIT=094f9c7b97e27f05e23f04beebecb7396bff5fd9
# Wine from WineHQ's own git, by release tag, checked against the tag's commit before anything is built.
ARG WINE_REPO=https://gitlab.winehq.org/wine/wine.git
ARG WINE_TAG=wine-11.23
ARG WINE_COMMIT=6a4bd25bb98dd0a840bef4a5ee8e8f4e07f3a987
# Where /opt/wine comes from: the wine-out stage below (built here, ~20 min on 2 CPUs), or
# CI's own earlier build of exactly the same inputs, ghcr.io/<owner>/beehive-wine:<scripts/wine-key.sh>.
ARG WINE_IMAGE=wine-out
# noVNC v1.7.0, for the live screen
ARG NOVNC_REPO=https://github.com/novnc/noVNC.git
ARG NOVNC_COMMIT=63107bd06d9e1f6136ff21aeda8cd62cbf0d433e
# wayvnc v0.10.2 with neatvnc v1.0.4 and aml v1.0.0, built without H.264 (see the vnc stage)
ARG WAYVNC_REPO=https://github.com/any1/wayvnc.git
ARG WAYVNC_COMMIT=bb837459c75fd3c267d48af170ac7ed2566f67e5
ARG NEATVNC_REPO=https://github.com/any1/neatvnc.git
ARG NEATVNC_COMMIT=ffce32d6d04e702d5d8055e28e038c7f68a0caf4
ARG AML_REPO=https://github.com/any1/aml.git
ARG AML_COMMIT=685035c9830aa89df02a43df89b644690bd885f5
# Preact + hooks + htm in one ES module (htm/preact/standalone)
ARG HTM_VERSION=3.1.1
ARG HTM_SHA512=983Vyg8NwUE7JkZ6NmOqpCZ+sh1bKv2iYTlUkzlWmA5JD2acKoxd4KVxbMmxX/85mtfdnDmTFoNKcg5DGAvxNQ==

FROM ${COSIGN_IMAGE} AS cosign

# ---- Cordial's release package, downloaded and verified ---------------------
FROM ${PYTHON_IMAGE} AS cordial-deb
ARG CORDIAL_VERSION
ARG CORDIAL_DEB_SHA256
ARG CORDIAL_RELEASES
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
COPY --from=cosign /ko-app/cosign /usr/local/bin/cosign
ADD --checksum=sha256:${CORDIAL_DEB_SHA256} ${CORDIAL_RELEASES}/v${CORDIAL_VERSION}/cordial_${CORDIAL_VERSION}-1_amd64.deb /deb/cordial.deb
ADD ${CORDIAL_RELEASES}/v${CORDIAL_VERSION}/cordial_${CORDIAL_VERSION}-1_amd64.deb.cosign.bundle /deb/cordial.deb.cosign.bundle
# Keyless: the file came out of luohoa97/cordial's own release workflows at a version tag.
RUN --mount=type=secret,id=build_ca,required=false \
    . /usr/local/lib/beehive/netenv.sh \
 && cosign verify-blob \
      --bundle /deb/cordial.deb.cosign.bundle \
      --certificate-identity-regexp '^https://github\.com/luohoa97/cordial/\.github/workflows/(release|attach-to-release)\.yml@refs/tags/v[0-9]' \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com \
      /deb/cordial.deb

# ---- Rust: patched cordial-run, our helpers (fetch/) and the hub (hub/) ------
# Three stages, so that each one rebuilds only when its own source changes, and
# the hub (which changes most) needs no system libraries at all.
FROM ${RUST_IMAGE} AS cordial-run
ARG CORDIAL_SRC_REPO
ARG CORDIAL_SRC_COMMIT
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
# cordial-run is built without Cordial's `webview` feature, so no WebKit headers
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      git ca-certificates build-essential clang lld cmake pkg-config \
      libssl-dev zlib1g-dev libglib2.0-dev \
      libgtk-4-dev libadwaita-1-dev \
      libpipewire-0.3-dev libpulse-dev libasound2-dev \
      libwayland-dev libvulkan-dev libxkbcommon-dev libdbus-1-dev
# BuildKit fetches the exact commit and its submodules (bionic linker, libjnivm)
ADD ${CORDIAL_SRC_REPO}#${CORDIAL_SRC_COMMIT} /src/cordial
COPY patches/cordial/ /src/patches/
WORKDIR /src/cordial
RUN for p in /src/patches/*.patch; do \
      echo "applying $(basename "$p")"; \
      git apply --whitespace=nowarn --verbose "$p" || { echo "patch $(basename "$p") does not apply to ${CORDIAL_SRC_COMMIT}" >&2; exit 1; }; \
    done
# Cordial's release profile asks for full debug info, which we strip anyway: not
# generating it makes the same binary in less time and a tenth of the disk.
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/cordial/target \
    . /usr/local/lib/beehive/netenv.sh \
 && CARGO_PROFILE_RELEASE_DEBUG=false cargo build --release --locked -p cordial-runtime --bin cordial-run \
 && install -D -m 0755 target/release/cordial-run /out/cordial-run \
 && strip --strip-debug /out/cordial-run

FROM ${RUST_IMAGE} AS helpers
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update \
 && apt-get install -y --no-install-recommends pkg-config libwayland-dev libxkbcommon-dev
COPY fetch/ /src/fetch/
WORKDIR /src/fetch
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/fetch/target \
    . /usr/local/lib/beehive/netenv.sh \
 && cargo build --release --locked \
 && install -D -m 0755 target/release/beehive-fetch /out/beehive-fetch \
 && install -D -m 0755 target/release/beehive-seat /out/beehive-seat \
 && install -D -m 0755 target/release/beehive-capture /out/beehive-capture

# the hub: plain Rust crates only
FROM ${RUST_IMAGE} AS hub
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
COPY hub/Cargo.toml hub/Cargo.lock /src/hub/
COPY hub/src/ /src/hub/src/
WORKDIR /src/hub
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/hub/target \
    . /usr/local/lib/beehive/netenv.sh \
 && cargo build --release --locked \
 && install -D -m 0755 target/release/beehive /out/beehive

# ---- the macro's source: upstream at a pinned commit, with our patches ------
FROM ${PYTHON_IMAGE} AS fuzzy-src
ARG FUZZY_REPO
ARG FUZZY_COMMIT
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update && apt-get install -y --no-install-recommends git ca-certificates
ADD --keep-git-dir=false ${FUZZY_REPO}#${FUZZY_COMMIT} /src/fuzzy
COPY patches/fuzzy/ /src/patches/
WORKDIR /src/fuzzy
RUN for p in /src/patches/*.patch; do \
      echo "applying $(basename "$p")"; \
      git apply --whitespace=nowarn --verbose "$p" || { echo "patch $(basename "$p") does not apply to ${FUZZY_COMMIT}" >&2; exit 1; }; \
    done \
 # drop what can't run here: macOS/Windows binaries and launchers
 && find src/modules/bitmap_matcher -name 'bitmap_matcher_py*' -delete \
 && rm -f *.bat *.command \
 && echo "${FUZZY_COMMIT}+$(cat /src/patches/*.patch | sha256sum | cut -c1-12)" > .beehive-build

# ---- Wine: only what Natro needs (no display, GL, Vulkan, sound, media; see wine-modules.txt)
# (the natro stage compiles our bridge with the same MinGW, so it starts from wine-tools too)
FROM ${PYTHON_IMAGE} AS wine-tools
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

FROM wine-tools AS wine-src
ARG WINE_REPO
ARG WINE_TAG
ARG WINE_COMMIT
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
# No debug info (it is stripped anyway) and a quiet make: a CI runner ran out of breath on both.
RUN keep=$(grep -v '^#' /src/wine-modules.txt | tr -s ' ' '\n' | grep . | sort -u) \
 && disable=$(for d in ../wine/dlls/* ../wine/programs/* ../wine/libs/*; do \
      n=$(basename "$d"); \
      case "$n" in *16|*.vxd|c++|c++abi) continue ;; esac; \
      grep -qxF "$n" <<<"$keep" || echo "--disable-$n"; \
    done) \
 && ../wine/configure --prefix=/opt/wine CFLAGS=-O2 CROSSCFLAGS=-O2 --enable-archs=i386,x86_64 --disable-tests --disable-win16 \
      --without-x --without-wayland --without-vulkan --without-opengl --without-pulse --without-alsa \
      --without-oss --without-gstreamer --without-cups --without-sane --without-v4l2 --without-usb \
      --without-pcap --without-dbus --without-sdl --without-capi --without-krb5 --without-netapi \
      --without-gphoto --without-udev --without-xinerama \
      $disable \
 && make -s -j"$(nproc)" \
 && make install-lib DESTDIR=/out \
 && find /out -type f \( -name '*.so' -o -name '*.dll' -o -name '*.exe' -o -name '*.drv' -o -name '*.sys' \) \
      -exec strip --strip-debug {} + 2>/dev/null; \
    rm -rf /out/opt/wine/share/man /out/opt/wine/include

# Wine alone, as CI publishes it (beehive-wine); everything in this file before here
# that wine-src uses is hashed into its tag by scripts/wine-key.sh
FROM scratch AS wine-out
COPY --from=wine-src /out/opt/wine /out/opt/wine

FROM ${WINE_IMAGE} AS wine

# ---- Natro Macro at its pin + patches/natro, and our bridge (beehive-natro.exe) -
FROM wine-tools AS natro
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
 && echo "${NATRO_COMMIT}+$(cat /src/natro-patches/*.patch | sha256sum | cut -c1-12)" > .beehive-build \
 # one program, two names: the hub links it into each account's Wine as beehive-natro.exe and RobloxPlayerBeta.exe
 && mkdir -p /out/bin \
 && i686-w64-mingw32-gcc -municode -mwindows -O2 -s -Wall -o /out/bin/beehive-natro.exe /src/bridge/beehive-natro.c -luser32

# ---- the macro's Python environment ----------------------------------------
# Every package with C code comes as a wheel; the two that don't (eel and its
# bottle-websocket) are plain Python, so no compiler: only strip, for the trim below.
FROM ${PYTHON_IMAGE} AS venv
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update && apt-get install -y --no-install-recommends binutils
COPY docker/macro/requirements.txt docker/macro/requirements-nodeps.txt /tmp/
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/root/.cache/pip \
    . /usr/local/lib/beehive/netenv.sh \
 && python -m venv /opt/beehive/venv \
 && /opt/beehive/venv/bin/pip install --no-compile --prefer-binary -r /tmp/requirements.txt \
 && /opt/beehive/venv/bin/pip install --no-compile --no-deps -r /tmp/requirements-nodeps.txt \
 && /opt/beehive/venv/bin/python -c "import aiohttp, cv2, numpy, eel, rapidocr_onnxruntime, onnxruntime; print('venv ok')" \
 && find /opt -name '__pycache__' -prune -exec rm -rf {} +
# Trim what nothing runs here: pip (the image is read-only), the libraries' own
# test suites, and the debug info in modules compiled above. The bundled *.libs
# are left alone (stripping a library that auditwheel patched can break it).
RUN site=/opt/beehive/venv/lib/python3.12/site-packages \
 && /opt/beehive/venv/bin/pip uninstall -y -q pip \
 && find "$site" -type d -name tests -prune -exec rm -rf {} + \
 && find "$site" -name '*.so*' -type f -not -path '*.libs/*' -exec strip --strip-debug {} + \
 && /opt/beehive/venv/bin/python -c "import aiohttp, cv2, numpy, eel, gevent, rapidocr_onnxruntime, onnxruntime, shapely, pyclipper; print('venv ok')" \
 && find /opt -name '__pycache__' -prune -exec rm -rf {} +

# ---- wayvnc for the live screen, without H.264 ------------------------------
# Debian's neatvnc is built with its H.264 encoder, which links ffmpeg's codecs and
# filters (and through them speech synthesis, DVD and Blu-ray libraries): 75 MB the
# live screen never uses. Build wayvnc with neatvnc and aml as subprojects, H.264 off.
FROM ${PYTHON_IMAGE} AS vnc
ARG WAYVNC_REPO
ARG WAYVNC_COMMIT
ARG NEATVNC_REPO
ARG NEATVNC_COMMIT
ARG AML_REPO
ARG AML_COMMIT
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      gcc libc6-dev meson ninja-build pkg-config wayland-protocols libwayland-bin \
      libwayland-dev libxkbcommon-dev libpixman-1-dev libdrm-dev libgbm-dev \
      libjansson-dev libpam0g-dev libgnutls28-dev nettle-dev libgmp-dev \
      libturbojpeg0-dev zlib1g-dev
ADD --keep-git-dir=false ${WAYVNC_REPO}#${WAYVNC_COMMIT} /src/wayvnc
ADD --keep-git-dir=false ${NEATVNC_REPO}#${NEATVNC_COMMIT} /src/wayvnc/subprojects/neatvnc
ADD --keep-git-dir=false ${AML_REPO}#${AML_COMMIT} /src/wayvnc/subprojects/aml
WORKDIR /src/wayvnc
RUN meson setup build --buildtype=release --prefix=/usr --libdir=lib/x86_64-linux-gnu \
      -Dneatvnc:h264=disabled -Dneatvnc:examples=false -Dneatvnc:benchmarks=false -Dneatvnc:tests=false \
      -Dman-pages=disabled -Dtests=false \
 && meson install -C build --destdir /out/root --strip \
 && rm -rf /out/root/usr/include /out/root/usr/lib/x86_64-linux-gnu/pkgconfig /out/root/usr/share \
 && ! LD_LIBRARY_PATH=/out/root/usr/lib/x86_64-linux-gnu ldd /out/root/usr/bin/wayvnc | grep -E 'libav|not found'

# ---- the UI's vendored files: noVNC and Preact + htm --------------------------
FROM ${PYTHON_IMAGE} AS web
ARG NOVNC_REPO
ARG NOVNC_COMMIT
ARG HTM_VERSION
ARG HTM_SHA512
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
ADD --keep-git-dir=false ${NOVNC_REPO}#${NOVNC_COMMIT} /novnc
RUN --mount=type=secret,id=build_ca,required=false \
    . /usr/local/lib/beehive/netenv.sh \
 && mkdir -p /out/novnc /out/vendor \
 && cp -r /novnc/core /novnc/vendor /novnc/LICENSE.txt /out/novnc/ \
 && curl_or_python "https://registry.npmjs.org/htm/-/htm-${HTM_VERSION}.tgz" /tmp/htm.tgz \
 && python3 -c "import base64,hashlib,sys; d=hashlib.sha512(open('/tmp/htm.tgz','rb').read()).digest(); sys.exit(0 if base64.b64encode(d).decode()==sys.argv[1] else 'htm tarball checksum mismatch')" "${HTM_SHA512}" \
 && mkdir -p /tmp/htm && tar -xzf /tmp/htm.tgz -C /tmp/htm \
 && cp /tmp/htm/package/preact/standalone.module.js /out/vendor/preact-htm.js \
 && cp /tmp/htm/package/LICENSE /out/vendor/preact-htm.LICENSE

# ---- the image ----------------------------------------------------------------
FROM ${PYTHON_IMAGE} AS beehive
ARG CORDIAL_VERSION
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
COPY docker/build/netenv.sh /usr/local/lib/beehive/netenv.sh
RUN --mount=type=secret,id=build_ca,required=false \
    --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    --mount=type=bind,from=cordial-deb,source=/deb/cordial.deb,target=/tmp/cordial.deb \
    . /usr/local/lib/beehive/netenv.sh \
 && rm -f /etc/apt/apt.conf.d/docker-clean \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      # the verified Cordial package; its dependencies come from Debian
      /tmp/cordial.deb \
      # rendering: Vulkan via lavapipe (software) or the host GPU when /dev/dri is passed in
      mesa-vulkan-drivers libgl1-mesa-dri libegl-mesa0 libgles2 libvulkan1 \
      # the per-account desktop, its live screen, and the macro's view of it
      sway grim \
      # wayvnc's libraries (wayvnc itself is built in the vnc stage)
      libjansson4 libpam0g libpixman-1-0 libgnutls30t64 libnettle8t64 libhogweed6t64 libgmp10 \
      libturbojpeg0 libgbm1 libdrm2 libxkbcommon0 libwayland-client0 zlib1g \
      # a silent sound server per account: the engine's audio must start for a game to finish loading
      pulseaudio \
      # GTK and WebKit only need *a* session-bus package (none is started). The default one,
      # dbus-user-session, pulls in systemd; dbus-x11 satisfies the same dependency without it.
      dbus-x11 \
      fonts-dejavu-core ca-certificates tini procps \
      # Wine's own libraries (Natro): fonts and TLS
      libfreetype6 \
 && rm -rf /usr/share/doc/* /usr/share/man/* /usr/share/locale/*

COPY --from=cordial-run /out/cordial-run /usr/bin/cordial-run
COPY --from=helpers /out/beehive-fetch /usr/local/bin/beehive-fetch
COPY --from=helpers /out/beehive-seat /usr/local/bin/beehive-seat
COPY --from=helpers /out/beehive-capture /usr/local/bin/beehive-capture
COPY --from=hub /out/beehive /usr/local/bin/beehive
COPY --from=vnc /out/root/ /
COPY --from=venv /opt/beehive/venv /opt/beehive/venv
COPY --from=fuzzy-src /src/fuzzy /opt/fuzzy/app
COPY --from=wine /out/opt/wine /opt/wine
COPY --from=natro /src/natro /opt/natro/app
COPY --from=natro /out/bin/ /opt/natro/bin/
COPY hub/web /opt/beehive/web
COPY hub/reader/ /opt/beehive/reader/
# the macro's own item pictures (hotbar, planters, nectars) for its settings page, with its licence
COPY --from=fuzzy-src /src/fuzzy/src/webapp/assets/icons /opt/beehive/web/static/macro/icons
COPY --from=fuzzy-src /src/fuzzy/LICENSE /opt/beehive/web/static/macro/icons/LICENSE.txt
COPY --from=web /out/novnc /opt/beehive/web/static/novnc
COPY --from=web /out/vendor /opt/beehive/web/static/vendor
COPY hub/config/cordial/ /etc/beehive/cordial/
# NVIDIA only (compose.nvidia.yaml): register the driver the toolkit mounts in; see docker/nvidia/README
COPY docker/nvidia/ /usr/share/beehive/nvidia/
RUN mkdir -p /usr/share/beehive/nvidia/gbm \
 && ln -s /usr/lib/x86_64-linux-gnu/libnvidia-allocator.so.1 /usr/share/beehive/nvidia/gbm/nvidia-drm_gbm.so
RUN chmod -R a+rX,go-w /opt/beehive /opt/fuzzy /opt/natro /opt/wine /etc/beehive \
 && groupadd --gid 10001 bee \
 && useradd --uid 10001 --gid bee --home-dir /data/home --no-create-home --shell /usr/sbin/nologin bee \
 && install -d -o bee -g bee -m 0700 /data

# CI passes the commit and repository the image is built from, so the dashboard can say when
# `latest` is newer. A local build leaves the commit empty and never asks. Declared after the
# last RUN: a build argument that changes on every commit would otherwise rebuild every layer.
ARG BEEHIVE_REVISION=""
ARG BEEHIVE_REPOSITORY=MathiasDevelopes/BeeHive
ENV HOME=/data/home \
    XDG_DATA_HOME=/data/xdg/data \
    XDG_CONFIG_HOME=/data/xdg/config \
    XDG_STATE_HOME=/data/xdg/state \
    XDG_CACHE_HOME=/data/xdg/cache \
    # Cordial: no desktop keyring in a container; keep the session in the 0600 file in the profile
    CORDIAL_SECRET_STORE=file \
    # keep simulating at full rate when the window is "unfocused" (it always is)
    CORDIAL_THROTTLE=off \
    GSK_RENDERER=cairo \
    GTK_A11Y=none \
    NO_AT_BRIDGE=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    BEEHIVE_CORDIAL_VERSION=${CORDIAL_VERSION} \
    BEEHIVE_REVISION=${BEEHIVE_REVISION} \
    BEEHIVE_REPOSITORY=${BEEHIVE_REPOSITORY}

USER bee
WORKDIR /data
VOLUME ["/data"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/beehive", "healthcheck"]
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["/usr/local/bin/beehive"]
