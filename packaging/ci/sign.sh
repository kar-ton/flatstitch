#!/bin/sh
# Signs release packages with minisign (TZ 2.1, О-6) and checks the result
# with the public key built into the program, so that a wrong secret stops
# the release. The trusted comment is the file name: the program compares
# it, which ties a signature to one version and system.
#   MINISIGN_KEY=... MINISIGN_PASSWORD=... packaging/ci/sign.sh FILE...
set -eu
umask 077
PUB=$(dirname "$0")/../../crates/flatstitch-update/flatstitch.pub
KEY=$(mktemp)
trap 'rm -f "$KEY"' EXIT
printf '%s\n' "$MINISIGN_KEY" > "$KEY"
for f in "$@"; do
    name=$(basename "$f")
    printf '%s\n' "$MINISIGN_PASSWORD" |
        minisign -S -s "$KEY" -t "$name" -m "$f" -x "$f.minisig" > /dev/null
    chmod 644 "$f.minisig"
    [ "$(minisign -V -Q -p "$PUB" -m "$f" -x "$f.minisig")" = "$name" ]
    echo "signed $name"
done
