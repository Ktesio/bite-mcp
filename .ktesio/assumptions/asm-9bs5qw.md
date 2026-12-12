+++
id = "asm-9bs5qw"
kind = "assumption"
title = "coverage.mail.source and source_reason are always present, null when unknown"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["mail"]
confidence = 0.8
leash = 2
+++

Taken without asking while building tsk-0hm45x (dec-xe4140: additive only). `coverage.mail` gains `source`: `disk` or `apple_events` from the crawl state's `mail_source`, null with no file, no key or any other word (an older worker); and `source_reason`: the `mail_source_reason` token (`[a-z_]{1,32}`) only when `source` is `apple_events`, else null. Both keys are always there, as the other coverage keys are. No new hint: the existing `mail_disk` hint (no_access, unknown_schema) already names the disk fast path when nothing else claims the hint. The docs/protocol.md skeleton got the two keys because the shape fence test demands it; the prose is the docs task's.
