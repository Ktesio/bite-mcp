+++
id = "asm-044d6q"
kind = "assumption"
title = "`status` prints the same keys with `available: false` and exit 0; `install` and `uninstall` exit 1 with an ..."
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/cli.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/src/login_item.rs", "crates/bite-mcp/src/setup.rs", "crates/bite-mcp/tests/common/mod.rs", "crates/bite-mcp/tests/login_item.rs", "docs/permissions.md"]
tags = ["compat", "public-api", "resilience", "tcc", "ux"]
confidence = 0.7
leash = 2
+++

How the three commands behave where there is no launchd

Assumed: `status` prints the same keys with `available: false` and exit 0; `install` and `uninstall` exit 1 with an error that says launchd is macOS only
