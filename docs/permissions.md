# Permissions (TCC) — what prompts, when, and how to recover

bite uses Apple's own frameworks, so macOS permission prompts are part of
first use. There is no way (and no legitimate way) around them; bite's job is
to make them obvious, one-time, and recoverable.

## The four permission families

| Family | Apps | Prompt | Stable after grant? |
|--------|------|--------|--------------------|
| Calendars | Calendar | "bite-helper would like access to your calendars" | yes (helper path is stable) |
| Reminders | Reminders | same, for reminders | yes |
| Contacts | Contacts | "…full access to contacts" | yes |
| Apple Events (per app) | Mail, Notes, Messages | "'Terminal' wants to control Mail" — attributed to the *parent* app of the process chain (your terminal or the agent CLI) | yes once granted to that parent |

Contact **notes** are the exception: macOS gives them only to apps with
Apple's `com.apple.developer.contacts.notes` entitlement, which bite does not
have. Contacts tools return contacts without their notes, and
`contacts_update` with a `note` is refused (`invalid_params`) before anything
changes; edit notes in the Contacts app.

Messages **history** additionally reads `~/Library/Messages/chat.db`, which
needs **Full Disk Access** for the terminal/agent app. Without FDA,
`messages_history` degrades to active-chats data; send/list always work.

## Doctor: status checks are prompt-free

`bite doctor`'s status checks read TCC *status* only (no prompts):

```
✓ calendar     a system prompt appears on first use
✗ reminders    denied in System Settings
○ mail         will prompt on first use
```

- `bite doctor --probe` additionally live-tests the Apple Events grants for
  Mail/Notes/Messages — this *does* trigger the prompts if pending.
- Once the crawl worker is installed, plain `bite doctor` also runs its
  one-shot Mail check (`bite-crawl --probe-mail`). It checks the permission
  first and sends an Apple Event only once it is granted, so it never shows
  a dialog. It distinguishes `authorized` / `no_accounts` /
  `denied_or_empty`: a zero-account Mail is a configuration state, not a
  TCC denial, and `denied_or_empty` also covers Mail simply not running —
  launch Mail before permission-chasing. The check runs as the terminal
  doctor runs in: it tests that terminal's identity, not the indexer's.
  The indexer's own access shows as a blocked crawl (below).
- A crawl the indexer could not run for want of access is `blocked`, and
  while no crawler is alive doctor counts it as a failure (exit 2) and
  names the reason: `needs_permission` (Mail automation is not granted to
  the indexer; the fix is `bite doctor --fix`) or `mail_not_running` (open
  Mail; bite never opens it). The indexer re-probes on its own, so the
  line clears within minutes of the grant or of Mail starting.
- The indexer comes next in the report. Not installed is a warning that
  names `bite daemon install` and counts for nothing: without it the index
  is still refreshed when a client reads mail. Registered with no daemon
  running is a failure (exit 2), with the `launchctl print` line that
  says why. See [the indexer as a login
  item](configuration.md#the-indexer-as-a-login-item).
- `bite doctor --fix` opens the matching System Settings pane for anything
  denied, each pane once. For a crawl blocked for `needs_permission` it
  also opens the Automation pane and, with the indexer registered, asks
  launchd to run `bite daemon probe` as the indexer (`launchctl submit -l
  dev.ktesio.bite.indexer.probe -- <bite> daemon probe`, after removing a
  leftover probe job): the Mail dialog then asks for the program the
  indexer runs, so the grant lands on the process that crawls. Answer it;
  the indexer picks the grant up within minutes. The same probe asks for
  Calendar, Reminders, Contacts and Notes' automation: `--fix` also runs
  it when the crawl state's `mirrors` record says a mirror's last run was
  `needs_permission`, opens that mirror's pane (`Privacy_Calendars`,
  `Privacy_Reminders`, `Privacy_Contacts`; the Automation pane for Notes
  and for a Mail block, once) and names the dialogs to expect. When the
  record says Messages is `full_disk_access`, `--fix` opens the Full Disk
  Access pane (`Privacy_AllFiles`, once) and says that the grant is added
  by hand: add the `bite` that `bite daemon status` names under `program`
  (the crawl worker runs under it, so the grant goes to that `bite`, not
  to `bite-crawl`), since nothing can ask for Full Disk Access. That alone runs no probe and
  asks launchd nothing. A Notes that is `app_not_running` has no pane:
  open Notes, which bite never opens. Such a mirror is not a problem on
  its own (`bite index status` shows it as coverage); only the block
  counts toward the exit code. With no indexer registered it asks nothing
  and says to run `bite daemon install` first, since a dialog asked from
  the terminal would grant the terminal. When the indexer cannot read
  Mail's own database for want of Full Disk Access (its `mail_disk` view
  is `no_access`, [below](#mail-reads-from-disk)), `--fix` opens the same
  Full Disk Access pane, once, says on stderr that the `bite` `bite
  daemon status` names under `program` is added by hand, and asks
  launchd nothing.
- Doctor reports whether Mail's own database can be read on disk as a
  `mail disk reads` line: ✓ when it can, ○ otherwise, never ✗ (see
  [Mail reads from disk](#mail-reads-from-disk)).
- `bite doctor --json` prints the same report as one compact JSON object
  (helper, per-app raw states, the indexer, storage, clients) for scripts
  and CI; the exit code (0 clean / 2 problems) is identical to the human
  form. The full
  key-by-key shape is pinned in [`bite doctor --json` shape](#bite-doctor---json-shape)
  below.

## `bite doctor --json` shape

Every key is always present — sections that don't apply serialize as `null`
or `[]` (`apps` is empty when the helper is down, because nothing was
probed; `dev_target` is `null` for installed copies). The skeleton, exactly
as emitted:

```json
{
  "os": "macOS 15 (major 15)",
  "toolchain": "/usr/bin/swiftc",
  "helper": {
    "ok": true,
    "path": "/x/bite/bin/bite-helper",
    "capabilities": ["calendar", "mail"],
    "error": null
  },
  "apps": [
    { "app": "calendar", "state": "authorized", "ok": true, "note": null }
  ],
  "crawler_mail": { "state": "denied", "detail": "not authorized" },
  "crawl_block": {
    "reason": "needs_permission",
    "probe": "mail_automation:-1743",
    "age_ms": 120000
  },
  "mail_disk": { "terminal": "ready", "indexer": "no_access" },
  "indexer": {
    "available": true,
    "installed": true,
    "alive": true,
    "pid": 4242,
    "version": "0.6.0",
    "by_hand": false,
    "state": "running",
    "label": "dev.ktesio.bite.indexer",
    "plist": "/x/Library/LaunchAgents/dev.ktesio.bite.indexer.plist",
    "program": "/x/.cargo/bin/bite"
  },
  "storage": {
    "data_dir": "/x/bite",
    "total_bytes": 4096,
    "index_bytes": 2048,
    "bin_bytes": 1024,
    "batches_bytes": 512,
    "batches_pending": 1,
    "batches_quarantined": 2,
    "scratch_removed_count": 1,
    "scratch_removed_bytes": 700,
    "scratch_in_progress": 0,
    "scratch_pending_install_count": 0,
    "scratch_pending_install_bytes": 0,
    "tmpdir_bite_entries": 3,
    "tmpdir_swept_count": 2,
    "tmpdir_swept_bytes": 900
  },
  "dev_target": { "root": "/ws", "target_bytes": 3221225472 },
  "clients": [
    { "key": "claude", "display": "Claude Code", "detected": true, "installed": true }
  ],
  "problems": 1
}
```

| Key | Meaning |
|-----|---------|
| `os` | `sw_vers` detail, e.g. `macOS 15 (major 15)`; `null` when not macOS 13+ |
| `toolchain` | `swiftc` path; `null` = no Swift toolchain (informational — only source-compile installs need it) |
| `helper` | bridge state: `ok`, installed `path`, `capabilities[]`, rendered `error` when the helper is missing/broken |
| `apps[]` | per-app TCC probe: `app`, raw `state`, workable `ok`, optional human `note`; empty when the helper is down — check `helper.ok` before reading meaning into it |
| `crawler_mail` | crawl-worker Mail probe: `state` (`authorized` \| `no_accounts` \| `denied` \| `failed`) + raw `detail`; `null` when `bite-crawl` isn't installed. It runs as the terminal doctor runs in, never shows a dialog, and says nothing about the indexer's own access: with the indexer registered a denial here is a note and no problem (exit 0), because the crawls run as the indexer and its access shows as `crawl_block` |
| `crawl_block` | the crawl waits for a person: the crawl state is `blocked` and no crawler is alive (a failure, exit 2). `reason` (`needs_permission` \| `mail_not_running`, another token, or `unknown`), `probe` (the check that failed and its code, e.g. `mail_automation:-1743`, or `null`), `age_ms` (since the worker wrote it, or `null`); tokens only. `null` when nothing is blocked |
| `mail_disk` | whether Mail's own database can be read on disk ([below](#mail-reads-from-disk)), in two views, each `ready` \| `no_access` \| `not_found` \| `unknown_schema` or `null`: `terminal` (the crawl worker's probe run by doctor, so this terminal's access; `null` when the worker is not installed, could not run, took over 10 s, or printed anything but its report) and `indexer` (the crawl state's `mail_disk`, what the indexer's worker saw at the start of its last pass; `null` with no crawl state, no such token, or a `mail_disk_at_ms` stamp that is missing, over an hour old or ahead of the clock by more than a crawl interval). Tokens only, never a path, account or mailbox. Never a problem (exit 0 whatever it says): Mail is read through Apple Events where the disk cannot be |
| `indexer` | the indexer as a login item, the object `bite daemon status` prints: `available` (this platform has launchd), `installed` (its plist is registered), `alive`, `by_hand` (the daemon that is alive was run by hand, not started by launchd; `false` with none alive) and the running daemon's `pid` and `version` (both `null` with none alive), `state` (`unavailable` \| `not_installed` \| `starting` \| `running` \| `not_running`), `label`, `plist`, `program` (the absolute path of the `bite` the registered agent runs, read from its plist; `null` with no agent registered or a plist that cannot be read) |
| `storage` | data-dir usage in raw bytes (scripts do their own units): `index`/`bin`/`batches_*` sizes and counts, scratch-sweep results, `$TMPDIR` litter counts |
| `dev_target` | `null` for installed copies; build-tree `root` + `target_bytes` when the exe runs out of a cargo `target/` |
| `clients[]` | per-client integration state: `key`, `display`, `detected` (binary or config found), `installed` (MCP server entry written) |
| `problems` | failed-check count — the human `N issue(s) found` line and the exit code (0 clean / 2 problems) |

The skeleton above is pinned by a test: a report field added, renamed, or
dropped without updating this page (or the other way around) fails CI.

## Mail reads from disk

Mail keeps its own database of messages (the Envelope Index under
`~/Library/Mail`). Reading it directly is much faster than asking Mail
through Apple Events, and it needs **Full Disk Access**, which macOS never
asks for: a person adds the program in System Settings > Privacy &
Security > Full Disk Access by hand. Nothing breaks without it: bite
reads from disk only a database it has checked, and reads Mail through
Apple Events in every other case. The database's layout is private to
Mail and changes between macOS versions, so bite reads it only when its
table and column names match a layout it knows.

The check gives one of four tokens:

| Token | Meaning |
|-------|---------|
| `ready` | the database opened read-only and its layout is one bite knows |
| `no_access` | the folder or the file was refused: no Full Disk Access |
| `not_found` | there is no Mail folder or no database in it (Mail never set up here) |
| `unknown_schema` | the file is there, but it cannot be read as a database or its layout is not one bite knows |

It has two views, because Full Disk Access belongs to a program:

- **this terminal**: `bite doctor` runs the crawl worker's probe
  (`bite-crawl --mail-disk-probe`) as its own child, so it checks the
  terminal doctor runs in, and says so.
- **the indexer**: the crawl worker records what it saw as `mail_disk` in
  the crawl state at the start of every pass, before it talks to Mail, with
  the time it looked (`mail_disk_at_ms`), so `bite index status` (its
  `mail_disk` key) and `bite doctor` show the indexer's own access. A token
  stamped over an hour ago, stamped ahead of the clock, or with no stamp
  is shown as unknown (`null`), and neither the hint nor `--fix` acts on
  it. This is the one that matters for the index; the
  grant goes to the `bite` that `bite daemon status` names under
  `program`, not to `bite-crawl`.

`bite doctor` shows one `mail disk reads` line naming whose view it is,
or one line per view when they differ: ✓ for `ready`, ○ for the rest
(`no_access` names Full Disk Access and `bite doctor --fix`,
`unknown_schema` the command below, `not_found` that Mail's folder was not
found), never ✗, and the exit code never counts it. `bite doctor --fix`
opens the Full Disk Access pane when the indexer's view is `no_access`.
`bite index status` gives a hint for `no_access` and `unknown_schema` only
when nothing else needs a person.

### Turning the disk path off

`BITE_MAIL_DISK=0` (also `off`, `false`, `no`) in a process's environment makes
the Mail tools and the crawl worker skip the disk path and read Mail through
Apple Events as before; replies then carry no `disk_fallback`. Run the same
command with and without it to compare the two answers side by side. It
covers only the processes that have it in their environment: a `bite`
command, a `bite mcp` server started with it, and the crawls that server
starts. The indexer runs under launchd, which does not pass on a shell's
environment, so the variable never reaches it; to stop the indexer's disk
reads, remove Full Disk Access from the `bite` that `bite daemon status`
names under `program`.

### The indexer's fast Mail pass

The indexer's own Mail pass reads Mail's database and message files when the
indexer (`bite`, the login item) has Full Disk Access, which is the same
grant as for Messages: `bite doctor --fix` opens the pane. With it a fresh
index fills in seconds, bodies included, with Mail closed. Without it the
indexer crawls through Apple Events as before and `bite index status` says
`coverage.mail.source: "apple_events"` with the reason (`no_access`).

### Which program needs the grant for the tools

`mail_accounts`, `mail_mailboxes_list` and `mail_messages_search` read the
database in the helper that `bite mcp` starts, and macOS credits that file
access to the app that started the server (Claude, a terminal, an editor),
not to `bite`. So the disk path serves those three tools, and
`mail_message_get` (below), only when that app has Full Disk Access; the
indexer's grant (above) is a separate one.
Without it nothing breaks: the call is answered the way it was before and
its reply says `disk_fallback: "no_access"`. `mail_message_get` reads the
message's own file under the same grant (its headers, plain-text body and
attachment names and sizes; attachment contents are never read from disk and
saving one stays on Apple Events). Sending, replying, moving, marking and
deleting are never done from disk.

`bite doctor --mail-disk` runs the probe with `--schema` and prints its
report to stdout, so a person whose database has a layout bite does not
know can send its shape: the state, the layout bite recognized (or
`null`), timings, and every table's name, its column names and its row
count. It never holds a message, an address, a subject, a path or an
account: doctor checks the report before printing it (counts as
integers; no other key) and refuses anything else with `the probe's
output was not the expected shape` and exit 1. A table or column name
that is not plain printable ASCII (1 to 128 characters, no quote,
backslash, control character or doubled space) does not refuse it: it
reads `<unprintable name>`, and `skipped_names` counts those and the names
the probe left out itself. The probe stops at 5 s or at 500 tables; then
the state is `unknown_schema` and `stopped` says which. A note on stderr says what it holds and how to send it
(save it with `bite doctor --mail-disk > mail-disk.json`, look it over,
and attach it to an issue). It reads as the terminal it runs in, so run
it from a terminal that has Full Disk Access; from one without, the state
is `no_access` and there are no tables. The report's shape is in
[docs/protocol.md](protocol.md#crawl-statejson).

## `bite daemon probe`

The one command that may show the Mail automation dialog, and the
Calendar, Reminders, Contacts and Notes automation dialogs for the crawl's
mirrors. It runs `bite-crawl --probe-mail --ask` from the data dir, with
those fixed arguments, waits at most 30 minutes for the answers (up to
five dialogs in a row, each of which may wait five), and prints one JSON
object:

```json
{ "granted": false, "mail_automation": "denied_or_empty", "reason": "needs_permission", "probe": "mail_automation:-1743", "mirrors": { "calendar": true, "reminders": true, "contacts": false, "notes": true, "messages": false } }
```

`granted` is true for `authorized` and `no_accounts`; `mail_automation`
is the worker's word, or `not_installed` (no `bite-crawl`; run `bite
install-helper --force`), `timed_out` (nobody answered), `failed` (the
worker could not run) or `unknown` (it printed something else). `reason`
and `probe` appear only when access is missing, and only as tokens. A
grant is stamped in the data dir's `access-granted`, and the indexer's
next tick lifts a blocked crawl at once. Exit 0 when granted, 2 when not.

After Mail, the worker asks for each mirror's source that nobody has been
asked about yet (a source already allowed or refused is only reported;
macOS shows no dialog for it), each under its own five-minute deadline.
`mirrors` says whether each mirror may now read its source (`messages`:
whether chat.db can be read, which is Full Disk Access and is never
asked; Notes is asked only while it is open); it is there only when the
worker printed exactly those five booleans, and it never
changes `granted` or the exit code, which are Mail's. The next crawl
reads what was granted. The crawl's mirrors never ask: they only read
what macOS holds, and a source nobody was asked about reads as
`needs_permission` until this probe has run.

The dialog asks for whatever process runs it: from a terminal, the
terminal; run by launchd through `bite doctor --fix`, the indexer's
program. A probe launchd ran removes its own one-shot job when it ends,
since `launchctl submit` would otherwise start it again every ten
seconds. Neither the indexer nor the crawl worker ever asks, for Mail or
for the mirrors' sources: a dialog from a background process arrives with
no context.

## Recovery flows

- **Prompt pending** (`not_determined`): the prompt appears on the first real
  call in an interactive session. Approve once; done forever.
- **Denied** (`denied`): the tool error contains a `fix` — e.g.
  `open 'x-apple.systempreferences:com.apple.preference.security?Privacy_Reminders'`.
  Toggle the app in the list; the next call just works. Or run
  `bite doctor --fix`.
- **Silent denial in non-interactive shells** (CI, agents without a GUI
  session): ScriptingBridge calls fail quietly or return empty results. bite
  maps this to `permission_denied` / `app_missing` — run the same call from a
  real terminal once to trigger the prompt.

## Why prompts may repeat after upgrades

TCC attributes Apple Events permission to the *requesting app chain* (your
terminal or agent CLI), not to bite itself, and attributes helper-level
grants to the helper binary at its install path. Two rules keep grants
stable:

1. The helper lives at a fixed path
   (`~/Library/Application Support/bite/bin/bite-helper`) — refreshes via
   `bite install-helper` update it in place, preserving grants.
2. If you switch terminals/agent CLIs, the first Apple Events call from the
   new parent prompts once.

`codesign` ad-hoc signature is applied on every install. bite ships
source-only (compilation happens on the user's machine), so Gatekeeper never
stands between users and the helper; a notarized prebuilt channel is a
considered Phase 2 addition (ROADMAP).

## macOS 27+: Apple Events go through OSA

From macOS 27, raw (non-OSA) Apple Event sends return silent empty replies.
bite sends through OSA everywhere — the helper via ScriptingBridge, the Mail
crawl worker via NSAppleScript — so prompts and grants behave exactly as
documented above.

One caveat: `bite-crawl` is a separate binary with its own TCC identity.
Mail may be granted to the helper yet denied for the crawler, and no
Mail tool call says so: it never returns a `permission_denied` tool
error. The crawler never shows the Mail dialog itself: a crawl that
finds no access, or finds Mail closed, stops at once as `blocked`, with
the reason, and the indexer re-probes it every few minutes. (`waiting_mail`
is for a Mail that is open and allowed but slow to answer: the crawl
waits for it, then reports `failed`.) `bite doctor` names the block
and exits 2 while it lasts, and `bite index status` shows it too.

With the indexer registered as a login item, its daemon starts the
crawls, so the grant that counts is the indexer's. `bite doctor --fix`
asks for it: it opens the Automation pane and has launchd run `bite
daemon probe` as the indexer, whose dialog you answer once. `bite
doctor`'s own crawler Mail check runs where doctor runs: it speaks for
the terminal, not for the indexer.
