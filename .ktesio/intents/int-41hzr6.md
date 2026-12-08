+++
id = "int-41hzr6"
kind = "intent"
title = "Bite indexes everything on its own: a resident indexer keeps the index complete with no manual rebuild"
created = "2026-12-07"
links = ["depends_on:int-ahed10", "depends_on:int-wnwg1w", "depends_on:int-6e1r07", "depends_on:int-s3zjz1", "depends_on:int-zaz9hs", "depends_on:int-gmrvvh"]
+++

Why: `bite index status` kept showing a crawl that had been dead for days (`waiting_mail`, AppleScript error -1743) and an index months behind, and the only way forward was a manual `bite index rebuild`. For Islam on every Mac he uses, and anyone installing bite: once the indexer is installed it runs at all times, survives what the machine does to it, and keeps going until Mail, Calendar, Reminders, Contacts, Notes and Messages are complete. The parts below are in build order; the first is the walking skeleton.
Out of scope: Mail older than the 365-day horizon; a system-wide install; platforms without launchd.
ac1: on a Mac with the indexer installed and access granted, `bite index status` reaches `coverage.complete: true` after a fresh install with no manual command, and still reads complete after a day of ordinary use including sleep and logout.
ac2: the status that opened this goal (a dead crawl's `waiting_mail` shown as the current state) can no longer be produced.
