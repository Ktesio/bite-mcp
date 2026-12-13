+++
id = "asm-kmhj1p"
kind = "assumption"
title = "The .emlx file is found by computing the Data subfolders from the message row id and, when that misses, a b..."
created = "2026-12-11"
links = ["depends_on:int-p4r0ks"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailEmlxLocateTests.swift"]
tags = ["architecture", "config", "confirmed", "contract", "mail", "messages", "notes", "permissions", "privacy", "protocol", "public-api", "schema", "security", "status", "tcc", "unattended"]
confidence = 1.0
leash = 2
+++

The .emlx file is found by computing the Data subfolders from the message row id and, when that misses, a bounded search of the mailbox's Data folder; the exact layout on this Mac is checked by a probe option the user runs
