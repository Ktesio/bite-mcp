+++
id = "asm-nvdjzd"
kind = "assumption"
title = "keep existing source values, add disk_fallback"
created = "2026-12-11"
links = ["depends_on:int-gjwx9v"]
paths = ["crates/bite-bridge/src/bin/bite-fake-helper.rs", "crates/bite-core/src/registry.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/mcp.rs", "crates/bite-mcp/tests/mail_disk_tools.rs"]
tags = ["architecture", "compat", "config", "confirmed", "contract", "deps", "install", "launchd", "liveness", "mail", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 1.0
leash = 2
+++

On a disk fallback the reply keeps the answering path's own source (index or live for the search) and adds disk_fallback with the reason token; mail_accounts and mail_mailboxes_list answered by Apple Events get source apple_events plus disk_fallback

Assumed: keep existing source values, add disk_fallback
