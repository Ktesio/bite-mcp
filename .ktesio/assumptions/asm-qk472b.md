+++
id = "asm-qk472b"
kind = "assumption"
title = "The disk-path switch is an environment variable only, no config key, for 0.7.0"
created = "2026-12-12"
links = ["depends_on:int-x6p2nj"]
paths = ["crates/bite-mcp/src/maildisk.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskWorkerTests.swift", "docs/permissions.md"]
tags = ["architecture", "compat", "config", "confirmed", "contract", "deps", "install", "launchd", "liveness", "mail", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 1.0
leash = 2
+++

The disk-path switch is an environment variable only, no config key, for 0.7.0
