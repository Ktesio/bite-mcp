+++
id = "asm-ez5rk8"
kind = "assumption"
title = "as stated"
created = "2026-12-11"
links = ["depends_on:int-gjwx9v"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDisk.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-mcp/swift/Sources/BiteHelper/main.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskRPCTests.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskReadTests.swift"]
tags = ["architecture", "confirmed", "contract", "deps", "mail", "privacy", "public-api", "schema", "security", "unattended"]
confidence = 1.0
leash = 2
+++

Account names and addresses come from the Accounts database beside the user's Library (ZACCOUNT by the UUID in a mailbox url), read-only; when that cannot be read, accounts, mailboxes and any account filter fall back with reason account_names_unavailable while an unfiltered search still goes to disk

Assumed: as stated
