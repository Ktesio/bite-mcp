+++
id = "les-bcs9k2"
kind = "lesson"
title = "A targeted cargo test run does not build a sibling crate's binaries: tests that need one build it on demand"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/tests/common/mod.rs"]
tags = ["testing", "cargo"]
+++

What went wrong: the end-to-end tests locate `bite-fake-helper`, a bin of bite-bridge, in `target/debug/`. Only a whole-workspace build puts it there, so a task's own check (`cargo test -p bite-mcp --test login_item`) failed with "not built — run `cargo test --workspace`" once the file was gone, and a per-task verify runs its check before the workspace lane. What to do instead: the shared lookup builds the binary when it is missing, with the cargo that ran the tests (`env!("CARGO")`) and the workspace manifest, and lets concurrent tests take turns on cargo's lock. Example: `ensure_fake_helper` in tests/common/mod.rs.
