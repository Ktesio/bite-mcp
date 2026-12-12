+++
id = "asm-ccmwz1"
kind = "assumption"
title = "Unmatched candidates: the first that could not be checked keeps its token, else missing; full beside partial hides it"
created = "2026-12-12"
links = ["depends_on:int-x6p2nj"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskFixture.swift", "docs/protocol.md"]
tags = ["mail", "unattended"]
confidence = 0.75
leash = 2
+++

Calls made without asking in tsk-wscw0r. (1) Mixed failures: when no candidate matches, the reason is the first candidate that could not be checked, in this order: a path refused while locating (a link, EPERM, not a regular file, a realpath outside V<n>), then a read or header failure in candidate order (uid before ROWID, store folders GUID-first, full files before partial); a partial file whose top headers the parser refuses is `partial`. Only when every candidate was read and simply did not match is it `missing`. A refused path no longer stops the other candidates from being tried (it is never followed). (2) In one store folder a full `<n>.emlx` stands for its number and the `<n>.partial.emlx` beside it is not looked at, as before. (3) The probe reports the first candidate found (full first) with that number's shape. (4) Test fixtures give every inserted row a stored Message-ID `<fixture-<uid or rowid>@bite.test>` through a trigger in `MailDiskFixture.schema`, and `putEmlx` writes it by default.
