+++
id = "dec-wchc5x"
kind = "decision"
title = "Mail tools read Mail's own database directly; the indexer fills Mail's index rows from disk for the cross-app search"
created = "2026-12-11"
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-core/src/registry.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore"]
tags = ["confirmed", "mail", "public-api", "architecture"]
subject = "mail-disk-architecture"
+++

Islam chose this on 2026-12-11, after asking whether Mail could be made much faster without an index. bite reads Mail through Apple Events, which need Mail running and answer one event at a time; the crawl took hours. Apple documents no public API to read or search someone's mail (MailKit is for extensions that see what Mail hands them; the App Intents Mail schema has archive and delete but no search; checked 2026-12-11), so the fast route is Mail's own files on disk, which are private and change between macOS versions. Chosen: `mail_messages_search`, `mail_mailboxes_list`, `mail_accounts` and `mail_message_get` read Mail's database and `.emlx` files directly, read-only (live, no copy, Mail need not be running), and the indexer's Mail rows for the unified `search` come from the same reader in one fast incremental pass instead of the Apple Events crawl. Sending, replying, forwarding, moving, marking, deleting and saving attachments stay on Apple Events, unchanged. Over index-only (tool results as old as the last tick) and over leaving the index (the cross-app search would become a live fan-out).
