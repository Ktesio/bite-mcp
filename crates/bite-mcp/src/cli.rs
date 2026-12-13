//! clap CLI: every bridge tool has a mirrored verb; params funnel into
//! `bite_core::ops` exactly like MCP `tools/call` does.

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "bite",
    version,
    about = "Native Apple apps (Calendar, Reminders, Mail, Notes, Contacts, Messages) for humans and AI agents",
    long_about = "bite: a Rust control plane over a native Swift helper (EventKit + ScriptingBridge).\nRun `bite mcp` as an MCP stdio server, or use the verbs directly."
)]
pub struct Cli {
    /// Emit compact machine-readable JSON (pretty JSON is the default output)
    #[arg(long, global = true)]
    pub json: bool,

    /// Accept slow live Apple Events queries even while Mail indexing runs
    #[arg(long, global = true)]
    pub force_live: bool,

    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Run the MCP stdio server (this is what agent CLIs launch)
    Mcp,
    /// Interactive onboarding: helper, indexer login item, permissions, agent CLIs
    Setup {
        /// Configure every detected client without asking
        #[arg(long)]
        all_clients: bool,
        /// Non-interactive: never prompt
        #[arg(long)]
        yes: bool,
    },
    /// Check environment, helper and per-app permissions (prompt-free by default)
    Doctor {
        /// Open System Settings panes for denied permissions
        #[arg(long)]
        fix: bool,
        /// Live-probe Mail/Notes/Messages Apple Events (triggers TCC prompts)
        #[arg(long)]
        probe: bool,
        /// Print the shape of Mail's own database to share: table and column
        /// names, row counts and timings, no mail
        #[arg(long, conflicts_with_all = ["fix", "probe"])]
        mail_disk: bool,
    },
    /// Install/refresh the native helper at its stable path (TCC-friendly)
    InstallHelper {
        #[arg(long)]
        force: bool,
    },
    /// Bridge diagnostics
    Helper {
        #[command(subcommand)]
        cmd: HelperCmd,
    },
    /// Read/write bite config
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },

    // ── Calendar ──
    /// List calendars, search, create, update and delete events, check free/busy
    Calendar {
        #[command(subcommand)]
        cmd: CalendarCmd,
    },
    // ── Reminders ──
    /// List reminder lists, search, create, update/complete and delete reminders
    Reminders {
        #[command(subcommand)]
        cmd: RemindersCmd,
    },
    // ── Mail ──
    /// Search, read, send, reply, forward, move, mark and delete mail
    Mail {
        #[command(subcommand)]
        cmd: MailCmd,
    },
    // ── Notes ──
    /// List folders, search, create, update/append and delete notes
    Notes {
        #[command(subcommand)]
        cmd: NotesCmd,
    },
    // ── Contacts ──
    /// Search, create, update and delete contacts, list groups
    Contacts {
        #[command(subcommand)]
        cmd: ContactsCmd,
    },
    // ── Messages ──
    /// Send messages, list recent chats, read chat history
    Messages {
        #[command(subcommand)]
        cmd: MessagesCmd,
    },
    // ── Entity index ──
    /// Local search index: rebuild, status, cancel, forget, unforget, wipe
    Index {
        #[command(subcommand)]
        cmd: IndexCmd,
    },
    // ── Resident indexer ──
    /// Keep the index current with no client open: run it, or install it at login
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    // ── Unified cross-app search ──
    /// Cross-app full-text search from the local index (no Apple Events)
    Search {
        query: String,
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        limit: Option<i64>,
    },
    // ── Bulk Mail ops ──
    /// Mark, move or delete mail in bulk by mailbox and filter (asks for --yes)
    MailBulk {
        #[command(subcommand)]
        cmd: MailBulkCmd,
    },
}

#[derive(Subcommand, Debug)]
pub enum MailBulkCmd {
    /// Mark messages (whole mailbox or filtered)
    Mark {
        #[arg(long, default_value = "INBOX")]
        mailbox: String,
        #[arg(long)]
        read: Option<bool>,
        #[arg(long)]
        flagged: Option<bool>,
        #[arg(long)]
        junk: Option<bool>,
        #[arg(long)]
        unread: bool,
        #[arg(long)]
        older_than_days: Option<i64>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Move messages (whole mailbox or filtered)
    Move {
        #[arg(long, default_value = "INBOX")]
        mailbox: String,
        #[arg(long)]
        to_mailbox: String,
        #[arg(long)]
        unread: bool,
        #[arg(long)]
        older_than_days: Option<i64>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Delete messages — Mail moves them to Trash (recoverable)
    Delete {
        #[arg(long, default_value = "INBOX")]
        mailbox: String,
        #[arg(long)]
        unread: bool,
        #[arg(long)]
        older_than_days: Option<i64>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum IndexCmd {
    /// Rebuild/refresh the entity index (30-day window + background backfill;
    /// delta window since the last completed crawl when fresh — --full replays
    /// the whole 365-day schedule; --no-body stores mail metadata only, and is
    /// remembered for every later pass until --with-body)
    Rebuild {
        #[arg(long)]
        window_days: Option<i64>,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long)]
        full: bool,
        /// Leave Mail bodies out of the index from now on, every later pass
        /// included (a running crawl is stopped and started again)
        #[arg(long, conflicts_with = "with_body")]
        no_body: bool,
        /// Store Mail bodies again: forget an earlier --no-body (a later
        /// pass reads the body of a message that changes; --full reads all)
        #[arg(long)]
        with_body: bool,
    },
    /// What the index holds and what is missing: the crawl now, coverage per
    /// source, the indexer and what to do next, as JSON
    Status,
    /// Cancel a running crawl
    Cancel,
    /// Purge indexed rows scoped by --app and/or --container (local index
    /// only; Apple data is never touched). Without --yes prints a
    /// would_delete preview. The scope is recorded, so later crawls skip it
    /// — full ones included; `bite index unforget` lifts that for one scope.
    Forget {
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        container: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Lift the purge record of ONE scope so a full crawl can import it
    /// again (--app/--container must match a recorded scope exactly;
    /// `bite index status` lists them). Without --yes prints a preview.
    /// CLI only: no MCP tool lifts a single scope. The confirm-gated
    /// `index_wipe`, which is MCP-callable too, drops every purge record
    /// along with the whole index.
    Unforget {
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        container: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Destroy the entity index (requires --yes)
    Wipe {
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum DaemonCmd {
    /// Tick until asked to stop: start a crawl when one is due, ingest
    /// staged batches, write a heartbeat. Exits cleanly on SIGTERM/SIGINT
    Run {
        /// Run one tick, print its heartbeat and exit
        #[arg(long)]
        once: bool,
        /// Seconds between ticks, at least 1
        #[arg(long, default_value_t = crate::daemon::TICK_MS / 1000)]
        interval_secs: u64,
    },
    /// Install the indexer as a login item that launchd starts and keeps running
    Install,
    /// Remove the login item and stop the indexer it ran
    Uninstall,
    /// Whether the indexer is installed and running, as JSON
    Status,
    /// Ask macOS whether bite may control Mail, Calendar, Reminders and Contacts
    ///
    /// The one command that may show those dialogs; Calendar, Reminders and
    /// Contacts are asked for only when not yet decided. Prints the verdict
    /// as JSON; a Mail grant lifts a blocked crawl at the indexer's next
    /// tick. Exit 0 when Mail is granted, 2 when not. `bite doctor --fix`
    /// has launchd run it as the indexer
    Probe,
}

#[derive(Subcommand, Debug)]
pub enum HelperCmd {
    /// Ping the helper (spawns it if needed)
    Ping,
    /// Helper + protocol version
    Version,
    /// Raw bridge call: bite helper raw <method> '<json-params>'
    Raw {
        method: String,
        /// JSON object of params
        #[arg(default_value = "{}")]
        params: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Print the config file path
    Path,
    /// Print the current config
    Get,
    /// Set config values, e.g. bite config set default-calendar Home
    Set { key: String, value: String },
}

#[derive(Subcommand, Debug)]
pub enum CalendarCmd {
    /// List calendars
    ListCalendars,
    /// Search events; dates accept ISO or "tomorrow 3pm" style
    SearchEvents {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        calendar_ids: Vec<String>,
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Get one event
    GetEvent { id: String },
    /// Create an event
    CreateEvent {
        #[arg(long)]
        title: String,
        #[arg(long)]
        start: String,
        #[arg(long)]
        end: Option<String>,
        #[arg(long)]
        duration_minutes: Option<i64>,
        #[arg(long)]
        all_day: bool,
        #[arg(long)]
        calendar_id: Option<String>,
        #[arg(long)]
        location: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        alarms_minutes: Vec<String>,
    },
    /// Update an event
    UpdateEvent {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        start: Option<String>,
        #[arg(long)]
        end: Option<String>,
        #[arg(long)]
        location: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        calendar_id: Option<String>,
    },
    /// Delete an event (asks for --yes)
    DeleteEvent {
        id: String,
        #[arg(long)]
        yes: bool,
    },
    /// Free/busy for a window
    Availability {
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum RemindersCmd {
    /// List reminder lists
    Lists,
    /// Search reminders
    Search {
        #[arg(long)]
        list: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        completed: Option<bool>,
        #[arg(long)]
        due_within_days: Option<i64>,
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Create a reminder
    Create {
        title: String,
        #[arg(long)]
        list: Option<String>,
        #[arg(long)]
        due: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        #[arg(long)]
        priority: Option<i64>,
        #[arg(long)]
        alarm_time: Option<String>,
    },
    /// Update a reminder
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        due: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        completed: Option<bool>,
        #[arg(long)]
        list: Option<String>,
    },
    /// Delete a reminder (asks for --yes)
    Delete {
        id: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum MailCmd {
    /// List mail accounts
    Accounts,
    /// List mailboxes
    Mailboxes {
        #[arg(long)]
        account: Option<String>,
    },
    /// Search messages (newest first)
    Search {
        #[arg(long, default_value = "INBOX")]
        mailbox: String,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        unread: Option<bool>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        flagged: Option<bool>,
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        until: Option<String>,
        #[arg(long)]
        limit: Option<i64>,
        #[arg(long)]
        max_scan: Option<i64>,
    },
    /// Get a full message
    Get {
        id: String,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long)]
        account: Option<String>,
    },
    /// Send an email (markdown body by default)
    Send {
        #[arg(long)]
        to: Vec<String>,
        #[arg(long)]
        cc: Vec<String>,
        #[arg(long)]
        bcc: Vec<String>,
        #[arg(long)]
        subject: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        html: bool,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        attachments: Vec<String>,
    },
    /// Reply to a message
    Reply {
        id: String,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        reply_all: bool,
        #[arg(long)]
        body: Option<String>,
    },
    /// Forward a message
    Forward {
        id: String,
        #[arg(long)]
        to: Vec<String>,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long)]
        body: Option<String>,
    },
    /// Move a message (asks for --yes)
    Move {
        id: String,
        #[arg(long)]
        to_mailbox: String,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Mark read/flagged/junk
    Mark {
        id: String,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        read: Option<bool>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        flagged: Option<bool>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        junk: Option<bool>,
    },
    /// Delete a message (asks for --yes)
    Delete {
        id: String,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Save an attachment
    SaveAttachment {
        id: String,
        #[arg(long)]
        mailbox: Option<String>,
        #[arg(long)]
        index: Option<i64>,
        #[arg(long)]
        dir: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum NotesCmd {
    /// List folders
    Folders,
    /// Search notes
    Search {
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        folder: Option<String>,
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Get a note (HTML + markdown)
    Get { id: String },
    /// Create a note (markdown body)
    Create {
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        folder: Option<String>,
    },
    /// Update a note
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        append: bool,
        #[arg(long)]
        folder: Option<String>,
    },
    /// Delete a note (asks for --yes)
    Delete {
        id: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ContactsCmd {
    /// Search contacts
    Search {
        query: String,
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Get a contact
    Get { id: String },
    /// Create a contact
    Create {
        #[arg(long)]
        first: Option<String>,
        #[arg(long)]
        last: Option<String>,
        #[arg(long)]
        org: Option<String>,
        #[arg(long)]
        note: Option<String>,
        /// repeatable: --email work=a@b.c
        #[arg(long = "email")]
        emails: Vec<String>,
        /// repeatable: --phone mobile=+1555…
        #[arg(long = "phone")]
        phones: Vec<String>,
    },
    /// Update a contact
    Update {
        id: String,
        #[arg(long)]
        first: Option<String>,
        #[arg(long)]
        last: Option<String>,
        #[arg(long)]
        org: Option<String>,
    },
    /// Delete a contact (asks for --yes)
    Delete {
        id: String,
        #[arg(long)]
        yes: bool,
    },
    /// List groups
    Groups,
}

#[derive(Subcommand, Debug)]
pub enum MessagesCmd {
    /// Send a message (recipient must exist in Messages)
    Send { to: String, text: String },
    /// Recent chats
    Chats {
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Chat history
    History {
        chat_id: String,
        #[arg(long)]
        limit: Option<i64>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// `bite --help` is shown as an unedited product screen (ktesio.dev and
    /// ktesio.com capture it), so a verb without a description is a visible
    /// regression. Nested verbs are covered too, and clap's own consistency
    /// checks run over the whole tree first.
    #[test]
    fn every_subcommand_has_an_about() {
        let cmd = Cli::command();
        cmd.clone().debug_assert();

        fn collect_missing(cmd: &clap::Command, prefix: &str, missing: &mut Vec<String>) {
            for sub in cmd.get_subcommands() {
                let path = format!("{prefix}{}", sub.get_name());
                if sub.get_about().is_none() {
                    missing.push(path.clone());
                }
                collect_missing(sub, &format!("{path} "), missing);
            }
        }

        let mut missing = Vec::new();
        collect_missing(&cmd, "", &mut missing);
        assert!(
            missing.is_empty(),
            "subcommands without an about (blank rows in `--help`): {missing:?}"
        );
    }
}
