---
name: update-dependencies
description: Check every BeeHive pin (macros, Cordial, Wine, VNC, Rust, Python, base images, CI actions) for newer releases, bump them, rebase our patches and prove the image still builds.
---

# Update BeeHive's dependencies

Everything BeeHive ships is pinned (see CLAUDE.md, "Supply chain"). This is the
round trip: find what is newer, bump it, rebase our patches, build, test, one PR.
Each bump is its own commit whose body says what changed upstream.

Work from current `main`. If a PR touching `docker/Dockerfile` or
`.github/workflows/image.yml` is about to merge, wait for it or rebase onto it.

## 0. Sandbox notes (cloud sessions)

- `just` may be missing. Every recipe is a plain command in `justfile`; run those.
- `gh api repos/<other>/...` is refused for repositories outside this one. Use
  `git ls-remote` against the public URL; it needs no token.
- Docker Hub's registry API answers 429 quickly. Read base image digests through
  the mirror the Dockerfile uses: `docker buildx imagetools inspect mirror.gcr.io/library/python:3.12-slim-trixie`.
- Start `dockerd` yourself (`sudo dockerd >/tmp/dockerd.log 2>&1 &`) and build with
  `--network host --secret id=build_ca,src=/root/.ccr/ca-bundle.crt`.
- gitlab.winehq.org is blocked: add `--build-arg WINE_REPO=https://github.com/wine-mirror/wine.git`.
- Never push `.work/<project>`'s `beehive` branch: its `origin` is upstream.

## 1. Find what is newer

```bash
# annotated tags: the commit is the ^{} line. HEAD is the default branch.
git ls-remote https://github.com/Fuzzy-Team/Fuzzy-Macro.git HEAD          # FUZZY_COMMIT (we follow main)
git ls-remote https://github.com/NatroTeam/NatroMacro.git HEAD            # NATRO_COMMIT (we follow main)
git ls-remote --tags https://github.com/luohoa97/cordial.git | sort -V -k2 | tail   # CORDIAL_VERSION
git ls-remote --tags https://github.com/wine-mirror/wine.git | grep -E 'wine-11\.[0-9]+$' | sort -V -k2 | tail -3
for r in any1/wayvnc any1/neatvnc any1/aml novnc/noVNC sigstore/cosign; do
  echo "$r"; git ls-remote --tags https://github.com/$r.git | grep -v -- '-rc\|-beta' | sort -V -k2 | tail -2; done
for a in actions/checkout docker/setup-buildx-action docker/metadata-action docker/login-action \
         docker/build-push-action sigstore/cosign-installer; do
  echo "$a $(git ls-remote --tags https://github.com/$a.git | grep -E 'v[0-9]+\.[0-9]+\.[0-9]+(\^\{\})?$' | sed 's/\^{}//' | sort -V -k2 | tail -1)"; done
curl -s https://static.rust-lang.org/dist/channel-rust-stable.toml | grep -A1 '^\[pkg.rust\]'
curl -s https://registry.npmjs.org/htm/latest | python3 -c 'import sys,json;d=json.load(sys.stdin);print(d["version"],d["dist"]["integrity"])'
for p in $(grep -hE '^[A-Za-z].*==' docker/macro/requirements*.txt); do n=${p%%==*}; v=${p##*==}
  l=$(curl -s https://pypi.org/pypi/$n/json | python3 -c 'import sys,json;print(json.load(sys.stdin)["info"]["version"])')
  [ "$v" != "$l" ] && echo "$n $v -> $l"; done
```

Compare with the `ARG` lines at the top of `docker/Dockerfile`, `patches/*/UPSTREAM`,
`hub/rust-toolchain.toml` and the `uses:` lines in `.github/workflows/`.

## 2. Bump each one

### Fuzzy Macro (4 patches, the most work)
```bash
scripts/patches.sh fuzzy setup
scripts/patches.sh fuzzy bump <new sha>     # rebases, moves UPSTREAM + FUZZY_COMMIT, refreshes
# on conflicts: fix in .work/fuzzy, git add, git rebase --continue, then scripts/patches.sh fuzzy refresh
node scripts/macro-layout.mjs .work/fuzzy > hub/web/static/macro/layout.json
```
- Read `git log --oneline <old>..<new>` and `git diff --stat` first. Look hard at
  `ocr.py`, `modelManager.py`, `virtual_display.py`, `rejoin.py`, `install_dependencies.*`.
- Conflicts are usually upstream deleting or rewriting the code next to a `WINDOWS_UI`
  or `sys.platform.startswith("linux")` branch of ours. Take upstream's code, keep our
  Linux branch only where it is still needed.
- Search the new upstream code for `sys.platform`, `pyautogui`, `mss`, `pynput`,
  `Xlib`: new platform checks need `WINDOWS_UI` or a Linux path (CLAUDE.md rule).
- Runtime downloads: anything that turns on "where onnxruntime is installed" also turns
  on for us (RapidOCR installs it). Gotcha hit in Dec 2026: Fuzzy's ONNX text reading
  (`onnx_text_reading()`) would download text models at runtime; our OCR patch makes it
  return False on Linux.
- New Python packages in `install_dependencies.*` belong in `docker/macro/requirements*.txt`
  only if the Linux path imports them.
- Fix a patch with a `fixup!` commit and `git rebase -i --autosquash <pin>`; keep 4 patches.
- After regenerating `layout.json`, check that the hub does not use a removed key:
  diff the old and new `"id"` values and grep `hub/src hub/web` for each removed one.
- `python3 -m py_compile` the files our patches touch.

### Natro Macro
`scripts/patches.sh natro bump <sha>`. When it moves, check `nm_importConfig` keys and
defaults against `hub/web/static/macro/natro.json` and the hub's settings writer
(docs/development.md, "Natro Macro").

### Cordial
`just cordial-bump <version> <sha256 of cordial_<v>-1_amd64.deb> <commit of the v<version> tag>`
(the commit is the `^{}` line of `git ls-remote`, not the annotated tag object).
Download the .deb to get its SHA-256. The build checks the hash and Cordial's Sigstore
signature, and the patches in `patches/cordial` are rebased onto the tag.

### Wine
Set `ARG WINE_TAG` and run `scripts/patches.sh wine bump <commit of the tag>` (it moves
WINE_COMMIT; update the tag name in `patches/wine/UPSTREAM` by hand). A new Wine changes
`scripts/wine-key.sh`, so CI builds and publishes a new `ghcr.io/<owner>/beehive-wine`
image (~20 min). If Natro needs a module that is new or renamed, add it to
`docker/natro/wine-modules.txt` with a comment.

### wayvnc / neatvnc / aml, noVNC
Bump the three VNC commits together (wayvnc's release notes name the neatvnc and aml
versions it needs) and fix the version comment above them. noVNC: commit of the tag.

### Base images, cosign
New digest from `docker buildx imagetools inspect <image:tag>`; keep the tag in the line.
`RUST_IMAGE` moves together with `hub/rust-toolchain.toml`. Python stays on 3.12 while
Fuzzy pins `numpy<2` (no wheels for newer Python). A new `PYTHON_IMAGE` digest also
changes the Wine key: CI rebuilds Wine.

### Rust crates
```bash
(cd hub && cargo update --verbose)
(cd hub && cargo update --verbose --manifest-path ../fetch/Cargo.toml)   # from hub/: same toolchain
```
For major versions, compare each `Cargo.toml` dependency with crates.io's
`max_stable_version` (`https://crates.io/api/v1/crates/<name>`, send a User-Agent).
`cordial-update` moves only with `just cordial-bump`.

### Python packages
Exact pins in `docker/macro/requirements.txt` and `requirements-nodeps.txt`. Hold
`numpy<2` and `opencv-python-headless<4.11` (Fuzzy's own installer pins them).

### UI (htm + Preact)
`HTM_VERSION` and `HTM_SHA512` (npm's `dist.integrity`, without `sha512-`).

### CI actions
Pin by full commit SHA with the version as a comment.

## 3. Prove it

```bash
# tests (what `just test` runs)
cd hub && cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked
cargo fmt --check --manifest-path ../fetch/Cargo.toml && cargo clippy --all-targets --locked --manifest-path ../fetch/Cargo.toml -- -D warnings
cd .. && for p in fuzzy cordial natro wine; do scripts/patches.sh $p check; done

# image. When Wine did not change, reuse CI's Wine build instead of compiling it (~20 min):
k=$(scripts/wine-key.sh)
d=$(docker buildx imagetools inspect ghcr.io/mathiasdevelopes/beehive-wine:$k --format '{{json .Manifest}}' | python3 -c 'import sys,json;print(json.load(sys.stdin)["digest"])')
docker buildx build -f docker/Dockerfile -t beehive:dev --load --network host \
  --secret id=build_ca,src=/root/.ccr/ca-bundle.crt \
  --build-arg WINE_IMAGE=ghcr.io/mathiasdevelopes/beehive-wine:$k@$d \
  --build-arg WINE_REPO=https://github.com/wine-mirror/wine.git .
```
Run the build in the background with a log file; it takes 10-30 minutes. The image
build applies every patch set and imports the macro's Python packages ("venv ok"),
so a green build is the real check that the bumps fit together.

Smoke test the image. Fuzzy needs a writable copy of its folder (the hub gives each
account one under /data), and its text reading must come up as RapidOCR:
```bash
docker run --rm --entrypoint sh beehive:dev -c 'cp -r /opt/fuzzy/app /tmp/app && cd /tmp/app/src && /opt/beehive/venv/bin/python -c "
import sys; sys.path.insert(0, \".\")
from modules.misc import modelManager as m; assert not m.onnx_text_reading()
from modules.screen import ocr; ocr.loadOcrEngine(); assert ocr.ocrLib == \"rapidocr\"
import modules.macro, main; print(\"fuzzy ok\")"'
BEEHIVE_IMAGE=beehive:dev docker compose up -d && sleep 15 && curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/   # 200
docker compose down
```
In a cloud session the hub's Roblox download fails with `UnknownIssuer` (the proxy's CA);
that is expected there. A live game test needs Jan's machine (GPU, a Roblox account):
say in the PR what was not tested live.

## 4. Ship

One PR, one commit per dependency (or per group, like the VNC trio). In the PR body
list old -> new for each pin and what you could not test. Update the version comments
next to the `ARG`s and the pins named in `docs/` and the README.
