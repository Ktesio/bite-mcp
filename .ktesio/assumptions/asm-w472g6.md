+++
id = "asm-w472g6"
kind = "assumption"
title = "A file is accepted on a Message-ID match, else on date within one second and the same sender address; anyth..."
created = "2026-12-12"
links = ["depends_on:int-x6p2nj"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxCensus.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskRPCTests.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailEmlxLocateTests.swift", "docs/protocol.md"]
tags = ["architecture", "compat", "config", "confirmed", "contract", "deps", "format", "install", "launchd", "liveness", "mail", "messages", "notes", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "safety", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 0.7
leash = 2
+++

A file is accepted on a Message-ID match, else on date within one second and the same sender address; anything unproven is `missing` and goes to Apple Events
