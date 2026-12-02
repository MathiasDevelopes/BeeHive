#!/usr/bin/env bash
# Work on the Fuzzy Macro patches in patches/fuzzy/.
#
#   setup    clone upstream at the pinned commit into .work/fuzzy, apply the patches as commits
#   refresh  write .work/fuzzy's commits back out as patches/fuzzy/NNNN-*.patch
#   check    apply the patches to a clean checkout of the pinned commit (what the image build does)
#   bump SHA move the pin to SHA and rebase the patches onto it in .work/fuzzy
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck disable=SC1091
. patches/fuzzy/UPSTREAM
WORK=.work/fuzzy
PATCHES=patches/fuzzy

git_work() { git -C "$WORK" -c user.name=beehive -c user.email=beehive@localhost "$@"; }

case "${1:-}" in
  setup)
    rm -rf "$WORK"; mkdir -p .work
    git clone --quiet "$repo" "$WORK"
    git_work checkout --quiet -b beehive "$commit"
    git_work am --quiet "$PWD"/$PATCHES/*.patch
    echo "ready: $WORK (branch beehive, $(git_work rev-list --count "$commit"..HEAD) patches on $commit)"
    ;;
  refresh)
    rm -f $PATCHES/*.patch
    git_work format-patch --quiet --no-signature --zero-commit -N "$commit"..beehive -o "$PWD/$PATCHES"
    ls $PATCHES/*.patch
    ;;
  check)
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    git clone --quiet "$repo" "$tmp/fuzzy"
    git -C "$tmp/fuzzy" checkout --quiet "$commit"
    for p in $PATCHES/*.patch; do git -C "$tmp/fuzzy" apply --check "$PWD/$p" && echo "ok  $(basename "$p")"; done
    ;;
  bump)
    new="${2:?usage: bump <commit sha>}"
    [ -d "$WORK" ] || "$0" setup
    git -C "$WORK" fetch --quiet origin
    git_work rebase --onto "$new" "$commit" beehive || { echo "resolve the conflicts in $WORK, run 'git rebase --continue' there, then '$0 refresh'"; exit 1; }
    sed -i "s/^commit=.*/commit=$new/" patches/fuzzy/UPSTREAM
    sed -i "s/^ARG FUZZY_COMMIT=.*/ARG FUZZY_COMMIT=$new/" docker/Dockerfile.fuzzy
    "$0" refresh
    ;;
  *) sed -n '2,8p' "$0"; exit 2 ;;
esac
