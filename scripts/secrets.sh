#!/usr/bin/env bash
# Create ./secrets/agent_token and ./secrets/admin_hash (argon2id of the admin password).
# Needs the control image (it carries argon2): run `just build` first.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
mkdir -p secrets
if [ ! -s secrets/agent_token ] || [ "${1:-}" = "--rotate-token" ]; then
  python3 -c 'import secrets; print(secrets.token_urlsafe(48))' > secrets/agent_token
  echo "wrote secrets/agent_token"
fi
if [ ! -s secrets/admin_hash ] || [ "${1:-}" = "--password" ]; then
  read -r -s -p "Admin password for the control plane: " pw; echo
  read -r -s -p "Again: " pw2; echo
  [ "$pw" = "$pw2" ] || { echo "passwords differ" >&2; exit 1; }
  [ "${#pw}" -ge 12 ] || { echo "use at least 12 characters" >&2; exit 1; }
  printf '%s' "$pw" | docker run --rm -i --network none "${REGISTRY:-beehive}/control:${TAG:-dev}" \
    /opt/control/venv/bin/python -c 'import sys; from argon2 import PasswordHasher; print(PasswordHasher().hash(sys.stdin.read()))' \
    > secrets/admin_hash
  echo "wrote secrets/admin_hash"
fi
# the containers run as uid 10001/10002 and read these through Docker secrets
chmod 0444 secrets/agent_token secrets/admin_hash
