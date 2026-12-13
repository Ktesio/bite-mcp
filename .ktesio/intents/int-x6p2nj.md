+++
id = "int-x6p2nj"
kind = "intent"
title = "0.7.0 ships Mail from disk, with the permission guide and a measured result"
created = "2026-12-11"
tags = ["confirmed", "release", "mail"]
+++

Why: the feature is only usable if a person knows what Full Disk Access it needs and what falls back without it, and a release must pass the tests the tag runs. For anyone upgrading from 0.6.x.
Out of scope: the sites' re-capture (a separate pass).
ac1: docs/permissions.md and docs/setup.md say which program needs Full Disk Access for the disk reads (the indexer's program, and the agent app for tool calls, per the answer to qst-9mkz9a), that nothing breaks without it (every call falls back to Apple Events), and how `bite doctor` shows `mail_disk`.
ac2: CHANGELOG.md has the Added entry and README.md's Mail row says reads come from Mail's own files with Apple Events for writes; docs/protocol.md has the `source` and `mail_disk` keys.
ac3: `cargo test --workspace --release --no-fail-fast` passes before the tag (the lesson les-k5mt5t), and the version, changelog fold and release notes follow the 0.6.1 recipe.
ac4: a measurement test on the fixture of 100,000 messages records rows examined and queries run for a search and a get on the disk path against the Apple Events stand-in's call count, and the release notes quote those counts, not a wall time.
