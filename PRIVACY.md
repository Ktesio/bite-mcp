# Privacy Statement

bite is a **local-only** tool. This statement describes exactly what data it
can touch and where that data goes. (Short answer: nowhere.)

## What bite can access

When you grant the corresponding macOS permissions, bite can read and modify,
on the machine you run it on:

- **Calendar** — events in your calendars (EventKit)
- **Reminders** — your reminder lists and items (EventKit)
- **Mail** — messages, mailboxes, and attachments of accounts configured in
  Apple Mail (Apple Events — ScriptingBridge in the helper, NSAppleScript in
  the local crawl worker). With Full Disk Access bite also reads Mail's own
  files directly, read-only and with no Mail Automation permission: Mail's
  database (`~/Library/Mail/V<n>/MailData/Envelope Index`), its message
  files (`.emlx`), and the names and addresses of your accounts from the
  Accounts database (`~/Library/Accounts/Accounts4.sqlite`). Searches,
  mailbox and account lists and message reads come from there, and the
  indexer fills its Mail rows from there; sending, replying, moving,
  marking, deleting and saving attachments always go through Apple Events.
  A search of a named mailbox also reads Mail's `labels` table, where a
  Gmail INBOX or label lists the messages it holds. `BITE_MAIL_DISK=0`
  turns the disk reads off only for the processes that have it in their
  environment (a `bite` command, a `bite mcp` server started with it, and
  the crawls that server starts); the indexer runs under launchd, which
  does not pass on a shell's environment, so to stop its disk reads remove
  Full Disk Access from the `bite` that `bite daemon status` names under
  `program`
- **Notes** — your notes in Apple Notes (Apple Events / ScriptingBridge)
- **Contacts** — your address book (Contacts framework)
- **Messages** — sending iMessage/SMS via Apple Messages, recent chats, and —
  only if you grant Full Disk Access — your chat history database
  (`~/Library/Messages/chat.db`)
- **Full Disk Access** — the one grant behind both disk reads above (Mail's
  files and Messages' history). macOS gives it per program: the indexer's
  `bite` (the one `bite daemon status` names under `program`; its crawl
  worker runs under it) needs it for the index, and the agent app that
  starts `bite mcp` (Claude, a terminal, …) needs it for tool calls. Without
  it nothing breaks: Mail is read through Apple Events, and Messages history
  is left out

## Where the data goes

**Nowhere.** bite has no server, no account system, no analytics, no
telemetry, and no crash reporting. All processing happens in three local
processes on your machine (`bite`, its Swift helper, and the detached
`bite-crawl` worker that indexes Mail) and stays in bite's 0700 data dir —
the one exception being attachments you explicitly save elsewhere via
`mail_attachment_save`. The only network
activity in the entire project is the optional, explicit `bite install-helper
--prebuilt` download (roadmap), which fetches a signed helper binary from the
GitHub Releases page and involves none of your data.

One caveat you control: bite is an **agent tool**. Whatever AI agent you
connect it to (Claude, Codex, ZCode, OpenCode, …) can read the tool results —
so the agent's own privacy policy and data handling apply to anything it does
with your data. bite itself adds no network hop; choose agents you trust.

## Your control

- Every permission is granted through macOS's own TCC prompts and can be
  reviewed or revoked at any time in **System Settings → Privacy & Security**
  (and Full Disk Access). Revoking takes effect immediately.
- When the indexer cannot open its index it moves the old one aside, as
  `index.lance.corrupt-<ms>` in the same private data folder, and starts an
  empty one. The old copy still holds what was indexed (mail, notes,
  messages); it is kept so nothing is lost on a wrong guess, never leaves
  the machine, and is yours to delete (`bite index status` names it under
  `rebuilt.kept`; `bite index wipe` does not remove it).
- Neither the indexer nor a crawl ever raises a macOS permission dialog:
  a crawl without access writes `blocked` with a one-word reason and a
  probe code to the crawl state, and waits. The indexer's dialogs come
  only from `bite daemon probe` (which runs the crawl worker's one asking
  mode), and `bite doctor --fix` has launchd run it on your behalf.
  Nothing about the permission leaves the machine.
- `bite index status` (the `index_status` tool) tells whoever calls it what
  is indexed and what is missing: row counts, when each source last synced,
  why one did not, the indexer's state and one hint. It names no mailbox,
  sender, subject or local path; what a worker or the OS wrote in an error
  has anything that names a file replaced by `<path>` before it is shown.
- `bite doctor`'s status checks show, without triggering any prompt, which
  permissions are granted, pending, or denied. Once the crawl worker is
  installed, `bite doctor` also checks crawler Mail automation, which asks
  nothing.
- `bite doctor --probe` live-tests Mail, Notes and Messages through the
  helper and may show their prompts (it warns first).
- Only `bite doctor --fix`, through `bite daemon probe`, asks as the
  indexer (see [docs/permissions.md](docs/permissions.md)).
- Destructive operations (deleting events/reminders/mail/notes/contacts,
  moving mail) always return a preview first and require an explicit
  `confirm: true`.
- **The local index, and how to purge it.** The LanceDB entity index lives
  in the same 0700 data dir and holds full-text copies of indexed Calendar,
  Reminders, Mail, Notes, Contacts and Messages data for fast local search.
  When the indexer reads Mail from disk it keeps `mail-disk-snapshot.bin`
  (0600) beside it: what the last pass saw of each message of the last 365
  days (its row number, mailbox, account name, date and read and flag
  state, never a subject, sender or body), so the next pass can find what
  changed, moved or was deleted.
  The indexer copies Notes and Messages in on its own once macOS lets it:
  your notes through Apple Events (their text, folder and dates), and your
  message history from `~/Library/Messages/chat.db` (text, chat, sender
  handle and date), which macOS lets only a program with Full Disk Access
  read. Nothing about either leaves the machine; `index_forget` scoped to
  app `notes` or `messages` (and a folder or chat) removes them.
  `index_forget` (MCP, scoped to one app and/or container — mailbox,
  calendar, list, folder or chat) drops those rows after a
  `would_delete` preview; `bite index wipe` (CLI) removes the entire index
  plus the crawl watermark, `mail-disk-snapshot.bin` and its
  `mail-disk-suspicious` counter, after stopping a running crawl so it
  cannot write them back (it says so when it could not). Both act on the
  LOCAL copy only. A confirmed
  `index_forget` also reclaims during the call, in three steps: the
  affected rows are deleted (masked in every query path immediately), the
  data files are compacted with the deletion threshold pinned to zero so
  the purge reclaims at ANY deletion ratio (one mailbox out of a large
  index included), and the old table versions that still reference the
  pre-purge fragments are pruned on the spot — without that eager prune
  the purged text would stay readable in old data files (and via
  time-travel checkouts) for lance's default 7-day version window.
  Caveats:
  - the forced compaction is table-wide (lance rewrites every fragment
    carrying deletions, not just the purged scope's files), so on a
    large long-lived index `index_forget` can take a while and other
    writers wait for it;
  - a read running concurrently with the reclaim (a search, the
    `index_status` stats scan, or the `index_forget` preview count) can
    fail once with a transient not-found and is retried automatically;
  - if a reclamation step fails (disk full mid-rewrite) the call still
    returns the purge with a `reclaim_warning` — the rows are masked
    everywhere, but their bytes linger in old table files until
    `index_forget` is re-run with the same scope to retry the reclaim;
  - this is index reclamation, not secure erasure — the operating system
    may retain overwritten disk blocks, and Time Machine or other
    backups may still hold older index files.

  A scoped `index_forget` is durable: the scope is
  recorded and later crawls skip
  it, so a full re-crawl does not re-import what you deliberately purged
  (`index_status` lists the recorded scopes). To re-include one purged
  scope, `bite index unforget` (CLI only, so no MCP tool lifts a single
  scope; the confirm-gated `index_wipe`, MCP-callable too, drops every
  purge record along with the whole index) drops its record and the next
  full crawl imports that scope again — unless a wider recorded scope
  still covers it, which the output names in `still_covered_by` (a
  narrower one that still skips some of its rows: `still_partly_covered_by`);
  `bite index wipe` gives a clean slate with no purge records and a
  fresh rebuild. Rebuilds can also be run body-off (`index_rebuild` with
  `no_body`, CLI `bite index rebuild --no-body`): the index stores mail
  metadata only and message bodies never enter the local store. The choice
  is remembered in a small `mail-no-body` marker in the data dir: every
  later pass, the indexer's own included, leaves bodies out too, and while
  the marker is there every Mail record is stored without its body,
  whatever staged it (a crawl already running when the choice was made is
  also stopped, and a batch staged before it is stored body-free). `bite
  index status` says `mail_bodies: "off"`. Only an explicit request for
  bodies removes the marker (`no_body: false`, CLI `bite index rebuild
  --with-body`); a rebuild that does not say keeps it, and `bite index
  wipe` keeps it too (it is a setting, not index data). The choice does not
  remove bodies indexed before it, except a message's that changes and is
  stored again: `index_forget` or `bite index wipe` removes them.
- **The idempotency ledger, and how to purge it.** Sends made through
  `mail_send` with a client-supplied `idempotency_key` are recorded in a
  0600 `idempotency-ledger.json` in the same 0700 data dir so a retried
  call replays instead of double-sending. Keys are stored as SHA-256
  hashes (never the key text), but a COMPLETED send's stored outcome
  carries its subject line and recipient addresses — up to 128 recent
  keyed sends, expiring 7 days after they settle. `bite index wipe`
  removes this file along with the index; deleting the file while the
  server is stopped has the same effect. A wipe issued through the
  server itself (`index_wipe`) also clears that server's in-memory
  records — sends still in flight when the wipe lands keep their claim
  (so a concurrent same-key retry cannot double-send), and their
  outcome is recorded when they settle — but a wipe from the CLI (or
  the file deleted by hand) does
  not reach a RUNNING server's memory: any other bite-mcp server still
  alive re-creates the file from memory on its next keyed send, so stop
  or restart running servers for the purge to be complete.
- **The skipped-line record, and how to purge it.** When a line of a
  staged batch does not parse as a record, ingest skips it and records
  the skip in a 0600 `ingest-stats.json` in the same 0700 data dir: how
  many lines were skipped, over how many ingests, when the last one was,
  and the batch file basenames with line numbers — never the line's
  content (a malformed mail record is still mail). It exists so a server
  restart cannot hide that records are missing from the index:
  `index_status` reports it as `skipped_malformed_total` and
  `skipped_malformed_recent`. `bite index wipe` removes the file;
  a global `bite index rebuild --full`, and the indexer's own rebuild of a
  store it could not open, reset it once that rebuild has finished (while
  one runs, the file also holds the counts it will reset, the time it
  started and whether it was the indexer's own rebuild, nothing more; the
  reset needs every source you have not left out to have synced in the
  rebuild's pass, and a later crawl that is not a `--full` ends a reset
  that is still pending). Every
  write, and the delete of `bite index wipe`, takes a lock on an empty,
  0600 `ingest-stats.lock` beside the file.
  Deleting the file while the server is stopped has the same effect.

## Intended use

bite is designed to operate on the data of the person running it, on their
own machine, with their knowledge. It is not designed for monitoring another
person, a device you do not own, or anyone without their consent — such use
is unlawful in most jurisdictions and is outside the purpose of this project.

## Contact

Questions or privacy concerns: open an issue on the
[GitHub repository](https://github.com/ktesio/bite-mcp).
