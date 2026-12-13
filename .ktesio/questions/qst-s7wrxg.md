+++
id = "qst-s7wrxg"
kind = "question"
title = "Do mail_move and mail_delete work at all? Their ScriptingBridge selectors may not exist on Mail"
created = "2026-12-12"
links = ["touches:int-x6p2nj"]
paths = ["crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift", "crates/bite-mcp/swift/Sources/BiteHelper/SBHelper.swift"]
tags = ["mail", "release"]
+++

Raised by a release review of 0.7.0, unverified, and unchanged since before 0.6.1: `mail.move` calls `sbSend(app, ["move:to:", "transfer:to:"])` and `mail.delete` sends `delete:` to the application object in `MailBridge.swift`, and `sbSend` skips a selector the target does not respond to. A read-only probe of Mail's SBApplication reported none of `move:to:`, `transfer:to:` or `delete:` as responding (`moveTo:` on the message object exists and nothing calls it), so a confirmed `mail_move` or `mail_delete` would always fail with "no scripting selector answered". Settle with a move and a delete of a test message on a Mac where Mail answers Apple Events. If confirmed, fix both, and resolve the move's target mailbox in the source message's own account (today `findMailbox(account: nil)` takes the first account that has the name).
