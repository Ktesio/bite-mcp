//! End-to-end MCP stdio smoke test: launches `bite mcp` with the scripted
//! fake helper and exercises the protocol surface.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

#[allow(dead_code)] // each test binary takes the part of this it needs
mod common;

/// The fake helper is a bin of bite-bridge; locate it in the shared target dir.
fn fake_helper_path() -> std::path::PathBuf {
    let exe = std::env::current_exe().expect("test exe");
    let dir = exe.parent().expect("test exe dir");
    let debug_dir = profile_dir_from(dir);
    let candidate = debug_dir.join("bite-fake-helper");
    common::ensure_fake_helper(&candidate);
    assert!(
        candidate.exists(),
        "bite-fake-helper not built at {} — run `cargo test --workspace`",
        candidate.display()
    );
    candidate
}

/// `target/<profile>/` from the directory the test binary runs from.
/// Cargo ≤1.99 runs integration-test binaries from `target/<profile>/deps/`;
/// Cargo 1.100 runs them from `target/<profile>/build/<package>/<hash>/out/`.
/// Workspace bins (like `bite-fake-helper`) are uplifted to
/// `target/<profile>/` under both layouts, so climb back to it from either.
fn profile_dir_from(dir: &std::path::Path) -> std::path::PathBuf {
    if dir.ends_with("out") {
        let mut profile = dir.to_path_buf();
        profile.pop(); // out
        profile.pop(); // <hash>
        profile.pop(); // <package>
        if profile.ends_with("build") {
            profile.pop(); // build → .../target/<profile>/
            return profile;
        }
    }
    dir.ancestors().nth(1).expect("target dir").to_path_buf()
}

#[cfg(test)]
mod locator_tests {
    use super::profile_dir_from;
    use std::path::PathBuf;

    #[test]
    fn deps_layout_climbs_one_hop() {
        // Cargo ≤1.99: the integration-test binary sits in deps/.
        assert_eq!(
            profile_dir_from(&PathBuf::from("/t/debug/deps")),
            PathBuf::from("/t/debug")
        );
    }

    #[test]
    fn cargo_1100_build_dir_layout_climbs_four_hops() {
        // Cargo 1.100: the test binary runs from build/<package>/<hash>/out/.
        assert_eq!(
            profile_dir_from(&PathBuf::from(
                "/t/debug/build/bite-mcp/1040faffb66f9d83/out"
            )),
            PathBuf::from("/t/debug")
        );
        assert_eq!(
            profile_dir_from(&PathBuf::from("/t/release/build/bite-mcp/0123abcd/out")),
            PathBuf::from("/t/release")
        );
    }

    #[test]
    fn out_dir_outside_build_package_hash_is_left_to_the_default_climb() {
        // An `out/` that is not under build/<package>/<hash>/ keeps the
        // one-hop behaviour instead of misreading the layout.
        assert_eq!(
            profile_dir_from(&PathBuf::from("/t/debug/x/out")),
            PathBuf::from("/t/debug/x")
        );
    }
}

struct McpProc {
    child: Child,
    stdin: std::process::ChildStdin,
    reader: BufReader<std::process::ChildStdout>,
    next_id: i64,
    /// Scenario file for the spawned server; lives (and is deleted) with the
    /// proc — held only for its Drop.
    _scenario: Option<tempfile::NamedTempFile>,
    /// Same file as `_scenario`, addressable for mid-test rewrites.
    scenario_path: std::path::PathBuf,
    /// Per-proc isolated data dir (HOME + XDG_DATA_HOME) — held for its
    /// Drop; see `start_scenario`.
    _data_dir: tempfile::TempDir,
}

impl McpProc {
    fn start() -> Self {
        Self::start_scenario(json!({ "echo": true }), &[])
    }

    /// Start with an explicit helper scenario and extra env for the server
    /// process (e.g. `BITE_TIMEOUT_SECS` to bound per-call budgets).
    fn start_scenario(scenario: Value, extra_env: &[(&str, &str)]) -> Self {
        // Isolated data dir: the durable idempotency ledger lives under
        // the data dir (HOME on macOS, XDG_DATA_HOME on Linux), and keyed
        // smoke tests must never read or write the developer's real
        // ledger — a shared one also fails on a second run (the first
        // run's pins are still on disk).
        let data_dir = tempfile::Builder::new()
            .prefix("bite-mcp-smoke-data-")
            .tempdir()
            .expect("isolated data dir");
        Self::start_in(data_dir, scenario, extra_env)
    }

    /// Start against `data_dir`, a data dir the test prepared first: what
    /// the server has to find there (a stand-in crawl worker) is in place
    /// before the first request.
    fn start_in(data_dir: tempfile::TempDir, scenario: Value, extra_env: &[(&str, &str)]) -> Self {
        let mut scenario_file = tempfile::Builder::new()
            .prefix("bite-mcp-smoke-")
            .suffix(".json")
            .tempfile()
            .expect("scenario temp file");
        write!(scenario_file, "{}", scenario).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
        cmd.args(["mcp"])
            .env("BITE_HELPER_BIN", fake_helper_path())
            .env("BITE_FAKE_SCENARIO", scenario_file.path())
            .env("HOME", data_dir.path())
            .env("XDG_DATA_HOME", data_dir.path())
            .envs(extra_env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = cmd.spawn().expect("spawn bite mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            scenario_path: scenario_file.path().to_path_buf(),
            child,
            stdin,
            reader: BufReader::new(stdout),
            next_id: 0,
            _scenario: Some(scenario_file),
            _data_dir: data_dir,
        }
    }

    /// Replace the helper scenario on disk — only a helper (re)spawned after
    /// this point reads the new content; a live one keeps its old script.
    fn rewrite_scenario(&self, scenario: Value) {
        std::fs::write(&self.scenario_path, scenario.to_string()).expect("rewrite scenario");
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let line =
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params });
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
        let mut buf = String::new();
        self.reader.read_line(&mut buf).expect("response line");
        let v: Value = serde_json::from_str(buf.trim()).expect("valid json response");
        assert_eq!(v["id"], json!(self.next_id));
        v["result"].clone()
    }

    /// One raw request returning the full response object (errors included).
    fn request_raw(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let line =
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params });
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
        let mut buf = String::new();
        self.reader.read_line(&mut buf).expect("response line");
        serde_json::from_str(buf.trim()).expect("valid json response")
    }

    /// Write several requests back-to-back WITHOUT waiting for any response
    /// (JSON-RPC pipelining — the server dispatches each request on its own
    /// thread), then read exactly one response per request, bucketed by id:
    /// completion order is free. Returns the full response objects (errors
    /// included) keyed by the JSON-RPC request id.
    fn request_pipelined(
        &mut self,
        entries: &[(&str, Value)],
    ) -> std::collections::HashMap<i64, Value> {
        for (method, params) in entries {
            self.next_id += 1;
            let line =
                json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params });
            writeln!(self.stdin, "{line}").unwrap();
        }
        self.stdin.flush().unwrap();
        let mut out = std::collections::HashMap::new();
        for _ in entries {
            let mut buf = String::new();
            self.reader.read_line(&mut buf).expect("response line");
            let v: Value = serde_json::from_str(buf.trim()).expect("valid json response");
            let id = v["id"].as_i64().expect("response id");
            assert!(
                out.insert(id, v).is_none(),
                "duplicate response for the same request id"
            );
        }
        out
    }
}

impl Drop for McpProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(target_os = "macos")]
/// What `ps` says of `pid`: its state letter, then its executable's
/// name. Empty when there is no such process. `Z` is one that exited and
/// waits to be collected.
fn ps_line(pid: i32) -> String {
    std::process::Command::new("/bin/ps")
        .args(["-o", "stat= -o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
/// Ends the crawl a test's server started, however the test ends. The
/// stand-in worker leaves on its own, but nothing may outlive the HOME it
/// was started in.
struct Crawl(std::path::PathBuf);

#[cfg(target_os = "macos")]
impl Drop for Crawl {
    fn drop(&mut self) {
        let Ok(text) = std::fs::read_to_string(self.0.join("crawl.pid")) else {
            return;
        };
        let Ok(pid) = text.trim().parse::<i32>() else {
            return;
        };
        // A pid read from disk is signalled only when `ps` shows the
        // stand-in's name and a process that has not exited: the number
        // can be anyone's by now, and a finished one still answers
        // `kill -0` until its parent collects it.
        let line = ps_line(pid);
        let mut columns = line.splitn(2, char::is_whitespace);
        let state = columns.next().unwrap_or("");
        let name = columns.next().unwrap_or("");
        // The whole path, under this test's HOME: the developer's own
        // indexer runs a worker of the same name.
        let ours = name == self.0.join("bin").join("bite-crawl").display().to_string();
        if state.is_empty() || state.starts_with('Z') || !ours {
            return;
        }
        // SAFETY: a plain SIGTERM to a process this test's server started.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let line = ps_line(pid);
            let gone = line.is_empty() || line.starts_with('Z');
            if gone || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

#[cfg(target_os = "macos")]
fn wait_until(what: &str, secs: u64, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while !ready() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// int-wnwg1w#ac5: while the indexer is on duty, a Mail search through
/// `bite mcp` starts no crawl. It is on duty while it is registered as a
/// login item and its daemon is alive, or it was registered a moment ago.
/// Registered with no daemon it is not, and the same search starts a
/// crawl, as it does with nothing registered. The agent is registered
/// the way a person would, with launchctl replaced by the stand-in.
#[cfg(target_os = "macos")]
#[test]
fn a_mail_search_lazy_spawn_stands_down_while_the_indexer_is_on_duty() {
    let data_dir = tempfile::Builder::new()
        .prefix("bite-mcp-smoke-home-")
        .tempdir()
        .expect("isolated HOME");
    let home = data_dir.path().to_path_buf();
    let bite_data = home.join("Library/Application Support/bite");
    std::fs::create_dir_all(bite_data.join("bin")).expect("bin dir");
    std::fs::copy(fake_helper_path(), bite_data.join("bin").join("bite-crawl"))
        .expect("install the stand-in crawl worker");
    let crawl_dir = bite_data.display().to_string();
    let mut mcp = McpProc::start_in(
        data_dir,
        json!({ "echo": true }),
        &[
            ("BITE_FAKE_CRAWL", "done"),
            ("BITE_FAKE_CRAWL_DIR", &crawl_dir),
        ],
    );
    let _crawl = Crawl(bite_data.clone());
    let calls = bite_data.join("fake-crawl-calls");
    let starts = || {
        std::fs::read_to_string(&calls)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    };
    let launchctl = common::stand_in(&home);
    let plist = home
        .join("Library/LaunchAgents")
        .join(format!("{}.plist", common::LABEL));
    let agent = |verb: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
        cmd.env("HOME", &home)
            .env("BITE_HELPER_BIN", fake_helper_path())
            .stdin(Stdio::null());
        common::stand_in_env(&mut cmd, &launchctl, &home);
        let out = cmd
            .args(["daemon", verb, "--json"])
            .output()
            .expect("run bite daemon");
        assert!(
            out.status.success(),
            "bite daemon {verb}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    // The plist's time is this test's to set: dated to now, the agent
    // reads as starting; dated long ago, as registered with no daemon
    // unless one is alive.
    let date_plist = |ago: std::time::Duration| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&plist)
            .expect("the plist")
            .set_modified(std::time::SystemTime::now() - ago)
            .expect("date the plist");
    };
    // One Mail search, as a client sends it: the index is asked for
    // first. A crawl the server started is recorded before it answers.
    let search = |mcp: &mut McpProc| {
        mcp.request(
            "tools/call",
            json!({ "name": "index_status", "arguments": {} }),
        );
        mcp.request(
            "tools/call",
            json!({ "name": "mail_messages_search", "arguments": { "query": "quarterly" } }),
        );
    };
    // What a spawn by the server leaves at once: it writes `crawl.pid`
    // before it answers. The worker's own record comes later, so that is
    // looked at too, after a moment.
    let pid_file = bite_data.join("crawl.pid");
    let pid_stamp = || {
        std::fs::metadata(&pid_file)
            .ok()
            .and_then(|m| m.modified().ok())
    };
    let no_spawn_by_the_server = |before: Option<std::time::SystemTime>, why: &str| {
        let after = pid_stamp();
        assert!(
            after == before || (before.is_some() && after.is_none()),
            "{why}: the server wrote {after:?} where there was {before:?}"
        );
    };
    let recorded = |n: usize, why: &str| {
        std::thread::sleep(std::time::Duration::from_millis(2_000));
        assert_eq!(starts(), n, "{why}");
    };

    // Registered a moment ago: the daemon's job, so the server starts
    // nothing.
    agent("install");
    let before = pid_stamp();
    search(&mut mcp);
    no_spawn_by_the_server(
        before,
        "a registered agent leaves the crawls to the daemon, but the server started one",
    );
    recorded(0, "and no worker was started");

    // Registered long ago, its daemon alive: still the daemon's job. The
    // daemon starts a crawl of its own first, since nothing was ever
    // crawled: it is made to fail, so it stages no rows and a search from
    // the index is still a search that could start one. That crawl is
    // counted, and it is the only one.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
    cmd.env("HOME", &home)
        .env("BITE_FAKE_CRAWL", "fail")
        .env("BITE_FAKE_CRAWL_DIR", &crawl_dir)
        .args(["daemon", "run", "--interval-secs", "1", "--json"])
        .stdin(Stdio::null());
    let daemon = common::Started::start(cmd);
    // The daemon is alive to a reader from its first heartbeat on.
    let heartbeat = bite_data.join("indexer-state.json");
    wait_until("the daemon's first tick", 90, || {
        std::fs::read(&heartbeat)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|beat| beat["pid"].as_u64() == Some(u64::from(daemon.id())))
    });
    let crawl_state = bite_data.join("crawl-state.json");
    wait_until("the daemon's first crawl", 90, || {
        std::fs::read(&crawl_state)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|state| state["state"] == json!("failed"))
    });
    assert_eq!(starts(), 1, "the daemon's crawl, and only that one");
    // Make a crawl due again without the daemon starting one: it spaces
    // its own starts, so from here only a server could.
    let _ = std::fs::remove_file(&crawl_state);
    let _ = std::fs::remove_file(bite_data.join("crawl.pid"));
    date_plist(std::time::Duration::from_secs(3_600));
    let before = pid_stamp();
    search(&mut mcp);
    no_spawn_by_the_server(
        before,
        "a live daemon leaves no crawl to the server, but the server started one",
    );
    recorded(1, "the daemon's crawl is still the only one");

    // Registered, with no daemon: as with nothing registered, the search
    // starts one. The server keeps an alive verdict for five seconds, so
    // it is searched again until that has passed and the gate opens.
    daemon.stop(10);
    date_plist(std::time::Duration::from_secs(3_600));
    wait_until("the lazy spawn's crawl", 60, || {
        search(&mut mcp);
        starts() == 2
    });
}

#[test]
fn mcp_end_to_end() {
    let mut mcp = McpProc::start();

    // initialize
    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["protocolVersion"], json!("2025-06-18"));
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));
    assert!(init["capabilities"]["tools"].is_object());

    // tools/list: full surface
    let tools = mcp.request("tools/list", json!({}));
    let names: Vec<&str> = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.len() >= 38,
        "expected >=38 tools, got {}",
        names.len()
    );
    for required in [
        "calendar_event_create",
        "calendar_availability",
        "reminders_create",
        "mail_send",
        "mail_attachment_save",
        "notes_create",
        "contacts_search",
        "messages_history",
    ] {
        assert!(names.contains(&required), "missing tool {required}");
    }
    // schemas present
    let create = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == json!("calendar_event_create"))
        .unwrap();
    assert_eq!(
        create["inputSchema"]["properties"]["title"]["type"],
        json!("string")
    );

    // tools/call routes through to the helper
    let call = mcp.request(
        "tools/call",
        json!({
            "name": "calendar_list_calendars",
            "arguments": {}
        }),
    );
    assert_eq!(call["isError"], json!(false));
    let text = call["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["ok"], json!(true));

    // resources
    let resources = mcp.request("resources/list", json!({}));
    assert!(resources["resources"].as_array().unwrap().len() >= 5);
    let read = mcp.request("resources/read", json!({ "uri": "bite://calendars" }));
    assert_eq!(read["contents"][0]["uri"], json!("bite://calendars"));

    // prompts
    let prompts = mcp.request("prompts/list", json!({}));
    let pnames: Vec<&str> = prompts["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(pnames.contains(&"plan-my-week"));
    let got = mcp.request("prompts/get", json!({ "name": "daily-brief" }));
    assert!(got["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("brief"));

    // unknown method → -32601
    self::assert_unknown_method(&mut mcp);
}

fn assert_unknown_method(mcp: &mut McpProc) {
    mcp.next_id += 1;
    let line =
        json!({ "jsonrpc": "2.0", "id": mcp.next_id, "method": "no/such/method", "params": {} });
    writeln!(mcp.stdin, "{line}").unwrap();
    mcp.stdin.flush().unwrap();
    let mut buf = String::new();
    mcp.reader.read_line(&mut buf).unwrap();
    let v: Value = serde_json::from_str(buf.trim()).unwrap();
    assert_eq!(v["error"]["code"], json!(-32601));
}

/// A wedged helper (alive but stuck past the per-call budget) must surface a
/// timeout error, be recycled, and NOT have its call blindly replayed; the
/// next call must succeed through a fresh helper instead of queueing behind
/// the stuck one.
#[test]
fn wedged_helper_times_out_and_recycles() {
    let mut mcp = McpProc::start_scenario(
        json!({ "echo": true, "sleep_ms_per_call": 30_000 }),
        &[("BITE_TIMEOUT_SECS", "1")],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // sleeps past the 1s budget → timeout error that says the helper was
    // recycled and the call abandoned (with a fix hint), not a JSON-RPC hang
    let resp = mcp.request_raw(
        "tools/call",
        json!({ "name": "calendar_list_calendars", "arguments": {} }),
    );
    assert_eq!(resp["error"]["code"], json!(-32000));
    let msg = resp["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("recycled"),
        "message should mention the recycle: {msg}"
    );
    assert!(
        msg.contains("abandoned"),
        "message should mention the abandoned call: {msg}"
    );
    assert!(
        msg.contains("fix:"),
        "message should carry the fix hint: {msg}"
    );

    // recovery: only a respawned helper reads the rewritten scenario — if the
    // wedged process were still behind the handle, this call would time out
    mcp.rewrite_scenario(json!({ "echo": true }));
    let call = mcp.request(
        "tools/call",
        json!({ "name": "calendar_list_calendars", "arguments": {} }),
    );
    assert_eq!(call["isError"], json!(false));
    let text = call["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["ok"], json!(true));
}

/// When the helper DIES mid-call (process exit, not a wedge), read-only tools
/// are transparently replayed against the respawned helper — the caller never
/// notices. The rewrite discriminator proves the replay really went to a
/// fresh process: the first helper is spawned lazily by a warm-up call (so
/// it holds the spawn-time script whose only scripted response for the
/// method is to exit), while a respawn re-reads the rewritten file.
#[test]
fn helper_death_replays_read_tools_transparently() {
    let mut mcp = McpProc::start_scenario(
        json!({ "echo": true, "responses": { "calendar.list_calendars": [{ "exit": true }] } }),
        &[],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // Warm-up: spawns the first helper NOW, while the scenario file still
    // holds the exit script (helpers read the file once, at spawn).
    let warmup = mcp.request(
        "tools/call",
        json!({ "name": "notes_folders", "arguments": {} }),
    );
    assert_eq!(warmup["isError"], json!(false));

    // The respawned helper reads this script; the live one keeps its exit
    // entry queued and dies on the call.
    mcp.rewrite_scenario(json!({ "echo": true }));

    let call = mcp.request(
        "tools/call",
        json!({ "name": "calendar_list_calendars", "arguments": {} }),
    );
    assert_eq!(call["isError"], json!(false));
    let text = call["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["ok"], json!(true));
}

/// A mutating tool (mail_send) whose helper died mid-call must NOT be
/// replayed — the first attempt may already have committed, and a blind
/// retry could double-send. The guard must still respawn the helper. The
/// rewrite discriminator: if a replay happened, it would hit the respawned
/// helper (which reads the rewritten script and answers with a marker) and
/// the call would SUCCEED; with the guard the caller gets an explicit
/// not-replayed error instead.
#[test]
fn helper_death_never_replays_mutating_tools() {
    let mut mcp = McpProc::start_scenario(
        json!({ "echo": true, "responses": { "mail.send": [{ "exit": true }] } }),
        &[],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // Warm-up read: spawns the first helper on the exit script.
    let warmup = mcp.request(
        "tools/call",
        json!({ "name": "calendar_list_calendars", "arguments": {} }),
    );
    assert_eq!(warmup["isError"], json!(false));

    // Any replay would consume THIS response and return success — proving
    // the discriminator catches an unguarded retry.
    mcp.rewrite_scenario(json!({
        "echo": true,
        "responses": { "mail.send": [{ "sent": true, "would_be": "a second dispatch" }] }
    }));

    let resp = mcp.request_raw(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "body": "x" }
        }),
    );
    assert_eq!(resp["error"]["code"], json!(-32000));
    let msg = resp["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("not replayed"),
        "message should say the call was not replayed: {msg}"
    );
    assert!(
        msg.contains("may or may not have taken effect"),
        "message should disclose the uncertain outcome: {msg}"
    );
    assert!(
        msg.contains("fix:"),
        "message should carry the fix hint: {msg}"
    );

    // The helper WAS respawned: a follow-up read succeeds through the fresh
    // process (which serves the rewritten script).
    let call = mcp.request(
        "tools/call",
        json!({ "name": "calendar_list_calendars", "arguments": {} }),
    );
    assert_eq!(call["isError"], json!(false));
}

/// A mutating tool (mail_send) whose helper died BEFORE the request was
/// delivered IS safely replayed against the respawned helper: an unsent
/// death (transport already torn down when the call was made) proves
/// nothing ran the first time, so a retry cannot double-send. The rewrite
/// discriminator proves the replay really reached the fresh process: the
/// respawned helper reads the rewritten script and answers with a marker
/// only a replay would return.
#[test]
fn unsent_death_replays_mutating_tools_safely() {
    let mut mcp = McpProc::start_scenario(json!({ "echo": true, "exit_after_ms": 1000 }), &[]);

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // Warm-up read: spawns helper H1 now; it echoes and then exits on its
    // own ~200ms later (quiet death, nothing pending).
    let warmup = mcp.request(
        "tools/call",
        json!({ "name": "notes_folders", "arguments": {} }),
    );
    assert_eq!(warmup["isError"], json!(false));

    // Wait past H1's death so the mail_send below finds the transport
    // already torn down (unsent death) rather than racing a mid-call
    // death (ambiguous, correctly NOT replayed). The 2.5s margin covers
    // slow runners where the warm-up itself eats into the 1s deadline.
    std::thread::sleep(std::time::Duration::from_millis(2500));

    // Only the respawned helper reads this script; the replay must consume
    // its marker response and succeed.
    mcp.rewrite_scenario(json!({
        "echo": true,
        "responses": { "mail.send": [{ "sent": true, "delivered_by": "safe-replay" }] }
    }));

    let call = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "body": "x" }
        }),
    );
    assert_eq!(call["isError"], json!(false));
    let text = call["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        parsed["delivered_by"],
        json!("safe-replay"),
        "the mutating call must be replayed against the respawned helper"
    );
}

/// `mail_send` with a client-supplied `idempotency_key`: the first
/// completed attempt's outcome is recorded, and a repeated call with the
/// same key replays it VERBATIM without dispatching a second send. The
/// scripted queue is the discriminator: it holds two distinct responses, so
/// an un-deduped second call would consume the second response — asserting
/// the first response comes back again proves the helper was never asked.
/// A different key is a fresh send and does consume the next response.
#[test]
fn idempotency_key_replays_outcome_without_resending() {
    let mut mcp = McpProc::start_scenario(
        json!({
            "echo": true,
            "responses": { "mail.send": [
                { "sent": true, "message_id": "first-attempt" },
                { "sent": true, "message_id": "second-dispatch" }
            ] }
        }),
        &[],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    let args = json!({
        "name": "mail_send",
        "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-1" }
    });
    let first = mcp.request("tools/call", args.clone());
    assert_eq!(first["isError"], json!(false));
    assert_eq!(
        first["structuredContent"]["message_id"],
        json!("first-attempt")
    );

    // Same key: the recorded outcome, not the queued second dispatch.
    let repeat = mcp.request("tools/call", args);
    assert_eq!(repeat["isError"], json!(false));
    assert_eq!(
        repeat["structuredContent"]["message_id"],
        json!("first-attempt"),
        "a repeated idempotency_key must replay the recorded outcome — \
         consuming 'second-dispatch' here would prove a second dispatch"
    );

    // A different key is a fresh send: it consumes the next queued response.
    let fresh = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-2" }
        }),
    );
    assert_eq!(fresh["isError"], json!(false));
    assert_eq!(
        fresh["structuredContent"]["message_id"],
        json!("second-dispatch")
    );
}

/// A key REUSED with different arguments must be refused
/// (`idempotency_key_reused`), never replayed: a replay would return the
/// first call's success while the second mail is silently never sent. The
/// queued second response staying UNCONSUMED is the proof — a fresh-key
/// call afterwards receives it, showing the refused call never dispatched.
#[test]
fn idempotency_key_reused_with_different_arguments_is_refused() {
    let mut mcp = McpProc::start_scenario(
        json!({
            "echo": true,
            "responses": { "mail.send": [
                { "sent": true, "message_id": "first-attempt" },
                { "sent": true, "message_id": "second-dispatch" }
            ] }
        }),
        &[],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // First call under k-1: dispatches, outcome recorded.
    let first = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-1" }
        }),
    );
    assert_eq!(first["isError"], json!(false));
    assert_eq!(
        first["structuredContent"]["message_id"],
        json!("first-attempt")
    );

    // Same key, DIFFERENT subject: refused with the reuse error — the
    // recorded outcome describes a different send.
    let reused = mcp.request_raw(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "other", "idempotency_key": "k-1" }
        }),
    );
    assert_eq!(reused["error"]["code"], json!(-32000));
    let msg = reused["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("idempotency_key_reused"),
        "a key reused with different arguments must be refused, got: {msg}"
    );
    assert!(
        msg.contains("different arguments"),
        "the refusal must name the argument mismatch, got: {msg}"
    );

    // The refused call never dispatched: a fresh key consumes the
    // still-queued second response.
    let fresh = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-2" }
        }),
    );
    assert_eq!(fresh["isError"], json!(false));
    assert_eq!(
        fresh["structuredContent"]["message_id"],
        json!("second-dispatch"),
        "the refused reuse must not have dispatched — the queued response \
         is still here for the next caller"
    );
}

/// An idempotency key whose attempt failed AMBIGUOUSLY (helper died
/// mid-call — it may already have sent the mail) is pinned: a retry with
/// the same key is refused with `idempotency_unknown` even though a fresh
/// helper is available and would happily send again (the rewrite makes the
/// respawned helper answer with a marker — only a broken guard would
/// return it). A fresh key then goes through normally.
#[test]
fn idempotency_key_refuses_retry_after_ambiguous_death() {
    let mut mcp = McpProc::start_scenario(
        json!({ "echo": true, "responses": { "mail.send": [{ "exit": true }] } }),
        &[],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // First attempt with a key: the helper dies mid-call — ambiguous, the
    // transport guard refuses the replay AND the key is pinned unknown.
    let died = mcp.request_raw(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-amb" }
        }),
    );
    assert_eq!(died["error"]["code"], json!(-32000));
    let msg = died["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("not replayed"),
        "ambiguous death must keep the transport guard, got: {msg}"
    );

    // The respawned helper would answer with this marker — a same-key retry
    // must NOT reach it.
    mcp.rewrite_scenario(json!({
        "echo": true,
        "responses": { "mail.send": [{ "sent": true, "delivered_by": "respawned-helper" }] }
    }));

    let retry = mcp.request_raw(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-amb" }
        }),
    );
    assert_eq!(retry["error"]["code"], json!(-32000));
    let msg = retry["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("idempotency_unknown"),
        "same-key retry after an ambiguous death must be refused by the key guard, got: {msg}"
    );

    // A fresh key is a new send and does go through the (rewritten) helper.
    let fresh = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-after" }
        }),
    );
    assert_eq!(fresh["isError"], json!(false));
    assert_eq!(
        fresh["structuredContent"]["delivered_by"],
        json!("respawned-helper")
    );
}

/// A KEYED mail_send whose call TIMED OUT (helper wedged mid-call after the
/// request was written — it may already have sent the mail) must pin the
/// key as `idempotency_unknown`: an identical retry is refused instead of
/// dispatching again. This pins the `request_written` flag on the timeout
/// arm (mcp.rs) — the double-send case the feature exists to stop: if that
/// flag were dropped, the timeout would RELEASE the key and the retry
/// would dispatch a second send while every test still passed.
#[test]
fn idempotency_key_pinned_after_timeout_refuses_identical_retry() {
    let mut mcp = McpProc::start_scenario(
        // No response entries: the helper sleeps 30s before every response,
        // so this scenario's queue is never read — the wedged call is killed
        // at the 1s budget long before any entry would be served.
        json!({
            "echo": true,
            "sleep_ms_per_call": 30_000
        }),
        &[("BITE_TIMEOUT_SECS", "1")],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // Keyed send wedges past the 1s budget: timeout error that says the
    // helper was recycled and the call abandoned (request written, outcome
    // unknown — the key must be pinned, not released).
    let args = json!({
        "name": "mail_send",
        "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-to" }
    });
    let timed_out = mcp.request_raw("tools/call", args.clone());
    assert_eq!(timed_out["error"]["code"], json!(-32000));
    let msg = timed_out["error"]["message"]
        .as_str()
        .expect("error message");
    assert!(
        msg.contains("recycled") && msg.contains("abandoned"),
        "the wedged keyed send must surface the timeout abandonment, got: {msg}"
    );

    // Rewrite to a healthy two-entry scenario BEFORE the retry: only a
    // helper (re)spawned after this point reads it, and the wedged one was
    // already recycled — so every dispatch from here on draws from this
    // queue, in order.
    mcp.rewrite_scenario(json!({
        "echo": true,
        "responses": { "mail.send": [
            { "sent": true, "message_id": "dispatch-1" },
            { "sent": true, "message_id": "dispatch-2" }
        ] }
    }));

    // Identical retry with the SAME key: refused by the key guard with the
    // pinned-unknown code — NOT a dispatch. Under the healthy scenario a
    // leaked dispatch would answer quickly with a queued entry, so the
    // error asserts below catch it here as well.
    let retry = mcp.request_raw("tools/call", args);
    assert_eq!(retry["error"]["code"], json!(-32000));
    let msg = retry["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("idempotency_unknown") && msg.contains("(timeout)"),
        "an identical same-key retry after a timeout must hit the pinned-key \
         refusal naming the ambiguous code, got: {msg}"
    );
    assert!(
        !msg.contains("abandoned"),
        "the refusal must come from the key guard, not a second timed-out \
         dispatch: {msg}"
    );

    // Fresh key: the ONLY legitimate dispatch after the rewrite. It
    // respawns the helper (loading the two-entry scenario) and must get
    // the FIRST entry. If the refused retry above had reached a helper,
    // it would already have consumed "dispatch-1" and this send would
    // answer "dispatch-2" — failing here.
    let fresh = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-after-to" }
        }),
    );
    assert_eq!(fresh["isError"], json!(false));
    assert_eq!(
        fresh["structuredContent"]["message_id"],
        json!("dispatch-1")
    );
}

/// Key validation happens before any helper involvement: an empty key is
/// an `invalid_params` error, not a send.
#[test]
fn idempotency_key_validates_before_dispatch() {
    let mut mcp = McpProc::start_scenario(json!({ "echo": true }), &[]);

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    let resp = mcp.request_raw(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "" }
        }),
    );
    assert_eq!(resp["error"]["code"], json!(-32000));
    let msg = resp["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("idempotency_key") && msg.contains("invalid_params"),
        "empty key must fail validation with a named fix, got: {msg}"
    );
}

/// A helper that dies BEFORE its handshake line fails the spawn with the
/// same `helper_exited` code a mid-call death uses — but provably no
/// request was ever written, so the key must NOT be pinned unknown: an
/// immediate retry with the SAME key dispatches once a healthy helper can
/// spawn. The scripted respawn answer is the discriminator — a pinned key
/// would refuse the retry with `idempotency_unknown` instead of returning
/// the marker.
#[test]
fn spawn_failure_does_not_pin_idempotency_key() {
    let mut mcp = McpProc::start_scenario(json!({ "echo": true, "exit_before_hello": true }), &[]);

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // First attempt: the helper spawn fails at the handshake. The error
    // reuses the ambiguous `helper_exited` code, but nothing was sent.
    let died = mcp.request_raw(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-spawn" }
        }),
    );
    assert_eq!(died["error"]["code"], json!(-32000));
    let msg = died["error"]["message"].as_str().expect("error message");
    assert!(
        msg.contains("helper"),
        "a spawn failure must name the helper, got: {msg}"
    );

    // Only a helper spawned after this point reads the healthy script.
    mcp.rewrite_scenario(json!({
        "echo": true,
        "responses": { "mail.send": [{ "sent": true, "delivered_by": "healthy-respawn" }] }
    }));

    // SAME key: must dispatch — the spawn failure never wrote a request,
    // so the key was never pinned. A pin surfaces as idempotency_unknown.
    let retry = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-spawn" }
        }),
    );
    assert_eq!(retry["isError"], json!(false));
    assert_eq!(
        retry["structuredContent"]["delivered_by"],
        json!("healthy-respawn"),
        "same-key retry after a spawn failure must dispatch to the respawned helper"
    );
}

/// Two requests with the SAME idempotency_key, pipelined back-to-back over
/// one connection while the scripted send is slow: the server serves each
/// on its own thread, so the second must find the key claimed in flight
/// and be refused (`idempotency_in_flight`) instead of dispatching a
/// second concurrent send. Afterwards a same-key call replays the ONE
/// recorded outcome without another dispatch, and a fresh key proves the
/// send path is still healthy.
#[test]
fn concurrent_same_key_pipelined_requests_single_dispatch() {
    let mut mcp = McpProc::start_scenario(
        json!({
            "echo": true,
            "sleep_ms_per_call": 1500,
            "responses": { "mail.send": [
                { "sent": true, "message_id": "pipelined-first" },
                { "sent": true, "message_id": "must-not-double-send" }
            ] }
        }),
        &[],
    );

    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0" }
        }),
    );
    assert_eq!(init["serverInfo"]["name"], json!("bite-mcp"));

    // Both lines are written before either response is read; each request
    // carries the SAME idempotency key (distinct JSON-RPC ids).
    let send_args = || {
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-race" }
        })
    };
    let responses =
        mcp.request_pipelined(&[("tools/call", send_args()), ("tools/call", send_args())]);
    assert_eq!(responses.len(), 2, "one response per pipelined request");

    let mut successes = Vec::new();
    let mut refusals = Vec::new();
    for resp in responses.values() {
        if resp.get("error").is_some() {
            refusals.push(resp.clone());
        } else {
            successes.push(resp["result"].clone());
        }
    }
    assert_eq!(
        successes.len(),
        1,
        "exactly one request may reach the helper while the other is in flight"
    );
    assert_eq!(
        refusals.len(),
        1,
        "the concurrent same-key call must be refused"
    );
    assert_eq!(
        successes[0]["structuredContent"]["message_id"],
        json!("pipelined-first")
    );
    let msg = refusals[0]["error"]["message"]
        .as_str()
        .expect("error message");
    assert!(
        msg.contains("idempotency_in_flight"),
        "the concurrent call must be refused by the in-flight guard, got: {msg}"
    );

    // Settled: a same-key call replays the recorded outcome verbatim —
    // no third dispatch (the replay returns immediately, without the
    // scripted 1.5s per-call sleep).
    let replay = mcp.request("tools/call", send_args());
    assert_eq!(replay["isError"], json!(false));
    assert_eq!(
        replay["structuredContent"]["message_id"],
        json!("pipelined-first"),
        "the settled outcome must replay verbatim"
    );

    // A fresh key dispatches normally — the send path is still healthy.
    let fresh = mcp.request(
        "tools/call",
        json!({
            "name": "mail_send",
            "arguments": { "to": ["a@b.c"], "subject": "hi", "idempotency_key": "k-after" }
        }),
    );
    assert_eq!(fresh["isError"], json!(false));
    assert_eq!(
        fresh["structuredContent"]["message_id"],
        json!("must-not-double-send")
    );
}

/// The serve()-level line-cap contract, driven end to end against the real
/// binary: a line one byte past the 16 MiB cap (MAX_REQUEST_LINE_BYTES in
/// src/mcp.rs — private, keep in sync) is answered with a null-id `-32600`
/// error and the server KEEPS SERVING: the very next well-formed request
/// on the same stream gets its normal reply.
#[test]
fn overlong_line_is_rejected_and_server_keeps_serving() {
    let mut mcp = McpProc::start();
    let cap: usize = 16 * 1024 * 1024; // MAX_REQUEST_LINE_BYTES in src/mcp.rs
    let mut flood = vec![b'a'; cap + 1];
    flood.push(b'\n');
    mcp.stdin.write_all(&flood).unwrap();
    mcp.stdin.flush().unwrap();
    let mut line = String::new();
    mcp.reader.read_line(&mut line).expect("error reply line");
    let reply: Value = serde_json::from_str(line.trim()).expect("valid json error reply");
    assert_eq!(reply["id"], Value::Null, "an unparsed line has no id");
    assert_eq!(reply["error"]["code"], json!(-32600));
    // keep-serving: the next well-formed request parses normally
    let tools = mcp.request("tools/list", json!({}));
    assert!(
        tools["tools"].is_array(),
        "server must keep serving after an overlong line"
    );
}

/// The same rejection must be visible SERVER-SIDE: the Overlong arm answers
/// the client with -32600 AND writes one stderr line per rejected request
/// (stderr is the only operator-facing channel a stdio MCP server has).
/// The log names the cap only — no client bytes ride into it. Uses its own
/// spawn because `McpProc` inherits stderr.
#[test]
fn overlong_line_rejection_is_logged_server_side() {
    let mut scenario_file = tempfile::Builder::new()
        .prefix("bite-mcp-smoke-")
        .suffix(".json")
        .tempfile()
        .expect("scenario temp file");
    write!(scenario_file, "{}", json!({ "echo": true })).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
    cmd.args(["mcp"])
        .env("BITE_HELPER_BIN", fake_helper_path())
        .env("BITE_FAKE_SCENARIO", scenario_file.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn bite mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let stderr = child.stderr.take().unwrap();
    let cap: usize = 16 * 1024 * 1024; // MAX_REQUEST_LINE_BYTES in src/mcp.rs
    let mut flood = vec![b'a'; cap + 1];
    flood.push(b'\n');
    stdin.write_all(&flood).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).expect("error reply line");
    let reply: Value = serde_json::from_str(line.trim()).expect("valid json error reply");
    assert_eq!(reply["error"]["code"], json!(-32600));
    // Close stdin: serve() sees EOF, exits cleanly, and stderr is complete.
    drop(stdin);
    let status = child.wait().expect("server exits on stdin EOF");
    assert!(status.success(), "serve() must exit 0 after client EOF");
    let mut logged = String::new();
    BufReader::new(stderr).read_to_string(&mut logged).unwrap();
    if !logged.contains("bite-mcp: rejected an oversized stdio request line") {
        eprintln!("--- captured stderr ---\n{logged}\n--- end ---");
    }
    assert!(
        logged.contains("bite-mcp: rejected an oversized stdio request line"),
        "the overlong rejection must be logged server-side (marker missing)"
    );
    assert!(
        logged.contains(&format!("(>{cap} bytes)")),
        "the log line must name the cap value"
    );
    assert!(
        !logged.contains("aaaa"),
        "no client-controlled bytes may appear in the log"
    );
}

/// A host that pipes stderr and then closes its read end (stops capturing
/// logs) must not be able to kill the server by sending an overlong line:
/// the rejection log is best-effort, so the -32600 reply still goes out and
/// the session ends only at stdin EOF. With a panicking `eprintln!` the
/// process died right here, before the reply.
#[test]
fn overlong_line_with_closed_stderr_pipe_keeps_serving() {
    let mut scenario_file = tempfile::Builder::new()
        .prefix("bite-mcp-smoke-")
        .suffix(".json")
        .tempfile()
        .expect("scenario temp file");
    write!(scenario_file, "{}", json!({ "echo": true })).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
    cmd.args(["mcp"])
        .env("BITE_HELPER_BIN", fake_helper_path())
        .env("BITE_FAKE_SCENARIO", scenario_file.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn bite mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    // Close the parent's end of the stderr pipe FIRST: from now on every
    // stderr write the child makes fails with EPIPE.
    drop(child.stderr.take().unwrap());
    let cap: usize = 16 * 1024 * 1024; // MAX_REQUEST_LINE_BYTES in src/mcp.rs
    let mut flood = vec![b'a'; cap + 1];
    flood.push(b'\n');
    stdin.write_all(&flood).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).expect("error reply line");
    let reply: Value = serde_json::from_str(line.trim()).expect("valid json error reply");
    assert_eq!(reply["error"]["code"], json!(-32600));
    // Close stdin: serve() sees EOF and exits cleanly — it must NOT have
    // died on the stderr write before the reply was read.
    drop(stdin);
    let status = child.wait().expect("server exits on stdin EOF");
    assert!(
        status.success(),
        "closed stderr pipe must not kill serve() before stdin EOF"
    );
}

/// serve()'s UTF-8 contract, end to end: a line that is not valid UTF-8
/// ends the session (the same contract the `lines()` iterator had) — EOF
/// on stdout and a clean process exit, with no error reply.
#[test]
fn invalid_utf8_line_ends_the_session() {
    let mut mcp = McpProc::start();
    mcp.stdin.write_all(&[0xff, b'\n']).unwrap();
    mcp.stdin.flush().unwrap();
    let mut line = String::new();
    let n = mcp.reader.read_line(&mut line).expect("read to EOF");
    assert_eq!(n, 0, "expected session end (EOF), got output: {line:?}");
    let mut exited = false;
    for _ in 0..100 {
        if let Some(status) = mcp.child.try_wait().expect("try_wait") {
            assert!(status.success(), "clean exit, not a crash: {status}");
            exited = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(exited, "server process must exit after invalid UTF-8");
}
