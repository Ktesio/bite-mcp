# Configuration reference

Every knob `bite` reads at runtime: the TOML config file, the `bite config`
CLI verb, and the environment hooks. Location, accepted keys, defaults, and
precedence are all defined by code — this page mirrors `crates/bite-core/src/config.rs`,
`crates/bite-mcp/src/dispatch.rs` (the `config` verb) and `crates/bite-mcp/src/helper.rs`.

## The config file

- **macOS path:** `~/Library/Application Support/bite/config.toml`
  (`bite config path` prints it for the current machine).
- The file is optional. Missing file, unparseable TOML, or a file with
  unknown keys all fall back to defaults — unknown keys are ignored
  silently, and a malformed file is ignored **whole** (not per-key).
  `index_exclude` is the exception: it is read on its own, so a bad value
  of another key does not drop it, and a file that is not TOML at all
  leaves all five optional sources out (see
  [Leaving a source out of the index](#leaving-a-source-out-of-the-index)).
- It is written mode `0600` by `bite config set`; hand-editing is fine too.
- Config is read **once per process** and cached for its lifetime. A
  long-lived `bite mcp` server keeps the config it started with; every
  short-lived CLI invocation re-reads the file. `index_exclude` is the
  exception: whatever starts a crawl (the daemon, a server) reads it from
  the file at each start, and `bite index status` at each call.

## Keys

| Key | Type | Default | Effect |
|---|---|---|---|
| `default_calendar` | string | none | Used as the `calendar` argument for calendar event creation and event searches when the request itself doesn't specify a calendar. When unset, no default is injected — the request goes through as-is. |
| `default_mail_account` | string | none | Used as the `account` argument for **every** `mail.*` call (send, reply, search, …) when the request doesn't name an account. |
| `timeout_secs` | number | `300` | Per-request bridge timeout: how long the Rust side waits for the Swift helper to answer one call. Slow Apple Event queries on large mailboxes can legitimately take a while. Also caps the short live attempt used when the mail index is still empty (`min(timeout_secs, 45 s)`) — a ceiling below 45 s shortens that degrade window too. |
| `release_repo` | string | none | `owner/repo` reserved for prebuilt-helper downloads. Accepted and persisted, but currently **no code consumes it** — helper installation resolves locally (see below). Kept for the download path. |
| `index_exclude` | list of strings | none | Sources the indexer leaves out: any of `calendar`, `reminders`, `contacts`, `notes`, `messages`. See [Leaving a source out of the index](#leaving-a-source-out-of-the-index). |
| `auto_refresh_hours` | number | `24` | How old the entity index may get before a background refresh crawl is spawned when you read mail through bite. File-only: `bite config set` does not accept this key. `bite daemon run` does not use it to decide when a crawl is due (15 minutes); it caps the daemon's failure backoff, see [The indexer daemon](#the-indexer-daemon). |

## The `bite config` verb

```
bite config path          # print the config file path
bite config show          # print the current config as JSON
bite config set KEY VALUE # set one key and save (0600)
```

`config set` accepts kebab-case or snake_case for these keys (and only
these — anything else fails with an unknown-key error):

- `default-calendar`
- `default-mail-account`
- `timeout-secs` (value must parse as a number)
- `release-repo`
- `index-exclude` (a comma list, such as `notes,messages`; an empty value,
  `""`, clears it)

`auto-refresh-hours` is **not** settable through the verb — edit the file
directly.

## Leaving a source out of the index

```
bite config set index-exclude notes,messages
bite config set index-exclude ""   # leave nothing out again
```

The value is a comma list of `calendar`, `reminders`, `contacts`, `notes`
and `messages`; spaces and case do not matter, and a word given twice is
kept once. Mail cannot be left out: it is the index, and `mail` is
refused. So is any other word, with the list of the valid ones; nothing is
written then.

What it does: from the next crawl on, the indexer starts its worker with
`--skip-mirrors <list>`, so nothing is read from those sources (no
permission is needed for them, and Notes need not be open). `bite index
status` lists each as `{"rows": …, "synced": false, "reason":
"excluded"}`, and `coverage.complete` no longer waits for it: someone who
never opens Notes, or will not give Messages Full Disk Access, can still
reach a complete index. The status hints for a closed Notes and for
Messages without Full Disk Access name this setting.

What it does not do: rows indexed from a source before it was left out
stay searchable, and the exclusion never refreshes them or purges them:
they stay as they were until `bite index forget --app notes` (or the
source's own app name) removes them. A crawl already running finishes as
it started. The setting takes effect at the next crawl. Once it is lifted,
the next crawl reads that source from the start, as a first pass does.

How it is read: `index_exclude` is read from config.toml on its own, at
every crawl start, `bite index status` and `bite doctor --fix`, so a bad
value of another key (which makes the rest of the file fall back to the
defaults) does not drop it. A hand-edited value may be a list of strings
or one string (`index_exclude = "notes"`, or `"notes,messages"`); words
that name no source, `mail` among them, are ignored. A config.toml that is
there but is not valid TOML at all leaves **all five** optional sources out
(Calendar, Reminders, Contacts, Notes and Messages) until it is fixed:
what the person left out cannot be told, and privacy comes before
completeness. `bite index status` says so in its hint (`config.toml cannot
be read, so Calendar, Reminders, Contacts, Notes and Messages are left out
until it is fixed: run \`bite config get\``), and `bite config get` names
the error. With no config.toml, nothing is left out. `bite doctor --fix`
opens no pane and asks for no permission for a source that is left out.

## Environment hooks

| Variable | Effect |
|---|---|
| `BITE_TIMEOUT_SECS` | Overrides `timeout_secs` from the config file (a one-off ops lever that needs no file edit). Must parse as a number — a non-numeric value is silently ignored, and the file value (or the 300 s default) applies. |
| `BITE_HELPER_BIN` | Use this exact path as the helper binary (tests / power users). If set but the file is missing, bite fails the call with an explicit spawn error instead of falling through. |
| `BITE_HELPER_BUILT` | Path to a just-built helper artifact; bite copies it to the stable install path so macOS TCC grants keep sticking to one location. |
| `BITE_LAUNCHCTL` | Use this exact path as launchctl for `bite daemon install` and `bite daemon uninstall` (tests). It must be an absolute path to an existing file: launchctl is never looked up on `PATH`, so a bare name or a missing file is refused. |

## Helper binary resolution

`BITE_HELPER_BIN` aside, bite locates the helper in this order:

1. the stable install path (`…/bite/bin/bite-helper`) if present,
2. `BITE_HELPER_BUILT`, copied to the stable path,
3. compile-on-demand from the Swift sources packaged with the crate.

## Precedence, end to end

For the one value with three sources — `BITE_TIMEOUT_SECS` env >
`timeout_secs` in the file > built-in `300`. Every other setting lives in
the file only (or, for the helper paths, in the environment only).

## Auto-refresh behavior

When a mail read finds the index older than `auto_refresh_hours`, bite
spawns a background refresh crawl — unless one is already running. Checks
are rate-limited to one every 15 minutes regardless of how many reads
happen in between. With `bite daemon run` (next) this is only a fallback:
the daemon keeps the index current on its own. While the indexer is on
duty, a server starts no crawl: the daemon's ticks are the only thing
that does. It is on duty while it is registered as a login item and its
daemon is alive and ticked within the last quarter of an hour, or it was
registered a moment ago. Registered with no daemon running, or with one
wedged, a server starts crawls again, as with no agent at all.

## The indexer daemon

`bite daemon run` keeps the index current on a timer, so none of the above
needs a client to trigger it: a tick every 60 s (`--interval-secs`, at
least 1) starts a crawl when one is due, ingests staged batches, and
writes a heartbeat to `indexer-state.json` in the data dir, which
`bite index status` shows under `indexer`. `--once` runs a single tick
and prints the heartbeat.

A crawl is due when the last completed crawl is 15 minutes old or there
is none, the crawl state is a whole interval old, the daemon has not
started a crawl inside that interval, and a failing crawl has waited out
its backoff: after five consecutive failures the interval doubles with
each further one, up to `auto_refresh_hours`. Until a daemon has
started a crawl on this install, the failures the crawl state carries
from an older `bite` do not count toward that backoff, so the first
crawl after an upgrade waits only for the spacing. That spacing is also
the whole of a cancel's hold. A tick that starts a crawl waits up to 10 s
for it, so a short crawl is indexed by the same tick; a longer one is
left running for later ticks.

The crawl worker a tick starts must be the one this `bite` builds, which
`bite install-helper` stamps beside it (`bin/bite-crawl.stamp`). When it
is missing or another version installed it, the tick starts no crawl and
runs `bite install-helper --force` in the background instead, with its
output in `install-helper.log` in the data dir; the next tick after it
finishes crawls. An installed `bite` carries no prebuilt worker (only a
process started with `BITE_HELPER_BUILT` naming one copies it), so that
install compiles the Swift helper and worker from the sources packaged
with the crate, which takes a few minutes and needs a Swift toolchain:
the Xcode Command Line Tools (`xcode-select --install`) or Xcode. A worker
compiled again carries a new ad-hoc signature, so macOS may ask again
whether it may automate Mail: `bite doctor --fix` opens the pane. The
new binaries are written beside the old ones and renamed into place once
whole and signed, so a crawl or server that is running keeps the one it
started with, and one install runs at a time (`install.lock` in the data
dir; a second waits for the first, up to 20 minutes). An install that
fails (no Swift toolchain, say) is retried after 15 minutes, then 30, 60
and on up to `auto_refresh_hours`; until one succeeds, `bite index
status` shows the indexer `blocked` with a hint to run `bite
install-helper --force` and read what it says.

No failure stops the indexer for good. An index store whose own files
cannot be read is renamed to `index.lance.corrupt-<ms>` in the data dir
(kept, never deleted: remove it once it is not needed) and an empty one
takes its place; the next crawl is a full one, and scopes `bite index
forget` recorded stay out. `bite index status` shows `rebuilt` for 30 days
after. A store is moved only for what its own files say (a manifest that
is not one, cut short or gone); one that cannot be opened for any other
reason (a permission, a full disk, a network volume gone, a store a newer
`bite` wrote, an error nobody has seen before) is left where it is. Nor is
it moved while another `bite` holds its writer lock, and at most once in
six hours. A `crawl-state.json` whose content stays bad (not JSON, no
state, a link or a folder) for 15 minutes is renamed to
`crawl-state.json.unreadable-<ms>` (the newest three are kept), and the
next tick starts a full crawl; one the system would not read for the
moment (a permission, an I/O error) starts no crawl and is never moved.

One daemon runs per data dir: a second exits 1 at once and names the
holder. SIGTERM or SIGINT stop it cleanly (exit 0), also mid-tick, and a
second signal ends one that is stuck in a long step, so it can run under
any supervisor that restarts it. `--once` exits 1 when the tick could
not do what it decided, and 3 when it was stopped before it could
finish. A heartbeat that cannot be written is reported on stderr and
does not end the daemon.

A daemon runs the code it started with, so an upgraded `bite` is not in
use until the old daemon makes way. At each tick it looks at the `bite`
on disk, and when that is no longer the file it started from it writes
one more heartbeat, which says so under `detail.stepped_aside` and
counts it, and exits 0 so a supervisor starts the new one (`--once`
exits 3). A `bite` that was deleted, with nothing in its place, does not
end the daemon. Should three indexers in a row step aside before any of
them ticked (a filesystem that reports unstable file numbers would do
it), the next one stays up and ticks regardless.

## The indexer as a login item

`bite daemon run` needs something that starts it and starts it again.
`bite daemon install` registers it as a per-user launchd agent, and
`bite setup` does the same. The agent is one file,
`~/Library/LaunchAgents/dev.ktesio.bite.indexer.plist`, that runs the
`bite` which installed it, by its absolute path, with `daemon run` as
its arguments. `RunAtLoad` starts it when the agent is registered and at
every login, `KeepAlive` starts it again whatever it exited with, and
launchd gives it and the crawls it starts low priority against whatever
you are doing. Nothing is registered until one of those two commands
runs.

Only a `bite` that only you or root can change is registered: the file,
and every folder on the way to it (as written, symlinked folders
included), has to be root's or yours and not writable by group or
others, and not setuid. A login item runs at every login, so one in a
shared folder would let another account run something as you. The same
holds for the volume: one that ignores ownership (the default for
external disks) makes every file count as yours, so it is refused by
name. A
package manager's link (`/opt/homebrew/bin/bite`) is fine: it is
followed, and where it leads is held to the same rule. A build in a
checkout (`target/debug/bite`) passes too, and `install` then prints a
note: every `cargo build` replaces that file, which restarts the
indexer, and `cargo clean` leaves it with nothing to run.

`bite daemon install` is safe to run again. It rewrites the plist only
when its text differs (after `bite` moved, say). When launchd already
holds that text it is asked for nothing but `launchctl print`, so a
second run changes no file. When the text differs and launchd holds the
old one, it is asked to let go first and waited for, and only then is
the new one registered.

What launchd answers is read for what it is. A `print` that finds no
service means the agent is not registered; a `bootout` with no such
process means there was nothing to stop. A registration refused as
already loaded, while launchd holds exactly this plist, is no failure:
another `bite daemon install` got there first. Any other refusal is
reported in launchd's words, with the command that says more
(`launchctl print gui/$(id -u)/dev.ktesio.bite.indexer`), and nothing is
left half-done: a registration launchd refused leaves the plist in place
for the next run, and an uninstall whose `bootout` was refused removes
the plist all the same (so nothing registers the indexer at the next
login) and exits 1, saying that launchd still holds it. An account with
no desktop session on that Mac (over SSH, or not logged in at the
screen) is told so when registering, and an uninstall there only removes
the plist. With `HOME` pointing somewhere else than the account's home
folder, which is where launchd reads login items from, `install` prints a
note. Run as root over another account's home folder
(`sudo` keeps `HOME` on macOS), `bite daemon install`, `bite daemon
uninstall` and `bite setup` refuse before writing anything.

The indexer's first crawl starts as soon as it is registered, right
after `bite setup` or `bite daemon install`, from launchd. When the
`bite` it runs has Full Disk Access, the crawl reads Mail's own files and
needs no Mail permission. Otherwise it asks Mail, and never raises a
prompt itself: if the indexer may not control Mail yet either, the crawl
stops as `blocked`, `bite doctor` names why, and `bite doctor --fix` has
the indexer ask macOS. The agent
keeps no log of its own (launchd drops what the daemon prints): what a
tick did, and what it ran into, is in the heartbeat that
`bite index status` shows under `indexer`.

`bite daemon status` prints one JSON object:

```json
{
  "available": true,
  "installed": true,
  "alive": true,
  "pid": 4242,
  "version": "0.5.0",
  "by_hand": false,
  "state": "running",
  "label": "dev.ktesio.bite.indexer",
  "plist": "/Users/you/Library/LaunchAgents/dev.ktesio.bite.indexer.plist",
  "program": "/Users/you/.cargo/bin/bite"
}
```

`pid` and `version` are those of the daemon that is alive, and `null`
with none. `by_hand` is true when that daemon was run with
`bite daemon run` rather than started by launchd; with an agent
registered launchd's own copy then gives way to it every few seconds, so
`bite doctor` counts it as a problem: stop it, or run
`bite daemon uninstall`. `program` is the absolute path of the `bite`
the registered agent runs, read from its plist, and `null` with no agent
registered or a plist that cannot be read: it is the program to add
under Full Disk Access for Messages, since the crawl worker runs under
it. `bite index status` does not repeat it, as nothing it prints names a
local path. `state` is one of:

| State | Meaning |
|---|---|
| `running` | registered, and its daemon is alive |
| `starting` | registered within the last 30 seconds, no daemon seen yet |
| `not_running` | registered, and no daemon is alive: `launchctl print gui/$(id -u)/dev.ktesio.bite.indexer` says why; then `bite daemon uninstall` and `bite daemon install` |
| `not_installed` | no agent is registered |
| `unavailable` | this platform has no launchd; `install` and `uninstall` exit 1 |

`bite doctor` shows the same state as one line and counts only
`not_running`, and `running` with `by_hand` true, as problems.
`bite daemon uninstall` stops the indexer and removes the plist. With no agent registered, an MCP server goes back
to starting crawls itself.

## Reading `bite index status`

`bite index status` (the `index_status` tool for an agent) prints one JSON
object that says what is happening now and what is missing, so nobody has
to guess whether the index is idle, stuck or finished. The full shape is
in [protocol.md](protocol.md#index_status-shape). To read it:

- **`crawl`** is the present: a crawl that is alive, with its state and
  progress, or `{"alive": false, "state": "idle"}`. What an earlier crawl
  left behind is **`last_crawl`**, with its age: a crawl that died days ago
  and left `waiting_mail` is history, not a crawl that is waiting.
- **`coverage`** lists each source, Mail, Calendar, Reminders, Contacts,
  Notes and Messages, with its row count, whether it is `synced` and, when
  it is not, one `reason`: `needs_permission`, `never_crawled`,
  `waiting_mail`, `crawl_failed`, `timeout`, `stale`, `backfill_pending`
  (Mail is caught up to now and the indexer is still working back to the
  365-day horizon by itself) and the others the protocol page lists. Mail
  also shows its newest and oldest indexed time against the horizon, how
  far the backfill has got (`backfill_edge_ms`) and the age of its
  watermark. `coverage.complete` is true only when every source is synced,
  the backfill has reached the horizon and the Mail watermark is no older
  than 15 minutes; it stays true while the next delta crawl runs, and turns
  false only when a pass has been missed for an hour. A source you left
  out (`index-exclude`) reads `excluded` and does not count.
  `coverage.mail.backfill_gaps` counts the older windows of Mail the
  backfill had to cross because a mailbox could not be read three crawls
  in a row; that mail is not indexed, `last_errors` says which mailbox,
  and the hint says so while there are any. Gaps do not keep the index
  from being complete.
- A **blocked** crawl is waiting for you, not failing: `crawl` or
  `last_crawl` reads `blocked` with a `reason` and the `probe` that
  found it: `needs_permission` (macOS has not let bite control Mail, or
  never asked) or `mail_not_running` (bite never opens Mail; open it).
  The crawl worker stops after that one check instead of retrying for a
  day, and the indexer checks again by itself: every 2 minutes while Mail
  is closed, every 5 while a permission is missing. Neither the indexer
  nor its worker ever shows a permission dialog. For a permission, run
  `bite doctor --fix`: it opens the Settings pane and has launchd run
  `bite daemon probe` as the indexer, the one command that may ask, so the
  grant lands on the program that crawls and not on your terminal. Answer
  the dialog and the next check carries on; `bite doctor` exits 2 until
  then. Full Disk Access cannot be asked for at all: it is added by hand
  in Settings.
- **Messages are read as they arrive, not kept in step.** After the first
  pass the Messages mirror reads only what is new (by ROWID, and by date).
  A message deleted or unsent in Messages after it was indexed stays in
  the index until `bite index forget --app messages` or a full rebuild
  from an empty index (`bite index wipe --yes`, then `bite index rebuild
  --full`); edits are not re-read. `bite index forget` also keeps later
  crawls from reading Messages again until `bite index unforget --app
  messages --yes`.
- **`indexer`** says whether the indexer is installed and its daemon
  alive, what it is doing (`idle`, `running`, `blocked` or `backoff`; with
  no daemon, the login item's own word) and, under `next`, what it does
  from here and when: `crawl` at a time, `watch` a crawl that is alive,
  or `wait` for a person.
- **`hint`** names the first thing a person can fix, with the command,
  and is absent when nothing is left to fix: `bite daemon install`,
  `bite doctor --fix` for a permission, `bite index rebuild --full` for a
  failed crawl. With the index complete and current there is no `hint`.
