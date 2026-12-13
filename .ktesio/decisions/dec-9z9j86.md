+++
id = "dec-9z9j86"
kind = "decision"
title = "The indexer never raises a permission dialog: access is reported, fixed by one command, and picked up by itself"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/doctor.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift"]
tags = ["tcc", "ux"]
subject = "tcc-prompt-policy"
+++

Islam chose report-and-heal over self-prompting: neither the indexer nor the crawl worker calls anything that can show a macOS permission dialog, because a dialog from a background process arrives with no context. A missing access is a `blocked` crawl state with a reason, the indexer re-probes every few minutes and resumes on its own, and `bite doctor --fix` is the one place a prompt comes from, run so the grant lands on the indexer's identity. Full Disk Access (Messages) cannot be prompted at all: the fix command opens that Settings pane and the person adds the indexer by hand.
