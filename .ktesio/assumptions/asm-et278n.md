+++
id = "asm-et278n"
kind = "assumption"
title = "A disk pass keeps a snapshot file of (id, mailbox, read, flagged) for the live rows of the horizon in the d..."
created = "2026-12-12"
links = ["depends_on:int-20h904"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift"]
tags = ["architecture", "confirmed", "contract", "deps", "mail", "permissions", "privacy", "public-api", "resilience", "schema", "security", "status", "tcc", "unattended", "ux"]
confidence = 1.0
leash = 2
+++

A disk pass keeps a snapshot file of (id, mailbox, read, flagged) for the live rows of the horizon in the data dir to find changed and removed messages; it is rebuilt from scratch when missing, which re-stages everything once
