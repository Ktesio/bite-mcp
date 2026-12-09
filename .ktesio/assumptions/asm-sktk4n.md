+++
id = "asm-sktk4n"
kind = "assumption"
title = "A Messages row with no text to recover (attachment alone, unrecognised attributedBody, no guid) is skipped and..."
created = "2026-12-09"
links = ["implements:int-zaz9hs"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MessagesMirror.swift"]
tags = ["messages", "unattended"]
confidence = 0.8
leash = 2
+++

...counted, not a failed read

Taken without asking on 2026-12-09, building tsk-sp8y5t. When `text` is NULL or empty the reader recovers the plain text from `attributedBody` by the common typedstream scan (the string after the `NSString` marker, a `+` type byte, then a one-byte, 0x81 16-bit or 0x82 32-bit little-endian length). U+FFFC (the attachment placeholder) is removed and the text trimmed; a row left with no text, or with no guid, is skipped, counted in `ChatDatabase.skipped`, and the count is written to the worker's stderr. The mirror still ends synced; `rows` is what was staged. If skipped rows should show in the status (a count in the mirror entry), that is a protocol change to make on purpose.
