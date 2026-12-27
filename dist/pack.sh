#!/bin/sh
# Packs one built tenawa program as a release archive.
#
#   sh dist/pack.sh <target> <program> <out-folder>
#
# Writes into <out-folder>:
#   tenawa-<target>.tar.gz          tenawa-<target>/{tenawa,LICENSE,THIRD-PARTY-NOTICES.md}
#                                   (the Windows build holds tenawa.exe)
#   tenawa-<target>.tar.gz.sha256   "<sha256>  tenawa-<target>.tar.gz"
#
# The release workflow and the install test both pack through this script, so
# what is tested is what is shipped. It uploads nothing.

set -eu

say_error() {
    printf 'pack: %s\n' "$1" >&2
}

if [ "$#" -ne 3 ]; then
    say_error "usage: sh dist/pack.sh <target> <program> <out-folder>"
    exit 2
fi

target=$1
program=$2
out=$3

# The builds tenawa ships. The first four are for every install path: keep
# them in step with dist/install.sh, dist/homebrew/tenawa.rb,
# dist/npm/tenawa/lib/platforms.js, xtask and .github/workflows/release.yml.
# The Windows build goes to npm alone: keep it in step with platforms.js and
# dist/checksums.sh. (A test compares them.)
program_name=tenawa
case "$target" in
    aarch64-apple-darwin | x86_64-apple-darwin | aarch64-unknown-linux-musl | x86_64-unknown-linux-musl) ;;
    x86_64-pc-windows-msvc) program_name=tenawa.exe ;;
    *)
        say_error "'$target' is not a build tenawa ships."
        exit 2
        ;;
esac

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)

if [ ! -f "$program" ]; then
    say_error "there is no program at '$program'. Build it first."
    exit 1
fi
for notice in LICENSE THIRD-PARTY-NOTICES.md; do
    if [ ! -f "$root/$notice" ]; then
        say_error "'$root/$notice' is missing; an archive without it must not ship."
        exit 1
    fi
done

if command -v sha256sum >/dev/null 2>&1; then
    sha256_of() { sha256sum "$1" | cut -d ' ' -f 1; }
elif command -v shasum >/dev/null 2>&1; then
    sha256_of() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else
    say_error "neither sha256sum nor shasum is on this computer."
    exit 1
fi

name="tenawa-$target"
archive="$name.tar.gz"

mkdir -p "$out"
stage=$(mktemp -d "${TMPDIR:-/tmp}/tenawa-pack.XXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' INT TERM HUP

mkdir "$stage/$name"
cp "$program" "$stage/$name/$program_name"
chmod 755 "$stage/$name/$program_name"
cp "$root/LICENSE" "$root/THIRD-PARTY-NOTICES.md" "$stage/$name/"
chmod 644 "$stage/$name/LICENSE" "$stage/$name/THIRD-PARTY-NOTICES.md"

# COPYFILE_DISABLE keeps macOS tar from adding "._" attribute files.
COPYFILE_DISABLE=1 tar -czf "$stage/$archive" -C "$stage" "$name"
sum=$(sha256_of "$stage/$archive")

mv -f "$stage/$archive" "$out/$archive"
printf '%s  %s\n' "$sum" "$archive" >"$out/$archive.sha256"

printf 'packed %s\n' "$out/$archive"
printf 'sha256 %s\n' "$sum"
