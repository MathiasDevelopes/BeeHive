# beehive — `just` lists everything.
set dotenv-load := true

registry := env_var_or_default("REGISTRY", "beehive")
tag := env_var_or_default("TAG", "dev")

# list recipes
default:
    @just --list --unsorted

# build all images (cordial -> worker, control). Behind a TLS-intercepting proxy, set BEEHIVE_BUILD_CA=/path/ca.pem
build *targets:
    REGISTRY={{registry}} TAG={{tag}} BUILD_CA="${BEEHIVE_BUILD_CA:-}" BUILD_NETWORK="${BEEHIVE_BUILD_NETWORK:-default}" \
      docker buildx bake -f docker-bake.hcl --load {{targets}}

# create the agent token and the admin password hash (needs the control image)
secrets *args:
    REGISTRY={{registry}} TAG={{tag}} scripts/secrets.sh {{args}}

# start the hive
up:
    docker compose up -d
    @echo "control plane: http://${CONTROL_BIND:-127.0.0.1}:${CONTROL_PORT:-8080}"

# stop the hive (volumes, so sign-ins and settings, are kept)
down:
    docker compose down

# follow logs of one service, or all
logs service="":
    docker compose logs -f --tail=200 {{service}}

ps:
    docker compose ps

# put a worker in setup mode (download Roblox, sign in over the Screen tab) or back in run mode
mode worker mode:
    docker compose exec {{worker}} /opt/agent/venv/bin/python -c "import json,urllib.request;t=open('/run/secrets/agent_token').read().strip();r=urllib.request.Request('http://127.0.0.1:7000/api/mode',data=json.dumps({'mode':'{{mode}}'}).encode(),headers={'Authorization':'Bearer '+t,'Content-Type':'application/json'});print(urllib.request.urlopen(r).read().decode())"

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

# fast checks without Docker: compile everything, run the unit tests
test:
    python3 -m compileall -q worker/agent control
    python3 -m unittest discover -s tests -v

# move to another Cordial release: just cordial-bump 0.34.3 <sha256 of the .deb> <commit of the v0.34.3 tag>
cordial-bump version sha256 commit:
    sed -i "s/^ARG CORDIAL_VERSION=.*/ARG CORDIAL_VERSION={{version}}/; s/^ARG CORDIAL_DEB_SHA256=.*/ARG CORDIAL_DEB_SHA256={{sha256}}/" docker/Dockerfile.cordial
    scripts/patches.sh cordial bump {{commit}}
    @echo "now: just build  (it checks the hash, Cordial's Sigstore signature, and that our patches still apply)"
