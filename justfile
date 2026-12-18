# tenawa developer commands. `just check` is the gate every change must pass.

default: check

# Format check + lint (warnings fail) + all tests + third-party license check.
check: fmt-check lint test licenses-check

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Every test file is run to its end even after one has failed, so that one
# run shows everything that fails (the exit code is the same either way).
test:
    cargo test --workspace --no-fail-fast

# Regenerate THIRD-PARTY-NOTICES.md after adding or updating a dependency.
licenses:
    cargo run -q -p xtask -- licenses

licenses-check:
    cargo run -q -p xtask -- licenses --check

# Stop and delete isolated test spaces left behind by a crashed test run.
sweep:
    cargo run -q -p xtask -- sweep

# The ways to install (dist/), run for real against scratch folders: packing,
# the install script, the Homebrew formula command, the npm packages. Part of
# `just check` through `test`; this runs them alone.
dist-test:
    cargo build -p tenawa
    cargo test -p xtask --test dist

# Build the release program for this computer and show its size.
release-build:
    cargo build --release --locked -p tenawa
    ls -l target/release/tenawa

# Check that every crate that will be published packs and builds from its
# package alone. Reads only this computer: nothing is uploaded or looked up.
# It builds in a new folder every time and removes it afterwards: cargo takes
# a packaged crate of the same version for unchanged, so in a folder that an
# earlier run built in, that run's crates would be used again and the check
# would fail (or pass) on old code. (So every run builds everything anew.)
package-check:
    #!/usr/bin/env sh
    set -eu
    dir=$(mktemp -d "${TMPDIR:-/tmp}/tenawa-package-check.XXXXXX")
    trap 'rm -rf "$dir"' EXIT
    cargo package --workspace --exclude tenawa-testkit --exclude xtask --locked --offline --allow-dirty --target-dir "$dir"
