+++
id = "dec-2ked01"
kind = "decision"
title = "An .emlx read fails with one MailEmlxReadError whose token is the fallback reason, in one vocabulary"
created = "2026-12-11"
links = ["implements:int-p4r0ks"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailEmlxLocateTests.swift"]
tags = ["mail", "public-api"]
+++

Taken without asking while building tsk-a1hh8c. `MailDiskReader.emlx(rowid:)` throws only `MailEmlxReadError`, and `token` is what the caller reports when it falls back to Apple Events. The locator's own tokens: `partial` (only `<ROWID>.partial.emlx`), `missing` (no row, no mailbox row, no mailbox folder, no file: not downloaded), `unreadable` (EPERM/EACCES on a folder or the file, or the file stage did not answer within `fileDeadlineMs`), `malformed` (a hostile shape: a url or name that would leave its folder, a link on the path or as the file, a FIFO or a folder named like the file, a file replaced or changed while read) and `too_large` (larger than `MailEmlxLocate.maxFileBytes`, never read). The parser's (`malformed`, `too_large`, `truncated`, `unsupported`) and the reader's (`no_access`, `not_found`, `unknown_schema`, `open_failed`, `query_error`, `account_names_unavailable`) map through `init(_:)` with the same token. A refusal under ac4 is `malformed` rather than a new token, so the vocabulary stays the one the parser already uses for a hostile file. No token holds a path, a name or an id.
