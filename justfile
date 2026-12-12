# BeeHive developer tasks. Users only need `docker compose up -d`.
set dotenv-load := true

image := env_var_or_default("BEEHIVE_IMAGE", "beehive:dev")

# list recipes
default:
    @just --list --unsorted

# build the image. Behind a TLS-intercepting proxy: BEEHIVE_BUILD_CA=/path/ca.pem [BEEHIVE_BUILD_NETWORK=host]
build:
    docker buildx build -f docker/Dockerfile -t {{image}} --load \
      --network "${BEEHIVE_BUILD_NETWORK:-default}" \
      $([ -n "${BEEHIVE_BUILD_CA:-}" ] && echo "--secret id=build_ca,src=${BEEHIVE_BUILD_CA}") .

# run the image you built (http://127.0.0.1:8080; the setup code is in `just logs`)
up:
    BEEHIVE_IMAGE={{image}} docker compose up -d

down:
    docker compose down

logs:
    docker compose logs -f --tail=200 beehive

# check formatting and lints of both Rust crates, and run the unit tests (no Docker or display needed)
# fetch/ is checked from hub/, so it gets the same pinned toolchain (hub/rust-toolchain.toml)
test:
    cd hub && cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked
    cd hub && cargo fmt --check --manifest-path ../fetch/Cargo.toml && cargo clippy --all-targets --locked --manifest-path ../fetch/Cargo.toml -- -D warnings

# lint our shell scripts and our own Python, as CI does (needs shellcheck and ruff)
lint-scripts:
    shellcheck scripts/*.sh docker/build/netenv.sh
    ruff check --isolated hub/reader

# patches: clone upstream + apply our patches into .work/<project> for editing (fuzzy or cordial)
patch-setup project:
    scripts/patches.sh {{project}} setup

# patches: write .work/<project> commits back to patches/<project>
patch-refresh project:
    scripts/patches.sh {{project}} refresh

# patches: check they apply to the pinned upstream commit
patch-check project:
    scripts/patches.sh {{project}} check

# patches: move to a newer upstream commit and rebase the patches
patch-bump project sha:
    scripts/patches.sh {{project}} bump {{sha}}

# move to another Cordial release: just cordial-bump 0.34.3 <sha256 of the .deb> <commit of the v0.34.3 tag>
cordial-bump version sha256 commit:
    sed -i "s/^ARG CORDIAL_VERSION=.*/ARG CORDIAL_VERSION={{version}}/; s/^ARG CORDIAL_DEB_SHA256=.*/ARG CORDIAL_DEB_SHA256={{sha256}}/" docker/Dockerfile
    sed -i 's/rev = "[0-9a-f]\{40\}"/rev = "{{commit}}"/' fetch/Cargo.toml
    (cd fetch && cargo update -p cordial-update)
    scripts/patches.sh cordial bump {{commit}}
    @echo "now: just build  (it checks the hash, Cordial's Sigstore signature, and that our patches still apply)"

# the Macro tab's layout, read from Fuzzy's own pages. Run after `just patch-setup fuzzy` whenever the Fuzzy pin moves
macro-layout:
    node scripts/macro-layout.mjs .work/fuzzy > hub/web/static/macro/layout.json
