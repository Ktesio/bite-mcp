+++
id = "asm-r7d5kp"
kind = "assumption"
title = "A partly downloaded .emlx that holds the text is served with partial: true"
created = "2026-12-12"
links = ["depends_on:int-x6p2nj"]
paths = ["crates/bite-core/src/registry.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailEmlxLocateTests.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailEmlxTests.swift", "docs/protocol.md"]
tags = ["architecture", "compat", "config", "confirmed", "contract", "deps", "format", "install", "launchd", "liveness", "mail", "messages", "notes", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "safety", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 0.9
leash = 2
+++

A .partial.emlx that holds the message's text is served from disk with partial: true, instead of always falling back (changes int-p4r0ks#ac2); measured on a real Mac: most inbox files there are partial, and they hold the text

Assumed: serve
