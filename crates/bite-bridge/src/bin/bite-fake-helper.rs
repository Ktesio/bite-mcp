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
//! `fake-crawl-calls`, so a test can count how often it started. The mode
//! needs three things to agree, so a stray variable in a shell cannot turn
//! a test run into writes in a real data dir: `BITE_FAKE_CRAWL` (the
//! behaviour), `BITE_FAKE_CRAWL_DIR` (the data dir to write in, never
//! `$HOME`), and the binary's own name being `bite-crawl`. `BITE_FAKE_CRAWL`
//! picks the behaviour:
//! - `done`        stage one batch of three mail records, report `done`
//! - `sleep:<s>`   report `running`, sleep s seconds, then as `done`
//! - `fail`        report `failed` with the failure count raised, stage nothing

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::exit;

use serde_json::Value;

fn main() {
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

/// Serializes response printing across handler threads.
static PRINT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Stand in for `bite-crawl`. Same files as the real worker writes
/// (`batches/*.jsonl`, `crawl-state.json`), written the same way: born
/// 0600, through a temporary and a rename. Never returns.
/// Is this binary running under the name a test gives the crawl worker?
fn executable_is_named_bite_crawl() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_name().map(|name| name == "bite-crawl"))
        .unwrap_or(false)
}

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

    /// The crawl state the control plane reads. Only a finished crawl moves
    /// the watermark, as in the real worker.
    fn write_state(data: &Path, job: &str, state: &str, processed: u64, failures: u64, ms: u64) {
        let mut obj = serde_json::json!({
            "job_id": job,
            "state": state,
            "processed": processed,
            "found": processed,
            "window": "fake",
            "skipped": 0,
            "failures": failures,
            "updated_at": rfc3339(ms),
        });
        if state == "done" {
            obj["mail_completed_at"] = serde_json::json!(ms);
        }
        write_private(
            &data.join("crawl-state.json"),
            format!("{obj}\n").as_bytes(),
        );
    }

    fn failures_before(data: &Path) -> u64 {
        std::fs::read_to_string(data.join("crawl-state.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| v.get("failures").and_then(Value::as_u64))
            .unwrap_or(0)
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

    let job = format!("fake-{pid}");
    if mode == "fail" {
        write_state(
            &data,
            &job,
            "failed",
            0,
            failures_before(&data) + 1,
            now_ms(),
        );
        exit(0);
    }
    if let Some(secs) = mode.strip_prefix("sleep:") {
        let secs: u64 = secs
            .parse()
            .unwrap_or_else(|_| panic!("fake crawl: sleep:<seconds>, got {mode:?}"));
        write_state(&data, &job, "running", 0, failures_before(&data), now_ms());
        std::thread::sleep(Duration::from_secs(secs));
    }

    let ms = now_ms();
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
    write_state(&data, &job, "done", 3, 0, ms);
    exit(0);
}
