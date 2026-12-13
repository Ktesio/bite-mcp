+++
id = "asm-gbeqbp"
kind = "assumption"
title = "A message deleted, unsent or edited in Messages after it was indexed may stay in the index until forget or a full..."
created = "2026-12-09"
links = ["implements:int-zaz9hs"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MessagesMirror.swift", "docs/protocol.md", "docs/configuration.md"]
tags = ["messages", "privacy"]
confidence = 0.7
leash = 2
+++

...rebuild

Assumed on 2026-12-09 (review-fix round of slc-hcae65) without asking: the Messages mirror reads deltas (ROWID cursor and date watermark) and ingest only upserts, so a message deleted or unsent in Messages after it was indexed stays in the index until `bite index forget --app messages` or a full rebuild, and an edit is not re-read (its date and ROWID do not change). We accept that for now and build no reconcile pass; docs/protocol.md and docs/configuration.md say so. Revisit if people search for messages they deleted, or if a cheap guid-set diff becomes available.
