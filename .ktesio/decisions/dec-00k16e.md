+++
id = "dec-00k16e"
kind = "decision"
title = "Rejected: heartbeat fields only"
created = "2026-12-07"
links = ["depends_on:int-ahed10"]
supersedes = ["asm-59rsj6"]
paths = ["CHANGELOG.md", "README.md", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/configuration.md", "docs/protocol.md"]
tags = ["public-api", "resilience", "schema", "tcc"]
+++

Islam chose otherwise: indexer in bite index status also probes the daemon pid for alive

What `indexer` in `bite index status` holds in this slice

Assumed: heartbeat fields only
