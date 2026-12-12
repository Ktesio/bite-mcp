+++
id = "asm-ra8rmz"
kind = "assumption"
title = "The reason is appended to the error's message as `; disk_fallback: <token>`, the same word the successful r..."
created = "2026-12-12"
links = ["depends_on:int-x6p2nj"]
paths = ["crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/maildisk.rs", "crates/bite-mcp/src/mcp.rs", "crates/bite-mcp/tests/mail_disk_tools.rs", "docs/protocol.md"]
tags = ["architecture", "compat", "config", "confirmed", "contract", "deps", "install", "launchd", "liveness", "mail", "messages", "notes", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 0.9
leash = 2
+++

The reason is appended to the error's message as `; disk_fallback: <token>`, the same word the successful reply uses; the error code and fix stay as they are
