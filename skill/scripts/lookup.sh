#!/usr/bin/env bash
set -euo pipefail
URL="https://codeload.github.com/mi2ebi/soakue/tar.gz/refs/heads/main"
CACHE="/tmp/soakue-lookup"
ARCHIVE="$CACHE/main.tar.gz"
REPO="$CACHE/repo"
mkdir -p "$CACHE"
if [[ ! -f "$ARCHIVE" ]]; then
    tmp_archive=$(mktemp "$CACHE/archive.XXXXXX")
    trap 'rm -f "$tmp_archive"' EXIT

    curl -fLsS "$URL" -o "$tmp_archive" --retry 2
    mv "$tmp_archive" "$ARCHIVE"
    trap - EXIT
fi
if [[ ! -f "$REPO/cli.js" ]]; then
    tmp_repo=$(mktemp -d "$CACHE/extract.XXXXXX")
    trap 'rm -rf "$tmp_repo"' EXIT
    tar -xzf "$ARCHIVE" --strip-components=1 -C "$tmp_repo"
    rm -rf "$REPO"
    mv "$tmp_repo" "$REPO"
    trap - EXIT
fi
cd "$REPO"
exec node cli.js "$@"
