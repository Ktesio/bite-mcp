+++
id = "asm-6rs8e5"
kind = "assumption"
title = "A message whose file is partial or missing is indexed with its title and sender only and re-read at later p..."
created = "2026-12-12"
links = ["depends_on:int-20h904"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift"]
tags = ["architecture", "confirmed", "contract", "deps", "mail", "permissions", "privacy", "public-api", "resilience", "schema", "search", "security", "status", "tcc", "unattended", "ux"]
confidence = 1.0
leash = 2
+++

A message whose file is partial or missing is indexed with its title and sender only and re-read at later passes until its body arrives
