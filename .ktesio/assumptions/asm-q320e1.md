+++
id = "asm-q320e1"
kind = "assumption"
title = "Two more: `starting` inside the window after a registration and `not_running` after it, and a `by_hand` fla..."
created = "2026-12-08"
links = ["depends_on:int-6e1r07"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["confirmed", "deps", "liveness", "permissions", "privacy", "process", "public-api", "release", "resilience", "schema", "scope", "security", "status", "tcc", "testing", "unattended", "ux"]
confidence = 0.7
leash = 2
+++

Indexer states beyond the four the intent names

Assumed: Two more: `starting` inside the window after a registration and `not_running` after it, and a `by_hand` flag when the daemon that is alive was not started by launchd. Idle, running, blocked and backoff keep their meanings for a daemon that is alive
