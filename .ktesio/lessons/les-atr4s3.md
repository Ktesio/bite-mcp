+++
id = "les-atr4s3"
kind = "lesson"
title = "The verify lanes run on macOS only, and the msrv lane is the one Linux compile: compile the other configuration here..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/login_item.rs"]
tags = ["testing", "ci"]
+++

...before pushing

What went wrong: the volume check of the login item used three `libc` items that exist on macOS only, every local lane was green, and the PR's first CI run failed in `msrv`, the one job that compiles on Linux; the first fix still called the macOS-only arm from code compiled everywhere, and only a second look caught it. What to do instead: anything behind a platform cfg gets compiled in the other configuration before a push: copy the files with such cfgs aside, replace `target_os = "macos"` with another value, run `cargo clippy -p <crate> --all-targets -- -D warnings` (the dependencies' clippy artifacts are warm, so it takes seconds), and copy the files back; helpers only macOS's tests use are compiled out with them, and a doc that a fence test reads goes into the commit that adds the field it documents.
