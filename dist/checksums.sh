#!/bin/sh
# Checks every packed archive in a folder against its own checksum file and
# writes one combined list.
#
#   sh dist/checksums.sh <folder>
#
# Reads   <folder>/tenawa-<target>.tar.gz and <folder>/tenawa-<target>.tar.gz.sha256
# Writes  <folder>/SHA256SUMS   one "<sha256>  <archive>" line per archive
#
# The Homebrew formula and the npm packages are filled from SHA256SUMS. All
# five builds must be there (the formula takes four of them): a release with
# one missing is not a release.

set -eu

say_error() {
    printf 'checksums: %s\n' "$1" >&2
}

if [ "$#" -ne 1 ]; then
    say_error "usage: sh dist/checksums.sh <folder>"
    exit 2
fi
folder=$1

if command -v sha256sum >/dev/null 2>&1; then
    sha256_of() { sha256sum "$1" | cut -d ' ' -f 1; }
elif command -v shasum >/dev/null 2>&1; then
    sha256_of() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else
    say_error "neither sha256sum nor shasum is on this computer."
    exit 1
fi

list=$(mktemp "${TMPDIR:-/tmp}/tenawa-sums.XXXXXX")
trap 'rm -f "$list"' EXIT
trap 'exit 1' INT TERM HUP

# Keep in step with dist/pack.sh.
for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-musl \
    x86_64-pc-windows-msvc; do
    archive="tenawa-$target.tar.gz"
    if [ ! -f "$folder/$archive" ] || [ ! -f "$folder/$archive.sha256" ]; then
        say_error "'$archive' or its .sha256 file is missing from '$folder'."
        exit 1
    fi
    recorded=$(cut -d ' ' -f 1 <"$folder/$archive.sha256")
    actual=$(sha256_of "$folder/$archive")
    if [ "$recorded" != "$actual" ]; then
        say_error "'$archive' does not match its checksum file (recorded $recorded, actual $actual)."
        exit 1
    fi
    printf '%s  %s\n' "$actual" "$archive" >>"$list"
done

cp "$list" "$folder/SHA256SUMS"
chmod 644 "$folder/SHA256SUMS"
printf 'wrote %s\n' "$folder/SHA256SUMS"
