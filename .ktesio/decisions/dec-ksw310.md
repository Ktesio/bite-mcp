+++
id = "dec-ksw310"
kind = "decision"
title = "A setting leaves Calendar, Reminders, Contacts, Notes or Messages out of the index and out of coverage.complete"
created = "2026-12-10"
links = ["depends_on:int-gmrvvh", "depends_on:dec-d5nwnj"]
paths = ["crates/bite-core/src/config.rs", "crates/bite-mcp/src/index.rs", "crates/bite-mcp/src/cli.rs", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift"]
tags = ["confirmed", "status", "config"]
subject = "index exclude setting"
+++

Islam asked for it on 2026-12-10 after 0.6.0 (dec-d5nwnj gave no way to leave a source out, so someone who never opens Notes could not reach complete). `bite config set index-exclude notes,messages` (a comma list of `calendar`, `reminders`, `contacts`, `notes`, `messages`; an empty value clears it; Mail and unknown words are refused with the list of valid ones) writes `index_exclude` to config.toml. A crawl is started with `--skip-mirrors <list>` (the daemon's tick and a server's lazy start both read the config through the one place that builds the worker's arguments), the worker does not run those mirrors, and `bite index status` lists each as `{rows, synced: false, reason: "excluded"}` and leaves it out of `coverage.complete`. Rows already indexed stay (`bite index forget --app notes` removes them); turning an exclusion off reads from the start, since a mirror's entry and its watermark are cleared while it is excluded. The hints for `app_not_running` (Notes) and `full_disk_access` (Messages) say the setting leaves the source out. Mail cannot be excluded: it is the index. Over a per-app on/off in the status only: the crawl would still read what the person has said it should not.
