+++
id = "int-s3zjz1"
kind = "intent"
title = "A crawl blocked by permissions is named, stops waiting and heals once access is granted"
created = "2026-12-07"
+++

Why: a crawl that cannot send Apple Events to Mail retries every 60 s for 24 h (1,440 attempts) in state `waiting_mail`, and macOS ties the permission to the app the process was launched from, so crawls started from different clients fail differently and the person sees nothing actionable. For anyone whose indexer lacks access. The worker names the reason and stops; the indexer waits for the person at a slow re-probe and resumes by itself; prompts come only from an interactive command.
Out of scope: changing which permissions macOS requires; granting Full Disk Access by any automatic means (it is added by hand in Settings; the fix command only opens that pane).
ac1: the crawl worker maps a failed account probe to one reason (needs_permission for -1743, mail_not_running, mail_unresponsive) in a pure Swift function pinned by a table test over error codes, and uses the same reasons for a failed mirror.
ac2: on needs_permission the worker writes crawl state `blocked` with the reason and the failing probe and exits after that one attempt; mail_unresponsive keeps a bounded wait and ends in `failed`.
ac3: the indexer treats `blocked` as waiting for the person: it re-probes on a minutes-long cadence that a table test pins per reason, and its first tick after a successful probe starts a normal crawl.
ac4: neither the worker nor the indexer calls anything that can show a permission dialog; a source tripwire test fails on such a call in their probe paths.
ac5: `bite doctor --fix` opens the Settings surface for the missing access and asks launchd to run the probe as the indexer, so the grant lands on the process that crawls; the launchctl call is asserted through an injected path, and `bite doctor` exits nonzero while blocked.
ac6: when Mail is not running the worker reports `blocked` with `mail_not_running` at once and the indexer resumes when Mail launches; bite never launches Mail.
