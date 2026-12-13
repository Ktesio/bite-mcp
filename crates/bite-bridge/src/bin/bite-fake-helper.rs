//! A scripted fake helper used by tests and MCP smoke tests.
//!
//! Usage: `bite-fake-helper <scenario.json>`
//! Scenario shape:
//! ```json
//! {
//!   "responses": { "sys.ping": [{"pong": true}], "calendar.list_calendars": [ ... ] },
//!   "echo": true,             // respond {"ok":true,"method":<method>} to anything not in responses
//!   "sleep_ms_per_call": 0,   // sleep before every response (timeout tests)
//!   "exit_before_hello": true // die before the handshake line (spawn-failure shape)
//! }
//! ```
//! Each method consumes entries from its queue in order; the last entry repeats.
//! A queue entry of `{"exit": true}` kills the helper instead of replying —
//! for testing call abandonment when the process dies mid-call.
//!
//! Copied to `<data dir>/bin/bite-crawl`, this binary can stand in for the
//! `bite-crawl` worker, so the control plane's liveness probe sees a process
//! named bite-crawl. It writes what the real worker writes
//! (`batches/*.jsonl`, `crawl-state.json`) and appends one line per run to
//! `fake-crawl-calls`, so a test can count how often it started, and its
//! arguments, space-joined, one line per run, to `fake-crawl-args`. It
//! honours `--skip-mirrors <list>` as the worker does: a mirror named there
//! reads `excluded` from the start of the pass and is never synced. The mode
//! needs three things to agree, so a stray variable in a shell cannot turn
//! a test run into writes in a real data dir: `BITE_FAKE_CRAWL` (the
//! behaviour), `BITE_FAKE_CRAWL_DIR` (the data dir to write in, never
//! `$HOME`), and the binary's own name being `bite-crawl`. `BITE_FAKE_CRAWL`
//! picks the behaviour.
//!
//! Every mode writes the crawl state the way the real worker's `writeState`
//! does (MailCrawler.swift, docs/protocol.md): it first writes `running`,
//! with the pass's `mirrors` record begun (every mirror `pending`, keeping
//! the `watermark_ms` the file gave it), and every write carries the Mail
//! watermark (`mail_completed_at`), the backfill cursor (`backfill_edge_ms`,
//! `backfill_complete`) and the record the file holds unless it moves them.
//! - `done`             stage one batch of three mail records, report `done`
//!   with failures 0, the watermark at the pass's start, the backfill at the
//!   365-day horizon (`backfill_complete` true) and every mirror synced
//! - `partial`          as `done`, with the backfill edge 100 days back,
//!   short of the horizon, and `backfill_complete` false
//! - `sleep:<s>`        report `running`, sleep s seconds, then as `done`
//! - `live[:<s>]`       report `running` until the test drops
//!   `fake-crawl-release` in the data dir (or s seconds, 600 by default,
//!   have passed), then as `done`
//! - `waiting_mail[:<s>]` report `waiting_mail` until released the same way,
//!   then `failed` with the failure count raised, as the real wait ends
//! - `blocked:<reason>` report `blocked` with `reason` and a `probe` token,
//!   failures as they were, and exit 0
//! - `fail`             report `failed` with the failure count raised, stage nothing
//! - `crash`            exit non-zero after `running`, with no terminal state
//! - `disk-done`        a finished disk pass (dec-nnrtcj): stage three mail
//!   records with bodies (ids 101-103, account `main`; `zephyrquill` only in
//!   101's body, `larkspur` only in 102's title), report `done` with the
//!   watermark at the pass's start, `mail_source: disk`, no
//!   `mail_source_reason` and no backfill key, every mirror synced
//! - `disk-removal`     as `disk-done`, staging only the removal record of
//!   102 (`{app, account, id, removed: true}`, dec-0zw4ws)
//! - `fallback:<reason>` as `done`, with `mail_source: apple_events` and
//!   `mail_source_reason: <reason>`
//!
//! Every write also carries `mail_source` and `mail_source_reason` unless
//! the mode sets them, as a bulk job copies them.
//!
//! Every mode's first write also records `mail_disk`, as the worker's probe
//! at the start of a pass does: the state a file `fake-mail-disk` in the
//! data dir names (`not_found` without one), stamped `mail_disk_at_ms` with
//! the time of that write, and every later write keeps both.
//!
//! Named `bite-crawl`, it also answers the worker's one-shot probes that
//! `bite doctor` runs, with no crawl behaviour set and nothing written:
//! `--probe-mail` prints an authorized Mail with one account, and
//! `--mail-disk-probe [--schema]` prints the Mail disk report
//! (docs/protocol.md) whose state `fake-mail-disk` in the data dir it is
//! installed in (`<data dir>/bin/bite-crawl`) names, or, when that file
//! holds a JSON object, that object as it is.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::exit;

use serde_json::Value;

fn main() {
    // The worker's one-shot probes come first: `bite doctor` runs them
    // with no crawl behaviour set, and they write nothing.
    if executable_is_named_bite_crawl() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("--mail-disk-probe") => {
                fake_mail_disk_probe(args.iter().any(|arg| arg == "--schema"))
            }
            Some("--probe-mail") => {
                println!(
                    "{}",
                    serde_json::json!({ "mail_automation": "authorized", "accounts": 1 })
                );
                exit(0);
            }
            _ => {}
        }
    }
    // The crawl stand-in shares this binary and nothing else: it never
    // speaks the helper protocol.
    if let (Ok(mode), Ok(dir)) = (
        std::env::var("BITE_FAKE_CRAWL"),
        std::env::var("BITE_FAKE_CRAWL_DIR"),
    ) {
        if executable_is_named_bite_crawl() {
            fake_crawl(&mode, PathBuf::from(dir));
        }
    }
    let args: Vec<String> = std::env::args().collect();
    // Scenario source: argv[1] when spawned with one, else the
    // `BITE_FAKE_SCENARIO` env (set by the MCP smoke harness, which spawns
    // the server process and can only reach the helper through the
    // environment), else plain echo.
    let scenario_path: Option<String> = if args.len() > 1 {
        Some(args[1].clone())
    } else {
        std::env::var("BITE_FAKE_SCENARIO").ok()
    };
    let scenario: Value = match &scenario_path {
        Some(path) => {
            let text = std::fs::read_to_string(path).expect("scenario file");
            serde_json::from_str(&text).expect("scenario json")
        }
        None => serde_json::json!({ "echo": true }),
    };
    let echo = scenario
        .get("echo")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let sleep_ms = scenario
        .get("sleep_ms_per_call")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let mut responses: HashMap<String, Vec<Value>> = HashMap::new();
    if let Some(map) = scenario.get("responses").and_then(|v| v.as_object()) {
        for (k, v) in map {
            if let Some(arr) = v.as_array() {
                responses.insert(k.clone(), arr.clone());
            }
        }
    }

    let hello = serde_json::json!({
        "method": "hello",
        "params": { "protocol": 1, "version": "fake-0.1.0", "capabilities": ["calendar","reminders","contacts","mail","notes","messages"] }
    });
    if scenario
        .get("exit_before_hello")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        // Spawn-failure shape: die before the handshake line. The host's
        // Bridge::spawn then fails its hello wait with the handshake-
        // flavored `helper_exited` even though no request was ever
        // written — the shape a key guard must not mistake for an
        // ambiguous in-flight death.
        exit(1);
    }
    println!("{hello}");
    let _ = std::io::stdout().flush();
    if scenario
        .get("exit_after_hello")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        exit(0);
    }
    if let Some(ms) = scenario.get("exit_after_ms").and_then(|v| v.as_u64()) {
        // Quiet death while otherwise serving normally: a watchdog thread
        // exits the process at the deadline, so calls made BEFORE it fire
        // get answered and the host's NEXT call finds the transport
        // already torn down — the unsent path, where a replay is provably
        // safe (nothing ever ran).
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            exit(0);
        });
    }

    let stdin = std::io::stdin();
    // Optional concurrent dispatch: each request line is answered on its own
    // thread (responses printed under a stdout lock), modelling a helper that
    // processes calls concurrently — the shape the multiplexing client
    // expects when several requests are in flight over one transport.
    let handler_threads = scenario
        .get("handler_threads")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let responses = std::sync::Arc::new(std::sync::Mutex::new(responses));
    let answer = std::sync::Arc::new(move |line: &str| -> Option<Value> {
        let v: Value = serde_json::from_str(line).ok()?;
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let method = v
            .get("method")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        if sleep_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        }
        if let Ok(log) = std::env::var("BITE_FAKE_CALLS_LOG") {
            // Every method the helper is asked, one per line, so a test can
            // prove which paths a tool took.
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
            {
                let _ = writeln!(file, "{method}");
            }
        }
        if let Some(reply) = fake_mail_reply(&method, &id) {
            return Some(reply);
        }
        let mut responses = responses.lock().unwrap();
        let out = match responses.get_mut(&method) {
            Some(queue) if !queue.is_empty() => {
                let item = if queue.len() == 1 {
                    queue[0].clone()
                } else {
                    queue.remove(0)
                };
                if item.get("exit").and_then(|v| v.as_bool()) == Some(true) {
                    // Simulate a helper that dies mid-call: whatever the call
                    // did may already have committed, but the response never
                    // lands on the wire.
                    exit(1);
                }
                if let Some(err) = item.get("error") {
                    serde_json::json!({ "id": id, "error": err })
                } else {
                    serde_json::json!({ "id": id, "result": item })
                }
            }
            _ if mail_fixture(&method, false).is_some() && fake_mail_disk_mode().is_some() => {
                serde_json::json!({ "id": id, "result": mail_fixture(&method, false) })
            }
            _ if echo => {
                serde_json::json!({ "id": id, "result": { "ok": true, "method": method } })
            }
            _ => {
                serde_json::json!({ "id": id, "error": { "code": "unknown_method", "message": format!("no scripted response for {method}") } })
            }
        };
        Some(out)
    });
    for line in stdin.lock().lines() {
        let Ok(line) = line else { exit(0) };
        if handler_threads == 0 {
            if let Some(out) = answer(&line) {
                println!("{out}");
                let _ = std::io::stdout().flush();
            }
        } else {
            let answer = std::sync::Arc::clone(&answer);
            std::thread::spawn(move || {
                if let Some(out) = answer(&line) {
                    // serialize writes; flush under the same lock so a
                    // response line is never interleaved
                    let _guard = PRINT_LOCK.lock().unwrap();
                    println!("{out}");
                    let _ = std::io::stdout().flush();
                }
            });
        }
    }
}

/// `BITE_FAKE_MAIL_DISK`: `ready` makes the `mail.disk_*` methods answer
/// from a small fixture with `source: "disk"`; any other word is the
/// fallback token they answer with.
fn fake_mail_disk_mode() -> Option<String> {
    std::env::var("BITE_FAKE_MAIL_DISK")
        .ok()
        .filter(|mode| !mode.is_empty())
}

/// The fixture a Mail method answers with: the same rows and keys for the
/// Apple Events method and its disk twin, the disk one adding `source`.
fn mail_fixture(method: &str, disk: bool) -> Option<Value> {
    let mut value = match method
        .strip_prefix("mail.disk_")
        .map(|m| format!("mail.{m}"))
    {
        Some(live) => return mail_fixture(&live, true),
        None => match method {
            "mail.accounts" => serde_json::json!({
                "accounts": [ { "name": "Fake", "email": "fake@example.com" } ]
            }),
            "mail.mailboxes" => serde_json::json!({
                "mailboxes": [ { "name": "INBOX", "account": "Fake", "unread": 2 } ]
            }),
            "mail.messages_search" => serde_json::json!({
                "messages": [ {
                    "id": "1", "mailbox": "INBOX", "subject": "Hello",
                    "from": "a@example.com", "date": "2026-01-02T03:04:05Z",
                    "read": false, "flagged": false
                } ],
                "scanned": 1, "truncated": false, "order": "newest_first"
            }),
            "mail.message_get" => {
                let mut message = serde_json::json!({
                    "id": "1", "mailbox": "INBOX", "subject": "Hello",
                    "from": "a@example.com", "date": "2026-01-02T03:04:05Z",
                    "read": false, "flagged": false,
                    "to": [ "b@example.com" ],
                    "content": "Hello body",
                    "date_received": "2026-01-02T03:04:06Z",
                    "attachments": [ { "name": "report.pdf", "index": 0 } ]
                });
                // Only the disk reads know an attachment's size.
                if disk {
                    message["attachments"][0]["size"] = serde_json::json!(1234);
                }
                serde_json::json!({ "message": message })
            }
            _ => return None,
        },
    };
    if disk {
        value["source"] = serde_json::json!("disk");
    }
    Some(value)
}

/// The replies this stand-in gives Mail methods before any scenario:
/// the disk methods by `BITE_FAKE_MAIL_DISK`, and an error from the Apple
/// Events ones when `BITE_FAKE_FAIL_APPLE_EVENTS` is set.
fn fake_mail_reply(method: &str, id: &Value) -> Option<Value> {
    if method.starts_with("mail.disk_") {
        let mode = fake_mail_disk_mode()?;
        let result = match mode.as_str() {
            "ready" => mail_fixture(method, false)?,
            // The helper dies in the call, before any reply.
            "die" => exit(1),
            // The helper never answers this call (or any after it).
            "hang" => loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            },
            // Replies that are no disk answer and no fallback token.
            "garbage_array" => serde_json::json!([1, 2]),
            "garbage_number" => serde_json::json!(7),
            "garbage_error" => serde_json::json!({ "error": { "code": "x", "message": "y" } }),
            "garbage_source" => serde_json::json!({ "source": "apple", "accounts": [] }),
            "garbage_token" => serde_json::json!({ "fallback": "mystery" }),
            "garbage_nonstring" => serde_json::json!({ "fallback": 5 }),
            _ => serde_json::json!({ "fallback": mode }),
        };
        return Some(serde_json::json!({ "id": id, "result": result }));
    }
    if method == "mail.messages_search" {
        // A live search that outlasts the caller's window.
        if let Some(ms) = std::env::var("BITE_FAKE_MAIL_LIVE_SLEEP_MS")
            .ok()
            .and_then(|ms| ms.parse::<u64>().ok())
        {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
    }
    let apple_events = matches!(
        method,
        "mail.accounts" | "mail.mailboxes" | "mail.messages_search" | "mail.message_get"
    );
    if apple_events && std::env::var("BITE_FAKE_FAIL_APPLE_EVENTS").as_deref() == Ok("1") {
        return Some(serde_json::json!({
            "id": id,
            "error": { "code": "apple_events_used", "message": format!("Apple Events were used: {method}") }
        }));
    }
    None
}

/// Serializes response printing across handler threads.
static PRINT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The four words of the worker's Mail disk probe (dec-sq1dyx).
const MAIL_DISK_STATES: [&str; 4] = ["ready", "no_access", "not_found", "unknown_schema"];

/// The data dir of a stand-in installed as `<data dir>/bin/bite-crawl`.
fn worker_data_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.to_path_buf())
}

/// What `fake-mail-disk` in the data dir says, trimmed: a state token, or
/// a whole report to print as it is (it starts with `{`). `not_found`
/// when there is no such file.
fn fake_mail_disk(data: Option<&Path>) -> String {
    data.and_then(|data| std::fs::read_to_string(data.join("fake-mail-disk")).ok())
        .map(|text| text.trim().to_string())
        .unwrap_or_else(|| "not_found".to_string())
}

/// The token the stand-in crawl worker records as `mail_disk`: the state
/// `fake-mail-disk` names, or a report's `state`, when it is one of the
/// four; None otherwise, and the file's own is kept.
fn fake_mail_disk_token(data: &Path) -> Option<String> {
    let said = fake_mail_disk(Some(data));
    let state = if said.starts_with('{') {
        serde_json::from_str::<Value>(&said)
            .ok()?
            .get("state")?
            .as_str()?
            .to_string()
    } else {
        said
    };
    MAIL_DISK_STATES.contains(&state.as_str()).then_some(state)
}

/// `bite-crawl --mail-disk-probe [--schema]`: the worker's report, one
/// JSON object with sorted keys, its state from `fake-mail-disk` in the
/// data dir (`not_found` without one). A `ready` database has two tables
/// with `--schema`; any other state none. A file holding a report (`{...}`)
/// is printed as it is, so a test can hand doctor a report of any shape.
/// Reads only; exits 0, as the worker does whatever the state.
fn fake_mail_disk_probe(schema: bool) -> ! {
    let said = fake_mail_disk(worker_data_dir().as_deref());
    if said.starts_with('{') {
        println!("{said}");
        exit(0);
    }
    let ready = said == "ready";
    let mut report = serde_json::json!({
        "count_ms": if schema && ready { 2 } else { 0 },
        "layout": if ready { Value::from("envelope-v1") } else { Value::Null },
        "open_ms": 1,
        "state": said,
    });
    if schema {
        report["skipped_names"] = Value::from(0);
        report["tables"] = if ready {
            serde_json::json!([
                { "name": "addresses", "columns": ["ROWID", "address", "comment"], "rows": 3 },
                { "name": "messages", "columns": ["ROWID", "subject", "sender", "date_received", "mailbox", "read"], "rows": 3 },
            ])
        } else {
            serde_json::json!([])
        };
    }
    println!("{report}");
    exit(0);
}

/// Is this binary running under the name a test gives the crawl worker?
fn executable_is_named_bite_crawl() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_name().map(|name| name == "bite-crawl"))
        .unwrap_or(false)
}

/// Stand in for `bite-crawl`. Same files as the real worker writes
/// (`batches/*.jsonl`, `crawl-state.json`), written the same way: born
/// 0600, through a temporary and a rename. Never returns.
fn fake_crawl(mode: &str, data: PathBuf) -> ! {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// Days since 1970-01-01 to (year, month, day), the civil-from-days
    /// algorithm.
    fn civil_from_days(z: i64) -> (i64, u32, u32) {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        (if m <= 2 { y + 1 } else { y }, m, d)
    }

    /// RFC 3339 UTC to the second: this binary has no date crate.
    fn rfc3339(ms: u64) -> String {
        let secs = (ms / 1000) as i64;
        let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
        let rem = secs.rem_euclid(86_400);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        )
    }

    /// Create or replace `path` through a 0600 temporary and a rename.
    fn write_private(path: &Path, bytes: &[u8]) {
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .unwrap_or_else(|e| panic!("fake crawl: open {}: {e}", tmp.display()));
        file.write_all(bytes).expect("fake crawl: write");
        file.sync_all().expect("fake crawl: sync");
        drop(file);
        std::fs::rename(&tmp, path)
            .unwrap_or_else(|e| panic!("fake crawl: rename into {}: {e}", path.display()));
    }

    const DAY_MS: u64 = 86_400_000;
    /// The worker's `fullCrawlHorizonDays`.
    const HORIZON_MS: u64 = 365 * DAY_MS;
    const MIRRORS: [&str; 5] = ["calendar", "reminders", "contacts", "notes", "messages"];

    /// Whether `--skip-mirrors <list>` names `source`, as the worker reads
    /// the list: comma-separated, spaces trimmed, case ignored.
    fn skipped(source: &str) -> bool {
        let args: Vec<String> = std::env::args().collect();
        args.iter()
            .position(|arg| arg == "--skip-mirrors")
            .and_then(|at| args.get(at + 1))
            .is_some_and(|list| {
                list.split(',')
                    .any(|word| word.trim().eq_ignore_ascii_case(source))
            })
    }

    /// A mirror left out of the pass, as the worker writes it.
    fn excluded_entry() -> Value {
        serde_json::json!({
            "synced": false, "reason": "excluded", "at_ms": null,
            "rows": null, "watermark_ms": null,
        })
    }
    /// The keys every write carries from the file unless it moves them.
    const CARRIED: [&str; 8] = [
        "mail_completed_at",
        "backfill_edge_ms",
        "backfill_complete",
        "mirrors",
        "mail_disk",
        "mail_disk_at_ms",
        "mail_source",
        "mail_source_reason",
    ];

    /// The crawl state the file holds, as an object (empty when there is
    /// none or it cannot be read).
    fn existing(data: &Path) -> serde_json::Map<String, Value> {
        std::fs::read_to_string(data.join("crawl-state.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    fn failures_before(data: &Path) -> u64 {
        existing(data)
            .get("failures")
            .and_then(Value::as_u64)
            .unwrap_or(0)
    }

    /// The crawl state the control plane reads, written as the worker's
    /// `writeState` writes it: the job and its counters, the watermark, the
    /// backfill cursor and the mirrors record carried from the file, and
    /// then `set`, whose keys replace (or, null, remove) what was carried.
    fn write_state(data: &Path, job: &str, state: &str, processed: u64, set: Value) {
        let before = existing(data);
        let mut obj = serde_json::json!({
            "job_id": job,
            "state": state,
            "processed": processed,
            "found": processed,
            "window": "fake",
            "skipped": 0,
            "failures": before.get("failures").and_then(Value::as_u64).unwrap_or(0),
            "updated_at": rfc3339(now_ms()),
        });
        for key in CARRIED {
            if let Some(value) = before.get(key) {
                obj[key] = value.clone();
            }
        }
        if let Some(set) = set.as_object() {
            for (key, value) in set {
                if value.is_null() {
                    obj.as_object_mut().expect("an object").remove(key);
                } else {
                    obj[key] = value.clone();
                }
            }
        }
        write_private(
            &data.join("crawl-state.json"),
            format!("{obj}\n").as_bytes(),
        );
    }

    /// The mirrors record as the worker's `begin` leaves it: every mirror
    /// `pending` at the pass's start, keeping the `watermark_ms` of the last
    /// pass in which it synced.
    fn begun_mirrors(data: &Path, job: &str, start_ms: u64) -> Value {
        let before = existing(data);
        let mut record = serde_json::json!({ "job_id": job });
        for source in MIRRORS {
            if skipped(source) {
                record[source] = excluded_entry();
                continue;
            }
            let watermark = before
                .get("mirrors")
                .and_then(|m| m.get(source))
                .and_then(|entry| entry.get("watermark_ms"))
                .cloned()
                .unwrap_or(Value::Null);
            record[source] = serde_json::json!({
                "synced": false, "reason": "pending", "at_ms": start_ms,
                "rows": null, "watermark_ms": watermark,
            });
        }
        record
    }

    /// The mirrors record of a pass in which every mirror synced: written
    /// now, with nothing staged, its watermark the pass's start.
    fn synced_mirrors(job: &str, start_ms: u64) -> Value {
        let mut record = serde_json::json!({ "job_id": job });
        for source in MIRRORS {
            if skipped(source) {
                record[source] = excluded_entry();
                continue;
            }
            record[source] = serde_json::json!({
                "synced": true, "reason": null, "at_ms": now_ms(),
                "rows": 0, "watermark_ms": start_ms,
            });
        }
        record
    }

    /// Wait until the test drops `fake-crawl-release` in the data dir
    /// (taken, so the next crawl waits again), or `cap_s` seconds.
    fn hold(data: &Path, cap_s: u64) {
        let release = data.join("fake-crawl-release");
        let deadline = std::time::Instant::now() + Duration::from_secs(cap_s);
        while std::time::Instant::now() < deadline {
            if std::fs::remove_file(&release).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The `:<seconds>` a mode may end with, or `default`.
    fn cap_of(mode: &str, default: u64) -> u64 {
        mode.split_once(':')
            .map(|(_, secs)| {
                secs.parse()
                    .unwrap_or_else(|_| panic!("fake crawl: <mode>:<seconds>, got {mode:?}"))
            })
            .unwrap_or(default)
    }

    let staging = data.join("batches");
    std::fs::create_dir_all(&staging).expect("fake crawl: create the data dir");
    // Mail payloads land here, so the directories are not listable by others.
    let _ = std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700));
    let _ = std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700));

    let pid = std::process::id();
    let mut calls = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(data.join("fake-crawl-calls"))
        .expect("fake crawl: open fake-crawl-calls");
    writeln!(calls, "{pid} {mode}").expect("fake crawl: record the call");
    drop(calls);
    let mut args_log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(data.join("fake-crawl-args"))
        .expect("fake crawl: open fake-crawl-args");
    let args: Vec<String> = std::env::args().skip(1).collect();
    writeln!(args_log, "{}", args.join(" ")).expect("fake crawl: record the arguments");
    drop(args_log);

    let job = format!("fake-{pid}");
    // The pass begins: `running`, every mirror pending, and what the probe
    // saw of Mail's database, before anything talks to Mail.
    let start_ms = now_ms();
    let begun = begun_mirrors(&data, &job, start_ms);
    let mut first = serde_json::json!({ "mirrors": begun });
    if let Some(token) = fake_mail_disk_token(&data) {
        first["mail_disk"] = Value::from(token);
        first["mail_disk_at_ms"] = Value::from(start_ms);
    }
    write_state(&data, &job, "running", 0, first);
    let failed = |data: &Path| {
        write_state(
            data,
            &job,
            "failed",
            0,
            serde_json::json!({ "failures": failures_before(data) + 1 }),
        )
    };
    if mode == "fail" {
        failed(&data);
        exit(0);
    }
    if mode == "crash" {
        // Gone with no terminal state, as a worker that dies does.
        exit(70);
    }
    if let Some(reason) = mode.strip_prefix("blocked:") {
        // A person's to fix: no failure, the counter as it was.
        write_state(
            &data,
            &job,
            "blocked",
            0,
            serde_json::json!({
                "reason": reason,
                "probe": "mail_automation:-1743",
                "window": "fake block",
            }),
        );
        exit(0);
    }
    if mode == "waiting_mail" || mode.starts_with("waiting_mail:") {
        write_state(&data, &job, "waiting_mail", 0, serde_json::json!({}));
        hold(&data, cap_of(mode, 600));
        failed(&data);
        exit(0);
    }
    if mode == "live" || mode.starts_with("live:") {
        hold(&data, cap_of(mode, 600));
    }
    if let Some(secs) = mode.strip_prefix("sleep:") {
        let secs: u64 = secs
            .parse()
            .unwrap_or_else(|_| panic!("fake crawl: sleep:<seconds>, got {mode:?}"));
        std::thread::sleep(Duration::from_secs(secs));
    }

    let ms = now_ms();
    // The disk pass (dec-nnrtcj): `disk-done` stages three messages read
    // from disk, ROWIDs 101-103, with bodies (101's body holds a word no
    // title has, `zephyrquill`; 102's title one no body has, `larkspur`);
    // `disk-removal` stages only the removal of 102 (dec-0zw4ws), as a
    // pass resumed from its snapshot does after a message left Mail. Both
    // end `done` as a finished disk pass does: the watermark at the pass's
    // start, `mail_source: disk`, no reason and no backfill key.
    if mode == "disk-done" || mode == "disk-removal" {
        let lines: Vec<Value> = if mode == "disk-done" {
            [
                (
                    "101",
                    "Disk mail one",
                    "The zephyrquill sits in this body only.",
                ),
                ("102", "Larkspur agenda", "Items for the meeting."),
                ("103", "Disk mail three", "A third body."),
            ]
            .iter()
            .map(|(id, title, body)| {
                serde_json::json!({
                    "app": "mail", "id": id, "account": "main", "container": "INBOX",
                    "title": title, "content": body, "participants": "a@example.com",
                    "start_ms": ms as i64, "updated_ms": ms as i64,
                    "read": false, "flagged": false,
                })
            })
            .collect()
        } else {
            vec![
                serde_json::json!({ "app": "mail", "account": "main", "id": "102", "removed": true }),
            ]
        };
        let batch: String = lines.iter().map(|line| format!("{line}\n")).collect();
        write_private(
            &staging.join(format!("fake-{pid}-0.jsonl")),
            batch.as_bytes(),
        );
        write_state(
            &data,
            &job,
            "done",
            lines.len() as u64,
            serde_json::json!({
                "failures": 0,
                "mail_completed_at": start_ms,
                "mail_source": "disk",
                "mail_source_reason": null,
                "backfill_edge_ms": null,
                "backfill_complete": null,
                "mirrors": synced_mirrors(&job, start_ms),
            }),
        );
        exit(0);
    }
    // `fallback:<reason>`: the disk could not be used, so the pass ran over
    // Apple Events (the three records below, the backfill at the horizon)
    // and says why in `mail_source_reason`.
    let fallback = mode.strip_prefix("fallback:");
    let mut batch = String::new();
    for i in 1..=3u32 {
        batch.push_str(
            &serde_json::json!({
                "app": "mail",
                "id": format!("m{i}"),
                "account": "main",
                "container": "INBOX",
                "title": format!("Fake mail {i}"),
                "content": format!("Record {i} of the stand-in crawl."),
                "updated_ms": ms as i64,
            })
            .to_string(),
        );
        batch.push('\n');
    }
    write_private(
        &staging.join(format!("fake-{pid}-0.jsonl")),
        batch.as_bytes(),
    );
    // Done: the watermark at the pass's start (its plan time), the backfill
    // at the horizon or, for `partial`, short of it, every mirror synced.
    let (edge_ms, complete) = if mode == "partial" {
        (start_ms.saturating_sub(100 * DAY_MS), false)
    } else {
        (start_ms.saturating_sub(HORIZON_MS), true)
    };
    let mut done = serde_json::json!({
        "failures": 0,
        "mail_completed_at": start_ms,
        "backfill_edge_ms": edge_ms,
        "backfill_complete": complete,
        "mirrors": synced_mirrors(&job, start_ms),
    });
    if let Some(reason) = fallback {
        done["mail_source"] = Value::from("apple_events");
        done["mail_source_reason"] = Value::from(reason);
    }
    write_state(&data, &job, "done", 3, done);
    exit(0);
}
