#!/bin/sh
# Installs the tenawa program for the person running this script.
#
#   sh install.sh [--version <version>] [--install-dir <folder>] [--base-url <address>]
#
# What it does: finds out which build fits this computer, downloads that
# archive and its checksum, checks the checksum, and puts one file, `tenawa`,
# into the install folder. It never uses sudo and never edits shell settings.
# Everything can be given as an option or an environment variable, so an agent
# can run it unattended. `--help` lists them.

set -eu

# ---------------------------------------------------------------------------
# OWNER: FILL THIS IN AT RELEASE TIME (the owner's release steps).
# The address of the releases, without a trailing slash, for example
#   https://github.com/<account>/<repository>/releases
# Until then this copy only works with --base-url or TENAWA_BASE_URL.
# ---------------------------------------------------------------------------
DEFAULT_BASE_URL="__TENAWA_RELEASES_BASE_URL__"

tmp=''
staged=''

usage() {
    cat <<'EOF'
Installs the tenawa program (macOS and Linux).

Usage:
  sh install.sh [options]

Options (each can also be given as an environment variable):
  --version <version>     TENAWA_VERSION      The version to install, for example 0.1.0.
                                              Default: latest.
  --install-dir <folder>  TENAWA_INSTALL_DIR  Where the program goes.
                                              Default: ~/.local/bin.
  --base-url <address>    TENAWA_BASE_URL     Where the releases are (https://, http:// or
                                              file://). Default: the address built into
                                              this script.
  -h, --help                                  Show this text.

An option wins over its environment variable. The script downloads
<address>/download/v<version>/tenawa-<build>.tar.gz (or <address>/latest/download/...),
checks it against the .sha256 file next to it, and puts one file, `tenawa`, into the
install folder. It never uses sudo and never edits shell settings.

To undo an install, delete that one file.
EOF
}

fail() {
    printf 'tenawa install: %s\n' "$1" >&2
    exit 1
}

has() {
    command -v "$1" >/dev/null 2>&1
}

cleanup() {
    if [ -n "$staged" ]; then
        rm -f "$staged"
    fi
    if [ -n "$tmp" ]; then
        rm -rf "$tmp"
    fi
}

# Sets `target` to the build for this computer, or stops with a sentence.
detect_target() {
    os=$(uname -s)
    cpu=$(uname -m)
    case "$os" in
        Darwin) os_part=apple-darwin ;;
        Linux) os_part=unknown-linux-musl ;;
        MINGW* | MSYS* | CYGWIN* | Windows_NT)
            fail "This script is for macOS and Linux. How tenawa gets onto Windows, if it does yet, is in the README: https://github.com/Rayul0325/tenawa. Nothing was installed. (Inside WSL this script installs the Linux build.)"
            ;;
        *)
            fail "tenawa has no build for the operating system '$os'; it supports macOS and Linux. Nothing was installed."
            ;;
    esac
    case "$cpu" in
        x86_64 | amd64) cpu_part=x86_64 ;;
        arm64 | aarch64) cpu_part=aarch64 ;;
        *)
            fail "tenawa has no build for the processor '$cpu'; it supports x86_64 and arm64. Nothing was installed."
            ;;
    esac
    # A shell running under Rosetta on an Apple silicon Mac says x86_64.
    if [ "$os" = Darwin ] && [ "$cpu_part" = x86_64 ]; then
        if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
            cpu_part=aarch64
        fi
    fi
    target="$cpu_part-$os_part"
}

# fetch <address> <file>: fails when the download fails. The fetcher's word
# alone is not taken: a download that left no file, or an empty one, has
# failed too (the curl of one macOS build was seen to end with 0 after a 404
# when --fail and --retry are given together).
fetch() {
    if [ "$fetcher" = curl ]; then
        curl --fail --silent --show-error --location --retry 2 --proto "$protocols" --output "$2" "$1" || return 1
    else
        wget -q -O "$2" "$1" || return 1
    fi
    [ -s "$2" ]
}

main() {
    version=${TENAWA_VERSION:-}
    install_dir=${TENAWA_INSTALL_DIR:-}
    base_url=${TENAWA_BASE_URL:-}

    while [ "$#" -gt 0 ]; do
        case "$1" in
            --version | --install-dir | --base-url)
                if [ "$#" -lt 2 ]; then
                    fail "$1 needs a value. See --help."
                fi
                case "$1" in
                    --version) version=$2 ;;
                    --install-dir) install_dir=$2 ;;
                    --base-url) base_url=$2 ;;
                esac
                shift 2
                ;;
            --version=*)
                version=${1#*=}
                shift
                ;;
            --install-dir=*)
                install_dir=${1#*=}
                shift
                ;;
            --base-url=*)
                base_url=${1#*=}
                shift
                ;;
            -h | --help)
                usage
                exit 0
                ;;
            *)
                fail "'$1' is not an option of this script. See --help."
                ;;
        esac
    done

    # Which build: stops here on a system tenawa has no build for, before
    # anything is downloaded.
    if ! has uname; then
        fail "this script needs 'uname' to tell which computer this is. Nothing was installed."
    fi
    detect_target
    archive="tenawa-$target.tar.gz"

    # Where from.
    if [ -z "$base_url" ]; then
        base_url=$DEFAULT_BASE_URL
    fi
    case "$base_url" in
        __*__)
            fail "this copy of the script has no download address yet. Give one with --base-url <address> or TENAWA_BASE_URL. Nothing was installed."
            ;;
    esac
    base_url=${base_url%/}
    case "$base_url" in
        https://*) protocols='=https' ;;
        http://*) protocols='=http,https' ;;
        file://*) protocols='=file' ;;
        *)
            fail "the address '$base_url' must start with https://, http:// or file://. Nothing was installed."
            ;;
    esac

    version=${version#v}
    if [ -z "$version" ]; then
        version=latest
    fi
    case "$version" in
        latest) from="$base_url/latest/download" ;;
        *[!0-9A-Za-z.+-]*)
            fail "'$version' does not look like a version. Give one like 0.1.0, or leave it out for the latest. Nothing was installed."
            ;;
        *) from="$base_url/download/v$version" ;;
    esac

    # Where to.
    if [ -z "$install_dir" ]; then
        if [ -z "${HOME:-}" ]; then
            fail "HOME is not set, so there is no default install folder. Give one with --install-dir <folder>. Nothing was installed."
        fi
        install_dir="$HOME/.local/bin"
    fi
    case "$install_dir" in
        /*) ;;
        *) install_dir="$(pwd)/$install_dir" ;;
    esac
    destination="$install_dir/tenawa"
    if [ -d "$destination" ]; then
        fail "'$destination' is a folder, so the program cannot go there. Choose another --install-dir. Nothing was installed."
    fi

    # What this script needs.
    for tool in tar mktemp; do
        if ! has "$tool"; then
            fail "this script needs '$tool', which is not on this computer. Nothing was installed."
        fi
    done
    if has curl; then
        fetcher=curl
    elif has wget; then
        fetcher=wget
        if [ "$protocols" = '=file' ]; then
            fail "a file:// address needs 'curl', which is not on this computer. Nothing was installed."
        fi
    else
        fail "this script needs 'curl' or 'wget' to download, and neither is on this computer. Nothing was installed."
    fi
    if has sha256sum; then
        sha256_of() { sha256sum "$1" | cut -d ' ' -f 1; }
    elif has shasum; then
        sha256_of() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
    else
        fail "this script needs 'sha256sum' or 'shasum' to check the download, and neither is on this computer. Nothing was installed."
    fi

    tmp=$(mktemp -d "${TMPDIR:-/tmp}/tenawa-install.XXXXXX")
    trap cleanup EXIT
    trap 'exit 1' INT TERM HUP

    # Download the archive and its checksum.
    if ! fetch "$from/$archive" "$tmp/$archive"; then
        fail "could not download $from/$archive. Check the address, and that version '$version' exists and has a build for this computer ($target). Nothing was installed."
    fi
    if ! fetch "$from/$archive.sha256" "$tmp/$archive.sha256"; then
        fail "could not download the checksum $from/$archive.sha256, so the archive cannot be checked. Nothing was installed."
    fi

    # Check before unpacking.
    expected=''
    read -r expected rest <"$tmp/$archive.sha256" || true
    case "$expected" in
        '' | *[!0-9a-f]*) expected='' ;;
    esac
    if [ "${#expected}" -ne 64 ]; then
        fail "$from/$archive.sha256 does not hold a SHA-256 checksum, so the archive cannot be checked. Nothing was installed."
    fi
    actual=$(sha256_of "$tmp/$archive")
    if [ "$actual" != "$expected" ]; then
        printf 'tenawa install: the download does not match its checksum, so it was not unpacked.\n' >&2
        printf '  archive:  %s\n' "$from/$archive" >&2
        printf '  expected: %s\n' "$expected" >&2
        printf '  actual:   %s\n' "$actual" >&2
        fail "Nothing was installed. Try again; if it happens again, the release files are damaged."
    fi

    # Unpack into the scratch folder.
    mkdir "$tmp/unpacked"
    if ! tar -xzf "$tmp/$archive" -C "$tmp/unpacked"; then
        fail "could not unpack $archive. Nothing was installed."
    fi
    program="$tmp/unpacked/tenawa-$target/tenawa"
    if [ ! -f "$program" ]; then
        fail "$archive does not hold the program where it should (tenawa-$target/tenawa). Nothing was installed."
    fi

    # Put it next to its final place, see that it starts, then move it in. A
    # copy that does not start never replaces one that does.
    if ! mkdir -p "$install_dir"; then
        fail "could not create the folder '$install_dir'. Choose another --install-dir. Nothing was installed."
    fi
    replaced=no
    if [ -e "$destination" ]; then
        replaced=yes
    fi
    staged="$install_dir/.tenawa-install.$$"
    if ! cp "$program" "$staged"; then
        staged=''
        fail "could not write into the folder '$install_dir'. Choose another --install-dir. Nothing was installed."
    fi
    chmod 755 "$staged"
    if ! reported=$("$staged" --version 2>/dev/null); then
        fail "the downloaded program does not start on this computer (build $target). Nothing was installed."
    fi
    if ! mv -f "$staged" "$destination"; then
        fail "could not put the program at '$destination'. Nothing was installed."
    fi
    staged=''

    # Say what was done and how to undo it.
    printf '%s is installed.\n\n' "$reported"
    printf 'What this script did:\n'
    printf '  - downloaded %s\n' "$from/$archive"
    printf '  - checked its SHA-256 checksum (%s)\n' "$actual"
    if [ "$replaced" = yes ]; then
        printf '  - put the program at %s, replacing the copy that was there\n' "$destination"
    else
        printf '  - put the program at %s\n' "$destination"
    fi
    printf 'Nothing else on this computer was changed.\n\n'
    case ":${PATH:-}:" in
        *":$install_dir:"*) ;;
        *)
            printf 'The folder %s is not on your PATH, so typing "tenawa" will not find it yet.\n' "$install_dir"
            printf 'Start it as %s, or add this line to your shell settings\n' "$destination"
            printf '(this script does not edit them):\n'
            printf '  export PATH="%s:$PATH"\n\n' "$install_dir"
            ;;
    esac
    printf 'To undo: rm "%s"\n' "$destination"
    printf 'Next:    "%s" setup\n' "$destination"
}

# The whole script is read before anything runs, so a download that was cut
# off part-way does nothing.
main "$@"
