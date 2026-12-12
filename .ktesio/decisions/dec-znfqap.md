+++
id = "dec-znfqap"
kind = "decision"
title = "A message's .emlx is read only at its computed path; no folder search"
created = "2026-12-12"
supersedes = ["dec-x1g9va"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailEmlxLocate.swift"]
tags = ["safety", "schema"]
subject = "mail-emlx-ambiguity"
+++

Supersedes dec-x1g9va after a second review found the fallback search could still serve a stale store folder's copy. The search is removed: on the measured Mac every file sits at <store>/Data/<digits>/Messages/<n>.emlx, and a message never downloaded would have walked up to 1,024 folders, which for thousands of such messages costs minutes to hours of a first disk pass. So: the computed path under each store folder of the mailbox, nothing else; the number is remote_id when > 0, the row id only outside IMAP, none for an IMAP row with no uid; the name in two store folders is `missing`; a partial file there is `partial`. A file anywhere else is never read, so an attachment named like a message file cannot be taken for it.
