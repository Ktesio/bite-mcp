+++
id = "asm-19f2kz"
kind = "assumption"
title = "The .emlx search and read bounds: 1024 folders, 10,000 entries each, depth 8, 2 s; 3 s file stage; 65 MiB file"
created = "2026-12-11"
links = ["implements:int-p4r0ks"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift"]
tags = ["mail"]
confidence = 0.7
leash = 2
+++

Taken without asking while building tsk-a1hh8c. The fallback search of a mailbox folder (breadth first, never into a link or a nested .mbox) lists at most `searchMaxDirs` 1024 folders, reads at most `searchMaxEntriesPerDir` 10,000 entries of one folder, goes at most `searchMaxDepth` 8 folders below the mailbox (the expected file is at 6) and stops after `searchMs` 2000 ms; the computed path is tried under at most `maxStoreFolders` 16 store folders. One read's file stage runs on its own thread within `fileDeadlineMs` 3000 ms (a stall is `unreadable`). A file larger than `maxFileBytes` (MailEmlx.maxMessageBytes + `slackBytes` 1 MiB for the length line and property list) is `too_large` before a byte is read. A mailbox url that is not `<scheme>://<account>/<path>` (an On My Mac `local://` store included) is `malformed`, not looked for. A store folder that is a symlink is skipped, while a link at the mailbox, Data or Messages folder or as the file is refused. Revisit once the probe has run on a large store: a Data tree past 1024 folders is not searched to its end.
