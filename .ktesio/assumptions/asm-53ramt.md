+++
id = "asm-53ramt"
kind = "assumption"
title = "Disk records leave junk nil: envelope-v1 has no junk column, so a disk upsert clears junk the AE crawl set"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift"]
tags = ["mail"]
confidence = 0.6
leash = 2
+++

Taken without asking while building tsk-a763qz. The measured layout has no junk column (junk may live in the `flags` bits; unverified), so `junk` is omitted on disk records and the whole-row upsert leaves it null where an Apple Events crawl had set it. Revisit once the flags bits are learned from a probe.
