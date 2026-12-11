+++
id = "dec-b2f2p9"
kind = "decision"
title = "Message bodies are searched in bite's own full-text index, filled from the .emlx files on disk"
created = "2026-12-11"
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-index/src/store.rs"]
tags = ["confirmed", "mail", "search"]
subject = "mail-disk-body-search"
+++

Islam chose this on 2026-12-11. Mail's database holds subjects, senders, dates, mailbox and flags; a message's body is a separate `.emlx` file (a byte-count line, the MIME message, a trailing property list; `.partial.emlx` for a message not fully downloaded). The indexer reads new `.emlx` files from disk, with no Apple Events, and keeps the local full-text index it already keeps for Calendar, Notes and Messages, so a word that is only in a body is found by the unified `search`. Over asking Spotlight (`mdfind`) for bodies (unmeasured on macOS 27, depends on Spotlight indexing Mail) and over searching metadata only (misses body-only words). A message with no full `.emlx` yet is indexed by its metadata and snippet and its body when the file arrives.
