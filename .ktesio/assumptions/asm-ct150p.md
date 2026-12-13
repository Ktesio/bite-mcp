+++
id = "asm-ct150p"
kind = "assumption"
title = "One pure function in the daemon gives the earliest moment the gates let a crawl start; decide asks whether ..."
created = "2026-12-08"
links = ["depends_on:int-6e1r07"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["confirmed", "deps", "liveness", "permissions", "privacy", "process", "public-api", "release", "resilience", "schema", "scope", "security", "status", "tcc", "testing", "unattended", "ux"]
confidence = 0.75
leash = 2
+++

How status and the daemon agree on when a crawl is due

Assumed: One pure function in the daemon gives the earliest moment the gates let a crawl start; decide asks whether that moment has come and status reports it. The daemon's table test keeps decide's behaviour pinned
