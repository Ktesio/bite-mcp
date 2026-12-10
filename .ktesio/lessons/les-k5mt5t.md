+++
id = "les-k5mt5t"
kind = "lesson"
title = "Run the release-mode tests before tagging: the tag's workflow runs them and the PR lanes do not"
created = "2026-12-10"
paths = [".github/workflows/release.yml", "crates/bite-index/src/store.rs"]
tags = ["release", "ci", "testing"]
+++

What went wrong: v0.6.0 was tagged on a main whose every lane was green, and the release workflow failed at `cargo test --workspace --release`, before it published anything. A release build behaved differently from the debug one the lanes run: a garbage manifest panics inside the storage library in debug (which `open` turned into `IndexError::Corrupt`) but returns `LanceError(IO): file size is too small` in release, so the store classifier called it the environment and never rebuilt a corrupt store; and a fresh store opened by eight threads at once failed in release only, because the manifest `open` had just started loading was not yet written (debug timing hid it). The workflow stops at the first failing package, so the second failure showed only after the first was fixed. What to do instead: before pushing a release tag, run `cargo test --workspace --release --no-fail-fast` (about 15 minutes cold, a few warm), read every failure, and only then tag. Test the same input in both profiles when code reads a library's error text or panics. Re-pointing a tag whose workflow failed before any publish step is safe; check crates.io and the GitHub releases first.
