+++
id = "int-zaz9hs"
kind = "intent"
title = "Notes and Messages are indexed and kept current"
created = "2026-12-07"
+++

Why: search covers Mail, Calendar, Reminders and Contacts only; notes and chat history stay reachable one live call at a time. For anyone searching across everything bite can read. The crawl worker gains two mirrors in the same pass as the existing ones: Notes through the same Scripting Bridge calls the helper's live tool uses, Messages from `~/Library/Messages/chat.db` the way the helper reads it, which needs Full Disk Access for the indexer.
Out of scope: new MCP tools or CLI verbs for the two apps (their live tools stay as they are); changing search ranking.
ac1: a Notes mirror stages rows with app `notes` from a stand-in Notes application in a Swift test, one record per note with folder, dates and body, without touching the real Notes app.
ac2: a Messages mirror stages rows with app `messages` from a fixture `chat.db` copied under a temporary HOME, one record per message with chat, sender, dates and text, without the real Messages store.
ac3: a mirror that cannot read its source reports its reason (needs_permission or full_disk_access) instead of being skipped silently, and the crawl still finishes its other sources.
ac4: rows from both appear in `bite index status` under `per_app`, in `coverage`, and in unified search results served from the index.
ac5: on later passes both mirrors read only what is newer than the pass's watermark (a stand-in that counts its reads sees none for the older fixture rows).
