+++
id = "dec-41zsv7"
kind = "decision"
title = "No-body choice: mail-no-body marker, read in spawn_crawl, set only by rebuild, kept by wipe, status mail_bodies off"
created = "2026-12-12"
links = ["implements:asm-zzzgf9"]
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "docs/protocol.md", "PRIVACY.md"]
+++

Builds asm-zzzgf9 in tsk-p16wt0. `index rebuild --no-body` (`index_rebuild {no_body: true}`) writes `<data-dir>/mail-no-body` (`{"at_ms"}`, through `fsops::write_private`, 0600); a rebuild without `no_body` removes it (missing is fine). A marker that cannot be written or removed fails the rebuild with `index_error` before any spawn. `index::spawn_crawl`, the one place that builds the worker's arguments, passes `--no-body` when the call asks for it or the marker is there (`worker_no_body`), so the daemon's tick and a server's lazy start (`{}`) leave bodies out too. Anything at the marker's name counts, a dangling link included (doubt goes to no bodies). `index wipe` keeps it (a setting, not index data) and removes `mail-disk-snapshot.bin`, `mail-disk-suspicious` and half-written `<name>.<unique>.tmp` copies (`remove_mail_disk_snapshot`). `bite index status` carries top-level `mail_bodies: "off"` only while the marker exists (`StatusParts.no_body`, read in `status()`), like `purge_scopes` only when any; documented in the protocol.md skeleton. Swift side: `MailDiskCrawl.run(storeBody: false)` reads no .emlx, never queues a body retry (a row staged title-only gets `bodyTries = maxBodyRetries`, and `needs` reports no `bodyRetry` with bodies off), does not count bodiesMissing, and still holds a changed row whose body is indexed; a `--full` with bodies (restageAll) brings bodies back.
