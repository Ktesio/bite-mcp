+++
id = "dec-301n0e"
kind = "decision"
title = "A crawl state is moved aside only for bad content; an I/O error reading a plain file is unknown for the tick, never..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-bj7vt1"]
paths = ["crates/bite-mcp/src/daemon.rs", "docs/protocol.md", "docs/configuration.md"]
tags = ["unattended", "resilience"]
+++

...moved, and resets the first-seen clock

Taken on the slc-vxxn2b review (R5), 2026-12-10, refining dec-bj7vt1. `read_crawl_state_file` returns `(Seen, CrawlStateRead)`: Missing (no file, or gone mid-read), Readable, BadContent (not a plain file: link or directory; over 1 MiB; not JSON; no non-empty string `state`), ReadFailed (any other error from `symlink_metadata` or the read of a plain file: EACCES, EIO, EMFILE, ETIMEDOUT...). Both BadContent and ReadFailed read `unknown` and start no crawl. `look_after_unreadable` counts and moves only BadContent; every other read (ReadFailed included) resets `UNREADABLE_SINCE_MS`, so an I/O error that lasts 15 minutes never moves a valid file (watermark, cursor, mirrors, failures). `read_crawl_state_from` keeps its signature for status and doctor.
