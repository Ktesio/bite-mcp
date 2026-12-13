+++
id = "qst-9mkz9a"
kind = "question"
title = "Which process reads Mail's files, so Full Disk Access attaches to a stable identity?"
created = "2026-12-11"
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/helper.rs"]
tags = ["mail", "permissions", "tcc"]
+++

The indexer runs under launchd as `bite` at a stable path, so its Full Disk Access grant is one program. A `bite mcp` server runs as a child of whatever agent app launched it, and macOS credits file access to that app (the same reason Messages history needs Full Disk Access for the terminal or agent app today). Options for the direct tool reads: (a) the server reads Mail's files itself and falls back to Apple Events when its host app has no access (simplest; the person grants Full Disk Access to their agent app); (b) the direct reads go through the helper or the resident indexer over a local channel so only one stable program needs the grant (more to build; changes the process model). Not blocking: part 2 builds (a) behind the reader's injectable source, part 1's probe measures who can read, and this question is answered with its result.
