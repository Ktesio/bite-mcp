+++
id = "int-6e1r07"
kind = "intent"
title = "bite index status tells what is happening now and what is missing"
created = "2026-12-07"
+++

Why: status prints whatever the last crawl left in `crawl-state.json` as if it were current (a crawl dead for eleven days still shows `waiting_mail`, attempt 272/1440), with no hint, no coverage and no word on the indexer, so nobody can tell idle from stuck from finished and the answer is a manual rebuild. For anyone reading it, person or agent, and the place where every other intent's behaviour becomes visible.
Out of scope: row contents and search behaviour; a UI.
ac1: when no crawler is alive, `crawl.state` is `idle` and `crawl.alive` is false, and the leftover crawl state (state, window, updated_at, failures) is reported under `last_crawl` with its age; nothing from it appears as the current state.
ac2: `coverage` lists each source (mail, calendar, reminders, contacts, notes, messages) with rows, whether it is synced, and when not the reason (needs_permission, full_disk_access, app_not_running, never_crawled); mail also shows its newest indexed time against the horizon.
ac3: `coverage.complete` is true only when every source is synced and the Mail watermark is within the refresh interval of now; a table test pins the combinations.
ac4: `indexer` reports `not_installed`, or installed with alive, state (idle, running, blocked, backoff), last tick and the next action with its time.
ac5: `hint` is present whenever a person is needed or a wait needs explaining and names the exact command (`bite daemon install`, `bite doctor --fix`, `bite index rebuild --full`); it is absent when complete and current.
ac6: `status_json` stays a pure function of its inputs, so every line above is a table test.
ac7: docs/protocol.md's `index_status` entry and the CLI help describe the new fields, and a test fails when the documented shape and the output disagree.
