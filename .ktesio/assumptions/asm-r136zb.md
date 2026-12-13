+++
id = "asm-r136zb"
kind = "assumption"
title = "removed flag on the staged record"
created = "2026-12-12"
links = ["depends_on:int-20h904"]
paths = ["crates/bite-bridge/src/bin/bite-fake-helper.rs", "crates/bite-index/src/lib.rs", "crates/bite-index/src/store.rs", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/tests/daemon.rs"]
tags = ["architecture", "ci", "clock", "compat", "concurrency", "config", "confirmed", "contract", "deps", "install", "launchd", "liveness", "mail", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 1.0
leash = 2
+++

A removed message is a staged record with removed true; ingest deletes the row by (app, account, id) and the purge scopes still win over a later re-add

Assumed: removed flag on the staged record
