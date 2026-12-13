# Setup — from `cargo install` to a working agent in five minutes

This is the end-to-end first-time walkthrough: install, `bite setup`,
permission prompts, connecting your agent CLI, and the first real call.
It complements [permissions.md](permissions.md) (the TCC reference — every
prompt and how to recover) rather than repeating it.

## What you need

- macOS 13+ (Ventura or newer)
- Xcode Command Line Tools — `xcode-select --install`. bite ships as
  source: the install compiles two small Swift binaries (the native helper
  and the Mail crawl worker) next to the Rust control plane.
- An agent CLI (optional for the CLI verbs, required for MCP):
  Claude Code, ZCode, Codex, OpenCode, Cursor, VS Code or Gemini CLI.

## Step 1 — install

```bash
cargo install bite-mcp
```

If `cargo` is not installed yet, install Rust first
(`https://rustup.rs`), then re-run. bite lands on `$CARGO_HOME/bin` —
make sure that directory is on your `PATH` (`bite --version` should
print).

Upgrading an install: after `cargo install bite-mcp`, run
`bite install-helper --force` (a running indexer does it itself); otherwise
the old helper stays.

Claude Code / ZCode users can alternatively start from the plugin
marketplace (`/plugin marketplace add ktesio/bite-mcp`) — but that path
still needs `bite` on `PATH` first, so the install above happens either
way.

## Step 2 — `bite setup`

```bash
bite setup
```

One command, five stages, in order:

1. **Data dir hardening** (silent) — `~/Library/Application Support/bite`
   and its contents are enforced to 0700/0600, including on upgrades of
   older installs. The same enforcement also runs at every CLI/MCP startup,
   so a data dir first materialized by a crawl (before `bite setup` ever
   ran) is tightened automatically. Nothing is sent anywhere; bite is
   local-only.
2. **Native helper install** — compiles (first run) or refreshes
   `bite-helper` at a stable path under the data dir. The stable path is
   deliberate: macOS ties permission grants to the binary's path, so a
   helper that moves would re-prompt for everything. If this stage fails,
   the rendered error names its real fix (most often installing the Xcode
   Command Line Tools via `xcode-select --install`, then re-running).
3. **Indexer login item** — registers `bite daemon run` as a per-user
   launchd agent (`~/Library/LaunchAgents/dev.ktesio.bite.indexer.plist`),
   so the index stays current with no client open and comes back after
   logout, login and a crash. It runs the `bite` that setup ran, by its
   absolute path, and only when that file, and every folder on the way
   to it, is root's or yours and not writable by others: a login item
   runs at every login, so it must not live where another account could
   replace it. This is the one thing `bite setup` registers at the OS
   level, and nothing is registered before it runs. Running setup again
   changes no file and asks launchd for nothing it does not already
   hold. The indexer's first crawl starts at once. When the indexer's
   `bite` has Full Disk Access it reads Mail's own files and needs no Mail
   permission. Otherwise it asks Mail, and never raises a prompt itself:
   if the indexer may not control Mail yet, the crawl stops as `blocked`,
   `bite doctor` names why, and `bite doctor --fix` has the indexer ask
   macOS (see Step 3). If the registration is refused
   (launchd said no, the `bite` is in a folder others can write, or this
   ran with `sudo`), the rendered error says which and setup exits 2; on
   a platform without launchd this stage is a note.
4. **`bite doctor`** — a prompt-free environment check: macOS version,
   helper presence and capabilities, per-app permission status, and the
   indexer. It is read-only and never triggers prompts (that is what
   `--probe` is for: it live-tests Apple Events and can raise prompts, so
   it warns first; see [permissions.md](permissions.md)). Add `--json`
   for the same report as one compact machine-readable object (exit codes
   unchanged: 0 clean, 2 problems). A denied crawler Mail probe counts as
   a problem (exit 2) only when no indexer is registered (with one, the
   crawls run as the indexer, and a blocked crawl is what counts); so
   does an indexer that is registered with no daemon running, and a crawl
   left `blocked`; an indexer that is not installed is a warning (○)
   that names `bite daemon install`, and the missing Swift toolchain
   shows as a warning (○) too — neither ever counts.
5. **Agent clients** — for every agent CLI it detects (by config file or
   binary on `PATH`), bite asks once:

   ```
   register MCP server in Claude Code? [Y/n]
   ```

   Answer Enter/Y to write the config, `n` to skip that client. Detection
   means "this CLI exists on the machine" — bite never guesses about
   clients you don't have. No agent CLIs at all? It says so and moves on;
   re-run `bite setup` after installing one.

Flags: `--all-clients` (or `--yes`) registers every detected client without
asking — for headless use. The only prompt in the whole run is the per-client
registration question; pressing Enter accepts. Closed stdin (EOF) counts as
`n` for every prompt — a scripted run that wants registrations passes
`--yes` (piped answers like `printf 'y\n'` still work).

The run ends with the marketplace commands for Claude Code / ZCode and
the next-steps list. Exit code 0 = all good; 2 = some client configs
were left untouched (see "When setup reports leftovers" below), or the
indexer's login item could not be registered.

### What exactly gets written

A single MCP server entry named `bite`, per client's own documented
format — nothing else in the file is touched:

| Client | File | Shape |
|---|---|---|
| Claude Code | `~/.claude.json` (or `$CLAUDE_CONFIG_DIR/.claude.json`) | `"mcpServers": { "bite": … }` |
| ZCode | `~/.zcode/settings.json`, else `~/.zcode/config.json` | `"mcpServers"` |
| Codex CLI | `~/.codex/config.toml` (or `$CODEX_HOME/config.toml`) | `[mcp_servers.bite]` table |
| OpenCode | `~/.config/opencode/opencode.json[c]` | `"mcp": { "bite": … }` |
| Cursor | `~/.cursor/mcp.json` | `"mcpServers"` |
| VS Code | `~/Library/Application Support/Code/User/mcp.json` | `"servers"` with `"type": "stdio"` |
| Gemini CLI | `~/.gemini/settings.json` | `"mcpServers"` |

All entries are the same server: `bite mcp` over stdio. The registered
command is the resolved absolute `bite` path (installed copies), so
GUI-launched clients can start it without `~/.cargo/bin` on their PATH;
builds straight from a dev checkout register the bare `bite` instead —
build-tree binaries vanish on the next `cargo clean`.

The indexer's login item is the other thing setup writes: one file,
`~/Library/LaunchAgents/dev.ktesio.bite.indexer.plist`, owned by you and
mode `0600`. It names the `bite` that setup ran by its absolute path
with `daemon run` as its arguments, and asks launchd to start it at
login and keep it running. That `bite` has to be one only you or root
can change: setup refuses one in a shared or world-writable folder, and
says so. launchd is asked to register it through `/bin/launchctl`, never
a binary looked up on `PATH`. `bite daemon uninstall` boots the agent
out and removes the file; `bite daemon status` shows whether it is
installed and running. The agent keeps no log of its own: what a tick
did, and what it ran into, is in the heartbeat that `bite index status`
shows. See
[configuration.md](configuration.md#the-indexer-as-a-login-item).

A `bite` built in a checkout (`target/debug/bite`) can be registered
too, and setup then prints a note: every `cargo build` replaces that
file, which restarts the indexer, and `cargo clean` leaves it with
nothing to run.

The stdio transport itself is bounded: a single request line is capped
at 16 MiB, newline included. A larger line is never parsed — the server
answers with a `-32600` invalid-request JSON-RPC error carrying a null
id (the id sits inside the rejected bytes, so it cannot be echoed) and
keeps serving; the next well-formed line on the same stream parses
normally. The cap is orders of magnitude above any legitimate bite
request (the largest arguments are mail and note bodies); it exists
so a runaway client cannot buffer unbounded memory into the
long-lived server. Two older loop behaviors also apply: blank lines
are skipped, and a line that is not valid UTF-8 ends the session.

The writing itself is defensive by design:

- **Atomic.** The new config is written to a temp file in the same
  directory, fsynced, then renamed over the target — an interrupted
  setup can never leave a truncated or zero-byte config behind.
- **Never clobbers what it can't parse.** A config that fails to parse
  (strict JSON with comments in it, trailing commas, hand edits) is left
  untouched and reported — bite would rather do nothing than destroy
  your file.
- **Backups.** Before first modifying a non-empty config, bite saves
  `<name>.bite-bak` from the original bytes. The first backup is never
  overwritten.
- **Symlinks are refused.** Dotfile-manager-managed configs (stow,
  chezmoi) are skipped with a note to merge the entry manually — rename
  would silently sever the link.
- **Permissions never widen.** Replacements keep the file's existing
  mode; new files are 0600.
- **Comments survive.** OpenCode's JSONC is edited with a
  comment-preserving parser; formatting and comments outside the
  inserted key come out unchanged.
- **Idempotent.** Running setup twice yields identical bytes.

### When setup reports leftovers

If a client config could not be written safely, setup prints a summary
on stderr and exits 2 — every other client was still handled. Fix the
reported file (usually: resolve the syntax error bite names) and re-run
`bite setup`. Two other notes you might see:

- **legacy scar note** — files left behind by pre-0.3.1 writers are
  reported with a hint but never deleted by bite.
- **"no agent CLIs detected"** — nothing to configure yet; the CLI verbs
  (`bite reminders lists`, …) work without any client config.

## Step 3 — permission prompts (once)

The first real call per app family raises macOS's own prompt once:

- **Calendar / Reminders / Contacts** — "bite-helper would like access…",
  attributed to the helper's stable path (granted once, stays granted).
- **Mail / Notes / Messages** — "'Terminal' wants to control Mail" (or
  your agent CLI's name), attributed to the parent app of the process
  chain.
- **Mail indexing** — the crawl worker is a separate binary with its own
  TCC identity, and it never shows a dialog by itself: once the indexer
  is registered its first crawl starts right after `bite setup`. With
  Full Disk Access for the indexer's `bite` it reads Mail's own files and
  needs no Mail access (see Fast Mail reads below); without that and
  without Mail access it stops as blocked. `bite doctor` then names the
  blocked crawl; `bite doctor --fix` opens the Automation pane and has
  launchd run `bite daemon probe` as the indexer, so the "wants to
  control Mail" dialog asks for the indexer's program. Approve it once;
  the indexer resumes within minutes. A plain `bite doctor` checks the
  terminal's own Mail access, not the indexer's.
- **Notes and Messages indexing** — the same indexer copies your notes
  and your message history into the local index, so search finds them
  without a live call. Notes asks for the same Automation dialog as Mail
  (`bite doctor --fix` raises it as the indexer; a closed Notes reads
  `app_not_running`, and bite never opens it). Messages history is read
  from `~/Library/Messages/chat.db`, which only a program with **Full
  Disk Access** can open: macOS cannot ask for it, so add the `bite` that
  `bite daemon status` names under `program` (the crawl worker runs under
  it) in System Settings > Privacy & Security > Full Disk Access; `bite doctor --fix` opens that pane and
  `bite index status` says `full_disk_access` until it is added.
- **Fast Mail reads (optional)** — the same **Full Disk Access** grant
  also lets bite read Mail's own database and message files instead of
  asking Mail: the indexer's Mail pass takes seconds (bodies included, Mail
  closed), and `mail_accounts`, `mail_mailboxes_list`, `mail_messages_search`
  and `mail_message_get` answer in milliseconds. Two programs read Mail's
  files, so two grants matter: the `bite` that `bite daemon status` names
  (the indexer), and the agent app that runs `bite mcp` (Claude, a terminal,
  an editor) for tool calls. Nothing breaks without them: every call falls
  back to Apple Events and its reply says why (`disk_fallback`), and
  `bite index status` shows `coverage.mail.source`. `bite doctor` has a
  `mail disk reads` line (`mail_disk`: `ready`, `no_access`, `not_found` or
  `unknown_schema`). `BITE_MAIL_DISK=0` turns the disk path off only for
  the processes that have it in their environment (a `bite` command, a
  `bite mcp` server started with it, and the crawls that server starts).
  The indexer runs under launchd, which does not pass on your shell's
  environment, so the variable does not reach it: to stop the indexer's
  disk reads, remove Full Disk Access from the `bite` that `bite daemon
  status` names under `program`.

Approve the first four from a real terminal when they appear (prompts
raised from deep inside an agent session can be awkward to attribute —
running the first call yourself avoids the confusion). The full prompt
matrix, including Messages history's Full Disk Access requirement, is in
[permissions.md](permissions.md).

Denied something later or never saw a prompt? `bite doctor --fix` opens
the matching System Settings pane for anything denied.

## Step 4 — restart the agent CLI

Agent CLIs read their MCP config at startup. After setup writes an
entry, **restart the CLI** (or reload the window in VS Code) before
expecting `bite` tools to appear. `bite doctor` shows a per-client line
(`✓` configured, `○` detected but not configured, blank = not found) to
confirm what each CLI will pick up.

## Step 5 — first call

Verify the whole chain from your terminal first — this raises the
permission prompts in your own context, not the agent's:

```bash
bite reminders lists
bite calendar availability --from "today 9am" --to "today 6pm"
bite mail search --mailbox INBOX --unread --limit 10
```

Then ask your agent. In Claude Code / ZCode the tools are namespaced
under the `bite` MCP server; elsewhere the 46 tools
(`calendar_events_search`, `mail_send`, `notes_create`, `messages_send`,
`contacts_search`, …) appear in the client's normal tool list. Mail searches
stay fast because the indexer builds the index in the background on its own,
from the moment setup registered it — see the README's Performance section.

## Uninstall / clean slate

- Remove bite from an agent CLI: delete the `bite` entry from the file
  listed in the table above (or your dotfiles repo if you manage configs
  that way — bite refuses to write through symlinks, so it never edited
  the link itself).
- Stop the indexer and remove its login item: `bite daemon uninstall`.
  Do this before deleting the data dir, or launchd starts the daemon
  again and it recreates the dir.
- Remove the binary: `cargo uninstall bite-mcp`.
- Remove all local data (index, helper, config): delete
  `~/Library/Application Support/bite`. Nothing else on the system
  references it once the login item is gone; macOS permission grants for
  the helper's old path become inert when the binary is gone.

## Quick troubleshooting

| Symptom | First move |
|---|---|
| `bite: command not found` after install | `$CARGO_HOME/bin` not on `PATH` |
| helper install fails in setup | read the rendered error's fix (usually `xcode-select --install`), retry `bite setup` |
| the indexer's login item is not registered in setup | read the rendered error's fix; `launchctl print gui/$(id -u)/dev.ktesio.bite.indexer` says what launchd holds; retry `bite daemon install` |
| `bite doctor` shows the indexer as not running | `launchctl print gui/$(id -u)/dev.ktesio.bite.indexer` says why; then `bite daemon uninstall` and `bite daemon install` |
| install refuses a `swift` on `PATH` | intentional: the PATH entry is writable or foreign — use the stock toolchain (`xcode-select`) |
| agent doesn't list bite tools | restart the CLI; then `bite doctor` (client lines) |
| setup exit 2 | read stderr: either a client config it left untouched (fix the syntax it names), or the indexer's login item it could not register (the error names which) — then re-run |
| permission denied on a call | `bite doctor --fix`; details in [permissions.md](permissions.md) |
| Mail tools work but indexing fails (`bite doctor` exits 2 on a blocked crawl) | the indexer's Mail access: `bite doctor --fix` has launchd run the probe as the indexer: answer the dialog for Mail, and those for any of Calendar, Reminders and Contacts not yet decided; for `mail_not_running`, open Mail. See the macOS 27+ section of [permissions.md](permissions.md) |
