+++
id = "asm-pc2kwm"
kind = "assumption"
title = "all mailboxes"
created = "2026-12-12"
links = ["depends_on:int-x6p2nj"]
paths = ["PRIVACY.md", "README.md", "crates/bite-core/src/registry.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "docs/configuration.md", "docs/permissions.md", "docs/protocol.md", "docs/setup.md"]
tags = ["architecture", "ci", "clock", "compat", "concurrency", "config", "confirmed", "contacts", "contract", "deps", "format", "install", "launchd", "liveness", "mail", "messages", "notes", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "safety", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 0.85
leash = 2
+++

A disk search with no mailbox covers every mailbox of every account (or the account given); a named mailbox covers that name in every account

Assumed: all mailboxes
