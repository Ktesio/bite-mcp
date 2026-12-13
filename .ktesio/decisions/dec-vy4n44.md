+++
id = "dec-vy4n44"
kind = "decision"
title = "A disk account's name: own description, parent's, own username, parent's; never dropped while it has a row"
created = "2026-12-13"
links = ["depends_on:int-x6p2nj", "depends_on:asm-zqdg8p"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskRead.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskReadTests.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskFixture.swift", "docs/protocol.md"]
tags = ["mail", "schema", "compat"]
+++

MailDiskReader.accountNames is the one place an account UUID becomes a name (lists, searches, get by account and the crawl's staged account all go through it). Name order: own ZACCOUNTDESCRIPTION, parent's (ZPARENTACCOUNT -> Z_PK, one level, a row that names itself gains nothing), own ZUSERNAME, parent's ZUSERNAME; NULL and '' both count as empty. Address: own ZUSERNAME, else the parent's. Unresolved only when the UUID has no row, or the row and its parent have no description and no username. The parent link is detected by preparing the parented statement and falling back to the plain one (description, else username) when it fails to prepare, so no statement is added and the measurement caps hold. Real data: two of three accounts were missing, IMAP rows with empty description and username under com.apple.account.AppleAccount and com.apple.account.Google parents. Rejected: a pragma_table_info probe (one more statement per call; broke the Gmail-inbox search cap of 30).
