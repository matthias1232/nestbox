# ADR 0070 — Rust formatting is enforced on touched files

Status: Accepted
Date: 2026-11-05

## Context

`deploy/scripts/lint-rust.sh` (package H5, commit `f301ff9`) runs `cargo fmt --check` and
`cargo clippy` inside the pinned `rust:1.90-bookworm` image, because the dev host has no
`rustfmt` and no `clippy`. It checks the whole crate, and the crate has never been formatted:
neither tool existed next to the compiler while it was written, so nothing enforced either.

Measured with that script on the box, at the round base `7e3ad7c`:

- **262 files** of `services/control-api-rust` want formatting, **227 of them under `src/`**.
- The 30 Rust files round 1 touched are not a 30-file change: five of them are module roots
  (among them `api/mod.rs`, `domain/mod.rs`, `services/mod.rs` and `store/postgres/mod.rs`),
  `rustfmt` follows `mod` declarations, and a run over that list rewrote **190 files /
  10 118 insertions**. That run was taken on the box and reverted.

So the gate as shipped fails on every change for reasons that predate it, and the only ways
to satisfy it are both bad: reformat 262 files in one commit, which buries every real change
under a diff nobody can review, or keep the gate red, which teaches people to ignore it.

H5 also recorded the second half of the problem: the script stopped at the formatting gate,
so **clippy never ran at all**. A formatting problem in a file nobody touched could hide a
warning in the file being reviewed.

## Decision

**Format on touch, and keep the two gates independent.**

1. The script takes `FMT_BASE` (default `7e3ad7c`, the round base). The file list is every
   `.rs` file changed since it, taken from git rather than guessed:
   `git diff --name-only --diff-filter=AMR $FMT_BASE -- 'services/control-api-rust/**/*.rs'`.
2. `rustfmt --edition 2024 --check` runs on that list. Because `rustfmt` follows `mod`
   declarations, the run also reports files outside the list; those `Diff in <path>` blocks
   are counted and reported, never fatal. Only the listed paths decide the exit code.
3. `cargo clippy --all-targets --message-format=short` runs **always**, whatever the
   formatting gate said. A finding whose path is in the list fails the run and is printed;
   the findings elsewhere are counted and reported as inherited state.
4. `FMT_BASE=` (empty) means the whole crate — the switch a deliberate full reformat would
   use, and the only way to get one.
5. CI runs the same script with `FMT_BASE` set to the merge base of the pull request, so a
   branch is graded on the files it changes, not on the tree it inherits.

A file that nobody touched stays byte-identical. Formatting a listed file is done with
`rustfmt --edition 2024 <list>`; the files reached through a module root are then restored
with `git checkout --`, and only the listed ones are committed. That is what the two
`R2-09` commits contain.

## Consequences

- The crate reaches the formatted shape one touch at a time. A review sees the touched files
  and their real change, not a 262-file reformat.
- The two gates are independent: an unformatted file outside the change can no longer stop
  clippy from reporting a warning inside it.
- The one-off reformat is still there to do, and it is now a decision with a number behind
  it: 262 files, 190 of them only reachable through a module root. When it is taken, it is
  its own package, run with `FMT_BASE=` so the list is the whole crate.
- A new file is always in the list, so new code is formatted and lint-clean from its first
  commit. The gate gets stricter as the crate is touched, never looser.
- The cost is that two files in the same crate can look different until both are touched.
  That is visible and temporary; the alternative is invisible and permanent.
