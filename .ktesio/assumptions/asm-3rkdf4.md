+++
id = "asm-3rkdf4"
kind = "assumption"
title = "The .emlx parser returns plain text, else a stripped HTML body; lists every non-body leaf as an attachment"
created = "2026-12-11"
links = ["touches:int-p4r0ks"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlx.swift"]
confidence = 0.6
leash = 3
+++

MailEmlx (BiteCrawlCore) cannot import BiteHelper's htmlToText, so an HTML-only message is passed through a small bounded tag stripper written there (no Markdown). Body: text/plain parts joined, CRLF to LF, trailing whitespace trimmed. Attachments: every leaf that is not a chosen body (filename or name, disposition attachment, non text/plain|html types, inline images with Content-ID, message/rfc822 not entered); unnamed ones are called "attachment" (or "<subject>.eml"). dateReceived is the date after the last ';' of the topmost Received header. Bounds: maxMessageBytes 64 MiB, maxHeaderBytes 256 KiB, maxHeaderLines 1000, maxParts 200, maxDepth 10, maxBoundaryBytes 200, maxBodyChars 1,000,000, maxBodyDecodedBytes 4,000,000 per kind, maxDecodedBytes 32 MiB for an attachment (over it: too_large). Not verified against real-Mac .emlx files.
