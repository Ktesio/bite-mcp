+++
id = "dec-agt5y6"
kind = "decision"
title = "Each mirror keeps the pass start of its last sync as watermark_ms and the next pass reads only what is newer"
created = "2026-12-09"
links = ["implements:int-zaz9hs", "depends_on:dec-d5nwnj"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift", "docs/protocol.md"]
tags = ["unattended", "notes", "messages", "schema"]
subject = "mirror delta watermark"
+++

Taken without asking on 2026-12-09, while nobody could answer. Every entry of the `mirrors` record in crawl-state.json gains `watermark_ms`: the time the pass began, written when the mirror ends `synced`, and carried unchanged across the `pending` an entry shows while a later pass runs and across any pass in which the mirror did not sync (a failed pass keeps the older watermark, so nothing between the two is skipped). The Notes and Messages mirrors read only items modified (notes) or dated (messages) after it, minus a five-minute overlap against a clock or a write that lands late, and ingest upserts by id so the overlap costs nothing; the first pass (no watermark) reads everything. `rows` stays the count staged by that pass. Calendar, Reminders and Contacts keep their present full reads (their stores are small and a delete must show). The Rust status reads `synced`, `reason`, `at_ms` and `rows` as before and ignores the new key; docs/protocol.md names it. Over a watermark in a file of its own: one writer, one file, the crawl state, as dec-9qpx75 chose for the heartbeat.
