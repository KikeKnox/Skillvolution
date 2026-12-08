#!/usr/bin/env bash
# Maintainer side of a release: bump the version, close the changelog's
# Unreleased section, check the release title with `dist`, commit, tag, push.
# Pushing the tag starts .github/workflows/release.yml (cargo-dist).
#
# Usage: scripts/release.sh X.Y.Z [--dry-run]
#   --dry-run  do every check and edit, show the diff, then undo the edits.
# Without a terminal, set SKILLVOLUTION_RELEASE_YES=1 to skip the prompt.
set -euo pipefail

REPO_URL="https://github.com/KikeKnox/Skillvolution"
FILES=(Cargo.toml system1/Cargo.toml Cargo.lock CHANGELOG.md)

die() { echo "error: $*" >&2; exit 1; }

dry_run=0
version=""
for arg in "$@"; do
  case "$arg" in
    --dry-run) dry_run=1 ;;
    *) [ -z "$version" ] || die "usage: scripts/release.sh X.Y.Z [--dry-run]"
       version="${arg#v}" ;;
  esac
done
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
  || die "usage: scripts/release.sh X.Y.Z [--dry-run] (strict MAJOR.MINOR.PATCH)"
tag="v$version"

cd "$(git rev-parse --show-toplevel)"

# --- Preconditions -----------------------------------------------------------

[ "$(git branch --show-current)" = "main" ] || die "not on branch main"
git diff --quiet HEAD || die "tracked files have uncommitted changes"
git fetch --quiet origin
[ "$(git rev-parse main)" = "$(git rev-parse origin/main)" ] \
  || die "local main differs from origin/main (pull or push first)"

current=$(awk '/^\[package\]/{p=1; next} /^\[/{p=0} p && /^version = /{gsub(/"/, "", $3); print $3; exit}' Cargo.toml)
[[ "$current" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "cannot read the current version from Cargo.toml"
IFS=. read -r new_major new_minor new_patch <<<"$version"
IFS=. read -r cur_major cur_minor cur_patch <<<"$current"
newer=0
if   (( new_major != cur_major )); then (( new_major > cur_major )) && newer=1
elif (( new_minor != cur_minor )); then (( new_minor > cur_minor )) && newer=1
else (( new_patch > cur_patch )) && newer=1
fi
[ "$newer" = 1 ] || die "$version is not greater than the current version $current"

git rev-parse -q --verify "refs/tags/$tag" >/dev/null && die "tag $tag already exists locally"
[ -z "$(git ls-remote --tags origin "refs/tags/$tag")" ] || die "tag $tag already exists on origin"

awk '
  /^## \[Unreleased\]$/ { in_section = 1; next }
  in_section && /^## \[/ { exit }
  in_section && NF { found = 1; exit }
  END { exit !found }
' CHANGELOG.md || die "CHANGELOG.md has no content under '## [Unreleased]': nothing to release"

command -v dist >/dev/null \
  || die "dist is not on PATH; install it with 'cargo install cargo-dist --locked' (see the dist docs)"

# The identity sigmoid of an unfitted calibration lets almost no item reach System 1's
# 0.700 threshold.
grep -q '"fitted": *true' system1/calibration.json \
  || die "system1/calibration.json is not fitted; run 'skillvolution-eval system1 --set calibration --fit' first"

# --- Edits (undone on any failure, and on --dry-run) -------------------------

restore() { git checkout -- "${FILES[@]}"; }
trap '[ "${edited:-0}" = 1 ] && restore' EXIT
edited=1

# Only the first `version =` inside [package]: dependency versions stay as they are.
# skillvolution-system1 is released in lockstep: `system1 install` downloads the daemon
# of the same version as the client.
for manifest in Cargo.toml system1/Cargo.toml; do
  awk -v v="$version" '
    /^\[package\]/ { in_package = 1 }
    /^\[/ && !/^\[package\]/ { in_package = 0 }
    in_package && !done && /^version = / { print "version = \"" v "\""; done = 1; next }
    { print }
  ' "$manifest" > "$manifest.new" && mv "$manifest.new" "$manifest"
done

cargo update --workspace --offline || cargo update --workspace
for package in skillvolution skillvolution-system1; do
  awk -v name="$package" -v v="$version" '
    $0 == "name = \"" name "\"" { seen = 1; next }
    seen { found = ($0 == "version = \"" v "\""); exit }
    END { exit !found }
  ' Cargo.lock || die "Cargo.lock does not list $package $version"
done

today=$(date -u +%Y-%m-%d)
awk -v tag="$tag" -v today="$today" '
  $0 == "## [Unreleased]" { print; print ""; print "## [" tag "]"; print ""; print "_" today "_"; next }
  { print }
' CHANGELOG.md > CHANGELOG.md.new && mv CHANGELOG.md.new CHANGELOG.md

title=$(dist manifest --tag "$tag" --output-format=json \
  | python3 -c 'import json,sys; print(json.load(sys.stdin).get("announcement_title",""))')
[ "$title" = "$tag" ] || die "dist announcement_title is '$title', expected '$tag' (check the CHANGELOG.md heading)"

cargo build --locked || die "cargo build --locked failed"

git diff --stat

if [ "$dry_run" = 1 ]; then
  restore
  edited=0
  echo "Dry run: $tag checks passed; Cargo.toml, system1/Cargo.toml, Cargo.lock and CHANGELOG.md restored. Nothing committed, tagged or pushed."
  exit 0
fi

# --- Confirm, commit, tag, push ----------------------------------------------

if [ "${SKILLVOLUTION_RELEASE_YES:-}" != 1 ]; then
  { : </dev/tty; } 2>/dev/null || die "no terminal to ask for confirmation; set SKILLVOLUTION_RELEASE_YES=1"
  read -r -p "Release $tag? [y/N] " answer </dev/tty
  [[ "$answer" =~ ^[yY]$ ]] || die "aborted"
fi

git add -- "${FILES[@]}"
git commit --quiet -m "Release $tag"
edited=0
git tag -a "$tag" -m "$tag"
# Full refs: a branch named like the tag (or a tag named main) would make a bare name ambiguous.
git push origin refs/heads/main
git push origin "refs/tags/$tag"

echo "Released $tag. Release workflow: $REPO_URL/actions/workflows/release.yml"
