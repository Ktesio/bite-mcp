# Bridge & handoff protocols (Rust ↔ Swift)

Part 1 is the helper protocol: line-delimited JSON (NDJSON) over the helper's
stdin/stdout. One JSON value per line, UTF-8, `\n` terminated. Helper stderr
is free-form diagnostics (mirrored by the Rust side to its own stderr). The
staged batch handoff at the end is a separate, file-based contract with the
detached `bite-crawl` worker — no NDJSON stream, no handshake.

Version constant: `PROTOCOL_VERSION = 1` (both sides). Handshake mismatch is
a fatal spawn error telling the user to run `bite install-helper --force`.

## Handshake

The helper's first stdout line, unrequested:

```json
{"method":"hello","params":{"protocol":1,"version":"0.1.0","capabilities":["calendar","reminders","contacts","mail","notes","messages"]}}
```

The Rust side waits up to 15 s, verifies `protocol == 1`, and verifies the
process is still alive.

## Requests

```json
{"id":7,"method":"calendar.event_create","params":{"title":"Lunch","start":"2026-09-22T12:00:00+02:00"}}
```

- `id`: integer, strictly increasing, correlated by the Rust client.
- `method`: `<namespace>.<verb>`; namespaces: `sys`, `calendar`, `reminders`,
  `contacts`, `mail`, `notes`, `messages`.
- `params`: object; absent/optional fields may be omitted. Dates are
  ISO 8601 with offset; `yyyy-MM-dd` means an all-day anchor (local midnight).

## Responses

Success:

```json
{"id":7,"result":{"event":{"id":"…","title":"Lunch","start":"…","end":"…"}}}
```

Failure:

```json
{"id":7,"error":{"code":"permission_denied","message":"Access to Reminders was denied…","app":"Reminders","fix":"open 'x-apple.systempreferences:com.apple.preference.security?Privacy_Reminders'"}}
```

Notifications (no `id`) never receive a response; `log` notifications are
mirrored to stderr.

## Error codes

| code | meaning | typical fix |
|------|---------|-------------|
| `permission_denied` | TCC denied or not yet granted | System Settings deep link |
| `fda_required` | needs Full Disk Access (chat.db) | Settings → Full Disk Access |
| `not_found` | id/mailbox/folder/attachment missing | check earlier search results |
| `invalid_params` | schema violation | fix the call |
| `app_not_running` / `app_missing` | target app missing | install/launch the app |
| `timeout` | Apple Event call exceeded watchdog — or no response arrived within the Rust-side per-call wait (`call_timeout` → `recv_timeout` at the configured or explicit budget) while the helper was still alive (a helper dead at that point surfaces `helper_exited` instead) — or the helper's hello handshake timed out at spawn (that one arrives bare; see below) | effect unknown; re-check state before re-issuing (see [helper death & retry semantics](#helper-death--retry-semantics)) |
| `helper_spawn_failed` | helper could not be (re)spawned | run `bite install-helper --force` |
| `protocol_error` | malformed/unsupported helper traffic | check helper vs server versions |
| `helper_exited` | helper died mid-call, or died during spawn/handshake before any request was written; outcome unknown | see [helper death & retry semantics](#helper-death--retry-semantics) |
| `helper_exited_unsent` | request provably never reached the helper | any call is safe to retry |
| `internal` | unexpected failure | see message |

## Helper death & retry semantics

A helper process can die mid-call — or die during spawn/handshake, before
any request is written; a first call against a crashing helper produces
the same ambiguous code. Two exit codes split the outcome, and a
client (or adapter) author must treat them differently:

| code | produced when | did the call run? | who may replay |
|------|---------------|-------------------|----------------|
| `helper_exited_unsent` | the request write itself failed, or the transport was already torn down before anything was written for this id | provably not | any tool, mutating included |
| `helper_exited` | the request was written but the helper exited before responding (mid-call death), or the helper died during spawn/handshake before this request was written | mid-call death: unknown — it may have committed; spawn/handshake death: provably not, but the code does not distinguish the two | replay-safe tools only |

The `unsent` guarantee is narrow and deliberate: a failed write/flush means
at worst a truncated fragment reached the pipe, and the helper cannot parse
— so cannot execute — a partial line. Everything after a successful write
is the ambiguous variant, because only the helper knows whether the Apple
Event fired before it died.

Both the MCP server path (`mcp::run_tool_retrying`) and the CLI path
(`dispatch::call`) apply this split before the caller ever sees it:
on either code it
respawns the helper, then replays the call only when the failure was
`helper_exited_unsent` or the tool is replay-safe. When it refuses, the
error message is suffixed "the helper was respawned but the call was not
replayed — it may or may not have taken effect" with a fix hint to
re-check state (search before re-sending, list before deleting) before
re-issuing non-idempotent operations.

One case never reaches that logic on either path: a `helper_exited`, or
a hello-handshake `timeout`, raised while the helper is being spawned or
handshaking — before any request is written — is returned to the caller
as-is, with no respawn, no replay attempt and no suffix. Retrying the
call simply spawns a fresh helper.

Replay safety is a per-tool registry flag (`bite-core` `registry.rs`):
read-only and idempotent tools are replay-safe; the mutating
send/create/update class and the destructive preview-gated
(delete/move/bulk/forget) class are not — their first attempt may
already have committed, and a blind replay would double-send mail or
duplicate a create. Tests pin the send/create/update tools and every
tool whose name carries a mutating verb as non-replay-safe; idempotent
set-to-state tools (`mail_mark`, `index_crawl_cancel`) are deliberately
replay-safe.

On the MCP server path (`mcp::run_tool_retrying`) a `timeout` is handled
like the ambiguous arm: the wedged helper is recycled and the call
abandoned — never replayed, even for read-only tools — with the message
"the wedged helper was recycled and the call was abandoned — it may or
may not have taken effect". The CLI path (`dispatch::call`) does not
match `timeout`: it surfaces the plain error unchanged, with no recycle
and no suffix. One `timeout` never reaches that arm on either path: the
hello handshake itself timing out during spawn ("helper did not send
hello within 15s") is raised before any request is written, so it
reaches the caller bare — no recycle, no suffix — and the call provably
never ran; issuing it again spawns a fresh helper. Whatever the path,
any `helper_exited` or `timeout`
observed on a mutating tool — with or without a suffix — means the
effect is unknown: re-check state (search before re-sending, list
before deleting) before re-issuing. The replay after a
`helper_exited_unsent` can itself fail — the fresh helper can die
mid-call (a bare `helper_exited` with no suffix), time out (a bare
`timeout`), or die at spawn/handshake again, and a failed respawn
surfaces `helper_spawn_failed` — the same unknown-effect rule applies
to all of them.

## Method table

sys: `sys.ping` `{"pong":true,…}` · `sys.version` · `sys.probe {app, probe?}`
(prompt-free TCC status probe; `probe:true` live-tests Apple Events and
triggers prompts)

calendar: `list_calendars` · `events_search {from?, to?, calendar_ids?, text?, limit?}` ·
`event_get {id}` · `event_create {title, start, end?/duration_minutes?, all_day?, calendar_id?, location?, notes?, url?, alarms_minutes?, alarm_times?, recurrence?}` ·
`event_update {id, …fields}` · `event_delete {id, confirm?}` (returns `would_delete` preview when confirm missing) ·
`availability {from, to, calendar_ids?}` → busy (merged) + free intervals

reminders: `list_lists` · `search {list?/list_id?, text?, completed?, due_within_days?, limit?}` ·
`create {title, list?, notes?, url?, priority?, due?, due_has_time?, alarm_time?}` ·
`update {id, …}` · `delete {id, confirm?}`

contacts: `search {query, limit?}` · `get {id}` · `create {first?, last?, org?, note?, emails?, phones?, urls?}` ·
`update {id, …}` · `delete {id, confirm?}` · `groups {}` (macOS hands a contact's note only to
apps with an entitlement bite does not have: `search`, `get` and `create` replies carry no `note`,
`create` still passes a given note on to Contacts, and an `update` carrying `note` is refused with
`invalid_params` before anything changes, its fix saying to edit the note in Contacts)

mail: `accounts` · `mailboxes {account?}` · `messages_search {mailbox?, account?, from?, to?, subject?, body?, unread?, flagged?, since?, until?, limit?=20, max_scan?=400, skip_count?}` (newest-first walk, honest `truncated`; client `limit` is clamped to 1..200 and `max_scan` — the walk's real bound, helper default 400 — to 1..2000, at the MCP boundary on every path: index, empty-index degrade and `force_live` re-call; numeric floats are truncated first, matching the helper's int read; index-served filter-only searches run an exact-total COUNT scan unless `skip_count` is set — then `count` is null, like full-text pages) ·
`message_get {id, mailbox?, account?}` · `send {to[], cc?, bcc?, subject, body?, html?, account?, attachments?}` ·
`reply {id, mailbox?, reply_all?, body?, html?}` · `forward {id, to[], …}` ·
`move {id, to_mailbox, mailbox?, confirm?}` · `mark {id, read?, flagged?, junk?}` ·
`delete {id, mailbox?, confirm?}` · `attachment_save {id, index?, dir?}`

notes: `folders` · `search {text?, folder?, limit?}` · `get {id}` (HTML + markdown) ·
`create {title?, body? (markdown), folder?}` · `update {id, title?, body?, append?, folder?}` ·
`delete {id, confirm?}`

messages: `send {to, text}` (recipient must exist in Messages) ·
`chats_recent {limit?}` · `history {chat_id, limit?}` (source: `messages_app` or `chat.db`; client `limit` is clamped to 1..200 at the MCP boundary — numeric floats truncated first)

Server-plane note — MCP `mail_send` additionally accepts an optional
`idempotency_key` string. It is consumed by the Rust control plane (stripped
before the bridge; the helper contract above is unchanged): the first
attempt's outcome is recorded against the key — durably, in a 0600 ledger
inside the private data dir — and a repeated call with the same key replays
that recorded
outcome verbatim instead of dispatching a second send. A replay requires
identical arguments: each key records a fingerprint of the stripped
arguments it was claimed with, and a repeat whose arguments differ is
refused with `idempotency_key_reused` — the recorded outcome would
describe a different send, and the new mail would silently never go out.
If the recorded attempt failed ambiguously — the helper died mid-call or
the call timed out
(it may or may not have been sent) — the key is pinned as unknown and
repeated calls are refused with `idempotency_unknown` instead of risking a
double send: confirm the original outcome, then use a fresh key. While a
call with the key is still in flight, concurrent same-key calls are refused
with `idempotency_in_flight` — the claim happens atomically, so two
same-key calls can never both dispatch. Clean failures, failed helper
spawns (no request was ever written), and provably-unsent calls do not pin
the key. At most 128 keys are retained (settled outcomes evicted
oldest-first, completed sends before unknown pins; the same cap applies to
the on-disk set), and entries expire after 7 days — enforced when the
ledger loads, when a key is reserved, and on every ledger write, so a
long-lived server sheds expired rows as it goes. Records persist across
server restarts in the ledger: the file stores SHA-256 hashes of the keys,
never the key text. In-flight claims are durable too — the claim is
written before dispatch, so a server that dies mid-send leaves a row the
next start loads as an unknown pin (`interrupted`); the retry is refused,
never re-dispatched. Several servers sharing one data dir merge: each
ledger write re-writes rows it does not own, and a key absent from a
server's memory is checked against the disk before it is claimed fresh.
(Without an OS-level lock, two servers claiming the same free key in the
same instant can still both dispatch — do not run concurrent servers
against one data dir when strictness matters.) A completed send's stored
outcome carries its subject and recipients for replay; the file is 0600
in the private data dir, covered by `bite index wipe`, and documented in
PRIVACY.md. A missing, corrupt, or unreadable ledger starts the server
unrecorded (one stderr note for the latter two), trading a lost
replay/refusal surface for availability. Mid-run the failure modes
split: a file that fails to PARSE keeps this process's rows in memory
and writes them back (one note per failure streak), while a file that
fails to READ (permissions, I/O error) refuses the next write and
leaves the bytes untouched — the unreadable file may be a valid ledger
this process cannot see, and neither mode ever treats a missing row as
a released key. The refused write prints nothing itself: no write was
attempted, so the streak note is the only operator line. An in-server
`index_wipe` keeps the claims of sends
still in flight: their pins are re-written to the wiped file and their
outcomes are recorded when they settle.

## Result shapes (contract)

Entity dicts are flat and snake_case. Canonical keys: event
(`id, calendar_id, calendar, title, start, end, all_day, location?, notes?, url?, recurrence?, status?`),
reminder (`id, list_id, list, title, notes?, due?, due_has_time, completed, priority, url?, alarms?`),
contact (`id, first, last, org?, emails?, phones?, urls?, birthday?`; no `note`, see contacts above),
mail message (`id, mailbox, subject, from, to?, date, read, flagged, snippet?, content?, attachments?`; a disk search's also `account`),
note (`id, title, folder?, body?, markdown?, created?, updated?`),
chat (`id, name?, participants?, last_message?`), message (`id, text, from, time?`).

Both sides are pinned by tests: `tests/protocol_conformance.rs` (Rust) and
`ProtocolTests` (Swift) plus the fake-helper golden conversations.

## Staged batch handoff (crawl worker → index)

Mail search is served from a local entity index (LanceDB). The detached
`bite-crawl` worker owns Mail Apple Events *for indexing and bulk
operations*; the Rust control plane itself never sends Mail Apple Events.
Live `mail.*` tools still go through the helper's ScriptingBridge —
including the live fallback while the index has no Mail rows yet
(`force_live`, `index_not_ready`). The two sides meet on disk in bite's data
dir. Result ordering from the index: filter-only searches (no `query` text)
return newest-first (`updated_ms` descending, NULLs last), so a `limit` page
is the newest page — matching the live `messages_search` walk — while
full-text searches rank by BM25 relevance.

### crawl-state.json

The worker's progress file, shared by crawl and bulk jobs (bulk job ids look
like `bulk-<unix time>`; a bulk job overwrites the previous job's terminal
state and refreshes `updated_at`). Keys: `job_id`, `state`, `processed`,
`found`, `window` (diagnostic label), `updated_at` (ISO 8601), `failures`
(consecutive failed crawl jobs — drives respawn backoff), `skipped`
(cumulative skipped mailboxes), `mail_completed_at` (the Mail watermark,
ms), `backfill_edge_ms` and `backfill_complete` (the backfill cursor, see
Coverage below), `backfill_skip_count`, `backfill_skip_edge_ms` and
`backfill_gaps` (the backfill's retry cap, see Coverage below; each absent
while it has nothing to say), `mail_disk` and `mail_disk_at_ms` (what the
crawl pass saw of Mail's own database on disk and when, see below), and on
a `blocked` write only, `reason`
and `probe`. The watermark, the cursor and the retry cap's keys are written
only by the crawl that moves them;
every other write (heartbeats, `failed`, `cancelled`, bulk jobs, a crawl
filtered to one mailbox) keeps what the file holds. Within the worker each
write reads the keys it keeps and replaces the file under one lock, so no
write (a heartbeat, the post-mirror `done`, the cancel) puts back an older
watermark or edge; across processes no two workers write the file at once
(the indexer starts one at a time), and a bulk job or a filtered crawl only
copies these keys. States:

| state | meaning |
|-------|---------|
| `blocked` | the crawl cannot reach Mail until a person acts; written once, then the worker exits (preserves `failures`) |
| `waiting_mail` | Mail open and allowed but not answering; 60 s probe heartbeats, 24 h cap |
| `running` | crawling (or a bulk op in flight) |
| `done` | crawl job finished (`failures` reset to 0) |
| `failed` | crawl transport/identity/write failure (`failures` incremented) |
| `cancelled` | SIGTERM received after the job started (preserves `failures`) |
| `partial` | bulk move/delete that verified with remaining > 0 |

The `failures` counter contract belongs to crawl jobs: bulk terminal writes
(`done`/`partial`/`failed`) always preserve it.

Before any script, the worker asks whether it may automate Mail
(`AEDeterminePermissionToAutomateTarget` with `askUserIfNeeded` false, so
no dialog is ever shown; a closed Mail is seen through the running
applications, without an Apple Event, so it is never launched). `reason`
is one word from the vocabulary the mirrors' `reason` shares:
`needs_permission` (the automation permission is refused, -1743, or was
never asked, -1744), `mail_not_running` (-600), or `mail_unresponsive`
(a timeout or any other answer). The first two write `blocked`; the third
is the `waiting_mail` wait, which ends in `failed`. `probe` names the check
that failed and its code, `<name>:<code>` (`mail_automation:-1743`,
`mail_accounts:-1744`; `none` for a check that got no answer). Both are
tokens, never free text, and a later write of any other state carries
neither. Only `bite-crawl --probe-mail --ask` may show the automation
dialog.

Counters: `processed` counts rows scanned (unreadable rows included) for
crawls, or the estimated/remaining selection count for bulk ops; `found`
counts records staged (always 0 for bulk jobs). `window` is a free-form,
transient label: the raw `<fromMs>-<toMs>` epoch-ms range while walking
(plus ` skipped=N` when rows were skipped inside that mailbox-window —
unrelated to the `skipped` mailbox counter), `attempt n/1440 — <error>`
while waiting for Mail, or a skip/mirror-failure reason (`skipped: zero
yield…`, `skipped: order undetectable…`). Each mailbox overwrites it, and
the terminal `done` write clears it.

A pre-start SIGTERM writes no state at all — a never-crawled install that is
cancelled immediately stays `never_run` (and so stays eagerly
respawn-eligible).

`mirrors` is how the mirrors of the latest crawl pass went: the record
`bite index status` reads each mirror's coverage from.

```json
{
  "mirrors": {
    "job_id": "crawl-1733700000",
    "calendar":  { "synced": true,  "reason": null,               "at_ms": 1733700412000, "rows": 812 },
    "reminders": { "synced": false, "reason": "needs_permission", "at_ms": 1733700413000, "rows": null },
    "contacts":  { "synced": false, "reason": "pending",          "at_ms": 1733700000000, "rows": null }
  }
}
```

`job_id` is the crawl pass the record describes; null for a record no pass
named, which the worker never writes. It equals the file's own `job_id`
until a bulk job replaces that, so it is how a reader tells a record the
bulk job carried forward from one that belongs to the file's pass. Each
entry has the same five keys: `synced`; `reason`, null only
when synced; `at_ms`, when the entry was written (for `pending` the start
of the pass, for `timeout` the deadline, since the mirror is not waited
for past it); `rows`, the records staged by this pass, set only when
synced, so `null` is not a count and `0` is a mirror with nothing to
stage; and `watermark_ms`, the start of the last pass in which the mirror
synced (null until it has). `watermark_ms` is written when the mirror
ends synced and carried unchanged across the `pending` of a later pass and
across any pass in which the mirror did not sync, so a failed pass skips
nothing; a worker that begins a pass takes it from the record the state
file holds. The Notes mirror reads only notes modified after it, and the
Messages mirror only messages dated after it, each less a five-minute
overlap (ingest upserts by id, so the overlap costs nothing); a first
pass, with no watermark, reads every note and every message, and so does
a pass whose watermark is ahead of the worker's clock (a pass run under a
clock set wrong would otherwise leave every later pass reading nothing
while saying synced). A full crawl (`bite-crawl --crawl-worker --full`,
which `bite index rebuild --full` starts) reads every note and every
message whatever the watermark. Calendar, Reminders
and Contacts carry the key and still read in full. The Rust status reads
the other four keys and ignores this one.

The `messages` entry alone has a sixth key, `cursor`: the highest chat.db
`ROWID` the mirror has read and staged through, null until a page was.
It is carried like `watermark_ms`, but any pass that staged a whole page
advances it, a pass that ended `timeout` included, so a long first read
resumes after the last page it staged instead of starting again. A later
pass reads the messages whose ROWID is above the cursor or whose date is
after the watermark less the overlap: a message's date is when it was
sent, not when it reached this Mac, so one that arrives late (iCloud
backfill, a new Mac, an iPhone that was offline) has an old date and a new
ROWID, and the cursor is what finds it. A pass with no cursor, and a full
crawl, read every message; a cursor above the store's last ROWID (chat.db
replaced) does too.

The mirrors are `calendar`, `reminders`, `contacts`, `notes` and
`messages`, run in that order. The Notes mirror reads every note of every folder of every
account through ScriptingBridge, one record each: app `notes`, the note's
id, the account, the folder as `container`, the title, the body as plain
text (tags stripped, a quoted attribute value or a comment taken whole
whatever `>` it holds, the content of `script`, `style`, `head` and
`title` dropped, entities decoded, whitespace collapsed, cut at
200,000 characters) as `content`, the creation date as `start_ms` and
the modification date as `updated_ms`. It never opens Notes: a closed
Notes is `app_not_running`, seen through the running applications before
any Apple Event, and checked again before every note and right before
every body is read, so a Notes that quits mid-read is not opened again by
the next event; its automation permission is checked without a dialog
(`AEDeterminePermissionToAutomateTarget` with `askUserIfNeeded` false), and
refused or never asked is `needs_permission`, no answer from the check
`timeout`, and a read that stopped halfway (Notes quit, or the permission
withdrawn, which is checked again after any failed event) `read_failed`. A
single note whose own read failed while Notes still runs and still allows
the read (a locked note, a body Notes would not hand over) is left out,
counted on the worker's stderr as a number (never a title), and the rest
sync. Only
`bite-crawl --probe-mail --ask` asks for it, and only while Notes is open
and the permission was never asked; its JSON line's `mirrors` then holds
`notes` beside the other three.

The Messages mirror reads `$HOME/Library/Messages/chat.db` (HOME as the
worker's process has it) through the system libsqlite3 in the worker
itself, never a `sqlite3` child process, opened read-only: it creates,
writes and checkpoints nothing, and every value it passes to SQLite is a
bound parameter. It reads in pages of 2,000 rows in ROWID order, and stages
one record per message: app `messages`, the message's guid as `id`, the
chat's identifier as `container` (the chat with the lowest id, for a
message in several), the chat's display name (else its
identifier) as `title`, the sender's handle as `participants` (`me` for a
message sent from this Mac's accounts; none for a received message with no
handle), the text as `content` (cut at
20,000 characters; when `text` is empty, the plain text recovered from the
`attributedBody` blob, best effort), the message's date as both `start_ms`
and `updated_ms` (Apple's nanoseconds since 2001-01-01 converted to Unix
milliseconds, or seconds on a database older macOS wrote; none when the
row has no date), and `props`
`{"is_from_me": …, "service": …}`. Tapbacks and other reactions
(`associated_message_type` 2000 to 3007, the `Liked "…"` rows) and rows of
another `item_type` with no text (a rename, a member who joined) are not
messages and are not read. A message with no text to recover (an
attachment alone) is skipped and counted on the worker's stderr, not
failed. A message deleted or unsent in Messages after it was indexed
stays in the index until `bite index forget --app messages` or a full
rebuild from an empty index (`bite index wipe --yes`, then `bite index
rebuild --full`; `rebuild --full` alone upserts and removes nothing);
edits are not re-read: a delta read never removes a row. Its
reasons are its own: `full_disk_access` only when chat.db's own `stat` or
read-only `open` is refused with EPERM or EACCES (what macOS answers
without Full Disk Access), checked before SQLite sees the path; no
chat.db, and every SQLite error, is `read_failed`, CANTOPEN included (a
WAL database with no `-wal` or `-shm` beside it says CANTOPEN to a
read-only reader, which is tried once more after 200 ms first), and
BUSY, LOCKED and IOERR are never read as a permission; `timeout` and
`write_failed` are as for every mirror. It never writes `needs_permission`:
Full Disk Access has no dialog, so nothing can ask for it, and `bite doctor
--fix` only opens its Settings pane, where a person adds the indexer.
`bite-crawl --probe-mail --ask` asks nothing for it; its `mirrors` holds
`messages`, whether chat.db can be read at that moment.

A crawl pass begins with every mirror `pending`, and a mirror overwrites
its own entry when its run has ended: synced, or not synced with the
reason. `needs_permission` is EventKit or Contacts refusing access, or
Notes' automation refused or never asked; `app_not_running` is a closed
Notes; `full_disk_access` is a chat.db the worker may not open;
`timeout` is the mirror not answering within its deadline (300 s; 30
minutes for Notes and Messages, whose first read of a large library or
history is long), which may be a permission dialog nobody answered or a
slow read; at the deadline the mirror is told to stop, and nothing it
reads after that is staged; `read_failed` is a
read that did not get through, which used to pass as an empty list; and
`write_failed` is a batch that could not be written, which also fails the
job. Every other reason, `needs_permission`, `app_not_running` and
`full_disk_access` included, leaves the job to finish `done` with the reason in the record. The state is written after every mirror, so the file says at once how
it went. A pass that has not reached the mirrors (failed, cancelled, still
waiting for Mail, or run with `--no-mirrors`) leaves them `pending`.

A source the person left out of the index (`bite config set index-exclude`,
which the indexer passes to the worker as `bite-crawl --crawl-worker
--skip-mirrors <list>`, a comma list of `calendar`, `reminders`,
`contacts`, `notes` and `messages`) is never run: nothing is read from it
and nothing staged. Its entry is `excluded` from the start of the pass, and
a mirror's run never replaces it: `{"synced": false, "reason": "excluded",
"at_ms": null, "rows": null, "watermark_ms": null}` (and the `messages`
entry's `cursor` null). The entry keeps nothing from before, so once the
exclusion is lifted the next pass reads that source from the start, as a
first pass does; rows already indexed stay until `bite index forget --app
<name>`. A word in the list that names no mirror is said on the worker's
stderr and ignored, and so is `mail` (Mail is the index and cannot be left
out); neither fails the crawl, and an empty list runs all five.
`excluded` is a `reason` token like the others. A bulk
job runs no mirrors and carries the record it found untouched. The record
is additive: a state file with no `mirrors` key was last written by a
worker that predates the record, or by a bulk job before any crawl pass.

`mail_disk` is one token saying whether the worker could read Mail's own
database on disk when its crawl pass began (dec-bjyev8, dec-7hgssw):

| token | meaning |
|-------|---------|
| `ready` | the database opened read-only and a known layout recognized its tables and columns |
| `no_access` | the Mail folder, a version folder or the database file was refused (EPERM or EACCES on its own `stat`, listing or read-only `open`): the process has no Full Disk Access |
| `not_found` | there is no `Library/Mail` under HOME, no `V<n>/MailData/Envelope Index` in it, or the newest one resolves (through a symlink) to a folder or file outside the resolved `Library/Mail` |
| `unknown_schema` | the file is there but is not a database SQLite can read, its table list could not be read (a lock, an I/O error or CANTOPEN that did not clear on a second try 200 ms later), no known layout matches its tables, or the probe stopped at its deadline or its table cap (`stopped`, below) |

A crawl pass probes once, at its start, before anything talks to Mail (so
the key is there while Mail is closed), and its first write records the
token and `mail_disk_at_ms`, the epoch ms the probe answered at; every
later write of the pass keeps both, and a bulk job or a crawl filtered to
one mailbox copies the file's pair untouched, like the cursor (a token
with no stamp, from an older worker, is copied without one; a stamp that
is not a non-negative whole number is dropped). A probe that fails never
fails the crawl. The keys are additive: a state file without them was
written by a worker that predates them, or by a bulk job before any crawl
pass; a token outside the four is not carried, nor its stamp. The keys
name no path, account or mailbox. No SQLite error is ever `no_access`.
Readers trust the token only while it is fresh (`MAIL_DISK_FRESH_MS`, one
hour): a stamp that is missing, older than that, or more than one crawl
interval ahead of the clock makes the token unknown (null).

The probe is bounded, because the crawl waits for it before its first
write: 5 s for all of it (locating and checking the file, which run on a
thread of their own and are given up at the deadline; the open, the
table list, the columns and, with `--schema`, the counts, which a SQLite
progress handler interrupts and whose busy wait is cut to the time left),
and at most 500 tables examined. Either limit reached is `unknown_schema`
with no layout and `stopped` (`deadline` or `too_many_tables`), and the
crawl goes on. A file check stalled past the deadline is left on its
thread, never waited for.

`bite-crawl --mail-disk-probe [--schema]` prints the same probe as one JSON
object with sorted keys and exits 0 whatever the state. It reads the
highest-numbered `<HOME>/Library/Mail/V<n>` that holds `MailData/Envelope
Index` (HOME as the process has it), resolved through every symlink: the
version folder must resolve inside the resolved `Library/Mail` and the
database inside it, or the answer is `not_found`. Keys: `state` (the
token), `layout` (the name of the layout that recognized the database,
null otherwise), `open_ms` (finding, opening and reading the table and
column names), `count_ms` (the row counts, 0 when none were taken),
`stopped` only when a limit stopped the probe (`deadline` or
`too_many_tables`), and with `--schema` only, `tables`: every table
examined but SQLite's own (`sqlite_*`), sorted by name's bytes, each
`{name, columns, rows}` with its declared columns in order and its row
count (null when the count could not be taken), an empty list when
nothing could be read (the first 500 past the cap); and `skipped_names`,
how many table and column names it left out because they hold a NUL
(never put into a statement, never printed). Names are kept as SQLite's
bytes: two that differ only by Unicode normalization are two tables, and
a layout matches only the exact bytes it names. It never prints a cell
value, a path, an account, a mailbox or a subject: names and counts only,
so a person can share it. The database is opened read-only with a busy
timeout (`SQLITE_OPEN_READONLY`), and no statement but reads of
`sqlite_master`, `pragma_table_info` and `COUNT(*)` runs. That nothing is
created, written or checkpointed beside it was observed with the system
libsqlite3 the worker links (the tests run against it, in rollback and WAL
modes, beside an open write transaction); a different SQLite library may
behave differently. A WAL database whose `-wal` and `-shm` are gone (Mail
closed) says CANTOPEN to a read-only connection; it is then opened as
`immutable` through a `file:` URI, only while Mail is not running (seen
through the running applications, no Apple Event, so Mail is never
launched), since immutable is safe only with no writer. After an
immutable read the probe looks at Mail again: if Mail started, the read
is discarded and the database is read once more through the plain
read-only open, whose answer stands (`unknown_schema` when it cannot read
it); if the immutable read failed or matched no layout, it is also tried
once more that way, and with Mail still closed and the plain open unable
to read, the immutable read stands. The residual limit: Mail is seen
running or not only before and after the read, through the list of
running applications, so a Mail that starts and writes and quits inside
that window, or a writer that is not Mail, is not seen; an immutable read
then may see a torn file, which at worst is `unknown_schema` or a layout
read from a file being rewritten.

A layout is data: named required tables, each with required columns
(case-sensitive). The first layout whose every required table and column
the database has is the answer; extra tables and columns never fail a
match, and a table's rowid counts as its `ROWID` column whether or not it
is declared (`tables` lists only declared columns). The one layout today,
`envelope-v1` (`MailDiskLayout.known`), requires what the disk reader
reads: `messages` (`ROWID`, `subject`, `subject_prefix`, `sender`,
`date_sent`, `date_received`, `mailbox`, `read`, `flagged`, `deleted`,
`remote_id`),
`mailboxes` (`ROWID`, `url`, `unread_count`), `subjects` (`ROWID`,
`subject`), `addresses` (`ROWID`, `address`, `comment`) and `recipients`
(`message`, `address`, `type`). It started from community notes on the
Envelope Index, and its names were confirmed by a read-only probe
(`--schema`, names only) run in a Terminal with Full Disk Access on a
macOS 27 Mac (dec-zd5q5a); a layout learned from another probe's output is
a change to the list.

The token reaches people in three places, as a token and nothing more
(int-bc6pqk#ac3; [permissions.md](permissions.md#mail-reads-from-disk)):

- `bite index status` carries `mail_disk`: the crawl state's token, the
  indexer's own access, or null (no state, no key, a word outside the
  four, which is never passed on, or a token that is not fresh: its
  `mail_disk_at_ms` missing, over an hour old, or more than one crawl
  interval ahead of the clock). Its hint comes last, only when nothing
  else claims the hint (see the `index_status` shape below).
- `bite doctor --json` carries `mail_disk: {terminal, indexer}`:
  `terminal` is the probe run as a child of doctor with a 10 s deadline
  (the terminal's access; null when the worker is not installed, cannot
  run, does not finish, or prints anything but this report), `indexer` the
  crawl state's token as above, fresh or null. `bite doctor` exits 0
  whatever either says, and `--fix` opens the Full Disk Access pane
  (`Privacy_AllFiles`, once beside Messages') when the indexer's fresh
  view is `no_access`, with no launchd probe: nothing can ask for Full
  Disk Access.
- `bite doctor --mail-disk` runs the probe with `--schema` (60 s deadline)
  and prints the report, pretty or with `--json` compact, keys sorted,
  only after checking it: exactly the keys above (`stopped` and
  `skipped_names` optional on the way in), `state` one of the four,
  `layout` a name of `[A-Za-z0-9_-]{1,64}` or null, the timings and
  `skipped_names` non-negative integers, `stopped` one of its two words,
  and each of `tables` exactly `{name, columns, rows}` with every name a
  string and `rows` a non-negative integer or null. Anything else prints
  nothing to stdout, `the probe's output was not the expected shape` to
  stderr, and exits 1. A table or column name outside printable ASCII
  (1 to 128 characters, no `"`, `'`, `` ` ``, backslash or control
  character, no whitespace but single spaces between words) does not
  refuse the report: it is printed as `<unprintable name>`, and the
  printed `skipped_names` (always there) adds those to the worker's own.

### Mail tools answered from disk

`mail_accounts`, `mail_mailboxes_list` and `mail_messages_search` ask the
helper's internal methods `mail.disk_accounts`, `mail.disk_mailboxes` and
`mail.disk_messages_search` first (dec-wchc5x, dec-bjyev8), before the index,
the live gate or any Apple Event. They are listed in the registry's
`INTERNAL_METHODS` and are not tools. A method answers with the Apple Events
handler's JSON plus `"source": "disk"`, or with `{"fallback": <token>}`,
never with an error. The disk call is bounded (10 s), and a bridge error,
a timeout, an unknown method or a reply that is neither shape reads
`helper_error`; a dead or hung helper is dropped so the fallback runs on a
fresh one.

| `fallback` / `disk_fallback` | meaning |
|-------|---------|
| `no_access` | the Mail folder or database was refused: the program has no Full Disk Access |
| `not_found` | no Mail folder or no database in it |
| `unknown_schema` | a database whose layout bite does not know |
| `open_failed` | the file is there but could not be opened read-only |
| `query_error` | a statement failed or ran out of its time budget |
| `account_names_unavailable` | an account name or address could not be read (Accounts database) |
| `body_filter` | the search has a `body` filter (bodies are not read from disk yet) |
| `unsupported` | a parameter the disk path cannot honour (wrong type, unparsable date) |
| `helper_error` | the disk call itself failed, timed out, or answered with something else |

On a fallback the tool runs the path it always did and the final object
gains `disk_fallback` (the token). Its `source` stays what that path says
(`index`, `live`, `not_ready`); `mail_accounts`, `mail_mailboxes_list` and
`mail_message_get` answered by Apple Events say `source: "apple_events"`
(not when deferred or an error). The tokens name no path, account or
address. When that path ends in an error, the error's code stays and its
message gains `; disk_fallback: <token>`, before the `fix` where one is
shown. The disk reader returns the newest-first page and, unless
`skip_count`, an exact `count`; its `scanned` is the rows returned, `order`
is `newest_first`, and an id is the message's row id in Mail's database.
Its scope (asm-pc2kwm): with no `mailbox`, every mailbox of every account,
or of `account` when one is given; a named `mailbox` is every mailbox of
that name (its last path component, without case, at any depth) in every
account, or in `account`. A mailbox of an account the Accounts database does
not name is left out rather than failing the search; only an `account`
filter that matches nothing while such a mailbox exists, or no account name
at all, is `account_names_unavailable`. An account row that is a child of
another (`ZPARENTACCOUNT`, such as an IMAP account under a Google or iCloud
account) takes its name, and its address, from the parent row when its own is
empty, one level up and only where the database has that column, and with
no description on either the username names the account (only an account
with no row, or with no description and no username, is not resolved). A named mailbox also covers the
messages labelled into it: Mail keeps the messages of a label mailbox (a
Gmail INBOX or user label) in its source mailbox (All Mail) and lists them
in the `labels` table (`message_id` = `messages.ROWID`, `mailbox_id` =
`mailboxes.ROWID`), which the reader looks for at run time and never
requires. They are read through `labels(mailbox_id)`, each message by its
row id, never by scanning the messages table; each message comes back
once, newest first, under the mailbox asked for, and `count` counts it
once. With no `mailbox` the labels are not read: every message is listed
once, under its own mailbox. Each message of a disk answer also carries
`account`, the name of its mailbox's account (additive: the Apple Events
rows have none), for a follow-up call to pass back with `mailbox`; the
Apple Events lookup of those calls tries a `mailbox` given without
`account` in every account, in account order, before it fails. When the
page was read and the count then runs out of the read's time budget, the
reply has no `count` and `truncated: true`, rather than the `query_error`
fallback. The Apple Events path searches one mailbox (INBOX when none is
named), and `bite mail search` keeps sending `--mailbox INBOX` by default.
`max_scan` and `force_live` do not apply to the disk reader.

### `mail_message_get` answered from the message's file

`mail_message_get` asks the helper's internal `mail.disk_message_get` first
(dec-wchc5x, dec-2ked01, dec-5v7xps), the same way as the three tools above.
`id` is the message's row id in Mail's database (the `id` a disk search
returns), a decimal string; any other id, or a `mailbox` or `account` that is
neither the message's own mailbox nor a mailbox it is labelled into (Mail's
optional `labels` table, as for a search below: a Gmail INBOX or label), is
a fallback (`unsupported`), never another message. A message matched
through a label is reported under the mailbox asked for.
The helper finds the message's `.emlx` file (the mailbox's folder under
`~/Library/Mail/V<n>`, then the `Data` subfolders a file number implies,
and nowhere else), reads it and parses it. Mail names a message's file
sometimes by its `remote_id` (the IMAP uid) and sometimes by its row id,
both within one mailbox, so both are tried (the uid first, when it is above
0), under each store folder of the mailbox. A file found by either number
can be another message's, so a file is served only when its own top headers
prove it is the row's message (asm-w472g6): when Mail's database holds the
message's stored Message-ID (`message_global_data.message_id_header`, joined
on `messages.global_message_id`; optional, looked for at run time, never a
required column) and the file has a `Message-ID` too, the two decide
(the id inside `<...>`, case-insensitively); a Message-ID is written by the
sender, so such a file is still refused when its `Date` and `From` address
both contradict the row. Without a Message-ID on a side, the file's `Date`
must be within one second of `date_sent`, its `From` address must be the
sender's and its `Subject` the row's (all case-insensitively, blanks
collapsed), all of them present. Among files that match, a full `.emlx` is preferred to a
partial one; copies in two store folders that both match are the same
message. No file that matches is `missing`; when a candidate could not be
checked (refused, a link, too large, a header the parser refuses) and none
matched, the first such candidate's token is the reason instead. Reading
every candidate stays inside the one file deadline of the read. The crawl's
bodies go through the same check. The reply is the Apple Events
`mail.message_get` shape (`message` with `id`, `mailbox`, `subject`, `from`,
`date`, `read`, `flagged`, `to`, `content`, `date_received`, `attachments`)
plus `source: "disk"`; `attachments` entries also carry `size` (the decoded
size in bytes, worked out from the encoded part without decoding it),
`content` is the plain-text body (an HTML-only message goes through a
small tag stripper), and `body_truncated: true` appears only when the body
was cut at its limit.

A message Mail has not fully downloaded has a `<n>.partial.emlx` instead
(asm-r7d5kp). Mail usually keeps the message's text in it and empties out parts it
has not fetched: the part's headers stay, with `X-Apple-Content-Length` (its
encoded size), and its body is empty. Such a file is served when it holds
the message's text: a non-empty body, and no text/plain or text/html part
emptied out (an emptied text/html part is let by when plain text stands
beside it in the same multipart/alternative). The reply then adds `partial:
true` to `message`; the key is absent for a full file. An attachment that was
emptied out is still listed at its `index`, with an estimated `size` worked
out from the header (for base64, three bytes for every four counted, so it
can be a little high; a value over 4 GiB is ignored). Nothing in the reply
marks which attachments were emptied out. A full file's
`X-Apple-Content-Length` headers are ignored. A partial file without the text
is the `partial` fallback. The same rule decides a body in the crawl below.

Fallback tokens added by this call, on top of the table above: `partial`
(the message's partial file does not hold its text, or the parser refuses a
partial file and no other file is the message's), `missing`
(no file, none shown to be the message's, no such message row, or no mailbox
folder), `unreadable` (the file
was refused or took too long), `malformed` (not an `.emlx`, or a path that
leaves Mail's folder, a link on the way, a device or a file that changed
while read), `too_large` (over a named limit: message, headers, parts or
nesting depth) and `truncated` (the declared length is longer than the file,
or a MIME part is cut short). The limits are constants in the parser
(`MailEmlx.max*`) and the locator; an attachment of any size is listed with
its size and never costs its decoded bytes in memory.

`bite-crawl --mail-disk-probe --emlx [--emlx-count N]` (N from 1 to 20,
default 5; a bad value is ignored) prints one JSON object and exits 0
whatever happens: `state`, `count`, `elapsed_ms`, `stopped` and `messages`,
one entry per newest message with `found` (a candidate file exists under
either number; whether it is the message's takes its bytes, which the probe
never reads), `kind` (`emlx`, `partial`,
`missing`), `shape` (the path with each folder reduced to a class such as
`uuid/mbox/guid/Data/digit/digit/Messages/ROWID.emlx`), `via` (`computed`), `size` (a class such as `<100KB`) and `reason`
(null when the file can be tried; a partial file too, which is served only if
it holds the text, and the probe reads no bytes to tell). No subject,
address, name, id or real path is ever printed.

`bite-crawl --mail-disk-probe --emlx-census [--emlx-count N]` is for when
those files are not found: it walks Mail's folders (never into
`Attachments`, never through a link) and prints one JSON object with the
folder shapes and file-name classes it saw, counts, and for the newest
messages their id numbers (row id, `remote_id`, `message_id`,
`global_message_id`) and where a file named by one of them is. In both
probes `ROWID.emlx` stands for a file named by a number. No
folder, account, mailbox or subject name and no path is printed.

### The Mail pass read from disk

When the worker's probe at the start of a Mail pass says `ready` (and the
accounts' names can be read), the Mail pass reads Mail's database and the
messages' `.emlx` files instead of asking Mail (dec-wchc5x, dec-nnrtcj,
dec-8h1r5d): no Apple Event, no running Mail. It stages the same records as
the Apple Events crawl under the same key `(app, account, id)`, with the
message's row id as `id` (assumed equal to Mail's scripting id; unverified on a
real Mac) and the body from the file in `content`, so a word that appears only
in a body is found by the unified `search`. A partial file that holds the
text gives the body, by the rule of `mail_message_get` above. A message whose
file is missing or unreadable, or partial without the text, is staged with
its title and participants only and
read again at later passes (up to five tries); a changed message whose file
cannot be read this time is held for the next pass rather than overwrite a
body already indexed. `junk` is left unset, so a message the Apple Events
crawl had marked junk loses that mark.

A pass keeps `mail-disk-snapshot.bin` in the data dir (versioned, checksummed,
0600): the id, mailbox, flags and body state of every live message in the
365-day horizon, plus the highest row id seen. Each pass reads the new rows in
full, sweeps the live rows against the snapshot, re-stages the ones whose
mailbox, read or flagged state changed, and stages a removal record for each
message that left Mail. A missing or corrupt snapshot starts over: everything
live is staged once and nothing is removed. The pass counts rows, never time
(`pageRows` 1,000, a row budget of 250,000 full reads per pass: a pass cut
short by it writes `backfill_edge_ms` at its stamp and `backfill_complete:
false`, which reads as `backfill_pending`).

A removal is a staged line `{"app":"mail","account":<name>,"id":<row id>,
"removed":true}`, written in batches of its own after the record batches. The
index deletes the row once the call's upserts are written; keep-last by
(job time, sequence) decides a removal against a re-add of the same key, a
purge scope never blocks a removal, a key with no row is nothing to do, and
a `removed` that is not a boolean or a line with no `id` is skipped as
malformed. Search, count and total drop the row at once and the heartbeat's
`detail.ingest` counts `removed` when it is above 0.

Guards: a pass that would remove more than half of a snapshot of 100 or more
rows (or all of it) stops as `suspicious_removal` and changes nothing; the
pass falls back to Apple Events, and the fourth consecutive stop accepts the
removals (an explicit `--full` accepts at once). A snapshot that cannot be
written stops as `snapshot_write_failed` and falls back too; a failed batch
write ends `failed`.

Crawl-state keys: a disk pass that finished writes `state: done`,
`mail_completed_at` (the pass start) and `mail_source: "disk"`, and none of
`backfill_edge_ms`, `backfill_complete`, `backfill_skip_count`,
`backfill_skip_edge_ms` and `backfill_gaps`, so the index is complete after one
pass. Every Apple Events pass writes `mail_source: "apple_events"` and
`mail_source_reason` (a token: `no_access`, `not_found`, `unknown_schema`,
`open_failed`, `account_names_unavailable`, `suspicious_removal`,
`query_error`, `too_many_rows`, `snapshot_write_failed`, or the probe's own
state). Bulk jobs and `--mailbox` crawls copy both untouched and never take
the disk path. An Apple Events pass after a finished disk pass walks only the
delta (the disk pass covered the horizon); when the disk is ready again the
disk pass resumes from its snapshot with no rebuild. `--full` keeps the
snapshot to find removals and re-stages every live row; a rebuild or first
crawl (no `mail_completed_at`) deletes it. `coverage.mail.source` and
`source_reason` carry the two keys (`null` when unknown); a rebuild keeps them,
since they describe how the last pass read Mail.

### `index_status` shape

What `bite index status` and the `index_status` tool print: one object,
assembled from what was read before anything is printed. It reports the
present. `crawl` is a live crawl, or `idle`; what a dead crawl left is
history, under `last_crawl`; and `coverage`, `indexer` and `hint` say what
is current, what the daemon does next and what a person can fix. The
skeleton, every conditional key present:

```json
{
  "total": 49752,
  "per_app": [
    { "app": "mail", "rows": 48210 },
    { "app": "calendar", "rows": 812 },
    { "app": "reminders", "rows": 37 },
    { "app": "contacts", "rows": 402 },
    { "app": "notes", "rows": 291 }
  ],
  "newest_updated_ms": 1733700380000,
  "fts_indexed": true,
  "pending_batches": 1,
  "crawl": { "alive": false, "state": "idle" },
  "last_crawl": {
    "state": "failed",
    "job_id": "crawl-4",
    "window": "Mail is not running",
    "updated_at": "2024-12-08T23:22:40.000Z",
    "age_ms": 240000,
    "failures": 2,
    "processed": 0,
    "found": 0
  },
  "rebuilt": {
    "at_ms": 1732836380000,
    "age_ms": 864000000,
    "kept": ["index.lance.corrupt-1732836380000"]
  },
  "coverage": {
    "complete": false,
    "mail": {
      "rows": 48210,
      "synced": false,
      "reason": "crawl_failed",
      "watermark_ms": 1733696680000,
      "watermark_age_ms": 3720000,
      "newest_ms": 1733700300000,
      "oldest_ms": 1702164400000,
      "horizon_ms": 1702164400000,
      "backfill_edge_ms": 1702164400000,
      "backfill_complete": true,
      "backfill_gaps": 0,
      "source": "apple_events",
      "source_reason": "no_access"
    },
    "calendar": { "rows": 812, "synced": true, "reason": null },
    "reminders": { "rows": 37, "synced": false, "reason": "needs_permission" },
    "contacts": { "rows": 402, "synced": true, "reason": null },
    "notes": { "rows": 291, "synced": true, "reason": null },
    "messages": { "rows": 0, "synced": false, "reason": "full_disk_access" }
  },
  "indexer": {
    "state": "idle",
    "installed": true,
    "alive": true,
    "by_hand": false,
    "last_tick_ms": 1733700380000,
    "age_ms": 20000,
    "action": "none",
    "pid": 4242,
    "version": "0.6.0",
    "crawl_started_ms": 1733699000000,
    "silent_failures": 0,
    "detail": {},
    "next": {
      "action": "crawl",
      "at_ms": 1733701060000,
      "in_ms": 660000,
      "held_by": "spacing"
    }
  },
  "mail_disk": "no_access",
  "mail_bodies": "off",
  "hint": "Reminders did not sync in the last pass: access was refused or the read failed, so `bite doctor --fix` opens the settings pane to grant it",
  "jobs": {
    "jobs": [
      { "job_id": "bulk-1733700000", "state": "done", "processed": 12, "found": 0, "kind": "bulk" }
    ],
    "pending_batches": 1
  },
  "last_errors": ["auto-ingest: boom"],
  "purge_scopes": [
    { "app": "mail", "container": "Archive", "recorded_ms": 1733600000000 }
  ]
}
```

The skeleton above is pinned by a test: a field added, renamed or dropped
without updating it (or the other way around) fails CI. Scalar values are
illustrative. A hint names no local path, since the answer reaches every
client.

| Key | Meaning |
|-----|---------|
| `total`, `per_app[]` | rows in the index, and per app in the order mail, calendar, reminders, contacts, notes, messages; an app with no rows is left out. Notes rows are notes and Messages rows are messages, from their mirrors |
| `newest_updated_ms` | the newest `updated_ms` over every app |
| `fts_indexed` | whether staged rows are folded into the full-text index |
| `pending_batches` | staged and quarantined batch files, together |
| `crawl` | the present. No crawler alive: `alive` false and `state` `idle`, and nothing else. One alive: `alive` true, `state` (`running` or `waiting_mail`), `job_id`, `window`, `updated_at`, `age_ms`, `failures`, `processed` and `found`. Until a worker just started has written, the file still holds the last crawl's last word: that is not what is happening, so a state a live worker does not write reads as `running`, with every other field null. `window` is the worker's diagnostic label with anything that names a file read `<path>` and cut to 240 characters; a bulk job's is null, since it can name a mailbox and an account |
| `last_crawl` | only when no crawler is alive and a crawl state file exists: what the dead crawl left, with `age_ms`. A file that cannot be read is `state` `unknown`, with every other field null; the daemon moves such a file aside once it has stayed unreadable for one crawl interval (15 minutes), and the next crawl is a full one. A never-crawled install has none. A `blocked` state adds `reason` (`needs_permission`, `mail_not_running`, or another word of the vocabulary) and `probe` (`<name>:<code>`, such as `mail_automation:-1743`), each only when it is a token (`[a-z_]{1,32}`, and `[a-z_]{1,32}:(-?[0-9]{1,6}\|none)`) and left out otherwise; no other state has either key |
| `rebuilt` | only for 30 days after the indexer found a store it could not open and rebuilt it: `at_ms` (when), `age_ms`, and `kept`, the names of the stores moved aside that are still in the data dir (`index.lance.corrupt-<ms>`, newest first; file names, never paths). None is ever deleted: a person removes them once they are not needed. Absent otherwise |
| `coverage` | each source, in the order mail, calendar, reminders, contacts, notes, messages: `rows`, `synced`, and `reason`, null only when synced. Mail also carries `watermark_ms` (the crawl state's `mail_completed_at`), `watermark_age_ms`, `newest_ms` and `oldest_ms` (its indexed span), `horizon_ms` (365 days back), `backfill_edge_ms` (the crawl state's backfill cursor: the oldest window edge the backfill has covered, null until a crawl wrote one) and `backfill_complete` (the backfill has reached the horizon; true too for a state with a watermark and no cursor at all, which a worker older than the cursor left, and false while there is no watermark) and `backfill_gaps` (always there, one integer: how many backfill windows the retry cap crossed because a mailbox could not be read, the crawl state's `backfill_gaps` spans counted, 0 when there are none; a gap does not keep Mail from being synced). Mail is synced only when its watermark is within the refresh interval of now and `backfill_complete` is true. A source the config leaves out (`bite config set index-exclude`; all five optional sources while config.toml is there and is not valid TOML) reads `{"rows": <rows still indexed>, "synced": false, "reason": "excluded"}`, whatever the last pass wrote for it: the config is the truth. A mirror entry that reads `excluded` while the config no longer leaves the source out was written before the setting was lifted and reads as no entry: `never_crawled`, or `pending` while a crawl is alive |
| `coverage.complete` | true when every source is synced: the Mail watermark within the refresh interval (15 minutes) of now and its backfill at the horizon, and every mirror synced. A source the config leaves out is not counted either way, and backfill gaps do not hold it back. It stays true across the next delta pass: while a crawler is alive, the backfill is complete and the Mail watermark is under an hour old (four intervals), Mail counts as current and a mirror whose entry reads `pending` counts as synced when its `watermark_ms` (the start of the last pass in which it synced) is under an hour old. It turns false when a pass has been missed: no completed pass within the hour, or a mirror that did not sync in its last finished pass. Each source's own `synced` and `reason` still say the present (`crawling`, `pending`) |
| `indexer` | always there, one shape. The heartbeat's fields, null until a tick wrote one: `last_tick_ms`, `age_ms`, `action`, `pid`, `version`, `crawl_started_ms`, `silent_failures`, `detail`. Beside them `installed` (a login item is registered), `alive` (the daemon that wrote the heartbeat is a live `bite daemon run`), `by_hand` (it is alive and launchd did not start it), `state` and `next` |
| `indexer.state` | with no daemon alive, the login item's word: `unavailable` (no launchd here), `not_installed`, `starting` (inside the 30 s after a registration) or `not_running`. With one alive, the daemon's own: `idle` (ticking until a crawl is due), `running` (a crawl it watches is alive), `blocked` (no crawl gets through until a person acts: the crawl state cannot be read, is `blocked`, or was left `waiting_mail` by a dead crawl; the last tick could not do what it decided; or the crawl worker could not be installed, `detail.install` `failed`), or `backoff` (five crawls or more failed in a row). While the worker is being installed (`detail.install` `installing`) the state reads as the gates say, `idle` when a crawl is due: it is a wait, not a block |
| `indexer.next` | what the daemon does from here. `action` is `crawl` (it starts a crawl at `at_ms`, `in_ms` from now), `watch` (a crawl is alive and it ingests what the crawler stages) or `wait` (nothing is scheduled: no daemon is alive, none may start until a person acts, or the crawl worker is being installed or could not be, which `detail.install` says). `held_by` names the gate that holds a crawl longest: `spacing` (the crawl state's last word is younger than one interval), `own_start` (the daemon started a crawl inside the interval), `backoff` (a failing crawl is left alone) or `watermark` (the last completed crawl is younger than the interval); null when the crawl is due now. Until a daemon has started a crawl on this install (no heartbeat, or one whose `crawl_started_ms` is null), the crawl state's own `failures` are left out of the backoff, so a count an older bite left does not hold the first crawl; from the first start on they count as before. The watermark holds no crawl while the Mail backfill is pending (`coverage.mail.backfill_complete` false): its windows are walked one crawl after another, held by `spacing`, `own_start` or `backoff` like any other. A `blocked` crawl is probed again by a crawl start held by its reason instead of the interval: 2 minutes after the block for `mail_not_running`, 5 for `needs_permission`, 15 for any other reason or none, from the state's last word (`spacing`) and from the daemon's own start (`own_start`); the backoff and the watermark never hold it, and a probe stamp in `access-granted` at or after the block's last word makes it due now. The rules are the daemon's own, so the status and a tick cannot disagree |
| `mail_disk` | always there: what the indexer's crawl worker saw of Mail's own database on disk when its last pass began, the crawl state's `mail_disk` token (`ready`, `no_access`, `not_found` or `unknown_schema`; see [crawl-state.json](#crawl-statejson)), or null with no crawl state, no key, a word outside the four, which is never passed on, or a token that is not fresh (its `mail_disk_at_ms` missing, older than an hour, or more than one crawl interval ahead of the clock). It is the indexer's own access, not the terminal's. A token, never a path, account or mailbox. Whatever it says, Mail is read through Apple Events where the disk cannot be, so it is not a problem: it gives a hint only when nothing else does (below) |
| `mail_bodies` | `"off"` while `bite index rebuild --no-body` (`index_rebuild` with `no_body: true`) is remembered: the `mail-no-body` marker in the data dir, which makes every crawl, the indexer's and a server's included, start with `--no-body`, and every ingest store Mail records without their body. Only `no_body: false` (CLI `--with-body`) removes it; a rebuild that does not say, and `bite index wipe`, keep it. Absent otherwise |
| `hint` | one string naming the first thing a person can fix, absent when nothing is left to fix. In order: the indexer is not installed (`bite daemon install`), and a daemon run by hand is named to stop first; the daemon that is alive was run by hand (stop it, or `bite daemon uninstall`); registered and not running (`launchctl print gui/<uid>/dev.ktesio.bite.indexer` says why; then `bite daemon uninstall` and `bite daemon install`); the crawl worker cannot be installed (run `bite install-helper --force` and read its output; the indexer tries again by itself, waiting longer after each failure); a mirror was refused access or could not be read (`bite doctor --fix`); a mirror needs Full Disk Access (Messages), which nothing can ask for (add the `bite` that `bite daemon status` names under `program`, which the crawl worker runs under, in System Settings > Privacy & Security > Full Disk Access, a pane `bite doctor --fix` opens; or leave it out with `bite config set index-exclude messages`); a mirror did not answer in time (`bite doctor --fix`); an app is not running (open it: bite never opens it, and the next pass reads it; or leave it out with `bite config set index-exclude notes`). The two `index-exclude` commands name the sources the hint is about after those the config already leaves out, so running one keeps them; a source that is left out never gives a hint; the crawl state cannot be read (the indexer moves `crawl-state.json` aside by itself once it has stayed unreadable for 15 minutes, then crawls from scratch; if it is still there after that, the data dir is not writable: move it out of the data dir and run `bite index rebuild --full`); config.toml is there and is not valid TOML, so every optional source is left out (`config.toml cannot be read, so Calendar, Reminders, Contacts, Notes and Messages are left out until it is fixed: run bite config get`, no path); Mail is open and allowed but not answering the crawler (give it a moment, or quit and reopen it); a crawl left `blocked`, by its reason: `needs_permission` (`bite doctor --fix`, which opens the Automation pane and has launchd ask as the indexer; crawls resume by themselves within about 5 minutes of the grant), `mail_not_running` (open Mail, which bite never opens; the indexer retries every 2 minutes), any other (`bite doctor` says what, `bite doctor --fix` opens the pane, then `bite index rebuild --full`); the last tick of the daemon that is alive failed (its error, with paths removed); any other blocked indexer (`bite doctor`); the last crawl failed (its `window`, and `bite index rebuild --full` starts one now); crawls are in backoff; after every hint a person can act on, the index was rebuilt from scratch after it could not be opened, said until `coverage.complete` is true again (the old one is kept as `index.lance.corrupt-<ms>` in the data dir, by name and no path, safe to delete when it is not needed); the Mail backfill is still catching up (`coverage.mail.reason` `backfill_pending`: the index is catching up on older Mail by itself; if `backfill_edge_ms` has not moved for a day, a mailbox may be skipped every time: `last_errors` says which, and `bite doctor` is the next step; while the retry cap counts at the edge, it adds on how many crawls in a row the oldest window left has ended with a mailbox skipped, and that at 3 it is crossed and recorded as a gap); staged and quarantined batches; last of all, backfill windows were crossed (`coverage.mail.backfill_gaps` above 0: `N windows of older Mail were crossed because a mailbox could not be read while they were crawled: that mail is not indexed; bite index rebuild --full tries them again`, in the singular for one, no mailbox, account or path named; `coverage.complete` stays true with gaps); and only when nothing above claims the hint, what the indexer saw of Mail's database: `mail_disk` `no_access` (`Mail reads can be much faster: add the bite that bite daemon status names under program to System Settings > Privacy & Security > Full Disk Access (bite doctor --fix opens the pane); nothing breaks without it`) or `unknown_schema` (`Mail's database has a layout this bite does not know: bite doctor --mail-disk prints its table and column names and counts (no mail) to share`); `ready`, `not_found` and null give none |
| `jobs` | the jobs a bridge reported through `job_progress`, each with `job_id`, `kind`, `state`, `processed` and `found`, sorted by job id; and `pending_batches`, the count as this process last ingested |
| `last_errors` | background index failures (auto-ingest, full-text refresh), only when there are any |
| `purge_scopes` | scopes `index_forget` recorded, so later crawls skip them; only when there are any |
| `skipped_malformed_total` | lines ingest skipped as malformed since the last reset, from the durable `ingest-stats.json` (it outlives the server process); only when lines were skipped, or when the total is a lower bound. A reset is a global `bite index rebuild --full`, the indexer's own rebuild of a store it could not open, or `index_wipe`: see the paragraph on unparseable batches below |
| `skipped_malformed_recent` | the newest 20 skipping batches, each `{file, lines, count, at_ms}`: the batch file's basename, its first 8 line numbers (never content), how many lines it lost and when; present with `skipped_malformed_total` |
| `skipped_malformed_total_incomplete` | only ever `true`: a skipping pass could not be written down, so `skipped_malformed_total` is a lower bound; a finished rebuild clears it unless a pass was lost again after the rebuild started |
| `skipped_malformed_unreadable` | one string, in place of `skipped_malformed_total` and never beside it: `ingest-stats.json` cannot be read (an I/O error, a link or a pipe in its place, an oversize file, or a format version this build does not know) and is left as it is |

A source that is not synced names one reason. `never_crawled` (no crawl
ever completed for it, or the mirrors record has no entry for it, as in
a state file a worker without that mirror wrote), `pending` (a crawl is alive and has not
reached the mirror), `not_reached` (the last pass ended before the mirror),
`crawling` (Mail's first or catch-up crawl is alive and Mail is not
synced), `backfill_pending` (Mail's watermark is fresh but its backfill has
not reached the horizon yet, and nothing is crawling), `waiting_mail` (Mail is not answering the crawler), `crawl_failed`
(the last crawl failed), `stale` (the last sync is older than the refresh
interval and nothing is crawling), `mail_not_running` (Mail is closed: only
Mail's own reason, from a blocked crawl; `app_not_running` is the same word
for Notes), and a mirror's own outcome in the last
pass: `needs_permission`, `timeout`, `read_failed`, `write_failed`,
`app_not_running` and `full_disk_access`; and `excluded` (the person left
the source out with `bite config set index-exclude`: it is not read, and it
does not count against `coverage.complete`). A crawl
left `blocked` gives Mail the block's own reason, `needs_permission` or
`mail_not_running` (`unknown` when the state names no token), unless its
watermark is still fresh; the pass ended before the mirrors, so theirs read
`not_reached`. A reason
this build does not know is passed through when it is a plain token
(lowercase letters and underscores, at most 32) and reads `unknown`
otherwise, since it reaches every client. `app_not_running` is written by
the Notes mirror for a closed Notes; `full_disk_access` by the Messages
mirror for a chat.db it may not open. A mirror that synced
more than the refresh interval ago, with no crawl alive, reads `stale`,
as Mail does. The worker runs every mirror after every Mail pass that ends
`done`, whatever the mirror's last outcome: nothing latches a mirror that
failed, and the first pass in which it syncs reads `synced` again.

### Batch files

`<data-dir>/batches/<jobID>-<seq>.jsonl` (job IDs look like
`crawl-<unix time>`; the Calendar/Reminders/Contacts/Notes/Messages mirrors continue
the same job's numbering). NDJSON, one `Record` per line matching
`bite_index::store::Record` (`app`/`id` required; `account` optional —
normalized to `""` at ingest, see below; `content` omitted entirely
when the store-body posture is off / `--no-body`), written 0600 via unique
tmp + atomic rename. Mail batches hold at most 50 records; the
Calendar/Reminders/Contacts/Notes/Messages mirrors stage up to 500. Stale `*.tmp` files are
swept at job start (10 min age). Mail records carry `participants` as
`"sender, to1, to2, …"` — the sender first, then to-recipient addresses
fetched by a separate best-effort per-chunk read (a recipient-read failure
degrades the chunk to sender-only, never fails the crawl; rows indexed
before this enrichment carry the sender only until a full reindex).
Ingest deletes batches on success
(merge-insert makes re-ingest idempotent). Staged batches are ingested
automatically: index touches that read the index (`index_status`,
`search`, `index_wipe`, `index_forget`) opportunistically ingest pending batches first —
throttled to once per 30 s per process (the throttle is checked before any
staging-dir scan), serialized across processes by an exclusive
`.ingest.lock` PLUS the store's writer lock — the same writer lock the
spawn/rebuild ingest and `index_wipe` hold, so LanceDB writes never
interleave — and spawn/rebuild still ingest immediately.
`index_crawl_cancel` and `mail_bulk_*` never touch the index and do not
auto-ingest. Unparseable batches quarantine as below either way.

Merge/dedup key: `(app, account, id)`, keep-last across staged files
(ordered by job timestamp, then numeric seq — a dead crashed job's
leftover batches rank behind the live job's, and `-10` beats `-9` within
a job; names that don't parse as `…-<ts>-<seq>` sort last). The account
is part of the key because Mail AppleScript ids are ACCOUNT-scoped
integers — two accounts holding id "4127" are two distinct messages. Two
known wrinkles: `mail_message_get` with a raw id may resolve either
account's copy (pre-existing helper behavior — findMessage scans
accounts), and rows written under the old two-column key have a NULL
account that merge-insert can never match against the normalized "" —
they persist alongside their re-ingested replacements until `index_wipe`
(or a manual delete) removes them; no crawl rewrites them.

Coverage: the first crawl runs the newest 30 days first (the lead window),
then 10-day backfill windows to a 365-day horizon (35 windows); each
mailbox×window walk covers at most 20,000 messages and also stops at its
window's date edge. Every crawl begins with one catch-up window ending now:
the lead window on a first crawl; a DELTA when the completion watermark
(crawl-state `mail_completed_at`) is at most 7 days old, reaching from the
watermark minus a 2-day overlap margin to now; and a lead window again when
the watermark is older, reaching back to the watermark minus the margin when
that is older than 30 days, so no span between the watermark and now is
left out. Re-reads are free — ingest upserts by `(app, account, id)`.

The watermark is stamped as soon as the catch-up window completes (at least
one mailbox walked, none skipped, no transport error), with the time the
crawl made its plan: from then on the index is caught up to that moment,
whatever happens to the windows after it. A crawl whose catch-up had a
skipped mailbox, or that walked no mailbox at all (none listed, or a
`--mailbox` filter that matched none), still ends `done` for what it walked
but leaves the watermark as it was (none stays none), so the next crawl's
catch-up starts from the last watermark that was earned and reaches the mail
the skipped mailbox received since; a crawl that fails or is cancelled
before its catch-up completes leaves it as it was too, and a crawl filtered
to one mailbox (`--mailbox`) never moves it. A mailbox walk "completes" when
it reaches its window's date edge, the mailbox's end, or the 20,000-message
cap: the cap counts the mailbox's 20,000 newest messages, the same ones for
every window, so mail older than those is never read and the cursor below
means "walked down to the edge or to each mailbox's 20,000 newest messages,
whichever came first" (holding the edge on the cap would keep any mailbox
over 20,000 messages from ever completing its backfill).

How far back the index reaches is the backfill cursor: `backfill_edge_ms`,
the oldest window edge covered by an unbroken run of completed windows down
from the watermark, written after each window that moves it, and
`backfill_complete`, `true` once the edge has reached the horizon. A crawl
plans the catch-up and then the backfill windows from the edge down to the
horizon, so a crawl that fails, is cancelled or is blocked in window 20
leaves the watermark and the edge where they got to and the next crawl
resumes at window 20: the backfill reaches the horizon one crawl after
another, with no `--full`. The indexer starts those crawls by itself: while the
backfill is pending the watermark holds no crawl, only the spacing between
crawls does (`indexer.next`), and `coverage.mail` reads `backfill_pending`
until the edge reaches the horizon. Once `backfill_complete` is `true` a crawl plans
the catch-up alone. A mailbox skipped in a window leaves that window's edge
uncrossed (the windows after it in that crawl are walked but cannot move the
edge), so the next crawl resumes at it; a window in which no mailbox was
walked moves nothing either; a transport error fails the crawl with the edge
where it was.

A mailbox that is skipped every time would hold the edge for good, so a
retry cap crosses it (dec-pr2064). The backfill window at the edge that
ends with a mailbox skipped and at least one of its mailboxes walked counts
one crawl, however many of its mailboxes were skipped. A window in which
every mailbox was skipped (nothing walked) is Mail busy or down, not a
mailbox it cannot read: it does not count, does not clear a running count,
and ends the crawl's backfill like any skipped window, the edge kept for
the next crawl. `backfill_skip_count` is how many crawls in a row have ended
it so, at `backfill_skip_edge_ms`, the edge they were counted at (a skip at
another edge starts the count again at 1). On the third such crawl the
window is crossed as if complete: the edge moves past it, the count and its
edge are cleared, and the window is appended to `backfill_gaps`, a list of
`{"from_ms", "to_ms"}` spans, newest last, at most 40 (more than the 37
backfill windows of the longest plan), with no mailbox or
account name; `backfill_complete` then follows from the edge as for any
window, so the backfill can finish. A gap means the Mail of the mailbox
that could not be read in that span is not in the index (the other
mailboxes of it were walked); `last_errors` and `bite doctor` say which
mailbox was skipped while it is skipped, and `bite index rebuild --full`
tries every crossed window again. A window that moves the edge clean clears the count,
and a crawl that ends before reaching the window (failed, cancelled,
blocked) counts nothing. The catch-up window (delta or lead) is not subject
to the cap: a mailbox skipped there keeps the watermark, and the next
crawl's catch-up reaches it again. The cap's keys move with the cursor,
written by the crawl that moves them and copied back untouched by every
other write; a reset of the cursor (`--full`, no watermark) clears the
count and the gaps before its first window, since every window is walked
again. A state with a watermark and no `backfill_edge_ms` key was
left by a worker older than the cursor, whose watermark only a whole
35-window plan could stamp; it reads as complete. A `backfill_edge_ms` key
that is present but not a non-negative integer (null, a string, a negative
or fractional number) reads as not complete on both sides: the Rust status
reports the backfill pending, and the worker restarts the cursor, walking
the backfill from under its catch-up window down to the horizon. With no watermark (a first crawl,
`index_wipe`, a rebuilt store) the crawl starts over whatever edge the file
holds, and `index_rebuild` with `full: true` (CLI `bite index rebuild
--full`, worker `--full`) forces the same: the edge is reset to the crawl's
start (and `backfill_complete` to `false`) before its first window.
`window_days` is accepted (tool param and `--window-days`) and pins the
lead window width of a full plan; `no_body` (tool param, CLI
`bite index rebuild --no-body`, worker `--no-body`) rebuilds with mail
metadata only — message bodies are never stored, the data-minimization
counterpart to `index_forget`'s scoped purge. The choice is remembered
(asm-zzzgf9): `no_body: true` writes `<data-dir>/mail-no-body` (0600), and
while it is there `spawn_crawl`, the one place that builds the worker's
arguments, passes `--no-body` to every crawl, the daemon's and a server's
lazy one included, and every ingest (the explicit one and the opportunistic
one) writes Mail records without `content`, whatever staged them: a crawl
that was running before the choice, a batch staged before it, an older
worker. That ingest rule is the guarantee; the rebuild also stops a crawl
that is alive (SIGTERM, waited for up to about 3 s, as `index_crawl_cancel`
does) so its own pass starts, and says so in `stopped_crawl` (`{pid,
stopped}`) beside `started`. Only an explicit `no_body: false` (CLI `bite
index rebuild --with-body`) removes the marker; a rebuild with no
`no_body`, or one that is not a boolean, leaves the choice as it is, and
`index wipe` keeps it. A disk pass with bodies off reads no `.emlx` file,
stages a new or changed row title-only (a changed row's indexed body goes
with it) and marks it as having used every body retry, so a later pass
with bodies reads its body only when the row changes again (a `--full`
with bodies, which re-stages every row, reads them all). With bodies on, a
changed row whose file is missing is still held so its indexed body is
not wiped. `index wipe` first stops a crawl that is alive and waits for it
the same way, holding the spawn lock so no new one starts, then removes
`mail-disk-snapshot.bin`, its `mail-disk-suspicious` counter and any
half-written snapshot with the rest; a crawl it could not stop is named in
`crawl_still_running` (its pid) with a `note`.

### Scoped purge

`index.forget` (MCP `index_forget {app?, container?, confirm?}`; CLI
`bite index forget --app <name> [--container <name>]` — add `--yes` to
delete, omit it for the preview) drops rows
from the LOCAL index only — Apple data is never touched — scoped by exact
`app` and/or `container` names. Without `confirm` it returns a
`would_delete` count; with `confirm` it deletes the scope, force-compacts
the data files with the deletion-materialize threshold at zero (so a sparse
purge is reclaimed too, not left soft-deleted under lance's 10% default),
then refreshes the FTS index so purged bodies stop answering queries (dead
fragments would otherwise hold plaintext until the next optimize), then
prunes the old table versions so the pre-purge data files are actually
deleted during the call — lance would otherwise keep them (readable via
time-travel checkouts) for its default 7-day version window. The forced
compaction is table-wide, so a large long-lived index can make the call
take a while;
the cross-process writer lock is held for the whole reclaim. The reclaim
steps are best-effort once the purge scope is recorded: on failure the
call returns the purge with a `reclaim_warning` (rows already masked
everywhere) instead of failing. A read concurrent with the reclaim — a
search, `index_status`, or the `index_forget` preview count — can
hit one transient not-found (its pinned table version's files were just
pruned); each of those index read paths retries it once in-process, and
clients may retry the same call. The purge is
DURABLE:
the confirmed scope is recorded (0600 `purge-scopes.json` in the data dir)
and every later ingest skips rows inside it, so delta crawls, `full: true`
rebuilds, the full schedule a stale/failed predecessor triggers, and the
365-day backfill all leave the scope out — a full re-crawl no longer
re-imports what was deliberately purged. `index_status` lists the recorded
scopes (`purge_scopes`), and ingest reports how many rows it skipped for
them (`skipped_purged`). An unscoped call is refused: the complete reset
stays on `index_wipe`, which also clears the watermark, the staging dir and
the recorded purge scopes — a wiped-and-rebuilt index starts with no
tombstones.

Lifting ONE scope is `bite index unforget --app <name> [--container <name>]`
(add `--yes`; without it the call only prints a `would_unforget` preview).
The arguments must match a recorded scope exactly — the identity
`index_forget` dedupes on — so lifting one scope never widens into a
neighbour: an app-wide
request leaves `{mail, Junk}` recorded and reports 0 together with the
recorded list. Afterwards the scope is no longer skipped at ingest, but
rows already crawled do not return on their own (the delta watermark has
moved past them): the next `full: true` crawl imports them, started with
`bite index rebuild --full`. A `bite index rebuild --full --mailbox <name>`
re-imports them too when the lifted scope is one mailbox: a crawl filtered
to one mailbox keeps the global mail watermark where it was, so the other
mailboxes' next delta crawl is unaffected.
Lifting the exact identity does not lift a wider recorded scope: ingest
skips a row when any recorded scope matches it, so lifting `{mail, Junk}`
while `{mail}` stays recorded re-imports nothing — when that is the case
the preview and the confirmed output carry `still_covered_by` naming the
scopes that still skip the rows, and the note says they stay out until
those are lifted too. A narrower recorded scope that still skips some of
the lifted scope's rows (lifting `{container: Junk}` while `{mail, Junk}`
stays recorded skips every mail/Junk row) is named in
`still_partly_covered_by`: those rows stay out until their scope is
lifted too, the rest return with the full crawl. The command is CLI-only
on purpose — no MCP tool lifts a single scope the user purged; lifting
every record at once stays on the confirm-gated `index_wipe`, which is
MCP-callable too and drops every purge record along with the whole index.
The read-modify-write runs under the store's writer lock, the lock a
confirmed `index_forget` records its scope under, so the two cannot drop
each other's entry.

Unparseable batches are quarantined to `batches/quarantine/` — ingest
continues; the quarantine keeps at most 200 files (evicted oldest-by-mtime).
Quarantined files are counted as `quarantined` in the ingest output and
toward `pending_batches`. A batch is quarantined only when it cannot be read
as a whole or when every non-blank line in it is malformed. A batch whose
malformed lines sit among valid ones is ingested without them (one stderr
note naming the file and the line numbers, never their content). Because
the batch file is deleted once ingested and the crawl watermark has moved
past it, the skip is recorded twice. For the process that ran the ingest,
`index_status` carries ONE `ingest: skipped N malformed line(s) …` entry
in `last_errors`, where N is the running total of skipped lines since the
server process started (a later skip replaces the entry with the new
total, so a streak of same-sized skips never collapses into a line that
understates the loss), and the per-ingest count appears as
`skipped_malformed` in the ingest output when it is non-zero. Durably,
every skipping ingest folds into a 0600 `ingest-stats.json` in the data
dir (total skipped lines, number of skipping ingests, time of the last
skip, and the batch file basenames with line numbers — never line
content), which `index_status` reports as `skipped_malformed_total` and
`skipped_malformed_recent` (the newest 20 batches, first 8 line numbers
each) only when lines were skipped. The record survives a server restart,
which the process-local note does not. `index_wipe` deletes it. A global
`bite index rebuild --full`, and the indexer's own rebuild of a store it
could not open (which clears the crawl state, so the next crawl re-reads
every line), reset it once that rebuild has finished — every line is then
re-crawled and re-counted. The rebuild marks the record when it starts and
deletes nothing: the old entries go only when the crawl state shows a
crawl that began after the mark `done`, its Mail backfill complete, and
every mirror the config does not leave out synced in a pass that began
after the mark. A mirror that was refused, was not running or timed out in
the rebuild's pass stops the reset, because a delta pass never re-reads its
older items: the record stays, and the next crawl that is not a `--full`
ends the pending reset, so run `bite index rebuild --full` again once the
app can be read (or leave the source out with
`bite config set index-exclude <name>`). The first `index_status` or crawl start that sees the
rebuild finished writes the reset down, so the next crawl cannot bring the
old entries back. A rebuild that is cancelled or fails leaves the record,
the lines it names being still missing, and a later crawl that is not a
`--full` and starts before the rebuild settled ends the pending reset (the
record stays; run `bite index rebuild --full` again). A `--mailbox` rebuild
keeps it too, because the other mailboxes' skipped lines are still missing.
Every write to the file, the mark and that write-back included, takes an
exclusive lock on an empty 0600 `ingest-stats.lock` beside it, so two
processes cannot overwrite each other; a lock that stays busy for 5 s is
not waited on, and a mark that is skipped for it is noted in `last_errors`
(the rebuild then resets nothing). `index_wipe`'s delete takes the same
lock, so an `index_status` in another process cannot write the old totals
back over a wiped index; a wipe whose lock stays busy for 5 s deletes the
record anyway and says so on stderr and in `last_errors`. The file is
never overwritten when it
cannot be read (an I/O error, a link or pipe in its place, a file over 1
MiB, or a format version this build does not
know): `index_status` then carries `skipped_malformed_unreadable` instead
of the total, and the skip is noted in `last_errors`. When a pass's skips
could not be written, the next write that lands sets
`skipped_malformed_total_incomplete: true` beside the total, which is then
a lower bound.

### Worker lifecycle

`crawl.pid` holds the pid of the detached worker — shared by crawl and bulk
jobs, so `index_crawl_cancel` cancels a running bulk op too. It sends
SIGTERM, polls up to 3 s for exit, then honestly reports a survivor. The
worker never deletes its own pidfile; stale entries are removed lazily by
the control plane's identity-checked liveness probe (a pid is trusted while
`ps` confirms it is a live bite-crawl process, or while the pidfile was
written under two seconds ago) — don't `kill $(cat
crawl.pid)` blindly.

Auto-refresh respawn (15-min cooldown per process) is eager only for
`never_run` and `failed` (the latter only while `failures < 5`). Everything
else — `done`, `cancelled`, `partial` (a bulk op's terminal state, with no
live process afterwards), `waiting_mail`, and a crashed worker's residual
`running` — comes back only via staleness (default 24 h). Any bulk op's
terminal write refreshes `updated_at`, resetting that clock.
A `blocked` crawl is the exception: a person has to grant access or open
Mail, so the daemon re-probes it by itself, every 2 minutes when Mail is
closed (`mail_not_running`), every 5 when a permission is missing
(`needs_permission`) and every 15 otherwise, and a `bite daemon probe` that
found access granted lifts the wait at once. A server's own lazy start reads
the same hold.

`bite index status` reports the present and what a person can act on,
in the shape pinned under [`index_status` shape](#index_status-shape):
`crawl` is a live crawl or `idle`, `last_crawl` is what a dead crawl left,
and `coverage`, `indexer` and `hint` say what is current, what the daemon
does next and what to fix. `pending_batches` counts staged and quarantined
batch files, and the hint claims staged batches for auto-ingestion only
when TOP-LEVEL batch files exist (auto-ingest reads `batches/`'s top level
only — `quarantine/` is never ingested) and flags quarantined ones for
inspection (`… quarantined batches need inspection (batches/quarantine/)`).
`crawl.alive` may serve a cached verdict on read-only status surfaces
(`index_status`, the deferred-mail hints): up to ~5 s after a worker exits
it can still report alive; crawl spawn and cancel always probe fresh. A
`waiting_mail` or `running` state under `last_crawl` means the worker is
gone — `bite index rebuild` respawns it at once, and `bite daemon run`
does so once its spacing allows, which `indexer.next` reports. While the
indexer is on duty (registered as a login item, with its daemon alive or
only just registered), a server starts no crawl itself on a search: the
daemon's ticks are the only thing that does. With no indexer on duty, a
server probes a crawl left `blocked` on the daemon's own rule (the hold of
its reason, or at once after `access-granted`), never on staleness. A crawl that has finished
but not yet been collected by its parent does not count as alive, and a
pidfile written under two seconds ago is kept while its pid is: a crawl
that is still starting shows the spawner's name until its exec completes.

`indexer` carries what the last tick wrote to `indexer-state.json`, with
its age — `last_tick_ms`, `age_ms`, `action` (`spawned`, `ingested`,
`waited`, `none`), `pid`, `version`, `crawl_started_ms` (when a daemon
last started a crawl), `silent_failures` (how many starts ended without
writing a terminal state) and a `detail` object — each null until a daemon
has ticked. Beside them: `alive`, whether that pid is still a running
`bite daemon run` (read through `ps` from absolute paths, the
executable's name and the arguments `daemon run` both required, and
reported alive when no probe could run); `installed`, `state`, `by_hand`
and `next`, as the shape describes. The heartbeat itself also records
whether launchd started the daemon (`by_launchd`), which is what `by_hand`
is read from. It is a best-effort label, read once as the daemon starts
(launchd as the parent, or `XPC_SERVICE_NAME` naming the agent), and it
gates nothing; a heartbeat written before the field existed does not say,
and reads as not by hand, so a daemon from before an upgrade is not named
as one someone started. `detail` says when a daemon stepped aside (`stepped_aside`,
with a `reason`, a `count` of daemons in a row that did, and no path,
since `detail` reaches every client): the last heartbeat of a daemon whose
`bite` was replaced, written before it exited so launchd starts the new
one. It names the version that wrote it; the path of the replaced `bite`
is printed by `bite daemon run` itself. `detail.install` says how the crawl
worker's install stands, as one word and no path: `installing` while an
install the daemon started is alive (no crawl starts meanwhile), `failed`
while the last one ended with no worker this bite builds in place, and
absent otherwise; any other value reads `unknown`. The heartbeat file itself
also keeps `install_failures` (installs in a row that failed) and
`install_last_ms` (when the last was seen), both left out while there are
none; `bite index status` does not print them.

A crawl state whose content is bad (not JSON, no string `state`, a link, a
directory or a file over 1 MiB) starts no crawl while it is young: it may
be a write under way. One the system would not read this time (a
permission, an I/O error, too many open files, a timeout on a plain file)
reads `unknown` too and starts no crawl, but is never moved aside: its
content may be whole. Such a read ends the count below. A tick records the first time it saw it so
(`unreadable_since_ms` in the heartbeat file, left out while the crawl state
reads, so a daemon that starts again keeps counting from there), and once
one crawl interval (15 minutes) has passed since that sighting and since
the file's mtime, it renames the file, as itself, to
`crawl-state.json.unreadable-<ms>` in the data dir. The three newest of
those are kept and older ones of that name deleted. That tick says
`detail.crawl_state_moved_aside: true` and starts nothing; the next one
reads no crawl state and starts a full crawl. A readable or missing crawl
state ends the count. A folder where the rename fails keeps the file, and
the hint names the step for a person.

A store that cannot be opened is looked at by the daemon's tick, never by
a `bite mcp` server (which reports `index_unavailable`). Opening loads the
table's latest manifest, so a store whose own files cannot be read fails
there. Only when the failure is one the store states about its own
contents (a manifest that is not one, cut short, or gone from a listed
table, or a schema this build's table cannot have) is the store rebuilt;
every other failure, an unknown one or a store a newer bite wrote
included, leaves it where it is. A rebuild first takes the store's writer
lock (`index.lance/.writer.lock`, the one every writer takes; it moves
with the folder): when another process holds it the tick says
`detail.store_busy: true` and touches nothing. It is also skipped while
`index-rebuilt.json`'s `at_ms` is less than six hours old (a stamp ahead
of the clock counts as now): the tick says `detail.rebuild_skipped:
"recent"` and the store stays. Otherwise the tick writes
`index-rebuilt.json` marked `"pending": true` (with the record it
replaces under `previous`), renames `index.lance` to
`index.lance.corrupt-<ms>` in the same folder, kept and never deleted,
still under the lock, opens an empty store and writes the record without
the mark (`{"at_ms": N, "kept_as": "index.lance.corrupt-N",
"crawl_state_cleared": false}`, 0600 through the private writer, a file
name and never a path), and says `detail.rebuilt: true`. A rename that
fails puts the record back; an open that fails renames the store back
and puts the record back, or, when the new folder already holds files,
keeps the rebuild as done and says so in the tick's error. A record still
marked `pending` (a daemon killed half way) is finished by the next tick
when the kept name is on disk and undone when it is not; until then the
status and the crawl state ignore it. Once no crawl is
alive (a live worker writes back what it read when it started), a tick
removes only `mail_completed_at`, `backfill_edge_ms`, `backfill_complete`
and `mirrors` from `crawl-state.json`, keeping every other key and
replacing the file atomically, and marks the record `true`: the next crawl
is a full one. `purge-scopes.json` is not touched, so forgotten scopes keep
their rows out of the new store. A failure around the store (a permission,
a lock another process holds, a full disk or a quota, a folder missing or
not writable, too many open files) leaves it where it is: moving it would
not help, and the tick's error says why it could not ingest.

A tick about to start a crawl first looks at the crawl worker: the one it
runs must be the one this bite builds. `bite install-helper` writes
`bin/bite-crawl.stamp` beside the worker (`{"bite_version": "<version>"}`,
0600 through the private writer), and the worker is ready when it is there,
executable, and its stamp, read as a plain file of at most 1 MiB and never
through a link, names this bite's version. When it is missing, or its stamp
is absent, unreadable or another version's, the tick starts no crawl and
runs `bite install-helper --force` as a child of its own instead (the
current executable, fixed arguments, nothing on stdin, its output into the
private `install-helper.log` in the data dir, in a process group of its
own), without waiting for it: a Swift build takes minutes. Its pid goes
into `install.pid`, and no second install starts while that process is a
live `bite install-helper`. A later tick that finds the worker ready starts
the crawl. One that finds the install ended and the worker still not ready
counts a failure: it goes on the failure ladder (the count is added to the
crawl failures the gates read), and the next install waits 15 minutes,
then 30, 60 and on, doubling up to `auto_refresh_hours`, counted from the
last failure. A daemon that restarts keeps the count and its hold, and one
install that succeeds resets both. Whether an agent is registered, and
whether its daemon is alive, is `bite daemon status` — the object
`bite doctor --json` shows as `indexer`, which is not this heartbeat. Its
`program`, the path of the `bite` the registered agent runs, is printed
there only, never in `bite index status`.

`<data-dir>/access-granted` is the stamp a probe leaves when it finds
access granted: `{"at_ms": <epoch ms>}`, written 0600 through the same
private writer as the heartbeat, best effort. It is read only as a plain
file of at most 1 MiB, never through a link. A stamp at or after a
`blocked` state's `updated_at`, from a clock no more than one interval
ahead, lifts the block: the next tick (or a server's lazy refresh) starts a
normal crawl. A crawl start after the stamp spends it, so a crawl that dies
before writing waits out its block's hold like any other.

Skipped mailboxes are not persisted per-mailbox: the reason lives transiently
in `window` and `skipped` is a cumulative count, so zero-yield mailboxes are
retried every job (a skip is not a job failure — the walk moves on). To
re-index one deliberately, run a full rebuild with a mailbox filter
(`bite index rebuild --full --mailbox <name>`). Without `--full` the rebuild
gets the ordinary delta window, from the watermark minus two days to now,
whenever the last complete crawl is under seven days old — so it re-reads
only the last few days of that mailbox. Either form keeps the global mail
watermark where it was, so the other mailboxes' next delta crawl starts
where it would have anyway.
