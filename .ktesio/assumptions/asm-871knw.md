+++
id = "asm-871knw"
kind = "assumption"
title = "contacts_create keeps passing a note to Contacts without knowing whether macOS saves it for bite"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteHelper/ContactsBridge.swift", "crates/bite-core/src/registry.rs", "CHANGELOG.md"]
confidence = 0.6
leash = 2
+++

Taken without asking in tsk-v5q6qj. The crash fix stops fetching and reading CNContactNoteKey for fetched contacts and refuses contacts_update with a note, but contacts_create still sets `note` on the new CNMutableContact and returns it in the reply (a new contact has every key available, so contactDict reads it safely). Whether macOS keeps a note that an app without com.apple.developer.contacts.notes writes was not checked on a real Mac; the registry text and CHANGELOG say only that the note is passed to Contacts, not that it is saved. If the save turns out to raise or drop it, contacts_create should refuse a note the same way contacts_update does (contactNoteUpdateRefusal).
