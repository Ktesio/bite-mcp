+++
id = "asm-2e23nr"
kind = "assumption"
title = "additive size key"
created = "2026-12-11"
links = ["depends_on:int-p4r0ks"]
paths = ["crates/bite-bridge/src/bin/bite-fake-helper.rs", "crates/bite-core/src/registry.rs", "crates/bite-mcp/src/dispatch.rs", "crates/bite-mcp/src/maildisk.rs", "crates/bite-mcp/src/mcp.rs", "crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskRPCTests.swift", "crates/bite-mcp/tests/mail_disk_tools.rs"]
tags = ["architecture", "compat", "config", "confirmed", "contract", "deps", "install", "launchd", "liveness", "mail", "permissions", "privacy", "process", "public-api", "release", "resilience", "review", "schema", "scope", "search", "security", "stand-in", "status", "store", "tcc", "testing", "unattended", "ux"]
confidence = 1.0
leash = 2
+++

Attachment entries on disk carry name, index and size; size is an additive key the Apple Events path does not have

Assumed: additive size key
