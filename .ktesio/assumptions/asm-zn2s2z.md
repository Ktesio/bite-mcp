+++
id = "asm-zn2s2z"
kind = "assumption"
title = "The id in a disk reply is the message ROWID, which is Mail's scripting id, so a disk id can be passed to th..."
created = "2026-12-11"
links = ["depends_on:int-gjwx9v"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskReadTests.swift"]
tags = ["architecture", "confirmed", "contract", "deps", "mail", "privacy", "public-api", "schema", "security", "unattended"]
confidence = 1.0
leash = 2
+++

The id in a disk reply is the message ROWID, which is Mail's scripting id, so a disk id can be passed to the existing follow-up tools
