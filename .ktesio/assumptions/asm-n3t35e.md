+++
id = "asm-n3t35e"
kind = "assumption"
title = "It keeps running: there is no new bite to start, and launchd would fail to relaunch it every ten seconds"
created = "2026-12-08"
links = ["depends_on:int-wnwg1w"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/tests/daemon.rs"]
tags = ["deps", "liveness", "process", "public-api", "resilience", "schema", "scope", "tcc", "testing", "unattended", "ux"]
confidence = 0.7
leash = 2
+++

What the daemon does when the bite it started from is gone from disk but nothing replaced it (a `cargo clean`)

Assumed: It keeps running: there is no new bite to start, and launchd would fail to relaunch it every ten seconds
