+++
id = "asm-8vqyzj"
kind = "assumption"
title = "The .emlx search and read bounds: 1024 folders, 10,000 entries each, depth 8, 2 s; 3 s file stage; 65 MiB file"
created = "2026-12-11"
links = ["implements:int-p4r0ks"]
supersedes = ["asm-19f2kz"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift"]
tags = ["mail"]
confidence = 0.7
leash = 2
+++

Restates asm-19f2kz after review. The fallback search of a mailbox folder (breadth first, never into a link or a nested .mbox) lists at most `searchMaxDirs` 1024 folders, reads at most `searchMaxEntriesPerDir` 10,000 entries of one folder, goes at most `searchMaxDepth` 8 folders below the mailbox (the expected file is at 6) and stops after `searchMs` 2000 ms. Store folders are read incrementally from the mailbox folder: GUID-shaped names first, at most `maxStoreFolders` 16, the scan stopping at `storeScanMaxEntries` 100,000 entries of any kind, at 10,000 folders, or once 16 GUID folders are found, so a store is not missed behind many other entries. The search runs when the computed path misses or finds only a partial file: a full file anywhere wins. A link on the computed path or as the file is refused at once; a link met while listing (a store folder, a folder in the search) is never entered, and nothing found after one is `malformed`, while `missing` means nothing was there. The open file's kernel path (F_GETPATH) must lie inside the resolved V<n>. One read's file stage runs on its own thread within `fileDeadlineMs` 3000 ms (a stall is `unreadable`). A file larger than `maxFileBytes` (MailEmlx.maxMessageBytes + `slackBytes` 1 MiB) is `too_large` before a byte is read. A url that is not `<scheme>://<account>/<path>` (an On My Mac `local://` store included) is `malformed`. Revisit once the probe has run on a large store.
