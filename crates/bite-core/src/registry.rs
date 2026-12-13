//! Registry of every tool: one static table drives the MCP `tools/list`
//! schemas, `tools/call` dispatch, and the CLI verbs.

use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    Str,
    Int,
    Bool,
    Date,
    StrArray,
    Obj,
}

#[derive(Debug, Clone)]
pub struct ParamSpec {
    pub name: &'static str,
    pub kind: ParamKind,
    pub required: bool,
    pub desc: &'static str,
}

impl ParamSpec {
    const fn new(name: &'static str, kind: ParamKind, required: bool, desc: &'static str) -> Self {
        Self {
            name,
            kind,
            required,
            desc,
        }
    }
    pub const fn req(name: &'static str, kind: ParamKind, desc: &'static str) -> Self {
        Self::new(name, kind, true, desc)
    }
    pub const fn opt(name: &'static str, kind: ParamKind, desc: &'static str) -> Self {
        Self::new(name, kind, false, desc)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum App {
    Calendar,
    Reminders,
    Mail,
    Notes,
    Contacts,
    Messages,
    Index,
}

impl App {
    pub fn as_str(&self) -> &'static str {
        match self {
            App::Calendar => "calendar",
            App::Reminders => "reminders",
            App::Mail => "mail",
            App::Notes => "notes",
            App::Contacts => "contacts",
            App::Messages => "messages",
            App::Index => "index",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Tool {
    /// MCP tool name / canonical id, e.g. `calendar_create_event`.
    pub name: &'static str,
    pub app: App,
    /// Bridge method, e.g. `calendar.event_create`.
    pub method: &'static str,
    pub description: &'static str,
    pub params: &'static [ParamSpec],
    /// Destructive tools require `confirm: true` (the helper returns a preview
    /// otherwise — the agent shows it to the user first).
    pub destructive: bool,
    /// Read-only / idempotent tools may be transparently replayed when the
    /// helper dies mid-call (a replay of a read has no side effects). Tools
    /// that mutate state — send/create/update and the destructive class —
    /// must never be blind-replayed: the first attempt may already have
    /// committed before the helper died, and a replay would double-send or
    /// duplicate. See `replay_safe()`.
    pub replay_safe: bool,
}

const fn t(
    name: &'static str,
    app: App,
    method: &'static str,
    description: &'static str,
    params: &'static [ParamSpec],
) -> Tool {
    Tool {
        name,
        app,
        method,
        description,
        params,
        destructive: false,
        replay_safe: true,
    }
}

/// Destructive tool: helper returns a preview until `confirm: true`.
/// Never replayed across a helper restart.
const fn td(
    name: &'static str,
    app: App,
    method: &'static str,
    description: &'static str,
    params: &'static [ParamSpec],
) -> Tool {
    Tool {
        name,
        app,
        method,
        description,
        params,
        destructive: true,
        replay_safe: false,
    }
}

/// Mutating but non-destructive tool (send/create/update class): no preview
/// gate, but a call that may already have committed is never replayed when
/// the helper dies mid-call — the caller must re-check state and re-issue.
const fn tn(
    name: &'static str,
    app: App,
    method: &'static str,
    description: &'static str,
    params: &'static [ParamSpec],
) -> Tool {
    Tool {
        name,
        app,
        method,
        description,
        params,
        destructive: false,
        replay_safe: false,
    }
}

macro_rules! ps {
    ($($spec:expr),* $(,)?) => { &[$($spec),*] };
}

pub static TOOLS: &[Tool] = &[
    // ─── Calendar ───────────────────────────────────────────────────────────
    t("calendar_list_calendars", App::Calendar, "calendar.list_calendars",
        "List the user's calendars (id, title, source, writable). Use ids for calendar-scoped queries.", &[]),
    t("calendar_events_search", App::Calendar, "calendar.events_search",
        "Search calendar events in a time window (default: past 7 days to +14 days), optionally filtered by calendars or text.",
        ps![
            ParamSpec::opt("from", ParamKind::Date, "window start, ISO 8601"),
            ParamSpec::opt("to", ParamKind::Date, "window end, ISO 8601"),
            ParamSpec::opt("calendar_ids", ParamKind::StrArray, "restrict to these calendar ids"),
            ParamSpec::opt("text", ParamKind::Str, "match title/notes/location substring"),
            ParamSpec::opt("limit", ParamKind::Int, "max events returned (default 50)"),
        ]),
    t("calendar_event_get", App::Calendar, "calendar.event_get",
        "Fetch one event by id.",
        ps![ParamSpec::req("id", ParamKind::Str, "event id from a search result")]),
    tn("calendar_event_create", App::Calendar, "calendar.event_create",
        "Create a calendar event. Recurrence, relative and absolute alarms supported. Attendee invites are not supported yet (ROADMAP).",
        ps![
            ParamSpec::req("title", ParamKind::Str, "event title"),
            ParamSpec::req("start", ParamKind::Date, "start, ISO 8601 with offset"),
            ParamSpec::opt("end", ParamKind::Date, "end; default start+1h"),
            ParamSpec::opt("duration_minutes", ParamKind::Int, "alternative to end"),
            ParamSpec::opt("all_day", ParamKind::Bool, "all-day event"),
            ParamSpec::opt("calendar_id", ParamKind::Str, "target calendar id; default first writable"),
            ParamSpec::opt("location", ParamKind::Str, "location"),
            ParamSpec::opt("notes", ParamKind::Str, "notes (markdown ok)"),
            ParamSpec::opt("url", ParamKind::Str, "url"),
            ParamSpec::opt("alarms_minutes", ParamKind::StrArray, "minutes before start for alerts, e.g. [\"10\",\"60\"]"),
            ParamSpec::opt("alarm_times", ParamKind::StrArray, "absolute alarm datetimes, ISO 8601"),
            ParamSpec::opt("recurrence", ParamKind::Obj, r#"{"freq":"daily|weekly|monthly|yearly","interval":N,"count":N or "until":"ISO"}"#),
        ]),
    tn("calendar_event_update", App::Calendar, "calendar.event_update",
        "Update event fields (reschedule by passing start/end, move calendar by calendar_id). Single-occurrence edit for recurring events.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "event id"),
            ParamSpec::opt("title", ParamKind::Str, "new title"),
            ParamSpec::opt("start", ParamKind::Date, "new start"),
            ParamSpec::opt("end", ParamKind::Date, "new end"),
            ParamSpec::opt("all_day", ParamKind::Bool, "all-day flag"),
            ParamSpec::opt("location", ParamKind::Str, "location"),
            ParamSpec::opt("notes", ParamKind::Str, "notes"),
            ParamSpec::opt("url", ParamKind::Str, "url"),
            ParamSpec::opt("calendar_id", ParamKind::Str, "move to this calendar"),
            ParamSpec::opt("alarms_minutes", ParamKind::StrArray, "replace relative alarms"),
            ParamSpec::opt("alarm_times", ParamKind::StrArray, "replace absolute alarms"),
            ParamSpec::opt("recurrence", ParamKind::Obj, "replace recurrence rule"),
        ]),
    td("calendar_event_delete", App::Calendar, "calendar.event_delete",
        "Delete an event. First call without confirm returns a preview; pass confirm:true to actually delete.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "event id"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to perform the deletion"),
        ]),
    t("calendar_availability", App::Calendar, "calendar.availability",
        "Free/busy between two times: busy intervals (merged) and free gaps. Use before scheduling.",
        ps![
            ParamSpec::req("from", ParamKind::Date, "window start"),
            ParamSpec::req("to", ParamKind::Date, "window end"),
            ParamSpec::opt("calendar_ids", ParamKind::StrArray, "restrict to these calendar ids"),
        ]),

    // ─── Reminders ──────────────────────────────────────────────────────────
    t("reminders_list_lists", App::Reminders, "reminders.list_lists",
        "List reminder lists.", &[]),
    t("reminders_search", App::Reminders, "reminders.search",
        "Search reminders; filter by list, text, completion state, or due within N days (sorted by due date).",
        ps![
            ParamSpec::opt("list", ParamKind::Str, "list name"),
            ParamSpec::opt("list_id", ParamKind::Str, "list id"),
            ParamSpec::opt("text", ParamKind::Str, "match title/notes substring"),
            ParamSpec::opt("completed", ParamKind::Bool, "completed state; omit for all"),
            ParamSpec::opt("due_within_days", ParamKind::Int, "only incomplete due within N days"),
            ParamSpec::opt("limit", ParamKind::Int, "max results (default 100)"),
        ]),
    tn("reminders_create", App::Reminders, "reminders.create",
        "Create a reminder with optional due date and absolute time alarm.",
        ps![
            ParamSpec::req("title", ParamKind::Str, "reminder title"),
            ParamSpec::opt("list", ParamKind::Str, "list name; default first list"),
            ParamSpec::opt("list_id", ParamKind::Str, "list id"),
            ParamSpec::opt("notes", ParamKind::Str, "notes"),
            ParamSpec::opt("url", ParamKind::Str, "url"),
            ParamSpec::opt("priority", ParamKind::Int, "1 (high) to 9 (low)"),
            ParamSpec::opt("due", ParamKind::Date, "due datetime or date (due_has_time=false)"),
            ParamSpec::opt("due_has_time", ParamKind::Bool, "default true"),
            ParamSpec::opt("alarm_time", ParamKind::Date, "absolute alarm"),
        ]),
    tn("reminders_update", App::Reminders, "reminders.update",
        "Update a reminder: rename, reschedule, complete/uncomplete, move list, set alarm.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "reminder id"),
            ParamSpec::opt("title", ParamKind::Str, "new title"),
            ParamSpec::opt("notes", ParamKind::Str, "notes"),
            ParamSpec::opt("url", ParamKind::Str, "url"),
            ParamSpec::opt("priority", ParamKind::Int, "1-9"),
            ParamSpec::opt("completed", ParamKind::Bool, "mark complete/incomplete"),
            ParamSpec::opt("due", ParamKind::Date, "due; pass explicit null-ish removal not supported, set new value"),
            ParamSpec::opt("due_has_time", ParamKind::Bool, "default true"),
            ParamSpec::opt("alarm_time", ParamKind::Date, "replace alarm"),
            ParamSpec::opt("list", ParamKind::Str, "move to list by name"),
            ParamSpec::opt("list_id", ParamKind::Str, "move to list by id"),
        ]),
    td("reminders_delete", App::Reminders, "reminders.delete",
        "Delete a reminder. First call without confirm returns a preview.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "reminder id"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to perform the deletion"),
        ]),

    // ─── Mail ───────────────────────────────────────────────────────────────
    t("mail_accounts", App::Mail, "mail.accounts", "List configured mail accounts. Asks Mail's own database first (milliseconds, Mail need not run): the reply then carries `source: \"disk\"`. Otherwise Apple Events answer (fast deferred feedback while indexing runs unless force_live) and the reply carries `disk_fallback` with a reason.", ps![ParamSpec::opt("force_live", ParamKind::Bool, "accept a slow live query during indexing")]),
    t("mail_mailboxes_list", App::Mail, "mail.mailboxes",
        "List mailboxes (with unread counts). Asks Mail's own database first (milliseconds, Mail need not run): the reply then carries `source: \"disk\"`. Otherwise Apple Events answer and the reply carries `disk_fallback` with a reason.",
        ps![ParamSpec::opt("account", ParamKind::Str, "account name filter")]),
    t("mail_messages_search", App::Mail, "mail.messages_search",
        "Search messages, newest first. Asks Mail's own database first (milliseconds, Mail need not run): the reply then carries `source: \"disk\"`, and with no `mailbox` it searches every mailbox of every account (of `account` when given), a named mailbox in every account (a Gmail label such as INBOX included: its messages live in All Mail); each disk result names its `account`: pass it back with `mailbox` to mail_message_get, mail_reply, mail_move, mail_mark or mail_delete. Otherwise the entity index answers once indexing completes (instant), or fast deferred feedback while it runs unless force_live, and the reply carries `disk_fallback` with a reason; a live Apple Events search reads one mailbox (INBOX when none is named). Message bodies are not included — use mail_message_get.",
        ps![
            ParamSpec::opt("force_live", ParamKind::Bool, "accept a slow live Apple Events query even while indexing is in progress"),
            ParamSpec::opt("mailbox", ParamKind::Str, "mailbox name; omitted: every mailbox on disk"),
            ParamSpec::opt("account", ParamKind::Str, "account name filter"),
            ParamSpec::opt("from", ParamKind::Str, "sender substring"),
            ParamSpec::opt("to", ParamKind::Str, "recipient substring"),
            ParamSpec::opt("subject", ParamKind::Str, "subject substring"),
            ParamSpec::opt("body", ParamKind::Str, "body substring (slower)"),
            ParamSpec::opt("unread", ParamKind::Bool, "read-state filter"),
            ParamSpec::opt("flagged", ParamKind::Bool, "flag filter"),
            ParamSpec::opt("since", ParamKind::Date, "sent at/after"),
            ParamSpec::opt("until", ParamKind::Date, "sent before"),
            ParamSpec::opt("limit", ParamKind::Int, "max results (default 20, capped at 200)"),
            ParamSpec::opt("max_scan", ParamKind::Int, "max messages examined (default 400, capped at 2000)"),
            ParamSpec::opt("skip_count", ParamKind::Bool, "skip the exact-total COUNT scan (a second full pass) — `count` returns null like full-text queries; results unchanged"),
        ]),
    t("mail_message_get", App::Mail, "mail.message_get",
        "Full message: headers, body, attachment manifest (names, and sizes when read from disk). `id` is the message id a search returned. Asks Mail's own files first (the .emlx; Mail need not run): the reply then carries `source: \"disk\"`, plus `partial: true` in the message when Mail has only partly downloaded it: the text is there, but some listed attachments may not be on this Mac (the reply does not say which) and their sizes are estimates. When the file is missing or unreadable, or partial without the text, Apple Events answer with `source: \"apple_events\"` and `disk_fallback` names the reason. On a disk answer, check an attachment's `index` against its `name` before mail_attachment_save. Pass the `mailbox` and `account` from the search result for a fast lookup.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "message id"),
            ParamSpec::opt("mailbox", ParamKind::Str, "mailbox from the search result"),
            ParamSpec::opt("account", ParamKind::Str, "account from the search result"),
        ]),
    tn("mail_send", App::Mail, "mail.send",
        "Send an email. Body accepts Markdown by default (html:true to pass raw HTML). Attachments are file paths.",
        ps![
            ParamSpec::req("to", ParamKind::StrArray, "recipient addresses"),
            ParamSpec::opt("cc", ParamKind::StrArray, "cc addresses"),
            ParamSpec::opt("bcc", ParamKind::StrArray, "bcc addresses"),
            ParamSpec::req("subject", ParamKind::Str, "subject"),
            ParamSpec::opt("body", ParamKind::Str, "body (markdown by default)"),
            ParamSpec::opt("html", ParamKind::Bool, "body is raw HTML"),
            ParamSpec::opt("account", ParamKind::Str, "sender account"),
            ParamSpec::opt("attachments", ParamKind::StrArray, "absolute file paths to attach"),
            ParamSpec::opt("idempotency_key", ParamKind::Str,
                "client-chosen dedup key: a repeated call with the same key replays the recorded outcome instead of sending twice, but only for identical arguments — a key reused with different arguments is refused with `idempotency_key_reused` (remembered for this server process only, last 128 keys; consumed by the server, never forwarded)"),
        ]),
    tn("mail_reply", App::Mail, "mail.reply",
        "Reply to a message with a quoted original (reply_all includes cc's).",
        ps![
            ParamSpec::req("id", ParamKind::Str, "message id"),
            ParamSpec::opt("mailbox", ParamKind::Str, "mailbox from the search result"),
            ParamSpec::opt("account", ParamKind::Str, "account from the search result"),
            ParamSpec::opt("reply_all", ParamKind::Bool, "also cc the other recipients"),
            ParamSpec::opt("body", ParamKind::Str, "reply text (markdown)"),
            ParamSpec::opt("html", ParamKind::Bool, "body is raw HTML"),
        ]),
    tn("mail_forward", App::Mail, "mail.forward",
        "Forward a message with a quoted original.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "message id"),
            ParamSpec::req("to", ParamKind::StrArray, "forward to"),
            ParamSpec::opt("mailbox", ParamKind::Str, "mailbox from the search result"),
            ParamSpec::opt("account", ParamKind::Str, "account from the search result"),
            ParamSpec::opt("body", ParamKind::Str, "cover text (markdown)"),
            ParamSpec::opt("html", ParamKind::Bool, "body is raw HTML"),
        ]),
    td("mail_move", App::Mail, "mail.move",
        "Move a message to another mailbox. First call without confirm returns what would happen.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "message id"),
            ParamSpec::req("to_mailbox", ParamKind::Str, "target mailbox name"),
            ParamSpec::opt("mailbox", ParamKind::Str, "source mailbox from the search result"),
            ParamSpec::opt("account", ParamKind::Str, "account from the search result"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to perform the move"),
        ]),
    t("mail_mark", App::Mail, "mail.mark",
        "Mark read/unread, flag/unflag, junk/not-junk.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "message id"),
            ParamSpec::opt("mailbox", ParamKind::Str, "mailbox from the search result"),
            ParamSpec::opt("account", ParamKind::Str, "account from the search result"),
            ParamSpec::opt("read", ParamKind::Bool, "read state"),
            ParamSpec::opt("flagged", ParamKind::Bool, "flagged state"),
            ParamSpec::opt("junk", ParamKind::Bool, "junk state"),
        ]),
    td("mail_delete", App::Mail, "mail.delete",
        "Delete a message. First call without confirm returns a preview.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "message id"),
            ParamSpec::opt("mailbox", ParamKind::Str, "mailbox from the search result"),
            ParamSpec::opt("account", ParamKind::Str, "account from the search result"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to perform the deletion"),
        ]),
    td("mail_bulk_mark", App::Index, "index.bulk_mark",
        "Bulk-set read/flagged/junk on a whole mailbox or a filtered selection (unread only, older than N days). Preview without confirm; executes via Mail internally in one Apple Event — no per-message loops.",
        ps![
            ParamSpec::req("mailbox", ParamKind::Str, "mailbox name (default INBOX)"),
            ParamSpec::opt("read", ParamKind::Bool, "set read status to this value on all selected"),
            ParamSpec::opt("flagged", ParamKind::Bool, "set flagged status to this value"),
            ParamSpec::opt("junk", ParamKind::Bool, "set junk status to this value"),
            ParamSpec::opt("unread", ParamKind::Bool, "selection: only unread messages"),
            ParamSpec::opt("older_than_days", ParamKind::Int, "selection: only messages older than N days"),
            ParamSpec::opt("account", ParamKind::Str, "account name"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to execute (preview without it)"),
        ]),
    td("mail_bulk_move", App::Index, "index.bulk_move",
        "Bulk-move messages from one mailbox to another (whole mailbox or filtered selection). Executed via Mail internally in one Apple Event.",
        ps![
            ParamSpec::req("mailbox", ParamKind::Str, "source mailbox name"),
            ParamSpec::req("to_mailbox", ParamKind::Str, "destination mailbox name"),
            ParamSpec::opt("unread", ParamKind::Bool, "selection: only unread messages"),
            ParamSpec::opt("older_than_days", ParamKind::Int, "selection: only messages older than N days"),
            ParamSpec::opt("account", ParamKind::Str, "account name"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to execute (preview without it)"),
        ]),
    td("mail_bulk_delete", App::Index, "index.bulk_delete",
        "Bulk-delete messages from a mailbox (whole mailbox or filtered selection) — Mail moves them to Trash (recoverable). Preview without confirm.",
        ps![
            ParamSpec::req("mailbox", ParamKind::Str, "mailbox name"),
            ParamSpec::opt("unread", ParamKind::Bool, "selection: only unread messages"),
            ParamSpec::opt("older_than_days", ParamKind::Int, "selection: only messages older than N days"),
            ParamSpec::opt("account", ParamKind::Str, "account name"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to execute (preview without it)"),
        ]),
    t("mail_attachment_save", App::Mail, "mail.attachment_save",
        "Save a message attachment to disk (by index from mail_message_get).",
        ps![
            ParamSpec::req("id", ParamKind::Str, "message id"),
            ParamSpec::opt("mailbox", ParamKind::Str, "mailbox from the search result"),
            ParamSpec::opt("account", ParamKind::Str, "account from the search result"),
            ParamSpec::opt("index", ParamKind::Int, "attachment index (default 0)"),
            ParamSpec::opt("dir", ParamKind::Str, "target directory (default temp)"),
        ]),

    // ─── Notes ──────────────────────────────────────────────────────────────
    t("notes_folders", App::Notes, "notes.folders", "List Notes folders per account.",
        ps![ParamSpec::opt("account", ParamKind::Str, "account name filter")]),
    t("notes_search", App::Notes, "notes.search",
        "Search notes by text (title or body), optionally in one folder.",
        ps![
            ParamSpec::opt("text", ParamKind::Str, "substring match"),
            ParamSpec::opt("folder", ParamKind::Str, "folder name"),
            ParamSpec::opt("account", ParamKind::Str, "account name"),
            ParamSpec::opt("limit", ParamKind::Int, "max results (default 25)"),
        ]),
    t("notes_get", App::Notes, "notes.get",
        "Full note: HTML body plus a markdown rendering.",
        ps![ParamSpec::req("id", ParamKind::Str, "note id")]),
    tn("notes_create", App::Notes, "notes.create",
        "Create a note. `body` accepts Markdown (converted to Notes HTML).",
        ps![
            ParamSpec::opt("title", ParamKind::Str, "note title; default 'New Note'"),
            ParamSpec::opt("body", ParamKind::Str, "markdown body"),
            ParamSpec::opt("folder", ParamKind::Str, "folder name; default first"),
            ParamSpec::opt("account", ParamKind::Str, "account name"),
            ParamSpec::opt("html", ParamKind::Bool, "body is raw HTML"),
        ]),
    tn("notes_update", App::Notes, "notes.update",
        "Update a note: set/append body (markdown), rename, or move folder.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "note id"),
            ParamSpec::opt("title", ParamKind::Str, "new title"),
            ParamSpec::opt("body", ParamKind::Str, "markdown body (replaces unless append)"),
            ParamSpec::opt("append", ParamKind::Bool, "append instead of replace"),
            ParamSpec::opt("folder", ParamKind::Str, "move to this folder"),
            ParamSpec::opt("html", ParamKind::Bool, "body is raw HTML"),
        ]),
    td("notes_delete", App::Notes, "notes.delete",
        "Delete a note. First call without confirm returns a preview.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "note id"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to perform the deletion"),
        ]),

    // ─── Contacts ───────────────────────────────────────────────────────────
    t("contacts_search", App::Contacts, "contacts.search",
        "Search contacts by name/email/phone substring. Results carry no notes.",
        ps![
            ParamSpec::req("query", ParamKind::Str, "substring to match"),
            ParamSpec::opt("limit", ParamKind::Int, "max results (default 25)"),
        ]),
    t("contacts_get", App::Contacts, "contacts.get", "Fetch one contact by id (without its note).",
        ps![ParamSpec::req("id", ParamKind::Str, "contact id")]),
    tn("contacts_create", App::Contacts, "contacts.create",
        "Create a contact. emails/phones/urls are arrays of {label,value}.",
        ps![
            ParamSpec::opt("first", ParamKind::Str, "given name"),
            ParamSpec::opt("last", ParamKind::Str, "family name"),
            ParamSpec::opt("org", ParamKind::Str, "organization"),
            ParamSpec::opt("note", ParamKind::Str, "note, passed to Contacts as is; bite cannot read it back, so the reply does not show it"),
            ParamSpec::opt("emails", ParamKind::StrArray, r#"[{"label":"work","value":"a@b.c"}]"#),
            ParamSpec::opt("phones", ParamKind::StrArray, r#"[{"label":"mobile","value":"+1555…"}]"#),
            ParamSpec::opt("urls", ParamKind::StrArray, r#"[{"label":"home","value":"https://…"}]"#),
        ]),
    tn("contacts_update", App::Contacts, "contacts.update",
        "Update contact fields. emails/phones/urls replace the whole list when passed.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "contact id"),
            ParamSpec::opt("first", ParamKind::Str, "given name"),
            ParamSpec::opt("last", ParamKind::Str, "family name"),
            ParamSpec::opt("org", ParamKind::Str, "organization"),
            ParamSpec::opt("note", ParamKind::Str, "not supported: refused with invalid_params, nothing changed (edit notes in Contacts)"),
            ParamSpec::opt("emails", ParamKind::StrArray, "replace all emails"),
            ParamSpec::opt("phones", ParamKind::StrArray, "replace all phones"),
            ParamSpec::opt("urls", ParamKind::StrArray, "replace all urls"),
        ]),
    td("contacts_delete", App::Contacts, "contacts.delete",
        "Delete a contact. First call without confirm returns a preview.",
        ps![
            ParamSpec::req("id", ParamKind::Str, "contact id"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to perform the deletion"),
        ]),
    t("contacts_groups", App::Contacts, "contacts.groups", "List contact groups with member counts.", &[]),

    // ─── Entity index ───────────────────────────────────────────────────────
    tn("index_rebuild", App::Index, "index.crawl",
        "Rebuild/refresh the bite entity index for Mail. When the last crawl completed recently (within 7 days), runs a fast delta window covering only what changed since — pass full: true for the entire 30-day window + 10-day backfill schedule. no_body: true leaves Mail bodies out from now on, for every later pass (the indexer's included) until a rebuild with no_body: false; a crawl already running is stopped and started again, and while it holds index_status says mail_bodies: \"off\". Omitting no_body leaves that choice as it is. Poll index_status for progress. Fast local search serves from the index once populated.",
        ps![
            ParamSpec::opt("window_days", ParamKind::Int, "initial window in days (default 30; backfill continues in 10-day batches)"),
            ParamSpec::opt("mailbox", ParamKind::Str, "restrict crawl to one mailbox name"),
            ParamSpec::opt("full", ParamKind::Bool, "skip the delta fast path and replay the full 365-day schedule"),
            ParamSpec::opt("no_body", ParamKind::Bool, "true: store mail metadata only, now and in every later pass (data minimization); false: store bodies again (a message that changes is read with its body; full: true reads them all); omitted: keep the current choice"),
        ]),
    t("index_status", App::Index, "index.crawl_status",
        "Entity index state: rows per app, freshness, FTS index, pending crawl batches; the crawl now (`crawl`, idle when none is alive) apart from the last one (`last_crawl`); `coverage` per source with the reason one is missing; the `indexer` and its next action; and a `hint` naming the command that fixes what needs a person.",
        &[]),
    t("index_crawl_cancel", App::Index, "index.crawl_cancel",
        "Cancel a running index crawl.",
        &[]),
    t("search", App::Index, "index.search",
        "Unified full-text search across everything indexed by bite (Mail, Calendar, Reminders, Contacts, Notes, Messages); each hit carries its app, container, title and a snippet. Served locally from the entity index — milliseconds, exact counts, no Apple Events.",
        ps![
            ParamSpec::req("query", ParamKind::Str, "full-text query"),
            ParamSpec::opt("app", ParamKind::Str, "scope to one app (mail/calendar/reminders/contacts/notes/messages)"),
            ParamSpec::opt("limit", ParamKind::Int, "max results (default 20, capped at 200)"),
        ]),
    td("index_forget", App::Index, "index.forget",
        "Drop rows from the LOCAL search index — Apple data is never touched. Scope with app and/or container (exact names; see search results' fields). First call without confirm returns a would_delete preview. The purge is durable: the scope is recorded and later crawls (delta, full rebuild, backfill) skip it — index_status lists recorded scopes. For a complete wipe (index + delta watermark + purge records) use index_wipe from the CLI.",
        ps![
            ParamSpec::opt("app", ParamKind::Str, "scope to one app (mail/calendar/reminders/contacts/notes/messages)"),
            ParamSpec::opt("container", ParamKind::Str, "scope to one container (mailbox/calendar/list/folder/chat name, exact match)"),
            ParamSpec::opt("confirm", ParamKind::Bool, "true to perform the deletion"),
        ]),

    // ─── Messages ───────────────────────────────────────────────────────────
    tn("messages_send", App::Messages, "messages.send",
        "Send an iMessage/SMS. The recipient must be reachable in Messages (have a conversation history) — routing is automatic.",
        ps![
            ParamSpec::req("to", ParamKind::Str, "phone or email of the recipient"),
            ParamSpec::req("text", ParamKind::Str, "message text"),
        ]),
    t("messages_chats_recent", App::Messages, "messages.chats_recent",
        "List recent chats with participants and last message.",
        ps![ParamSpec::opt("limit", ParamKind::Int, "max chats (default 20, capped at 200)")]),
    t("messages_history", App::Messages, "messages.history",
        "Read a chat's recent history (newest last). Active chats come from Messages; older history needs Full Disk Access and falls back to chat.db.",
        ps![
            ParamSpec::req("chat_id", ParamKind::Str, "chat id from messages_chats_recent"),
            ParamSpec::opt("limit", ParamKind::Int, "max messages (default 100, capped at 200)"),
        ]),
];

/// Helper methods the Rust side calls itself and never offers as MCP tools:
/// the disk reads of Mail's metadata and messages. Each is answered by the helper from
/// Mail's own database or with a `{"fallback": <reason>}`, and the tool of
/// the same name in `TOOLS` (accounts, mailboxes, search, message get) asks one first.
pub const INTERNAL_METHODS: &[&str] = &[
    "mail.disk_accounts",
    "mail.disk_mailboxes",
    "mail.disk_messages_search",
    "mail.disk_message_get",
];

pub fn tools() -> &'static [Tool] {
    TOOLS
}

pub fn find(name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.name == name)
}

/// May a call to `name` be transparently replayed after the helper died
/// mid-call? Default-deny: an unknown tool name is never replayed — new
/// tools must be classified via `t`/`tn`/`td` explicitly.
pub fn replay_safe(name: &str) -> bool {
    find(name).is_some_and(|tool| tool.replay_safe)
}

/// JSON Schema (subset) for MCP tools/list.
pub fn json_schema(tool: &Tool) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for p in tool.params {
        let schema = match p.kind {
            ParamKind::Str => json!({ "type": "string" }),
            ParamKind::Int => json!({ "type": "integer" }),
            ParamKind::Bool => json!({ "type": "boolean" }),
            ParamKind::Date => json!({ "type": "string", "description": "ISO 8601 date(-time)" }),
            ParamKind::StrArray => json!({ "type": "array", "items": { "type": "string" } }),
            ParamKind::Obj => json!({ "type": "object" }),
        };
        let mut schema = schema;
        if let Value::Object(ref mut map) = schema {
            if p.kind != ParamKind::Date {
                map.insert("description".into(), json!(p.desc));
            }
        }
        properties.insert(p.name.to_string(), schema);
        if p.required {
            required.push(json!(p.name));
        }
    }
    let mut schema = serde_json::Map::new();
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    Value::Object(schema)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_count_and_uniqueness() {
        assert!(
            TOOLS.len() >= 38,
            "expected full surface, got {}",
            TOOLS.len()
        );
        let mut names: Vec<_> = TOOLS.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), TOOLS.len(), "duplicate tool names");
    }

    #[test]
    fn bridge_methods_exist_in_swift_registry() {
        // Every method here must exist in the Swift dispatcher. This list is
        // checked against the Swift source by tests/protocol_conformance in the
        // workspace; here we assert all methods are namespaced correctly.
        for t in TOOLS {
            let (ns, _rest) = t.method.split_once('.').expect("method must be namespaced");
            let expected_ns = match t.app {
                App::Calendar => "calendar",
                App::Reminders => "reminders",
                App::Mail => "mail",
                App::Notes => "notes",
                App::Contacts => "contacts",
                App::Messages => "messages",
                App::Index => "index",
            };
            assert_eq!(ns, expected_ns, "method {} has wrong namespace", t.method);
        }
    }

    #[test]
    fn json_schema_shape() {
        let tool = find("calendar_event_create").unwrap();
        let schema = json_schema(tool);
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["properties"]["title"]["type"], "string");
        let required = schema["required"].as_array().unwrap();
        assert!(required.contains(&json!("title")));
        assert!(required.contains(&json!("start")));
    }

    #[test]
    fn destructive_tools_have_confirm_param() {
        for t in TOOLS.iter() {
            if t.destructive {
                assert!(
                    t.params.iter().any(|p| p.name == "confirm"),
                    "destructive tool {} lacks confirm",
                    t.name
                );
            }
        }
    }

    #[test]
    fn replay_classification_is_conservative() {
        // Unknown names default-deny: never replay what isn't classified.
        assert!(!replay_safe("definitely_not_a_tool"));
        assert!(!replay_safe(""));

        // The send/create/update class (tn): mutates state, must not replay.
        let non_replaying = [
            "calendar_event_create",
            "calendar_event_update",
            "reminders_create",
            "reminders_update",
            "mail_send",
            "mail_reply",
            "mail_forward",
            "notes_create",
            "notes_update",
            "contacts_create",
            "contacts_update",
            "messages_send",
            "index_rebuild",
        ];
        for name in non_replaying {
            let tool = find(name).unwrap_or_else(|| panic!("missing tool {name}"));
            assert!(!tool.replay_safe, "{name} must never be blind-replayed");
            assert!(
                !tool.destructive,
                "{name} is the non-destructive class, not td"
            );
        }

        // Structural guard against future additions: any name carrying a
        // mutating verb (or the rebuild/cancel-a-crawl semantics) must never
        // be replay-safe.
        for tool in TOOLS {
            let n = tool.name;
            let mutating = n.ends_with("_create")
                || n.ends_with("_update")
                || n.ends_with("_send")
                || n.ends_with("_reply")
                || n.ends_with("_forward")
                || n.ends_with("_delete")
                || n.ends_with("_move")
                || n.starts_with("mail_bulk_")
                || n == "index_rebuild";
            if mutating {
                assert!(!tool.replay_safe, "{n} mutates state and must never replay");
            }
        }

        // Reads and set-to-fixed-state calls stay transparently replayable:
        // a replayed mark sets the same flag again (idempotent), a replayed
        // cancel of a finished crawl is a no-op.
        for name in [
            "calendar_list_calendars",
            "mail_messages_search",
            "search",
            "index_status",
            "mail_mark",
            "index_crawl_cancel",
        ] {
            assert!(replay_safe(name), "{name} should remain replay-safe");
        }
    }
}
