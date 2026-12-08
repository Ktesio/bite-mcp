+++
id = "dec-34snx9"
kind = "decision"
title = "refuse with running_elsewhere"
created = "2026-12-07"
links = ["depends_on:int-ahed10"]
supersedes = ["asm-09ssm8"]
paths = ["crates/bite-mcp/src/cli.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/tests/daemon.rs"]
tags = ["public-api", "resilience", "schema", "tcc"]
+++

Islam confirmed: a second bite daemon run exits 1 with running_elsewhere and the holder's pid

Whether a second `bite daemon run` is refused

Assumed: refuse with running_elsewhere
