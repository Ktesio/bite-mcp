+++
id = "qst-qj7kzx"
kind = "question"
title = "Should rebuild --no-body leave a running bulk job alone?"
created = "2026-12-12"
links = ["touches:int-x6p2nj"]
paths = ["crates/bite-mcp/src/index.rs"]
tags = ["mail", "release"]
+++

`index_rebuild {no_body: true}` stops whatever `live_crawler_pid()` returns, and a detached `mail_bulk_*` job shares that pid file, so a running bulk delete, move or mark is cancelled (the reply says `stopped_crawl`; less is done than asked, nothing else is written). Ingest already drops bodies while the marker exists, so skipping the stop for a bulk job would keep the privacy promise. Found by the 0.7.0 release review and left for after it.
