+++
id = "dec-4z5kdy"
kind = "decision"
title = "A tick starts a delta crawl once the last completed crawl is 15 minutes old and the spacing gates in front of it..."
created = "2026-12-07"
supersedes = ["dec-trjfft"]
paths = ["crates/bite-mcp/src/daemon.rs"]
tags = ["ux"]
subject = "how-old-last-completed-crawl-may"
+++

...have passed

Islam chose 15 minutes (ticks every 60 s) over 5 and 60: recent mail becomes searchable within a quarter of an hour without keeping Mail's Apple Event layer busy with near-constant crawls. A constant in the daemon for this slice; a config key can follow in the resilience intent. The watermark is the last of the gates a crawl passes: the crawl-spacing and failure-backoff-ladder decisions come first.
