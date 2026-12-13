+++
id = "asm-09ssm8"
kind = "assumption"
title = "refuse with running_elsewhere"
created = "2026-12-07"
links = ["depends_on:int-ahed10"]
paths = ["crates/bite-mcp/src/cli.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/tests/daemon.rs"]
tags = ["public-api", "resilience", "schema", "tcc"]
confidence = 0.8
leash = 2
+++

Whether a second `bite daemon run` is refused

Assumed: refuse with running_elsewhere
