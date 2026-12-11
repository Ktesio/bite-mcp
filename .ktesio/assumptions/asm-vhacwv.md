+++
id = "asm-vhacwv"
kind = "assumption"
title = "A body filter, and any request the disk path does not implement, falls back with reason body_filter or unsu..."
created = "2026-12-11"
links = ["depends_on:int-gjwx9v"]
paths = ["crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-mcp/swift/Sources/BiteHelper/main.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskRPCTests.swift"]
tags = ["mail"]
confidence = 1.0
leash = 50
+++

A body filter, and any request the disk path does not implement, falls back with reason body_filter or unsupported; bodies belong to the next part
