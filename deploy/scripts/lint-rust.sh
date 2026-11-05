#!/bin/sh
# Check the Rust formatting and lints of the files a change touched, not the crate.
#
# The dev host has no `rustfmt` and no `clippy`, and installing them next to the
# pinned compiler would be a second toolchain to keep in step. This script runs
# both inside the very image the control API's Dockerfile builds with — the tag
# is read from that Dockerfile, so "the same image" cannot drift apart from it —
# and mounts the repository in, so the checks see the working tree and not a copy.
#
# Format on touch (ADR 0070): the file list is every `.rs` file changed since
# FMT_BASE, and only those are held to the formatter and to clippy. Formatting the
# whole crate is 262 files, 190 of them reached through a module root, and a gate
# that reports all of them buries the change under review. A file nobody touched
# is left exactly as it is, so the crate reaches the same shape one touch at a time.
#
# Usage, from anywhere:
#
#     deploy/scripts/lint-rust.sh                        # since 7e3ad7c
#     FMT_BASE=origin/main deploy/scripts/lint-rust.sh   # since the merge base
#     FMT_BASE= deploy/scripts/lint-rust.sh              # the whole crate
#     DOCKER="sudo -n docker" deploy/scripts/lint-rust.sh
#
# Two gates, and the second runs even when the first fails: touched files must be
# `rustfmt --edition 2024 --check` clean, and clippy must report no warning in one
# of them. `rustfmt` follows `mod` declarations, so it also rewrites files nobody
# touched; those `Diff in <path>` blocks are counted and ignored. Clippy warnings
# outside the list are counted and printed, never fatal. Nothing is reformatted or
# fixed here: a formatter that rewrites files during a check hides what it changed.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
# A copy of this file outside the checkout (copied to /tmp and run from the
# repository's own directory, as the runbook on the appliance does) has no
# deploy/scripts above it; then the checkout is the one it is run in.
if [ ! -f "$ROOT/services/control-api-rust/Dockerfile" ]; then
    ROOT=$(git rev-parse --show-toplevel)
fi
CRATE=services/control-api-rust
DOCKERFILE="$ROOT/$CRATE/Dockerfile"

# The build image, taken from the Dockerfile instead of repeated here.
IMAGE=$(sed -n 's/^FROM \(rust:[^ ]*\).*/\1/p' "$DOCKERFILE" | head -1)
if [ -z "$IMAGE" ]; then
    echo "lint-rust: no 'FROM rust:<tag>' line in $DOCKERFILE" >&2
    exit 2
fi

# The commit the touched-file list is computed against. Empty means the whole crate.
FMT_BASE=${FMT_BASE-7e3ad7c}

if [ -n "$FMT_BASE" ]; then
    if ! git -C "$ROOT" rev-parse --verify --quiet "$FMT_BASE^{commit}" >/dev/null; then
        echo "lint-rust: FMT_BASE '$FMT_BASE' is not a commit in $ROOT" >&2
        echo "lint-rust: fetch it (git fetch --unshallow) or pass FMT_BASE=" >&2
        exit 2
    fi
    CHANGED=$(git -C "$ROOT" diff --name-only --diff-filter=AMR "$FMT_BASE" \
        -- ":(glob)$CRATE/**/*.rs")
else
    CHANGED=$(git -C "$ROOT" ls-files ":(glob)$CRATE/**/*.rs")
fi

# The container works in the crate directory, so the list is relative to it.
LIST=$(printf '%s\n' "$CHANGED" | sed -n "s|^$CRATE/||p")
COUNT=$(printf '%s\n' "$LIST" | grep -c . || true)
SINCE=${FMT_BASE:-the whole tree}

DOCKER=${DOCKER:-docker}
# The registry, the git cache and the target directory live in named volumes: a
# second run is not a fresh download, and a check leaves the working tree alone
# (so it can be run against a read-only checkout on the appliance).
exec $DOCKER run --rm \
    -v "$ROOT/services":/app \
    -v nestbox-rust-lint-registry:/usr/local/cargo/registry \
    -v nestbox-rust-lint-git:/usr/local/cargo/git \
    -v nestbox-rust-lint-target:/tmp/target \
    -w /app/control-api-rust \
    -e CARGO_TERM_COLOR=never \
    -e CARGO_TARGET_DIR=/tmp/target \
    -e FILES="$LIST" \
    -e SINCE="$SINCE" \
    "$IMAGE" sh -c '
        set -eu
        # The official image ships both, but a slim variant would not; asking is
        # cheap and idempotent.
        rustup component add rustfmt clippy >/dev/null 2>&1 || true

        printf "%s\n" "$FILES" | sed "/^$/d" > /tmp/files
        count=$(grep -c . /tmp/files || true)
        status=0

        # Gate 1: formatting, touched files only. The container prints on
        # stdout alone, so the two gates do not arrive interleaved.
        fmt_drift=""
        if [ "$count" -gt 0 ]; then
            rc=0
            rustfmt --edition 2024 --check $(cat /tmp/files) > /tmp/fmt.log 2>&1 || rc=$?
            # Both header forms rustfmt prints, `…/file.rs at line 12:` and
            # `…/file.rs:12:`, name a file the run reached — child modules too,
            # from a module root; only the listed ones count.
            # rustfmt names the file absolutely even when it was given a relative
            # path, so the crate prefix is stripped before the list comparison.
            fmt_drift=$(sed -nE "s/^Diff in (.*\.rs)(:[0-9]+| at line [0-9]+):$/\1/p" /tmp/fmt.log \
                | sed "s|^$PWD/||" \
                | sort -u \
                | while IFS= read -r path; do
                      grep -qxF -- "$path" /tmp/files && printf "%s\n" "$path"
                  done || true)
            # Outside the list, rustfmt rewriting a child module is inherited
            # state of the crate, not of this change; counted, never fatal.
            fmt_reached=$(sed -nE "s/^Diff in (.*\.rs)(:[0-9]+| at line [0-9]+):$/\1/p" /tmp/fmt.log \
                | sed "s|^$PWD/||" \
                | sort -u \
                | while IFS= read -r path; do
                      grep -qxF -- "$path" /tmp/files || printf "%s\n" "$path"
                  done || true)
            if [ -n "$fmt_reached" ]; then
                echo "lint-rust: formatting, $(printf "%s\n" "$fmt_reached" | grep -c .) file(s) outside the list would change too, not fatal (ADR 0070)"
            fi
            # A run that reported no diff at all and still failed could not read
            # the files; that log is short and worth printing.
            if [ "$rc" -ne 0 ] && ! grep -q "^Diff in " /tmp/fmt.log; then
                echo "lint-rust: rustfmt could not check the touched files:"
                sed "s/^/  /" /tmp/fmt.log
                status=1
            fi
        fi
        if [ -n "$fmt_drift" ]; then
            echo "lint-rust: formatting, these touched files need rustfmt --edition 2024:"
            printf "%s\n" "$fmt_drift" | sed "s/^/  /"
            echo "lint-rust: $(printf "%s\n" "$fmt_drift" | grep -c .) of $count touched file(s) since $SINCE"
            status=1
        else
            echo "lint-rust: formatting clean, $count touched file(s) since $SINCE"
        fi

        # Gate 2: clippy over the whole crate, and it runs whatever gate 1 said.
        # Only a finding in a touched file is fatal; the rest is the inherited
        # state of the crate, counted so the number is visible without failing.
        rc=0
        cargo clippy --all-targets --message-format=short > /tmp/clippy.log 2>&1 || rc=$?
        # `--message-format=short` prints `path:line:col: warning: …`; the summary
        # line that ends a build names no path and is skipped by the pattern.
        touched=$(grep -E "^[^:]+\.rs:[0-9]+:[0-9]+: (warning|error):" /tmp/clippy.log \
            | while IFS= read -r line; do
                  path=${line%%:*}
                  grep -qxF -- "$path" /tmp/files && printf "%s\n" "$line"
              done || true)
        elsewhere=$(grep -E "^[^:]+\.rs:[0-9]+:[0-9]+: (warning|error):" /tmp/clippy.log \
            | while IFS= read -r line; do
                  path=${line%%:*}
                  grep -qxF -- "$path" /tmp/files || printf "%s\n" "$line"
              done | grep -c . || true)
        if [ -n "$touched" ]; then
            echo "lint-rust: clippy, findings in touched files:"
            printf "%s\n" "$touched" | sed "s/^/  /"
            status=1
        else
            echo "lint-rust: clippy clean, no finding in the touched files"
        fi
        if [ "$elsewhere" -gt 0 ]; then
            echo "lint-rust: clippy, $elsewhere finding(s) in files this change did not touch, not fatal (ADR 0070)"
        fi
        if [ "$rc" -ne 0 ]; then
            echo "lint-rust: clippy did not run to completion:"
            tail -40 /tmp/clippy.log | sed "s/^/  /"
            status=1
        fi

        [ "$status" -eq 0 ] || exit 1
    '
