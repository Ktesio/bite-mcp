# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
Version headings match release tags: `## [vX.Y.Z] - YYYY-MM-DD`. Pull-request
numbers (`#N`) link to the change on GitHub. The release workflow enforces that
a tag has a matching section here — with [Unreleased] folded into it — before
it can ship.

## [Unreleased]

### Fixed

- The record of malformed lines skipped at ingest now outlives the server
  process. The `last_errors` note was process-local — after a restart the
  note was gone while the skipped records were still missing from the
  index, and the batch files had been deleted. Every ingest that skips
  lines now persists a 0600 `ingest-stats.json` in the private data dir
  (total skipped lines, number of affected ingests, time of the last
  skip, and the batch file basenames with line numbers — never line
  content), and `index_status` reports it as `skipped_malformed_total`
  and `skipped_malformed_recent` beside the process-local note. `bite
  index wipe` deletes the record. A global `bite index rebuild --full`,
  and the indexer's own rebuild of a store it could not open, reset it
  once that rebuild has finished (every line is re-crawled and
  re-counted, and every source the config does not leave out synced in
  the rebuild's pass); a rebuild that is cancelled or fails first leaves it, the lines
  it names being still missing, and a later crawl that is not a `--full`
  and starts before the rebuild settled ends the pending reset (the
  record stays; run `bite index rebuild --full` again). The mark, the
  write-back of a finished reset and the wipe's delete take a lock on an
  empty `ingest-stats.lock` beside the record (a wipe whose lock stays
  busy deletes the record anyway and says so). A `--mailbox` rebuild keeps
  it too —
  the other mailboxes' skipped lines are still missing. A record that
  cannot be read (an I/O error, a link or pipe in its place, a file over
  1 MiB, or a format this build does not know) is
  never overwritten: `index_status` reports `skipped_malformed_unreadable`
  and the skip is noted in `last_errors`. When a pass's skips could not be
  written down, the next write that lands sets
  `skipped_malformed_total_incomplete`, the total being a lower bound from
  then on.

## [v0.7.0] - 2026-12-13

### Added

- Disk reads find a message's file under both numbers Mail names files
  with, the IMAP uid (`remote_id`) and the row id, and use a file only when
  its own headers show it is that message: the same Message-ID as Mail's
  database stores, or, where either has none, the same date (within a
  second), sender and subject. Otherwise `mail get` falls back to Apple
  Events, and the indexer leaves the body out and tries again later.
  `bite-crawl --mail-disk-probe --emlx-census` prints the shape of Mail's
  folders, with every name replaced by its class, for when files are not
  found (#132).
- `BITE_MAIL_DISK=0` (or `off`, `false`, `no`) turns the disk path off for
  the processes that have it in their environment: a `bite` command, a
  `bite mcp` server started with it, and a crawl that server starts. They
  then read Mail through Apple Events as before, and tool replies carry no
  `disk_fallback`. It is for comparing the two paths side by side and for
  support. The indexer runs under launchd, which does not pass on a shell's
  environment, so the variable does not reach it: to stop the indexer's
  disk reads, remove Full Disk Access from the `bite` that `bite daemon
  status` names under `program` (#131).
- The indexer reads Mail from Mail's own database and message files when it
  can: a Mail pass takes seconds, with the bodies in the full-text index, no
  Apple Event and no running Mail, and a fresh index is complete after one
  pass with no 365-day backfill. A message that is moved or deleted in Mail
  is moved or removed in the index at the next pass (new: nothing removed
  rows before). `coverage.mail` says how Mail was read: `source` is `disk` or
  `apple_events` (null when unknown) and `source_reason` names why it fell
  back (no Full Disk Access for the indexer, an unknown layout, account names
  that cannot be read, a snapshot that cannot be written). When the disk path
  stops being ready the next pass is the Apple Events crawl as before, and
  the disk pass resumes by itself when it is ready again. Needs Full Disk
  Access for `bite` (`bite doctor --fix` opens the pane); without it nothing
  changes. A disk record leaves a `junk` flag unset, so a message the Apple
  Events crawl had marked junk loses that mark (#130).
- `mail_message_get` now reads the message from its own file on disk when it
  can: the headers, the plain-text body and the attachment names, with a
  `size` on each, in the shape it always had plus `source: "disk"`. It needs
  no running Mail. A partly downloaded file (`.partial.emlx`, which Mail
  writes for most new messages) is read when it holds the message's text,
  and the reply then says `partial: true`; an attachment Mail has not
  downloaded is still listed, with an estimated size. A partial file without
  the text, a
  missing one (a message not downloaded yet), an unreadable or malformed
  one, a message that is not in Mail's database,
  or a `mailbox` or `account` that does not match the message falls back to
  Apple Events with `disk_fallback` naming the reason (`partial`, `missing`,
  `unreadable`, `malformed`, `too_large`, `truncated`, `unsupported`, or
  one of the earlier ones) and `source: "apple_events"`. The file is read
  with hard limits on size, depth and parts, never written, and never
  followed out of Mail's folder.
  Saving an attachment still goes through Apple Events; check an attachment's
  `index` against its `name` before saving one from a disk answer. `bite-crawl
  --mail-disk-probe --emlx` prints, for the newest few messages, whether
  their file was found and only the shape of its path (#128).
- `mail_accounts`, `mail_mailboxes_list` and `mail_messages_search` now ask
  Mail's own database first: read-only, in milliseconds, and with the Mail
  app closed. A served answer has the same fields as before plus
  `source: "disk"`. When the database cannot be used for that call (no Full
  Disk Access, no Mail folder, a layout bite does not know, a database that
  cannot be opened, a query error, account names that cannot be read, a
  `body` filter, or a helper that died or hung) the call runs exactly as it
  did and the reply carries `disk_fallback` with the reason, so nothing
  errors that did not before; `mail_accounts` and `mail_mailboxes_list`
  answered by Apple Events say `source: "apple_events"`. The agent app that
  runs `bite mcp` needs Full Disk Access for the disk path; without it
  everything keeps working through Apple Events. Every write stays on
  Apple Events; message bodies are read from disk since #128 and the index
  is filled from disk since #130, both above (#127).

- `bite doctor` says whether Mail's own database can be read on disk, in a
  `mail disk reads` line: ✓ when it can, ○ otherwise (no Full Disk Access,
  no Mail folder, or a layout bite does not know), never a failure, so the
  exit code does not change. It gives this terminal's view and the
  indexer's, which the crawl worker records at the start of every pass;
  `bite doctor --json` carries both as `mail_disk: {terminal, indexer}`,
  and `bite index status` the indexer's as `mail_disk`, with a hint for no
  access or an unknown layout only when nothing else needs a person.
  `bite doctor --fix` opens the Full Disk Access pane when the indexer has
  no access. `bite doctor --mail-disk` prints the database's shape to
  attach to an issue: table and column names, row counts and timings,
  never a message, address, subject, path or account (`bite-crawl
  --mail-disk-probe --schema` underneath) (#124).
- `mail_messages_search` declares its `mailbox` parameter over MCP (the
  CLI's `--mailbox` keeps its `INBOX` default). When Mail's own database
  answers, a search with no `mailbox` covers every mailbox of every account
  (of `account` when one is given), as the index did in 0.6.1, and a named
  mailbox is that name in every account (or in `account`); a mailbox whose
  account the Accounts database does not name is left out instead of
  failing the search. A named mailbox includes the messages labelled into
  it: Mail keeps a Gmail INBOX's or label's messages in All Mail, so a
  search of a Gmail INBOX found nothing before; they now come back once
  each, newest first, under the mailbox asked for, and the count counts
  them. A search with no `mailbox` lists each message once, under its own
  mailbox. Each disk result also names its `account`; pass it back with
  `mailbox` to `mail_message_get`, `mail_reply`, `mail_move`, `mail_mark` or
  `mail_delete`. `mail_message_get` from disk accepts a `mailbox` the
  message is labelled into, and the Apple Events lookup tries a `mailbox`
  given without `account` in every account before it gives up. A count that
  runs out of time after the page was read leaves `count` out and says
  `truncated: true` instead of falling back. The Apple Events fallback still
  searches one mailbox, INBOX when none is named. On a 100,000-message
  fixture an every-mailbox search reads through the index and never scans
  the messages table, and a Gmail INBOX of 5,000 labelled messages reads
  those 5,000 through the labels' index, not the 100,000.

### Changed

- Upgrading from 0.6.x: after `cargo install bite-mcp`, run
  `bite install-helper --force` (a running indexer does it itself);
  otherwise the old helper stays, and the disk reads above need the new one.

### Fixed

- `bite index rebuild --no-body` (`index_rebuild` with `no_body: true`) now
  keeps bodies out for good: the choice is remembered in a `mail-no-body`
  marker in the data dir, so the indexer's next pass, a server's lazy crawl
  and every later one start with `--no-body` too, where before the next
  normal pass read every body back. While the marker is there every staged
  Mail record is stored without its body, whatever staged it (a crawl that
  was already running, a batch staged before), and the rebuild stops a
  crawl that is running so its own pass starts. A message that changes
  while bodies are off is stored again without its body. `bite index
  status` says `mail_bodies: "off"` while it holds. Only an explicit request
  for bodies removes it: `bite index rebuild --with-body` (new), or
  `no_body: false`; a rebuild that does not say keeps it, and `bite index
  wipe` keeps it too. With bodies back, a message is read with its body
  when it next changes in Mail; `bite index rebuild --full --with-body`
  reads them all.
- `bite index wipe` also removes the disk pass's `mail-disk-snapshot.bin`
  (row numbers, mailboxes, account names and dates of the indexed mail) and
  its `mail-disk-suspicious` counter, so a wipe leaves a clean slate. It
  first stops a running crawl and waits for it, so the crawl cannot write
  its state or the snapshot back, and says `crawl_still_running` when it
  could not.

- `contacts_search`, `contacts_get` and the other Contacts tools no longer
  crash the helper: a search that found someone aborted it, because bite
  asked macOS for each contact's note, which needs an entitlement bite does
  not have. Contacts now come back without their notes, and
  `contacts_update` with a `note` is refused with `invalid_params` before
  anything changes (edit the note in Contacts). `contacts_create` still
  passes a note on to Contacts, without showing it in the reply.
- A Mail account set up under another account (an IMAP account under a
  Google or iCloud account, say) is no longer left out of disk reads: its
  name and address sit on the parent account, so `mail_accounts`,
  `mail_mailboxes_list` and `mail_messages_search` skipped its mailboxes,
  and asking for it by name fell back to Apple Events. The name and address
  are now taken from the parent when the account's own are empty, and an
  account with no description at all is named by its address, so only a
  removed account's mailboxes are left out.
- When a disk read of Mail falls back to Apple Events and that then fails,
  the error now also says `disk_fallback: <token>`, so you can see why the
  disk was skipped and not only that Mail did not answer.
- A fresh indexer's first crawl is no longer held back by a failure count an
  older bite left behind: upgrading from 0.3.0 kept `failures: 34` in the
  crawl state, so the new daemon reported `backoff` and would have waited up
  to 24 hours before its first crawl. Until a daemon has started a crawl on
  an install, the crawl state's count does not gate it (the spacing, a block
  and a cancel still do), `bite index status` says the same, and a crawl that
  ends done still resets the count (#125).

## [v0.6.1] - 2026-12-10

### Added

- A source can be left out of the index and of `coverage.complete`:
  `bite config set index-exclude notes,messages` (any of `calendar`,
  `reminders`, `contacts`, `notes`, `messages`; Mail is the index and
  cannot be left out; an empty value clears it). The crawl is started
  with `--skip-mirrors`, `bite index status` lists the source as
  `excluded` and ignores it for `complete`, so someone who never opens
  Notes can reach `complete: true`. Rows already indexed stay searchable
  (`bite index forget --app notes` removes them). The setting is read
  from `config.toml` on its own, so a typo in another key cannot reopen a
  source; a `config.toml` that is not valid leaves all five optional
  sources out until it is fixed, and `bite doctor --fix` no longer asks
  for a permission for a source left out (#122).

### Changed

- A Mail backfill window in which a mailbox was walked and another was
  skipped on three crawls in a row is now crossed and recorded
  (`coverage.mail.backfill_gaps`), so one unreadable mailbox no longer
  keeps the 365-day backfill, and so `coverage.complete`, from finishing;
  `bite index status` says how many windows were crossed and that their
  older mail is not indexed, and `bite index rebuild --full` tries them
  again. A window in which nothing was walked (Mail busy or down) never
  counts toward the three (#122).

## [v0.6.0] - 2026-12-10

### Added

- The indexer keeps going through failures until every source is complete,
  with nobody moving a file. Its ticks keep to the wall clock, so a wake
  from sleep ticks at once and a clock step starts at most one crawl; a
  killed daemon is relaunched by launchd and its first tick resumes beside
  a crawl that is still alive instead of starting a second. When the crawl
  worker is missing or was installed by another bite, a tick installs it
  (`bite install-helper --force`, as a child it watches, so a Swift build
  never stops the heartbeat); a failed install is in the heartbeat, on the
  retry ladder (15 minutes doubling to the cap) and shown by `bite index
  status` with the command to run. An index store that cannot be opened
  is moved aside and kept as `index.lance.corrupt-<ms>`, an empty one is
  built, forgotten scopes stay forgotten and the status says `rebuilt`; a
  crawl state whose contents are bad (not JSON, no state, a link or a
  folder, far too large) is moved aside after one interval and a full
  crawl follows; a read that fails for another reason is never moved. Mail's backfill resumes from a cursor in the crawl
  state (`backfill_edge_ms`) and reaches the 365-day horizon on its own,
  with no `bite index rebuild --full`; the status says `backfill_pending`
  until it has, and `coverage.complete` now stays true through the next
  delta crawl and turns false only when a pass has been missed for an
  hour. An end-to-end test walks a 48-hour timeline of stalls, denials,
  crashes, wakes and a corrupt store with the stand-in worker, and ends
  complete with never more than one crawl alive (#119).

- Notes and Messages are indexed and kept current by the same pass that
  crawls Mail, Calendar, Reminders and Contacts, so `search` finds them
  from the index and `bite index status` counts them under `per_app` and
  `coverage`. The Notes mirror reads folders and notes through Apple
  Events, never launches Notes (a closed Notes reads `app_not_running`),
  and strips the HTML body to text. The Messages mirror opens
  `~/Library/Messages/chat.db` read-only, in pages, and needs Full Disk
  Access for the indexer's program: macOS offers no way to ask for it, so
  `bite doctor --fix` opens the pane and the status says what to add
  (`full_disk_access`), and `bite daemon status` now names that `bite`
  under `program`. Later passes read only what is newer than the
  mirror's own watermark (messages also by ROWID, so rows an iCloud
  backfill adds with old dates are read), `bite index rebuild --full`
  reads everything, and a mirror that cannot read says why and never
  stops the crawl or the other sources. A message deleted or unsent after
  it was indexed stays until a wipe and a full rebuild. `bite doctor
  --fix` now asks for Notes automation too (#118).

- A crawl that cannot reach Mail now says why and stops waiting. The worker
  checks access before it sends anything, with a call that cannot raise a
  dialog, and writes `blocked` with a `reason` (`needs_permission`,
  `mail_not_running`) and the `probe` that found it, once, where it used
  to retry every minute for a day in `waiting_mail`. A block is not a
  failure and engages no backoff. The indexer checks again by itself,
  every 2 minutes while Mail is closed, every 5 for a missing permission
  and every 15 for any other reason, and carries on the moment access is
  there; bite never opens
  Mail. `bite index status` names the reason and the fix. `bite doctor`
  reports the block and exits 2 while it lasts; `bite doctor --fix` opens
  the Settings pane and has launchd run the new `bite daemon probe` as
  the indexer, the one command that asks for Mail, Calendar, Reminders
  and Contacts, so the grant lands on the program that crawls and not on
  your terminal. The Calendar, Reminders and Contacts mirrors no longer
  ask for access from a background process either, and plain `bite
  doctor`'s crawler Mail check no longer prompts. A Mail that is open
  but slow keeps its bounded wait and ends in `failed` (#117).

- `bite index status` and the `index_status` tool report what is happening
  now and what is missing. `crawl` is a live crawl or `idle`, and what a
  dead crawl left is `last_crawl` with its age: a crawl dead for eleven
  days no longer shows as `waiting_mail`, attempt 272. `coverage` lists
  Mail, Calendar, Reminders, Contacts, Notes and Messages with their rows,
  whether each is synced and, when not, why (`needs_permission`,
  `stale`, `never_crawled`, and the others docs/protocol.md
  lists); Mail also carries its watermark and its indexed span against the
  365-day horizon, and `coverage.complete` is true only when every source
  is synced and the Mail watermark is within the refresh interval.
  `indexer` is always there: installed or not, alive, `by_hand`, `idle`,
  `running`, `blocked` or `backoff`, the last tick, and `next`, the action
  the daemon takes and when, from the same rules a tick follows. A `hint`
  names the first thing a person can fix and its command (`bite daemon
  install`, `bite doctor --fix`, `bite index rebuild --full`), and is
  absent when the index is complete and current. The crawl worker records
  how each of the Calendar, Reminders and Contacts mirrors ended in
  `crawl-state.json`, which is what the coverage reasons are read from.
  docs/protocol.md has the shape and a test fails when it and the output
  disagree; docs/configuration.md says how to read it (#115).

- `bite daemon status` and `bite doctor` say when the daemon that is alive
  was run by hand: `by_hand` is a key of both. With the indexer registered
  and its daemon run by hand, `bite doctor` counts it as a problem, since
  launchd's own copy gives way to it every few seconds; under no login
  item it stays a warning (#115).

- `bite daemon install`, `bite daemon uninstall` and `bite daemon status`
  register the indexer as a login item, remove it and report it. The
  login item is a per-user launchd agent that starts `bite daemon run`
  at login and starts it again whatever it exited with, so the index
  stays current while no client is open and comes back after logout,
  login and a crash. It runs the `bite` that installed it, by its
  absolute path, so macOS permission grants attach to one identity, and
  only a `bite` that root or this account alone can change, on a volume
  that does not ignore ownership, is registered. `install` writes its plist under `~/Library/LaunchAgents`
  only when its text differs, and asks launchd to register it only when
  launchd does not already hold that text: a second run changes no file
  and makes no bootstrap call. What launchd answers is read for what it
  is: a refusal is reported in launchd's words and never leaves a
  half-done registration or removal behind. `status` prints one JSON
  object with `installed`, `alive`, the running daemon's `pid` and
  `version`, and a `state`. Where there is no launchd the commands say
  so instead of looking for it; root over another account's home
  folder, or an account with no desktop session, is refused (#114).

- `bite daemon run [--once] [--interval-secs N]` keeps the entity index
  current with no MCP client open and no command run. Until now a crawl
  started only when a Mail search reached an MCP server (at most once
  per 15 minutes per server, once the crawl state was 24 h old) or when
  someone ran `bite index rebuild`, and staged batches were ingested
  only when a server touched the index, so with every client closed the
  index went stale until a person rebuilt it by hand. The daemon is a
  loop of ticks (every 60 s by default; `--once` runs one and prints its
  heartbeat): it starts a crawl when one is due the way `index rebuild`
  does, waits up to 10 s for it so a short crawl is ingested by the same
  tick, ingests what is staged, folds the full-text index once the crawl
  has settled, and writes a heartbeat, `indexer-state.json` in the data
  dir. A crawl is due when the last completed crawl is 15 minutes old or
  there is none, the crawl state is a whole interval old, the daemon has
  not started a crawl inside that interval, and a failing crawl has
  waited out its backoff: after five consecutive failures the interval
  doubles with each further one, up to `auto_refresh_hours`, so an hour
  of Mail being closed no longer costs a day of indexing. That spacing
  is also the whole of a cancel's hold. A crawl that ends without
  writing a terminal state counts as a failure. One daemon runs per
  data dir: a second exits 1 at once and names the holder. SIGTERM and
  SIGINT stop it cleanly (exit 0), also mid-tick; a second signal ends
  a daemon that is stuck in a long step. `--once` exits 1 when the tick
  could not do what it decided, and 3 when it was stopped before it
  could finish. A heartbeat that cannot be written is reported on stderr
  and does not end the daemon.
- `bite index unforget --app <name> [--container <name>]` lifts the purge
  record of ONE scope, so a deliberately purged mailbox or container can
  be indexed again without `bite index wipe` dropping every other purge
  record along with the crawl watermark. Without `--yes` it prints a
  `would_unforget` preview. The scope must match a recorded one exactly,
  so lifting it never widens into a neighbour: a miss removes nothing and
  lists the recorded scopes. Rows already crawled return with the next
  full crawl (`bite index rebuild --full`) — a delta crawl does not go
  back for them — unless a wider recorded scope still covers the lifted
  one (ingest skips a row when any recorded scope matches it); the
  preview and the confirmed output then carry `still_covered_by` naming
  those scopes, and the rows stay out until they are lifted too. A
  narrower recorded scope that still skips some of the lifted scope's
  rows (`{mail, Junk}` beside a lifted `{container: Junk}`) is named in
  `still_partly_covered_by`: only those rows stay out, the rest return
  with the full crawl.
  CLI-only by design: no MCP tool lifts a single scope — the
  confirm-gated `index_wipe`, which is MCP-callable too, drops every
  purge record along with the whole index.
- Settled `idempotency_key` records (replayable outcomes and unknown pins)
  are now durable: they persist to a 0600 `idempotency-ledger.json` in the
  private data dir and reload on startup, so a server restart between a
  client's ambiguous `mail_send` failure and its same-key retry no longer
  drops the double-send guard. The ledger stores SHA-256 hashes of keys
  (never key text), expires entries after 7 days (at load, at reserve, and
  on every write), honors the same 128-key cap as memory, and merges
  across servers sharing a data dir — a memory-fresh key is checked
  against the disk before it is claimed, and a write never drops rows the
  writing process does not own. In-flight claims are durable too: the
  claim is pinned to disk before dispatch, so a server that dies mid-send
  leaves a row the next start loads as an unknown pin (`interrupted`) and
  the same-key retry is refused instead of re-dispatched. A missing,
  corrupt, or unreadable ledger starts the server unrecorded (one stderr
  note for the latter two). Mid-run, a ledger that fails to parse keeps
  the process's rows in memory and writes them back (one note per
  failure streak), while one that fails to read (permissions, I/O
  error) refuses the write instead of replacing a file it could not
  see — silently, so the streak note stays the only operator line for
  a bad read. The stored outcome of a completed send carries
  its subject and recipients: documented in PRIVACY.md and removed by
  `bite index wipe`. The smoke harness now runs every server process in an
  isolated data dir, so keyed tests never touch a developer's real ledger.
  Cross-process merges follow the DISK row for keys a process loaded but
  never claimed itself (a newer row written by the claiming server wins;
  a row that vanished because its writer released the key frees it here
  too), the on-disk 128-key cap is enforced on every write with the same
  done-before-unknown victim rule as memory, an in-server `index_wipe`
  clears that server's in-memory records along with the file (sends
  still in flight keep their claim, and their outcome is recorded when
  they settle), and
  reserving a disk-backed key no longer duplicates its retention slot.
- The 16 MiB stdio request-line rejection is now logged server-side:
  `serve()` writes one stderr line per rejected oversized request (naming
  the cap value only — client bytes never enter the log) alongside the
  `-32600` reply it already sent. Until now the rejection was visible to
  the client but silent for the operator.
- Configuration reference: docs/configuration.md now documents every
  config.toml key (`default_calendar`, `default_mail_account`,
  `timeout_secs`, `release_repo`, `auto_refresh_hours`) with defaults, the
  `bite config` verb's accepted keys, the `BITE_TIMEOUT_SECS`,
  `BITE_HELPER_BIN` and `BITE_HELPER_BUILT` environment hooks, helper
  binary resolution order, and env-over-file precedence — none of which
  appeared anywhere in docs before. Notes two quirks found while writing
  it: `auto_refresh_hours` is file-only (the `config set` verb rejects it)
  and `release_repo` is currently write-only config (no code consumes it).
- `mail_send` accepts an optional client-supplied `idempotency_key`: the
  server records the first attempt's outcome against the key and a repeated
  call with the same key replays the recorded outcome instead of dispatching
  a second send. A repeat is a replay only when its arguments are identical:
  each key records a fixed-size digest of the stripped arguments' canonical
  form (32 bytes, so retention memory stays bounded regardless of mail body
  size), and a key reused with different arguments is refused with
  `idempotency_key_reused` (replaying would return the old outcome while
  the new mail is silently never sent). An attempt that failed ambiguously
  (helper died mid-call, or the call timed out) pins the key — repeats are
  refused with `idempotency_unknown` rather than risking a double send.
  Concurrent same-key calls are refused with `idempotency_in_flight` while
  the first is still running (the key is claimed atomically, so two
  same-key calls can never both dispatch). Clean failures — including
  failed helper spawns, where no request was ever written — release the key
  for an immediate retry. Keys are remembered for the server process only
  (last 128 keys, completed outcomes evicted before unknown pins) and are
  never forwarded to the helper.
- `bite doctor --json` key reference: docs/permissions.md now documents the
  report's full skeleton (every top-level and nested key, with meanings),
  pinned by a test that serializes the sample report and fails when the
  documented keys and the emitted JSON drift in either direction — a new
  check field can no longer ship without the documentation noticing.

- `scripts/check_changelog.py --fold vX.Y.Z [--date YYYY-MM-DD]`: release
  prep no longer hand-assembles the released section. The v0.5.0 prep
  commit prepended a non-conforming block (unbracketed heading, process
  artifacts) while the hand-written entries stayed under [Unreleased];
  the fold now builds the `## [vX.Y.Z] - YYYY-MM-DD` section by
  construction — [Unreleased]'s entries move into it verbatim,
  [Unreleased] resets to empty — and refuses to write when the current
  file does not conform, when [Unreleased] is empty, when the version
  already has a section or is not the newest, or when the rewritten file
  fails the conformance check (the original file is left untouched in
  every refusal case).
- "Helper death & retry semantics" section in docs/protocol.md: documents
  the `helper_exited_unsent` (provably never delivered — any tool may be
  replayed) vs ambiguous `helper_exited` split (either the request was
  written but went unanswered, or the helper died during spawn/handshake
  before any request was written — the code does not distinguish the two;
  replay-safe tools only), the narrow unsent guarantee (a failed write
  leaves at worst an unparseable truncated fragment), the
  respawn-then-maybe-replay behavior shared by the MCP server and the
  CLI dispatch layer — with its refusal message and fix hint, and the
  caveat that errors raised during spawn/handshake reach the caller
  as-is, with no respawn, replay or suffix — the per-tool `replay_safe`
  registry flag, and the sibling `timeout` arm (the MCP path recycles
  the wedged helper and abandons the call, never replaying it; the CLI
  surfaces the plain `timeout`; a hello-handshake timeout at spawn
  arrives bare on both paths). The error-codes table also gains the
  previously undocumented `helper_spawn_failed`, `protocol_error`,
  `helper_exited` and `helper_exited_unsent` rows.

- The stdio transport's request-line bound is now documented where MCP
  clients are configured: the client-registration section of
  docs/setup.md states the 16 MiB maximum request line (newline
  included) the server enforces, the null-id `-32600` invalid-request
  error an oversized line receives (the id is inside the rejected
  bytes, so it cannot be echoed), and that the server keeps serving —
  the next well-formed line on the same stream parses normally. The
  bound itself shipped with #82 but was described only here in the
  CHANGELOG; no client-facing doc mentioned it.

### Changed

- `bite setup` now registers the indexer as a login item, right after
  the helper. Nothing is registered at the OS level until `bite setup`
  or `bite daemon install` runs. The indexer's first crawl starts at
  once, so Mail indexing, and its one-time automation prompt, begin
  right after setup instead of after a first search. When the
  registration is refused, setup prints the error and exits 2; a
  platform without launchd is a note, not a failure. Run with `sudo`
  over another account's home folder, `bite setup` now refuses before
  it writes anything (it used to leave a root-owned helper behind)
  (#114).

- `bite doctor` lists the indexer with its state and names
  `bite daemon install` when it is not installed. Not installed is a
  warning that is not counted: without the login item the lazy spawn
  still refreshes the index. Registered with no daemon running is a
  problem (exit 2), with the `launchctl print` line that says why. Its
  `--json` report gains `indexer`, the object `bite daemon status`
  prints (#114).

- While the indexer is on duty (registered as a login item, with its
  daemon alive and ticking, or only just registered), a Mail search
  through
  `bite mcp` starts no crawl: the daemon starts them on its own clock,
  and a server starting one beside it would race the daemon for Mail.
  Registered with no daemon running, or with nothing registered, a
  search starts one as before (#114).

- `bite daemon run` exits at its next tick when the `bite` on disk is
  not the file it started from, so launchd starts the new one after an
  upgrade. The heartbeat it leaves says so under `detail.stepped_aside`
  and names the version that wrote it; under `--once` that run exits 3.
  A `bite` that was deleted, with nothing in its place, does not end
  the daemon, and three step-asides in a row before any tick end the
  checking, so no filesystem can keep the indexer restarting
  (#114).

- `index_status` gains `indexer` once a daemon has ticked: the last
  tick's time and age, its action (`spawned`, `ingested`, `waited`,
  `none`), the daemon's pid and bite version, when a daemon last started
  a crawl, how many starts ended without a terminal state, what the tick
  did, and `alive`, whether that pid is still a running `bite daemon
  run` (the executable's name and the adjacent arguments `daemon run`
  both checked through `ps` from absolute paths, and reported alive when
  no probe could run). Until then the key is absent, so healthy output
  is unchanged. `index_wipe` forgets the heartbeat.
- The crawl liveness probe (`crawl.alive`, the live-mail gates,
  `index_rebuild`'s already-running check) no longer mistakes two things
  for a dead crawl or for a live one. A crawl that has finished but not
  yet been collected by its parent is not a live crawler (on Linux it
  kept its name, and a process that keeps running was waited on for
  good). A pidfile written under two seconds ago is not cleared while
  its pid is alive: until a new crawl's exec completes it shows the
  spawner's name, and a probe in that window deleted the pidfile and
  left a live crawl nobody could see. Two spawners no longer start two
  crawls together (a lock, `.spawn.lock`, covers the check and the
  start; bulk jobs take it too), a crawl whose pidfile cannot be written
  is stopped again, `index_rebuild` reports an ingest it did itself
  under `ingested` when it took batches, and a crawl starts in a process
  group of its own, so it outlives the process that started it.
- `crawl.pid`, `.daemon.lock`, `.spawn.lock` and `indexer-state.json`
  are created 0600 and are covered by the data-dir privacy sweep.
- Staged batch ingest no longer holds every parsed record of the crawl in
  memory before the first write. `ingest_staged` makes two passes over the
  staged `*.jsonl` files: a key pass that parses each line (so malformed
  lines are found before any write) and keeps only its
  `(app, account, id)` key, then a write pass that re-reads each file and
  writes just the keep-last survivors, 512 rows at a time. Peak memory is
  bounded by one staged file plus one write chunk instead of the whole
  crawl: the indexed-mail tool call that trips the MCP server's
  opportunistic auto-ingest, and `index_rebuild`, no longer carry a full
  copy of the crawl's bodies. Dedup and purge-scope (`index_forget`)
  outcomes are unchanged — keep-last is settled for the whole
  crawl before the first write, so a superseded occurrence is never
  written and an older batch's copy of a purged message is still dropped.
  The trade is CPU: every line is parsed twice, once per pass.
- Indexed mail searches no longer re-read or re-parse `crawl-state.json`
  on every tool call: the read-only post-settle FTS gate — `with_index`
  runs it after every index touch — now serves the crawl-state text AND
  its parsed `state` field from a 5 s TTL cache, keeping the fast path
  free of that read and, while a crawl is mid-flight and the text differs
  from the fold marker, of the per-call JSON parse. Misses are cached
  like hits; the fold seeds the cache with the text it just acted on, so
  the gate goes quiet immediately after a settle instead of re-taking the
  writer lock for up to one TTL; `index wipe` drops the cached verdict
  with the file; and a backwards wall-clock step reads as stale, so the
  entry can never outlive its TTL. The authoritative fold under the
  writer lock keeps the fresh read, so the fold marker is only ever
  written for state text that was actually optimized for.
- A full-crawl ingest no longer holds two copies of every parsed
  message: `ingest_staged`'s cross-batch dedup recorded the keep-last
  survivor of each `(app, account, id)` by deep-cloning it into a
  second vector that stayed alive beside the full parsed set until the
  ingest returned, so the peak was twice the crawl's bodies (with
  bodies stored) inside the `bite-mcp` server process. The dedup now
  records source indices and gathers the survivors in place — the same
  keep-last pick, first-seen order and purge-scope handling. The write
  path is unchanged: the store already upserts in 512-row
  `merge_insert` chunks.

### Fixed

- Opening the entity index from two processes at once on a fresh data
  dir (the indexer's first tick beside a first `bite index status`) no
  longer fails one of them with `Table 'entities' already exists`: the
  process that creates the table second now finds it there (#114).
- `bite index rebuild --mailbox <name>` no longer moves the global mail
  watermark (`mail_completed_at`). The filter covered one mailbox, but the
  job's done write stamped the one watermark every crawl shares, so the next
  delta crawl started two days back from THAT run and never crawled mail
  that had arrived in the other mailboxes since the last complete crawl —
  a silent gap in `search` and `messages_search` until the next full crawl.
  A filtered crawl now keeps the watermark where it was (and leaves it unset
  on a never-crawled install), so the next crawl still deltas from the last
  complete one, and a filtered rebuild no longer leaves a gap in the other
  mailboxes.
- One malformed line no longer quarantines the whole staged batch. Ingest
  stopped at the first line that failed to parse as a record and moved the
  entire batch file to `batches/quarantine/`, so every other valid record
  in it never reached the index — and because the crawl watermark had
  already moved past the batch, those messages were gone from search. A
  malformed line is now skipped and counted (`skipped_malformed` in the
  ingest output; one stderr note naming the file and line numbers), and a
  batch is quarantined only when it cannot be read as a whole or when every
  non-blank line in it is malformed. The skip is also recorded in
  `index_status`'s `last_errors` as ONE `ingest: skipped N malformed
  line(s) …` entry whose N is the running total since the server process
  started (a later skip replaces the entry, so a streak of same-sized
  skips does not read as a single missing record), since the batch file
  is deleted once ingested and the callers discard the ingest output —
  without it a skipped record left no trace a client of the same process
  could see. The note is not persisted: it is gone after a restart, while
  the missing records are not.
- The spawn/rebuild ingest (`ingest_pending`) released the store's writer
  lock before its merge-inserts and FTS optimize ran: the `WriteGuard`
  was scoped to the match arm that acquired it, so another bite process's
  `index_forget`, `index_wipe` or own auto-ingest could take the lock
  mid-ingest and write the same table, or delete a batch this pass was
  still reading. The lock is now held for the whole ingest — a concurrent
  `index_forget`/wipe fails with `Busy` during a spawn/rebuild ingest
  instead of racing it, whether it comes from another process or from the
  same server while a crawl's per-batch ingests run (the lock belongs to the
  open lock file, so a same-server call contends like any other). The
  `index_forget` and `index_wipe` errors now say an index write is in
  progress instead of blaming another bite process; `index_forget` gives
  the retry advice only for a busy lock — a lock-file I/O failure (a
  read-only index dir) is reported as `index_error`, not as a write to
  retry.
- The privacy sweep missed the data dir's root-level state files:
  `crawl-state.json` (written 0600 by the Swift helper, but a copy left
  loose by a restored backup or a moved data dir stays loose —
  `replaceItemAt` keeps the existing file's mode, so crawls alone never
  repair it) and `purge-scopes.json` never appeared in
  `enforce_private_data_dir`'s
  fixed list, so a loose file stayed loose until something else
  rewrote it — the sweep's retroactive-repair promise did not cover
  them. Both are now tightened to 0600 alongside `config.toml`, and
  `idempotency-ledger.json` (the durable idempotency-key ledger, created
  0600 by `write_private`) is swept too: it can drift the same way
  through a restored backup or a moved data dir. `fts-refresh.json` joins
  the list: it holds a verbatim copy of the crawl-state text and was
  written with a plain `std::fs::write` (0644 under the usual umask), so
  it is now written through `write_private` (0600 from creation) and the
  sweep repairs a marker left behind by an earlier build. Missing files
  remain a no-op, keeping fresh installs quiet.
- The `msrv` CI lane never tested the declared floor: the rust-toolchain
  action carried no `toolchain` input and the repo has no
  `rust-toolchain.toml`, so the lane resolved `stable` — which is how the
  lancedb 0.41 / lance 14 stack bump (#74) merged green despite declaring
  `rust-version = 1.94` and being unbuildable on the declared 1.91 floor.
  The MSRV policy now moves to 1.94 to match the dependency graph: root
  `rust-version`, the `mise.toml` pin, and an explicit
  `with: toolchain: 1.94.0` on the msrv job, so the lane tests the floor
  it claims and a future floor-moving dependency bump reds CI instead of
  slipping through. All four member crates now inherit
  `rust-version.workspace = true`, so the published crates declare an
  MSRV of 1.94 too — `cargo install bite-mcp` on an older toolchain
  fails up front at the resolver instead of deep in the lance stack.
  Fixes #76.

- `.gitignore` had no entry for Python bytecode directories while the repo
  now ships Python that CI and contributors execute (`scripts/check_changelog.py`,
  and `tests/test_check_changelog.py` from the self-test battery): importing
  the checker as a module materializes `scripts/__pycache__/`, which sat
  untracked in the working tree — one `git add -A` away from riding a branch.
  A bare `__pycache__/` pattern now ignores it at any depth.
- `index_forget` now reclaims purged rows physically at any deletion
  ratio: lance's default compaction threshold (10% of a fragment deleted)
  left a sparse purge — one mailbox out of a large index — soft-deleted,
  its rows masked in every query path but still present in the data files
  inside the 0700 data dir. The purge path now records the scope
  immediately after the delete, then runs a forced compaction
  (deletion-materialize threshold zero), the FTS refresh, and an eager
  version prune (`older_than` zero, under the writer lock, with
  `delete_unverified` off so an in-flight ingest's uncommitted fragments
  are never deleted) — the pre-purge fragments are gone during the call
  instead of lingering, readable via time travel, for lance's default
  7-day version window. The reclamation steps are best-effort once the
  scope is recorded: on failure the call still returns the purge with a
  `reclaim_warning` instead of failing (a hard failure would leave the
  scope unrecorded and let the next full re-crawl undo the purge). A
  read concurrent with the reclaim (a search, `index_status`'s stats
  scan, or the `index_forget` preview count) can hit one transient
  not-found; every one of those read paths now retries once on a fresh
  table handle, and the retry matcher is narrowed to errors naming a
  pruned table file (`_versions/` manifest, `/data/` fragment, FTS
  `_indices/` fragment, `_deletions/` vector or `_transactions/`
  journal — `_metadata/` paths still fail fast) so a
  wiped table or a bad filter column still fails fast. Pinned
  by tests that fail while any soft-deleted row survives a purge or any
  pre-purge file (or the purge-marker token, with a positive control on
  disk before the purge) remains after. Note the forced compaction is
  table-wide: on a large long-lived index it can rewrite most fragments
  and hold other writers while it runs. PRIVACY.md now states both the
  immediate reclamation and its limits (index files only — not secure
  erasure; OS and backup copies are out of scope).

- `write_private` fsyncs the file's bytes but never the parent directory,
  so the rename itself was not crash-durable: on power loss an unsynced
  directory entry can lose the rename and revert `config.toml` (or the
  helper install meta) to its previous content — or drop the file — even
  though the new bytes were written and synced. The parent directory is
  now fsynced after the rename (best-effort, like the content sync; a
  no-op on Windows, where opening a directory as a file fails and NTFS
  journals rename metadata).

- `write_private` (the 0600 writer behind `config.toml` and the helper
  install meta) used one fixed temp name, so two concurrent writers to the
  same destination — e.g. two `bite config set` invocations — interleaved
  into the SAME temp file: the surviving rename could publish a mix of
  both payloads, and the loser's rename failed with ENOENT after the
  winner moved the shared temp away. Each write now creates its own
  pid+nanos temp file, opens it 0600 from creation (no umask window
  before the old post-hoc chmod), and cleans the temp up on a failed
  write or rename.

- `bite --help` listed `calendar`, `reminders`, `mail`, `notes`, `contacts`,
  `messages`, `index`, `search` and `mail-bulk` as bare names while the
  other six verbs had descriptions. Each app verb now carries a one-line
  `about`, so the command table reads complete. Help text only: no
  behaviour, JSON or MCP output changes.
- The `bite index forget` help text still promised that a full crawl
  re-imports purged rows. That stopped being true when purges became
  durable: only `bite index unforget` lifts the record. The help text
  now matches. Help text only: no behaviour, JSON or MCP output changes.

### Security

- `Cargo.lock` pinned `serde_json` 1.0.154, which carries two published
  RustSec advisories: RUSTSEC-2026-0649 (deserializing `RawValue` from a
  map skips JSON validation) and RUSTSEC-2026-0650 (parsing a `Value`
  from untrusted input can overflow the stack). Unlike the quinn pins
  below, `serde_json` is a direct dependency of four workspace crates,
  so the unpatched code is in every shipped binary, and the advisories
  had turned the audit lane red on `main`. The lock now pins
  serde_json 1.0.157, the patched release.

  advisory RUSTSEC-2026-0592: a stack overflow in `Url::origin()` on
  nested `blob:` URLs (advisory dated 2026-11-20). No workspace crate
  calls `Url::origin()` (or constructs a `url::Url` at all) — but unlike
  the earlier quinn pins, `url` is linked into the shipped binaries: it
  enters the lock through the lance/datafusion stack behind
  `bite-index`, so the unpatched code sits in the binary regardless.
  `cargo audit` scans every lock entry and the advisory had turned the
  audit lane red. The lock now pins url 2.5.9 (with its own
  `form_urlencoded` 1.2.3 dependency refresh), the patched release.

- `Cargo.lock` pinned `quinn-proto` 0.11.18 and `quinn-udp` 0.5.15, both
  carrying published RustSec advisories (RUSTSEC-2026-0523/0524: a
  MAX_STREAM_DATA frame can open streams beyond the stream limit and a long
  Retry token can panic or exhaust memory in a QUIC client;
  RUSTSEC-2026-0538: the receive loop can spin after a truncated datagram).
  The quinn stack enters the lock through reqwest's optional `http3`
  feature, which no workspace crate enables, so no shipped binary links
  the affected code — but `cargo audit` scans every lock entry, which had
  turned the audit lane red. The lock now pins quinn-proto 0.11.19 and
  quinn-udp 0.5.16, the patched releases.

- `messages_chats_recent` and `messages_history` now clamp a client-supplied
  `limit` to 1..200 at the MCP boundary (the same guard the index search
  path already carries via `MAX_SEARCH_LIMIT`). Previously the raw value
  reached the Swift helper and landed directly in the chat.db query
  (`LIMIT \(limit)`) and the AppleScript pagination loops, so a client
  asking `limit=10_000_000` pinned the helper in a scan while holding the
  bridge handle — every other tool call queued behind it. The registry
  param docs and docs/protocol.md now state the cap; absent, null,
  string and non-finite limits keep their existing default handling.

- `mail_messages_search` now clamps its client-supplied `limit` to 1..200
  and its `max_scan` to 1..2000 at the MCP boundary, closing the two live
  bypasses the index cap never saw: the empty-index degrade
  (`run_with_timeout`) and a `force_live: true` re-call both forwarded
  the raw values into a live Mail Apple Events walk inside the 45s
  window, hauling results over the single bridge handle while every
  other tool queued. The walk's length is bounded by `max_scan` (helper
  default 400), not `limit` — `limit` only ends the walk early once
  enough matches are found — so both bounds are clamped: rows returned
  and messages examined. `max_scan <= 0` previously reached the helper
  as a Swift `1...maxScan` range trap (crash + respawn loop on replay);
  it now clamps to 1, and the helper additionally floors `maxScan` at 1
  so the trap stays closed for callers that bypass this boundary (the
  `bite mail search --max-scan 0` CLI path). Numeric arguments are read
  the way the helper reads them (`J.optInt`: finite floats truncated
  toward zero, JSON booleans bridged to 0/1 the way NSNumber casts read
  them), so a float `limit` such as `{"limit": 1e7}` — or a boolean
  `max_scan` such as `{"max_scan": false}`, which JSONSerialization
  decodes to an NSNumber subclass the helper reads as 0 — no longer
  slips the clamp on any of the three read tools (the same gap existed
  for `messages_chats_recent` / `messages_history` from the previous
  entry). The registry param docs and docs/protocol.md state both caps;
  absent, null, string and non-finite values keep their existing
  default handling.

- CI now declares a workflow-level `permissions: contents: read` block in
  ci.yml. Every job there is read-only (checkout, builds, checks), so the
  workflow no longer inherits the repo-default token scope — the same
  least-privilege shape release.yml already carries for its write needs.
  Closes the `missing-workflow-permissions` code-scanning alerts.

- The vendored BMAD setup scripts' semver pattern (both byte-identical
  copies of setup.py, under `_bmad/scripts/` and
  `.agents/skills/bmad/scripts/`) used the official semver.org
  prerelease shape — nested quantifiers that let a crafted version
  string drive exponential backtracking (`py/redos`, HIGH, open on the
  Security tab since 2026-09-30). The prerelease group is now a plain
  `[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*` with no nested ambiguity, and the
  one constraint that shape drops — leading zeros in purely numeric
  prerelease identifiers (`1.2.3-01`) — is re-enforced by a post-match
  check in `parse_orderable_semver`, keeping accept/reject behavior
  identical. Closes both open `py/redos` alerts on the default-branch
  analysis re-run.

- bite-index now builds lancedb with default features only, dropping the
  `remote` feature. It was a compile workaround for 0.39–0.40 (which
  referenced the remote-gated `Error::Http` unconditionally), obsolete since
  0.41 cfg-gates that path (lancedb/lancedb#4142) — while nothing in the
  workspace contacts a remote LanceDB service at all (zero references to
  the remote API surface; `lancedb::Error` is touched only via `#[from]` +
  `Display`). The feature pulled an unused arrow-flight/oauth2/tonic client
  stack into every build of the index crate; dropping it trims the compiled
  and audited dependency surface. `tonic`, `oauth2`, `arrow-flight` and
  their remote-only extras (rustls-platform-verifier, webpki-root-certs)
  leave the resolution entirely — deny.toml drops the CDLA-Permissive-2.0
  license allow with them, since webpki-root-certs was the lockfile's only
  carrier. `prost` and `reqwest` stay in the graph through lance's own
  stacks (lance/lance-core's prost types, the
  lance-namespace-reqwest-client), so they remain compiled and audited.

- Supply-chain advisory wave in the zstd stack (RUSTSEC-2026-0391,
  -0398, -0403, -0410, all issued 2026-10-26): the lockfile now carries
  zstd-sys 2.1.2, clearing -0410 (wasm32-only allocator shim). The other
  three are suppressed in `.cargo/audit.toml` with the reachability
  analysis inline: their patched versions (zstd ≥0.14.3, zstd-safe
  ≥8.2.0) sit outside lance-encoding 13.0.0's `zstd ^0.13` pin while
  lancedb 0.40.0 is the newest published lancedb, so no lockfile-only
  move can reach them; the entries are to be removed once a lance
  release can carry the fix (issue #62).

- The MCP stdio server now enforces a maximum request line size
  (16 MiB, newline included). The request loop previously iterated
  `stdin.lock().lines()`, which buffers a line of any size into memory
  before the first byte is parsed — a hostile or runaway client could
  grow a long-lived server process (one holding the LanceDB index and a
  live helper) without bound. The replacement reader assembles lines
  from the stream's own chunks and, past the cap, stops buffering
  entirely: the remainder of the oversized line is discarded chunk by
  chunk, the buffer prefix is dropped, and the client receives a
  `-32600` invalid-request error with a null id (the line was never
  parsed) while the server keeps serving — the next well-formed request
  on the same stream parses normally. A line of exactly 16 MiB parses
  normally, and every prior loop behavior (blank-line skip, invalid
  UTF-8 ends the session, final unterminated line delivered) is
  preserved and pinned by tests — unit tests for the reader, plus
  end-to-end stdio smoke tests driving the real binary through the
  serve() loop (an overlong line is answered and serving continues;
  invalid UTF-8 ends the session cleanly). The reused line buffer also
  releases any cap-grown allocation, so steady-state memory tracks the
  small requests that follow a near-cap line instead of staying at its
  peak.

### Fixed

- The short live-degrade attempt for `mail_messages_search` (used while the
  entity index is still empty) now honors a stricter `timeout_secs` ceiling:
  its window is `min(timeout_secs, 45 s)` instead of a fixed 45 s, so an
  operator who caps the per-request timeout below 45 s no longer sees the
  degrade attempt outlast the ceiling `timeout_secs` is documented to
  enforce.

- `bite-bridge`, `bite-core` and `bite-index` published without a
  `repository` link: the three crates inherited `version`, `edition`,
  `license` and `rust-version` from `[workspace.package]` but not
  `repository`, so their crates.io pages linked to no source (only
  `bite-mcp` did). Each now sets `repository.workspace = true`. Manifest
  metadata only: no code, feature or dependency change. The README's
  Documentation section also notes that docs.rs cannot build `bite-mcp`,
  a binary-only package.

## [v0.5.0] - 2026-10-22

This release adds scoped, durable index purges (index_forget MCP tool and bite index forget CLI), an opt-in skip of the exact-total count scan, and safer helper-death replay semantics. It also enforces data-dir privacy at startup, resolves kill from absolute paths, dispatches requests concurrently, and updates dependencies including rustls-webpki for RUSTSEC-2026-0382.

### Added

- New `index_forget` tool for scoped purges of the local search index:
  `index_forget {app?, container?, confirm?}` drops the LOCAL LanceDB rows
  for one app and/or container (exact names) and immediately compacts the
  FTS fragments so purged bodies stop answering queries — Apple data is
  never touched. Without `confirm` it returns a `would_delete` count; an
  unscoped call is refused (the complete reset stays on `index_wipe`, which
  also clears the crawl watermark). The purge is durable: the confirmed
  scope is recorded (0600 `purge-scopes.json` in the data dir) and later
  crawls skip it — `index_status` lists recorded scopes and ingest reports
  rows skipped for them (`skipped_purged`); `index_wipe` clears the record.
  Retention and purge paths are now covered in PRIVACY.md
  and docs/protocol.md. The purge takes the store's cross-process writer
  lock across its delete + compaction (Busy returns an explicit retryable
  error), so a concurrent ingest in any bite process can never interleave
  with the delete. (#44)
- The CLI grows `bite index forget --app <name> [--container <name>]`, the
  CLI surface for the scoped purge above (preview without `--yes`, delete
  with it — the same confirm gate as the MCP tool). Previously the purge
  was reachable only over MCP while `index_wipe` already had
  `bite index wipe`; scripted/terminal retention hygiene now matches the
  documented toolset. docs/protocol.md notes the CLI form. (#48)
- `index_rebuild` now declares its `no_body` param in the tool registry and
  the CLI grows `bite index rebuild --no-body`. Body-off indexing (mail
  metadata only, message bodies never stored — the data-minimization
  counterpart to `index_forget`'s scoped purge) was already honored by the
  crawl worker but reachable only through an undeclared MCP param, so
  clients could not discover it. (#47)
- New docs-conformance test fence (`docs_conformance`): every tool the
  registry exposes must be documented in docs/protocol.md — helper-facing
  methods in the Method table's group shorthand (both directions, plus a
  required-params check against the `{...}` shorthand), index-plane tools
  by MCP name in the index sections. The method table was previously
  hand-maintained with nothing machine-checking it; the 38-vs-45 as-built
  drift was caught by eye. A registry addition or removal that skips the
  docs now reds CI instead of drifting. (#52)

### Changed

- The MCP server now dispatches each request on its own thread: a slow
  helper round-trip (Apple Events can take the full per-call timeout) no
  longer stalls unrelated traffic — pings, tools/list and other pipelined
  requests are answered while a tool call is still in flight (JSON-RPC
  responses correlate by id). The process-wide bridge handle became
  interior-mutable for this: request threads hold `Arc` clones and the lock
  is touched only for the (rare) spawn or clone, never across a
  round-trip. Helper recycling after a crash/timeout is generation-safe
  (`reset_if_same`): only the failed bridge generation is killed, so a
  helper a sibling thread already respawned survives, and in-flight calls
  on a killed generation surface as the ambiguous `helper_exited`. (#50)

- `with_index` no longer holds the process-wide index mutex across
  opportunistic ingest and the post-crawl FTS refresh: the mutex now guards
  only the lazy open (the handle is shared as an `Arc`). Previously one
  caller's maintenance — a merge-insert plus `optimize`, which can take
  seconds — queued every other index tool call in the process behind it.
  Writes still serialize on the store's cross-process `.writer.lock` and
  opportunistic ingest still deduplicates on `.ingest.lock`, so behavior is
  unchanged for callers; only the queueing is gone. (#45)

### Security

- Data-dir privacy enforcement now runs at every CLI/MCP startup, not only
  `bite setup` — a crawl-first lifecycle (the helper materializes
  `~/Library/Application Support/bite` and `batches/` before setup ever
  ran) left those directories listable at 0755 until a manual setup. The
  enforcement pass itself now also tightens the `batches/` directory
  (previously only its files), the `quarantine/` subdirectory and the
  quarantined files inside it, and the `index.lance` store directory that
  `doctor` already expected at 0700. Creation-time privacy closes the
  mid-session gap for long-running servers: the Swift crawl worker creates
  its directories with 0700 attributes up front, and the Rust ingest path
  chmods a freshly created `quarantine/` at creation. (#49)
- The crawl liveness probe (`pid_alive`) and the crawl-cancel signal now
  resolve `kill` from absolute locations (`/bin/kill`, `/usr/bin/kill` —
  first that executes) instead of PATH, closing the same plantable-binary
  gap the `ps` probes were already hardened from; these were the last
  bare-name spawns in production code. When no kill binary can be executed
  at all the liveness probe now fails safe (crawler assumed alive) instead
  of treating it as dead — the old mapping deleted a live crawler's
  pidfile and double-spawned a second crawl against Mail. (#46)

- Helper-death retries no longer blind-replay mutating tools: when the native
  helper exits mid-call, read-only/idempotent tools are transparently retried
  against the respawned helper, while the send/create/update class (and all
  destructive tools) return an explicit not-replayed error with a re-check
  hint instead — the first attempt may already have committed, so a silent
  retry could double-send mail or duplicate a create. Applies to both the MCP
  server and the CLI dispatch path; classification lives in the tool registry
  and unknown tools default to never replay. (#39)
- New `helper_exited_unsent` transport error distinguishes a request that
  provably never reached the helper (the write failed or the transport was
  already torn down) from a mid-call death of unknown outcome. Unsent
  failures replay safely for every tool, mutating ones included — nothing
  ran the first time — while the ambiguous mid-call death keeps the
  not-replayed guard above. Applies to both the MCP server and the CLI
  dispatch path. (#41)
- `index_forget` purges are now durable across re-crawls: the confirmed
  scope is recorded as a tombstone (0600 `purge-scopes.json` in the data
  dir) and every later ingest skips rows inside it, so a full rebuild
  (`index_rebuild full:true`), the 365-day backfill and a wipe+re-crawl of
  a different index no longer silently re-import what was deliberately
  purged — the registry and docs previously documented exactly that
  undoing. Matching mirrors the purge's delete filter (exact app/container,
  `None` matches any), `index_status` lists the recorded scopes, ingest
  responses report `skipped_purged` when rows were dropped, and
  `index_wipe` remains the complete reset — it clears the tombstones too,
  so a wiped-and-rebuilt index starts clean. (#51)

## [v0.4.0] - 2026-10-18

### Added

- Opt-in `skip_count` on `mail_messages_search`: index-served filter-only
  searches normally pay a second full COUNT scan for the exact `count`;
  passing `skip_count: true` skips it — `count` comes back null (the same
  shape full-text queries return) and the page is unchanged.
- cargo-deny supply-chain checks in CI: license allow-list, wildcard-version
  bans with duplicate-major warnings, and a crates.io-only source policy
  (`deny.toml`), layered onto the cargo-audit lane (#26).
- Mail crawl indexes to-recipient addresses: `participants` is now
  `"sender, to1, to2, …"` (best-effort per-chunk read, capped at 20,
  de-duplicated) — the groundwork for serving `to` searches from the index (#18).
- Machine-readable diagnostics: `bite doctor --json` emits a structured report (#10).
- Incremental mail crawl: subsequent crawls process only the delta window since
  the last completed run instead of a full reindex (#12).
- `cargo-audit` supply-chain lane in CI (#11).

### Changed

- Index-backed `search` returns newest-first for filter-only queries
  (`updated_ms DESC NULLS LAST`) instead of an arbitrary scan-order page,
  matching the live `messages_search` walk; full-text queries keep BM25
  relevance ranking (#34).
- `bite index stats` computes the total, per-app counts and the newest
  `updated_ms` in one projected scan instead of eight sequential index
  queries (#33).
- Index search projects only the columns each hit consumes: `search_text`
  (the full text-search concat, which duplicates title + content) and
  `props` are no longer scanned and shipped per result row (#35).
- The job registry caps terminal-job history: `done`/`failed`/`cancelled` jobs
  are pruned oldest-first beyond 100 entries (running jobs are always kept), so
  `index_status` responses no longer grow without bound over a long-lived
  session (#38).
- Dependency floors raised to `dirs` 7, `toml` 1.1 and `toml_edit` 0.25 (#27).
- Agent-CLI registrations write the resolved absolute `bite` path (dev-checkout
  builds keep the bare `bite`), so GUI-launched clients without `~/.cargo/bin`
  on their PATH can start the server (#36).
- Config is read once per process instead of on every tool call, and
  crawler-liveness probes on read-only status paths are TTL-cached (5 s,
  keyed on the pidfile) — crawl spawn/cancel still probe fresh (#36).
- `bite doctor` honesty: the missing Swift toolchain renders as a warning
  (yellow ○) instead of a failing ✗ — it never counted toward the exit code —
  while a denied crawler Mail probe now DOES count (exit 2, matching its ✗),
  and the broken-helper fix hint prints without `--fix`. `--fix` opens each
  System Settings pane once (mail/notes/messages share one Automation pane)
  and skips apps that aren't installed; `--probe` warns on stderr before it
  can raise permission prompts (#36).
- Index-backed search folds newly crawled rows into the full-text index as soon
  as a crawl settles, so fresh mail is searchable without an explicit rebuild (#14).
- Mail crawl transport ported to OSA/NSAppleScript — the raw AppleEvents path is
  broken on macOS 27 (#3).
- Hardened Mail indexing: self-healing crawl, bounded mirrors, AppleEvents
  diagnostics (#2).

### Fixed

- A wedged helper (alive but stuck in a slow Apple Events call past the
  per-call timeout) is now recycled instead of staying behind the server-wide
  bridge lock — previously every subsequent MCP tool call queued behind the
  stuck process until its 300s budget expired, each while holding the lock.
  The abandoned call is never blindly replayed (it may already have committed
  inside the helper) and its error says so, with a verify-before-reissuing
  hint. The per-call budget gains a `BITE_TIMEOUT_SECS` env override (#37).
- Bulk-operation responses point agents at the real `index_status` tool instead
  of the nonexistent `job_status`.
- `bite setup` no longer suggests `xcode-select --install` for every helper
  failure (the rendered error names its real fix), and closed stdin (EOF) at
  the register prompt now counts as "No" — scripted runs without `--yes`
  register nothing instead of every detected client.
- Background index failures (auto-ingest, post-crawl FTS refresh) surface as
  `last_errors` in `index_status` instead of being visible only on stderr.
- `bite index stats` reports the true newest `updated_ms` — the limit-1
  lookup is now ordered (`updated_ms DESC NULLS LAST`) instead of returning
  an arbitrary row in scan order (#28).
- Index-backed search applies the `subject`, `body`, `from` and `account`
  filters it previously ignored; `unread` results are no longer inverted and
  a `to` filter no longer clobbers `from` — `to` now falls back to the live
  helper (#16).
- Count timeouts during a crawl fall back to blind pagination — one slow mailbox
  no longer fails the whole job (#4).
- Staged crawl batches are auto-ingested on any index touch, with actionable
  status hints (#5).
- Client config writing is safe and atomic, and verified against the documented
  format (#6).
- Storage hygiene: self-cleaning scratch directories, smaller debug profiles,
  doctor storage report (#7).
- Declared the dependency-enforced MSRV (1.91) and added an `msrv` CI lane (#8).

### Security

- Toolchain resolution hardened: `swift` and `codesign` are only accepted from
  securely-owned directories (or their stock system locations) and `xcrun` only
  from its fixed `/usr/bin` path, so a binary planted on a writable `PATH`
  entry can no longer build or sign the installed helper (#15).
- Transitive `rustls` lockfile bump to 0.23.46, clearing four advisories
  published 2026-10-14 (RUSTSEC-2026-0346 … -0349, incl. the medium-severity
  `Debug` exposure of TLS session secrets) (#27).
- CI workflows pin every third-party action to an immutable commit SHA instead
  of a movable tag (#19).
- Client-supplied search limits are capped at 200 at the MCP boundary (#13).

### Documentation

- End-to-end first-time setup walkthrough (#9).

## [v0.3.0] - 2026-09-23

### Added

- Entity index fast path backed by LanceDB (new `bite-index` crate): unified
  search across apps, bulk operations, and mirror management.
- Detached crawl process with staged-batch ingestion, wired into the global index.

### Changed

- Mail search walk is count-free and produces header-only summaries; CLI flag
  ergonomics improved.

### Fixed

- Bulk tools are served by the index layer under the `App::Index` namespace;
  the conformance crawler manifest lists the bulk + search index methods.
- crates.io release pipeline publishes `bite-index` and treats already-published
  crates as success on re-runs.

## [v0.1.1] - 2026-09-22

### Fixed

- `SBApplication.timeout` is in ticks, not seconds — Mail AppleEvents timeouts
  were effectively instantaneous.

## [v0.1.0] - 2026-09-21

Initial public release: native Apple app access over MCP — Rust control plane,
Swift helpers, Mail first.

- Source-only releases; prebuilt/notarized binaries deliberately deferred
  (see docs/ROADMAP.md).
