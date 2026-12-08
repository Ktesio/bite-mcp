+++
id = "dec-d5nwnj"
kind = "decision"
title = "Complete means Mail caught up to now within 365 days and every mirror synced, Notes and Messages included"
created = "2026-12-07"
paths = ["crates/bite-mcp/src/index.rs", "crates/bite-mcp/swift/Sources/BiteCrawlCore/Mirrors.swift"]
tags = ["schema", "public-api"]
subject = "complete-definition"
+++

Islam chose to add Notes and Messages to the index in this goal and to keep Mail at the existing 365-day horizon. The index is complete when the Mail watermark is within the refresh interval of now inside that horizon and the Calendar, Reminders, Contacts, Notes and Messages mirrors each synced in the current pass. Mail older than the horizon is a later goal (see the open question).
