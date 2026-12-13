+++
id = "dec-5v7xps"
kind = "decision"
title = "The --emlx probe prints one JSON object of path shapes for the newest messages, no name, id, path or value"
created = "2026-12-11"
links = ["implements:int-p4r0ks"]
supersedes = ["dec-50m46z"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailEmlxLocateTests.swift"]
tags = ["mail", "privacy"]
+++

Restates dec-50m46z after review: a bad count no longer exits 2. `bite-crawl --mail-disk-probe --emlx [--emlx-count N]` reads N through `MailEmlxLocate.probeCount(arguments:)`: the integer after `--emlx-count`, clamped to 1..20, and the default 5 when the flag is absent or its value is missing or not an integer; the value is only read, never consumed, so a flag after it is still a flag. The probe prints its JSON and exits 0 whatever it is given. It prints one object with sorted keys: `state` (`ready` or the reader's token), `count`, `elapsed_ms`, `stopped` (`deadline` or null) and `messages`, each `{found, kind, shape, via, size, reason}` with null where it does not apply. The messages are the N highest ROWIDs with deleted = 0. `kind` is emlx, partial or missing; `shape` replaces each folder by its class (uuid, mbox, guid for a UUID below a mailbox, Data, Messages, digit, else name) and the file by ROWID.emlx, ROWID.partial.emlx or name; `via` is computed or search; `size` is <1KB, <100KB, <1MB, <10MB or bigger; `reason` is partial, too_large or the failure token. The probe never reads a file's bytes; with --emlx, --schema is not printed beside it. The database stage keeps the reader's 5 s bound and the file stage one MailDisk.deadlineMs budget for all messages.
