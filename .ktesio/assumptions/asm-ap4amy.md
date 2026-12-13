+++
id = "asm-ap4amy"
kind = "assumption"
title = "findMessage keeps an unmatched account as not found rather than trying the mailbox in every account"
created = "2026-12-13"
links = ["depends_on:int-x6p2nj"]
paths = ["crates/bite-mcp/swift/Sources/BiteHelper/MailBridge.swift"]
tags = ["mail", "safety"]
confidence = 0.7
leash = 2
+++

Asked to make MailBridge.findMessage try every account when the given `account` matches no Mail account by name (the disk name can differ from Mail's), only if small and safe for move, delete and reply. Not added: docs/protocol.md records Mail's AppleScript message ids as account-scoped integers (two accounts can both hold id 4127), and findMessage is behind delete, move, reply and forward with no test seam, so a mistyped or disk-only account name could act on another account's message with the same id. With account names now resolved from the parent row or username, disk and Mail names should agree more often; revisit if they still differ in practice, for example with a match only when the id is found in exactly one account.
