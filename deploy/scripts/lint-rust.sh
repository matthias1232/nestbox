#!/bin/sh
# Check the Rust formatting and lints without a Rust toolchain on the host.
#
# The dev host has no `rustfmt` and no `clippy`, and installing them next to the
# pinned compiler would be a second toolchain to keep in step. This script runs
# both inside the very image the control API's Dockerfile builds with — the tag
# is read from that Dockerfile, so "the same image" cannot drift apart from it —
# and mounts the repository in, so the checks see the working tree and not a copy.
#
# Usage, from anywhere:
#
#     deploy/scripts/lint-rust.sh            # check, exit 1 on the first finding
#     DOCKER="sudo -n docker" deploy/scripts/lint-rust.sh
#
# `rustfmt --check` reports every file it would rewrite and `clippy -D warnings`
# turns each lint into an error, so a clean run prints "formatting and lints
# clean" and nothing else. Nothing is reformatted or fixed here: a formatter that
# rewrites files during a check hides what it changed.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
DOCKERFILE="$ROOT/services/control-api-rust/Dockerfile"

# The build image, taken from the Dockerfile instead of repeated here.
IMAGE=$(sed -n 's/^FROM \(rust:[^ ]*\).*/\1/p' "$DOCKERFILE" | head -1)
if [ -z "$IMAGE" ]; then
    echo "lint-rust: no 'FROM rust:<tag>' line in $DOCKERFILE" >&2
    exit 2
fi

DOCKER=${DOCKER:-docker}
# The container runs as root and writes its target directory into the repository;
# the registry, the git cache and the toolchain live in named volumes so a second
# run is not a fresh download of the whole dependency tree or of `rustfmt`.
exec $DOCKER run --rm \
    -v "$ROOT/services":/app \
    -v nestbox-rust-lint-registry:/usr/local/cargo/registry \
    -v nestbox-rust-lint-git:/usr/local/cargo/git \
    -v nestbox-rust-lint-rustup:/usr/local/rustup \
    -w /app/control-api-rust \
    -e CARGO_TERM_COLOR=never \
    "$IMAGE" sh -c '
        set -eu
        # The official image ships both, but a slim variant would not; asking is
        # cheap and idempotent.
        rustup component add rustfmt clippy >/dev/null 2>&1 || true
        cargo fmt --check
        cargo clippy --all-targets -- -D warnings
        echo "formatting and lints clean"
    '
