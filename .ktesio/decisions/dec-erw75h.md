+++
id = "dec-erw75h"
kind = "decision"
title = "A source that is not synced names one reason, from a vocabulary both sides pin; a read that failed is one"
created = "2026-12-08"
links = ["implements:int-6e1r07"]
supersedes = ["dec-0xmsvv"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift"]
tags = ["unattended", "schema", "review"]
subject = "coverage-reasons"
+++

Taken without asking on 2026-12-08, while nobody could answer; restates dec-0xmsvv with one word the review of the mirror record asked for. A source in `coverage` that is not synced names one reason, a word both sides can pin: `never_crawled` (no crawl ever completed for it, or no mirror record exists, as for Notes and Messages until their mirrors land), `pending` (a crawl is alive and has not reached the mirror), `not_reached` (the last pass ended before the mirrors: it failed, was cancelled, or waited for Mail), `crawling` (Mail's first or catch-up crawl is alive and no watermark is fresh), `waiting_mail` (Mail is not answering the crawler), `crawl_failed` (the last crawl failed), `stale` (the last sync is older than the refresh interval and nothing is crawling), `needs_permission`, `timeout`, `read_failed` and `write_failed` (a mirror's own outcome in the last pass). The permissions and Notes parts add `full_disk_access` and `app_not_running`. `waiting_mail` is kept over mapping it to `app_not_running`: until the permissions part's probe tells Mail closed from automation refused, the honest word is that Mail is not answering, and the hint says both things to do. `read_failed` is new: the mirrors used to drop the answer of a read that stopped halfway and stage what they had, which passed for an empty list; such a mirror is not synced and says why, and the job still goes on as it did. A reason this build does not know is passed through as written.
