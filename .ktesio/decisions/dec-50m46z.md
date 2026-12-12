+++
id = "dec-50m46z"
kind = "decision"
title = "The --emlx probe prints one JSON object of path shapes for the newest messages, no name, id, path or value"
created = "2026-12-11"
links = ["implements:int-p4r0ks"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailEmlxLocateTests.swift"]
tags = ["mail", "privacy"]
+++

Taken without asking while building tsk-a1hh8c, so the unverified .emlx layout (asm-kmhj1p) can be checked on a real Mac. `bite-crawl --mail-disk-probe --emlx [--emlx-count N]` (default 5, clamped to 1..20; a non-integer is a usage error, exit 2) prints one object with sorted keys: `state` (`ready` or the reader's token), `count`, `elapsed_ms`, `stopped` (`deadline` or null) and `messages`, each `{found, kind, shape, via, size, reason}` with null where it does not apply. The messages are the N highest ROWIDs with deleted = 0 (ROWID order, not date_received, so the primary key answers it on a large store). `kind` is emlx, partial or missing; `shape` replaces each folder by its class (uuid, mbox, guid for a UUID below a mailbox, Data, Messages, digit, else name) and the file by ROWID.emlx, ROWID.partial.emlx or name; `via` is computed or search; `size` is <1KB, <100KB, <1MB, <10MB or bigger; `reason` is partial, too_large or the failure token. The probe never reads a file's bytes. With --emlx, --schema is not printed beside it, so the output stays one object. The database stage keeps the reader's 5 s bound and the file stage has one MailDisk.deadlineMs budget for all messages; it exits 0 whatever the state.
