+++
id = "asm-1ezfnm"
kind = "assumption"
title = "The absolute path of the `bite` that ran `daemon install`, symlinks left in place: a package manager's syml..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/cli.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/tests/common/mod.rs", "crates/bite-mcp/tests/daemon.rs", "crates/bite-mcp/tests/login_item.rs"]
tags = ["deps", "liveness", "process", "public-api", "resilience", "schema", "scope", "tcc", "testing", "unattended", "ux"]
confidence = 0.75
leash = 2
+++

Which program path the agent's plist runs

Assumed: The absolute path of the `bite` that ran `daemon install`, symlinks left in place: a package manager's symlink (Homebrew's bin/bite) keeps pointing at the new version after an upgrade, and a replaced file makes the running daemon step aside
