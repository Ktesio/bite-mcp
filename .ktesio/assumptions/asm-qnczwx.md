+++
id = "asm-qnczwx"
kind = "assumption"
title = "The plist is under ~/Library/LaunchAgents: one file read per server start, no launchctl call"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/tests/common/mod.rs", "crates/bite-mcp/tests/mcp_smoke.rs"]
tags = ["liveness", "process", "public-api", "resilience", "schema", "scope", "tcc", "testing"]
confidence = 0.7
leash = 2
+++

How an MCP server knows an agent is registered

Assumed: The plist is under ~/Library/LaunchAgents: one file read per server start, no launchctl call
