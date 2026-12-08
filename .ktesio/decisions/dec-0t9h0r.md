+++
id = "dec-0t9h0r"
kind = "decision"
title = "A crawl starts only when the crawl state is a whole interval old and this daemon has not started one in that interval"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["unattended", "resilience"]
subject = "crawl-spacing"
+++

Taken without asking, on the reviewer's finding that nothing else bounds the daemon's own spawn rate. Every crawl passes three gates before the watermark: the crawl state must be 15 minutes old, whatever wrote it (a crawl that fails at once is then not retried on every tick, and a bulk job's write holds the spacing too, since Mail is busy with it), and the daemon must not have started a crawl inside that interval (a worker that dies before writing any state leaves the crawl state as it was). The first is also the whole of a cancel's hold.
