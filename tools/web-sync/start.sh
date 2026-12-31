#!/usr/bin/env bash
# Brings the newest desktop release into the web version, as far as a script can (docs/web-sync.md).
# On a clean branch made from web/main: tools/web-sync/start.sh [tag]
# Exits 10 when there is nothing new. Otherwise it leaves the merge uncommitted for review.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[[ -z "$(git status --porcelain)" ]] || { echo "The working tree has changes."; exit 1; }
UPSTREAM=https://github.com/degenview/degenview.git
if [[ "$(git rev-parse --is-shallow-repository)" == true ]]; then git fetch -q --unshallow origin; fi
git fetch -q --no-tags "$UPSTREAM" '+refs/heads/main:refs/remotes/upstream/main' '+refs/tags/v*:refs/tags/v*'
TAG="${1:-$(git describe --tags --abbrev=0 --match 'v*' upstream/main)}"
if git merge-base --is-ancestor "$TAG" HEAD; then echo "Up to date: $TAG is already in."; exit 10; fi
OURS=$(git rev-parse HEAD)
BASE=$(git merge-base "$OURS" "$TAG")
echo "Merging $TAG ($(git rev-list --count "$BASE..$TAG") commits since $(git describe --tags --always "$BASE"))"
git -c merge.conflictStyle=diff3 merge --no-commit --no-ff "$TAG" >/dev/null 2>&1 || true
git rev-parse -q --verify MERGE_HEAD >/dev/null || { echo "The merge did not start; run it by hand to see why."; exit 1; }
python3 -I tools/web-sync/merge.py "$BASE" "$OURS" "$TAG"
git add assets/locales Cargo.lock

echo; echo "== Conflicts to settle by hand"
git diff --name-only --diff-filter=U
echo; echo "== Desktop changes behind the web's own versions of these: port them, the compiler may not ask"
git diff --stat "$BASE" "$TAG" -- crates/market/src/ports crates/market/src/venue/socket.rs \
  src/service/net src/service/wiring src/sync/transport src/lib.rs src/main.rs
echo; echo "== Hosts the desktop now asks that the relay refuses (web/worker/src/hosts.ts)"
hosts() {
  git grep -hoE '(https|wss)://[a-zA-Z0-9][a-zA-Z0-9.-]*\.[a-z]+' "$1" -- crates/market/src src/service src/model \
    ':!*test*' ':!*sample*' ':!*fake*' | sed 's#.*://##' | sort -u
}
comm -13 <(hosts "$BASE") <(hosts "$TAG") | while read -r host; do
  grep -qF "\"$host\"" web/worker/src/hosts.ts || echo "$host"
done
echo; echo "== eframe the desktop pins, and the version of the browser patch"
grep -oE 'degenview-eframe", version = "=[0-9.]+' <(git show "$TAG:Cargo.toml") | grep -oE '[0-9.]+$'
sed -n 's/^version = "\(.*\)"/\1/p' crates/patches/degenview-eframe/Cargo.toml | head -1
