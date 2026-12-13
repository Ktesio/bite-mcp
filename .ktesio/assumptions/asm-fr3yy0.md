+++
id = "asm-fr3yy0"
kind = "assumption"
title = "An excluded mirror's entry has a null at_ms and (Messages) a null cursor, MirrorLog.set ignores it, and mail in..."
created = "2026-12-10"
links = ["depends_on:dec-ksw310", "implements:int-qb8863"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift"]
tags = ["status", "config"]
subject = "skip-mirrors worker details"
confidence = 0.8
leash = 2
+++

...--skip-mirrors is dropped without a stderr line

Calls made in tsk-46yqxf without asking. The excluded entry is `{synced:false, reason:"excluded", at_ms:null, rows:null, watermark_ms:null}` with the `messages` entry's `cursor` null too (the brief named the five keys; the cursor is nulled so turning the exclusion off reads chat.db from the start). `MirrorLog.begin(excluding:)` remembers the set and `MirrorLog.set` ignores a source in it, so no late report can replace `excluded`. `MirrorSource.parseList` trims spaces and ignores case; unknown words are returned and main.swift writes one stderr line each; `mail` is dropped silently (Rust refuses it at `bite config set`). `--skip-mirrors` with no following value is an empty list. The mirror block in main.swift now runs through `Mirrors.pass(excluding:run:)` in `MirrorLog.sources` order.
