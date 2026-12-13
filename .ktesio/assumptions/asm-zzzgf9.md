+++
id = "asm-zzzgf9"
kind = "assumption"
title = "remember"
created = "2026-12-12"
links = ["depends_on:int-x6p2nj"]
paths = ["PRIVACY.md", "README.md", "crates/bite-core/src/registry.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "docs/configuration.md", "docs/permissions.md", "docs/protocol.md", "docs/setup.md"]
tags = ["architecture", "ci", "clock", "compat", "concurrency", "config", "confirmed", "contacts", "contract", "deps", "format", "install", "launchd", "liveness", "mail", "messages", "notes", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "safety", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 0.85
leash = 2
+++

`rebuild --no-body` is remembered (a marker in the data dir): every later pass stores no bodies until an explicit rebuild without it

Assumed: remember
