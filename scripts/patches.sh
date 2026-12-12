#!/usr/bin/env bash
# Work on our patch sets: patches/<project>/NNNN-*.patch on top of the upstream
# commit named in patches/<project>/UPSTREAM. Projects: fuzzy, cordial, natro, wine.
#
#   patches.sh <project> setup      clone upstream at the pin into .work/<project>, apply the patches as commits
#   patches.sh <project> refresh    write .work/<project>'s commits back out as patches
#   patches.sh <project> check      apply the patches to a clean checkout of the pin (what the image build does)
#   patches.sh <project> bump SHA   move the pin to SHA and rebase the patches onto it
# shellcheck disable=SC2154  # repo and commit are set by patches/<project>/UPSTREAM
set -euo pipefail
cd "$(dirname "$0")/.."
project="${1:?project: fuzzy, cordial, natro or wine}"; action="${2:-}"
PATCHES="patches/$project"
[ -f "$PATCHES/UPSTREAM" ] || { echo "no $PATCHES/UPSTREAM" >&2; exit 2; }
# shellcheck source=/dev/null
. "$PATCHES/UPSTREAM"
WORK=".work/$project"
git_work() { git -C "$WORK" -c user.name=beehive -c user.email=beehive@localhost "$@"; }

case "$action" in
  setup)
    rm -rf "$WORK"; mkdir -p .work
    git clone --quiet "$repo" "$WORK"
    git_work checkout --quiet -b beehive "$commit"
    git_work am --keep-cr --quiet "$PWD/$PATCHES"/*.patch
    echo "ready: $WORK (branch beehive, $(git_work rev-list --count "$commit"..HEAD) patches on $commit)"
    ;;
  refresh)
    rm -f "$PATCHES"/*.patch
    git_work format-patch --quiet --no-signature --zero-commit -N "$commit"..beehive -o "$PWD/$PATCHES"
    ls "$PATCHES"/*.patch
    ;;
  check)
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    git clone --quiet "$repo" "$tmp/src"
    git -C "$tmp/src" checkout --quiet "$commit"
    # in order, like the image build: a patch may build on the one before it
    for p in "$PATCHES"/*.patch; do
      git -C "$tmp/src" apply --whitespace=nowarn "$PWD/$p" || { echo "FAIL $(basename "$p")" >&2; exit 1; }
      echo "ok  $(basename "$p")"
    done
    ;;
  bump)
    new="${3:?usage: patches.sh <project> bump <commit sha>}"
    [ -d "$WORK" ] || "$0" "$project" setup
    git -C "$WORK" fetch --quiet origin
    git_work rebase --onto "$new" "$commit" beehive || { echo "resolve the conflicts in $WORK, run 'git rebase --continue' there, then '$0 $project refresh'"; exit 1; }
    sed -i "s/^commit=.*/commit=$new/" "$PATCHES/UPSTREAM"
    case "$project" in
      fuzzy)   sed -i "s/^ARG FUZZY_COMMIT=.*/ARG FUZZY_COMMIT=$new/" docker/Dockerfile ;;
      cordial) sed -i "s/^ARG CORDIAL_SRC_COMMIT=.*/ARG CORDIAL_SRC_COMMIT=$new/" docker/Dockerfile ;;
      natro)   sed -i "s/^ARG NATRO_COMMIT=.*/ARG NATRO_COMMIT=$new/" docker/Dockerfile ;;
      # the tag is yours to set: ARG WINE_TAG and the tag named in patches/wine/UPSTREAM
      wine)    sed -i "s/^ARG WINE_COMMIT=.*/ARG WINE_COMMIT=$new/" docker/Dockerfile ;;
    esac
    "$0" "$project" refresh
    ;;
  *) sed -n '2,10p' "$0"; exit 2 ;;
esac
