#!/usr/bin/env bash
# Merges a release of the original project (crmne/zapfast) into this copy,
# in the working tree, without committing.
#
#   .github/scripts/merge-upstream.sh           # its newest stable release
#   .github/scripts/merge-upstream.sh v0.22.2   # one release
#
# `.github/upstream-base` names the original's commit this copy already has.
# What changed between it and the release is applied over our own changes, as
# one commit's worth of work: no merge commit, and no history that touches
# workflow files, which the workflow's token may not push.
#
# Files this copy removed (other languages, old notes) stay removed, and our
# workflows stay ours. Any other conflict stops with status 1 and is left in
# the working tree to resolve. Status 3 means there is nothing new.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
upstream=https://github.com/crmne/zapfast
base_file=.github/upstream-base

if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "Commit or stash your changes first." >&2
  exit 2
fi

tag=${1:-$(git ls-remote --refs --tags "$upstream" 'v*' \
  | sed 's|.*refs/tags/||' | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -n 1)}
base=$(cat "$base_file")
git fetch --quiet --no-tags "$upstream" "refs/tags/$tag:refs/upstream/$tag"
new=$(git rev-parse "refs/upstream/$tag^{commit}")

if git merge-base --is-ancestor "$new" "$base"; then
  echo "Already up to date with $tag."
  exit 3
fi

# The release's files as one commit on top of what we already have.
change=$(git -c user.name=merge -c user.email=merge@localhost \
  commit-tree "$new^{tree}" -p "$base" -m "ZapFast $tag")
git cherry-pick --no-commit "$change" >/dev/null 2>&1 || true

# Our workflows, whatever the release did to its own.
git rm -rq --cached --ignore-unmatch .github/workflows
rm -rf .github/workflows
git checkout --quiet HEAD -- .github/workflows

# Languages this copy does not offer, those the release adds included.
for catalog in assets/i18n/*.po; do
  case "$catalog" in
    assets/i18n/ar.po) ;;
    *) git rm -fq --ignore-unmatch "$catalog"; rm -f "$catalog" ;;
  esac
done

git diff --name-only --diff-filter=U | sort -u | while read -r file; do
  if ! git cat-file -e "HEAD:$file" 2>/dev/null && git cat-file -e "$base:$file" 2>/dev/null; then
    git rm -fq --ignore-unmatch "$file"        # we removed it
  elif [ "$file" = assets/i18n/zapfast.pot ]; then
    git checkout --quiet "$new" -- "$file"     # generated from the source
  fi
done

conflicts=$(git diff --name-only --diff-filter=U | sort -u)
if [ -n "$conflicts" ]; then
  echo "$tag changes the same lines as this copy in:" >&2
  echo "$conflicts" >&2
  exit 1
fi

echo "$new" > "$base_file"
git add -A -- "$base_file"
echo "Merged $tag."
