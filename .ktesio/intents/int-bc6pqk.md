+++
id = "int-bc6pqk"
kind = "intent"
title = "bite can tell whether Mail's own database can be read here, and the person can send its shape without sending any mail"
created = "2026-12-11"
tags = ["confirmed", "mail", "permissions"]
+++

Why: reading Mail from disk is only safe if bite checks, at run time, that the folder is readable and that the database has the layout it expects; the layout on macOS 27 has never been seen. This is the walking skeleton: a recognizer, a probe the person runs in a Terminal that has Full Disk Access, and an honest state in `bite doctor` and `bite index status`. For Islam first, and anyone installing bite.
Out of scope: reading any message, mailbox or address; changing a Mail tool; the index.
ac1: a pure recognizer maps the table and column names of an opened database to a named layout whose required columns it finds, or to `unknown_schema`; tests over fixture schemas pin a matching layout, one with an extra table and extra columns (still recognized), one with a required column renamed or missing (unknown), and an empty database.
ac2: a read-only probe command prints only table names, column names, row counts and query timings, never a cell value: a test builds a fixture database holding canary values in every text column and asserts none of them appears in the probe's output.
ac3: `bite doctor` and `bite index status` report `mail_disk` as one of `ready`, `no_access` (naming Full Disk Access and the command that opens the pane), `not_found` or `unknown_schema`, as tokens with no path, account or mailbox; `bite doctor` exits 0 for every one of them; docs/protocol.md's skeleton and its fence tests stay in step.
ac4: the probe and the recognizer open the database read-only: a test asserts the fixture's bytes and mtime are unchanged afterwards and that no -wal, -shm or -journal file appears beside it; a missing folder, an unreadable one (mode 000, skipped as root) and a file that is not a database each map to their state and never crash.
