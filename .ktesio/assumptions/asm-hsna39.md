+++
id = "asm-hsna39"
kind = "assumption"
title = "A blocked write's progress echo keeps reason and probe; every other write carries them only when given"
created = "2026-12-09"
links = ["implements:int-s3zjz1"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift"]
confidence = 0.8
leash = 3
+++

Taken without asking on 2026-12-09 while building tsk-sft57z. writeState writes `reason`/`probe` only when passed. The worker's progress closure re-publishes every state without them, so a `blocked` write that passes neither (the echo right after the block) copies them from the file when it already says `blocked`. Over threading them through CrawlState like `window`: one rule in the writer, no change to main.swift's closure.
