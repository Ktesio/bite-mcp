+++
id = "asm-g97nca"
kind = "assumption"
title = "Always, with state not_installed when no agent is registered: one shape for every reader, where today the k..."
created = "2026-12-08"
links = ["depends_on:int-6e1r07"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["confirmed", "deps", "liveness", "permissions", "privacy", "process", "public-api", "release", "resilience", "schema", "scope", "security", "status", "tcc", "testing", "unattended", "ux"]
confidence = 0.7
leash = 2
+++

Whether indexer is printed when no daemon ever ran

Assumed: Always, with state not_installed when no agent is registered: one shape for every reader, where today the key appears only after a first tick
