+++
id = "dec-qm2mbw"
kind = "decision"
title = "The lazy path decides a blocked crawl by the block's own hold, before its 15-minute cooldown"
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-x86d4b"]
supersedes = ["asm-krdgxx"]
tags = ["unattended", "permissions", "resilience"]
+++

Restates asm-krdgxx after the slice review, as dec-x86d4b built it in 34dd1ea. A `bite mcp` server that starts crawls itself (no indexer on duty) re-probes a blocked crawl on the block's own hold (2, 5 or 15 minutes by reason, the daemon's `blocked_hold_ms`), with a stamp of its own for its last real re-probe, and an access-granted stamp lifts it there too. Other crawl states keep the 15-minute per-process cooldown. Tokens that fail validation are left out of the status, never printed as null.
