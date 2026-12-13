//! End-to-end tests of the resident indexer's tick, `bite daemon run`: the
//! real `bite` binary against a temporary HOME with a stand-in crawl
//! worker. Never the real data dir.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

#[allow(dead_code)] // each test binary takes the part of this it needs
mod common;

use common::fake_helper_path;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn rfc3339(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .expect("timestamp")
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only probes; the pid came from this test's children.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn kill(pid: i32) {
    // SAFETY: a plain SIGTERM to a process this test started.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}

/// A temporary HOME with the stand-in crawl worker installed where the
/// control plane looks for `bite-crawl`, so its liveness probe, which
/// checks the process name, sees it.
struct Home {
    dir: tempfile::TempDir,
}

impl Drop for Home {
    fn drop(&mut self) {
        // End whatever crawl the ticks here started, however the test
        // ended: nothing outlives the HOME it was started in.
        if let Some(pid) = self.crawl_pid() {
            kill(pid);
        }
        // And whatever install of the worker they started, known by its
        // command line, never by its pid alone.
        if let Some(pid) = self.install_pid().filter(|pid| is_install_helper(*pid)) {
            kill(pid);
        }
    }
}

/// Is `pid` a `bite install-helper`, by its command line?
fn is_install_helper(pid: i32) -> bool {
    Command::new("/bin/ps")
        .args(["-o", "args=", "-p", &pid.to_string()])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains("install-helper"))
        .unwrap_or(false)
}

impl Home {
    fn new() -> Self {
        let home = Home {
            dir: tempfile::tempdir().expect("temp HOME"),
        };
        common::install_worker(&home.data(), &fake_helper_path());
        home
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn data(&self) -> PathBuf {
        self.path().join("Library/Application Support/bite")
    }

    fn heartbeat(&self) -> PathBuf {
        self.data().join("indexer-state.json")
    }

    /// `bite` against this HOME. The fake helper stands in for the real one,
    /// so no verb compiles or starts it, and an install of the worker a
    /// tick starts finds no toolchain: no test runs a real Swift build.
    fn bite(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
        cmd.env("HOME", self.path())
            .env("BITE_HELPER_BIN", fake_helper_path())
            .env_remove("BITE_FAKE_SCENARIO")
            .stdin(Stdio::null());
        common::no_toolchain(&mut cmd);
        cmd
    }

    /// `bite daemon run`, with the stand-in crawl worker in `behaviour`.
    fn daemon(&self, behaviour: &str, args: &[&str]) -> Command {
        let mut cmd = self.bite();
        cmd.env("BITE_FAKE_CRAWL", behaviour)
            .env("BITE_FAKE_CRAWL_DIR", self.data())
            .arg("daemon")
            .arg("run")
            .args(args);
        cmd
    }

    /// `bite daemon run` from `program`, with the stand-in crawl worker in
    /// `behaviour`: for a daemon that has to run from a path the test can
    /// change.
    fn daemon_from(&self, program: &Path, behaviour: &str, args: &[&str]) -> Command {
        let mut cmd = Command::new(program);
        cmd.env("HOME", self.path())
            .env("BITE_HELPER_BIN", fake_helper_path())
            .env_remove("BITE_FAKE_SCENARIO")
            .env("BITE_FAKE_CRAWL", behaviour)
            .env("BITE_FAKE_CRAWL_DIR", self.data())
            .stdin(Stdio::null())
            .arg("daemon")
            .arg("run")
            .args(args);
        common::no_toolchain(&mut cmd);
        cmd
    }

    fn status(&self) -> Value {
        let out = self
            .bite()
            .args(["index", "status", "--json"])
            .output()
            .expect("run bite index status");
        json_of(&out, "bite index status")
    }

    /// How often the stand-in crawl worker was started.
    fn calls(&self) -> usize {
        std::fs::read_to_string(self.data().join("fake-crawl-calls"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    /// The pid of the first crawl the stand-in ran, once its record can
    /// be read.
    fn first_crawl_pid(&self) -> Option<i32> {
        first_crawl_pid_in(&self.data())
    }

    /// The pid of the install of the worker a tick started, while its
    /// pidfile is there.
    fn install_pid(&self) -> Option<i32> {
        std::fs::read_to_string(self.data().join("install.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    fn crawl_pid(&self) -> Option<i32> {
        std::fs::read_to_string(self.data().join("crawl.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// A finished crawl written `ago`, watermark included.
    fn seed_done(&self, ago: Duration) {
        let ms = now_ms() - ago.as_millis() as u64;
        let state = json!({
            "job_id": "seed",
            "state": "done",
            "processed": 0,
            "found": 0,
            "window": "seed",
            "skipped": 0,
            "failures": 0,
            "updated_at": rfc3339(ms),
            "mail_completed_at": ms,
        });
        std::fs::create_dir_all(self.data()).expect("data dir");
        std::fs::write(
            self.data().join("crawl-state.json"),
            serde_json::to_vec(&state).expect("seed state"),
        )
        .expect("seed crawl state");
    }

    /// Move the crawl state's timestamp back, as if `ago` had passed since
    /// it was written.
    fn age_crawl_state(&self, ago: Duration) {
        let path = self.data().join("crawl-state.json");
        let mut state: Value = serde_json::from_slice(&std::fs::read(&path).expect("crawl state"))
            .expect("state JSON");
        state["updated_at"] = json!(rfc3339(now_ms() - ago.as_millis() as u64));
        std::fs::write(&path, serde_json::to_vec(&state).expect("state JSON"))
            .expect("crawl state");
    }

    /// Move the heartbeat's times back, as if `ago` had passed since that
    /// tick and since it started a crawl: a daemon reads the start back
    /// from here, and keeps the spacing it records.
    fn age_heartbeat(&self, ago: Duration) {
        let path = self.heartbeat();
        let mut beat: Value = serde_json::from_slice(&std::fs::read(&path).expect("heartbeat"))
            .expect("heartbeat JSON");
        let then = now_ms() - ago.as_millis() as u64;
        beat["last_tick_ms"] = json!(then);
        if let Some(started) = beat["crawl_started_ms"].as_u64() {
            beat["crawl_started_ms"] = json!(started.min(then));
        }
        std::fs::write(&path, serde_json::to_vec(&beat).expect("heartbeat JSON"))
            .expect("heartbeat");
    }

    /// Wait until `ready` holds, for at most `secs`.
    fn wait_for(&self, what: &str, secs: u64, ready: impl Fn(&Path) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while !ready(&self.data()) {
            let seen: Vec<String> = std::fs::read_dir(self.data())
                .map(|it| {
                    it.filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; data dir holds {seen:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// End whatever crawl the ticks here started, so nothing outlives the
    /// test.
    fn end_the_crawl(&self) {
        if let Some(pid) = self.crawl_pid() {
            kill(pid);
            self.wait_for("the crawl to be gone", 10, |_| !pid_alive(pid));
        }
    }
}

/// The last tick's action, as the heartbeat on disk records it.
fn last_action(data: &Path) -> Option<String> {
    last_heartbeat(data)?["action"].as_str().map(str::to_string)
}

/// The last tick's heartbeat on disk.
fn last_heartbeat(data: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(data.join("indexer-state.json")).ok()?).ok()
}

/// The pid of the first crawl the stand-in ran under `data`, once its
/// record can be read. The stand-in appends `<pid> <behaviour>` per run
/// and creates the file a moment before the first line is in it, so the
/// file existing is not the record being there.
fn first_crawl_pid_in(data: &Path) -> Option<i32> {
    let text = std::fs::read_to_string(data.join("fake-crawl-calls")).ok()?;
    text.lines().next()?.split_whitespace().next()?.parse().ok()
}

/// The JSON a successful `bite` command printed.
fn json_of(out: &Output, what: &str) -> Value {
    assert!(
        out.status.success(),
        "{what}: exit {:?}\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{what}: not JSON ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn tick(home: &Home, behaviour: &str, what: &str) -> Value {
    json_of(
        &home
            .daemon(behaviour, &["--once", "--json"])
            .output()
            .expect("run one tick"),
        what,
    )
}

/// SIGTERM the daemon and wait for it: it must be gone well within `secs`.
fn stop(daemon: Daemon, secs: u64) -> std::process::ExitStatus {
    stop_with(daemon, secs, libc::SIGTERM)
}

/// Send `signal` to the daemon and wait for it: it must be gone well
/// within `secs`.
fn stop_with(daemon: Daemon, secs: u64, signal: i32) -> std::process::ExitStatus {
    let mut child = daemon.end();
    let pid = child.id() as i32;
    // SAFETY: a plain signal to a process this test started.
    unsafe {
        libc::kill(pid, signal);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(waited) => waited.expect("wait for the daemon"),
        Err(_) => {
            // SAFETY: this test started it; leave nothing behind.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
            panic!("the daemon did not stop within {secs} s of SIGTERM");
        }
    }
}

/// A daemon a test started. It ends when the test lets go of it, however
/// the test ends: a panic must not leave a daemon ticking for good.
struct Daemon(Option<Child>);

impl Daemon {
    fn start(mut cmd: Command) -> Self {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        Daemon(Some(cmd.spawn().expect("start the daemon")))
    }

    /// Start it with its output left as the caller set it.
    fn start_as(mut cmd: Command) -> Self {
        Daemon(Some(cmd.spawn().expect("start the daemon")))
    }

    fn id(&self) -> u32 {
        self.0.as_ref().expect("the daemon was ended").id()
    }

    /// Hand the process over to be ended by hand.
    fn end(mut self) -> Child {
        self.0.take().expect("the daemon was ended")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// int-ahed10#ac1: with a stand-in `bite-crawl` under a temporary HOME that
/// writes one staged batch and a `done` crawl state, `bite daemon run
/// --once` exits 0, the batch's rows are in the index and `bite index
/// status` reports `pending_batches` 0.
///
/// int-ahed10#ac4: each tick writes a heartbeat in the data dir with the
/// tick time and its action, and `bite index status` shows it under
/// `indexer`.
#[test]
fn one_tick_indexes_a_finished_crawl() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    let beat = tick(&home, "done", "one tick");
    assert_eq!(beat["action"], "spawned", "tick: {beat}");
    // The crawl finished inside the tick and its three rows went in: with
    // the spawn's own ingest of staged batches, or with the tick's, or
    // split between them (which one depends on timing).
    let rows = |key: &str| beat["detail"][key]["rows"].as_u64().unwrap_or(0);
    assert_eq!(
        rows("ingested_at_start") + rows("ingest"),
        3,
        "the crawl finished inside the tick and was ingested: {beat}"
    );
    let written = std::fs::read(home.heartbeat()).expect("a heartbeat in the data dir");
    let on_disk: Value = serde_json::from_slice(&written).expect("whole JSON");
    assert_eq!(on_disk, beat, "what the tick printed is what it wrote");

    let status = home.status();
    assert_eq!(status["pending_batches"], 0, "status: {status}");
    assert_eq!(status["total"], 3, "status: {status}");
    assert_eq!(status["fts_indexed"], true, "status: {status}");
    assert_eq!(status["indexer"]["action"], "spawned");
    assert_eq!(status["indexer"]["pid"], beat["pid"]);
    assert_eq!(
        status["indexer"]["crawl_started_ms"],
        beat["crawl_started_ms"]
    );
    assert_eq!(status["indexer"]["alive"], false, "that process has exited");
}

/// int-ahed10#ac2: with no crawler alive and the last completed crawl older
/// than the refresh interval, one tick starts exactly one crawl; while a
/// crawl is alive a tick starts none. A crawl that died is replaced by
/// exactly one more once a whole interval has passed.
#[test]
fn one_crawl_at_a_time() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));

    let first = tick(&home, "sleep:60", "first tick");
    assert_eq!(first["action"], "spawned", "tick: {first}");
    assert_eq!(home.calls(), 1, "exactly one crawl started");
    let crawl = home.crawl_pid().expect("the crawl's pidfile");

    // The crawl is alive: a tick starts none and only watches it.
    let second = tick(&home, "sleep:60", "second tick");
    assert_eq!(second["action"], "waited", "tick: {second}");
    assert_eq!(home.calls(), 1, "no second crawl beside a live one");
    assert_eq!(
        home.crawl_pid(),
        Some(crawl),
        "the live crawl keeps its pidfile"
    );

    // It dies. A whole interval later the next tick starts exactly one
    // more, and not before.
    kill(crawl);
    home.wait_for("the crawl to be gone", 10, |_| !pid_alive(crawl));
    let too_soon = tick(&home, "sleep:60", "tick right after the crawl died");
    assert_eq!(too_soon["action"], "none", "tick: {too_soon}");
    assert_eq!(home.calls(), 1, "the spacing holds after a death too");

    home.age_crawl_state(Duration::from_secs(16 * 60));
    home.age_heartbeat(Duration::from_secs(16 * 60));
    let third = tick(&home, "done", "third tick");
    assert_eq!(third["action"], "spawned", "tick: {third}");
    assert_eq!(home.calls(), 2, "one more crawl, no more");
    home.end_the_crawl();
}

/// int-gmrvvh#ac1: a killed indexer is relaunched by launchd, and its first
/// tick resumes from on-disk state without starting a second crawl beside a
/// live one. The relaunch is launchd's `KeepAlive`, which the agent's plist
/// carries and `login_item::tests::the_plist_holds_the_label_the_program_and_how_to_run_it`
/// pins (and `plutil_reads_the_plist_as_launchd_will` reads back); here the
/// relaunched daemon is a fresh `bite daemon run --once`, as launchd starts
/// it, after the daemon before it was SIGKILLed mid-crawl.
///
/// The crawl outlives the killed daemon (a process group of its own) and
/// keeps its pidfile; the new daemon's tick starts no second crawl, keeps
/// the start stamp the heartbeat left (the spacing goes on from it) and
/// counts no silent failure for a crawl that is still running. When that
/// crawl ends, a later tick ingests what it staged and starts nothing.
#[test]
fn a_relaunched_daemon_resumes_beside_the_live_crawl_it_left() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    // Thirty seconds: the first tick waits ten on it before its heartbeat,
    // and the kill, the relaunch and its tick come well inside the rest.
    let first = Daemon::start(home.daemon("sleep:30", &["--interval-secs", "60"]));
    home.wait_for("the first tick to start a crawl", 90, |data| {
        last_heartbeat(data).is_some_and(|beat| beat["crawl_started_ms"].is_u64())
    });
    let before = last_heartbeat(&home.data()).expect("the first tick's heartbeat");
    assert_eq!(before["action"], "spawned", "beat: {before}");
    assert_eq!(home.calls(), 1);
    let crawl = home.crawl_pid().expect("the crawl's pidfile");
    let started = before["crawl_started_ms"].as_u64().expect("a start stamp");
    let silent = before["silent_failures"].as_u64().expect("a silent count");

    // SIGKILL the daemon, not the crawl: a crash, no clean exit.
    let mut killed = first.end();
    // SAFETY: a signal to a process this test started.
    unsafe {
        libc::kill(killed.id() as i32, libc::SIGKILL);
    }
    assert!(!killed.wait().expect("reap the killed daemon").success());
    assert!(
        pid_alive(crawl),
        "the crawl outlives the daemon that started it"
    );
    assert_eq!(home.crawl_pid(), Some(crawl), "and keeps its pidfile");

    // The relaunched daemon's first tick: no second crawl beside the live
    // one, and what the heartbeat held carries on.
    let resumed = tick(&home, "sleep:30", "the relaunched daemon's first tick");
    assert_eq!(resumed["action"], "waited", "tick: {resumed}");
    assert_eq!(home.calls(), 1, "no second crawl beside the live one");
    assert_eq!(home.crawl_pid(), Some(crawl));
    assert_eq!(
        resumed["crawl_started_ms"].as_u64(),
        Some(started),
        "the start stamp is inherited, not reset: {resumed}"
    );
    assert_eq!(
        resumed["silent_failures"].as_u64(),
        Some(silent),
        "a crawl still running is no silent failure: {resumed}"
    );

    // The crawl ends on its own; a later tick ingests what it staged and
    // goes on, starting nothing (its `done` is younger than the spacing).
    home.wait_for("the crawl to end", 90, |_| !pid_alive(crawl));
    let after = tick(&home, "sleep:30", "a tick after the crawl ended");
    assert_eq!(after["action"], "ingested", "tick: {after}");
    assert_eq!(home.calls(), 1, "nothing more was started: {after}");
    assert_eq!(after["crawl_started_ms"].as_u64(), Some(started));
    assert_eq!(after["silent_failures"].as_u64(), Some(silent));
    let status = home.status();
    assert_eq!(status["total"], 3, "status: {status}");
    assert_eq!(status["pending_batches"], 0, "status: {status}");
}

/// int-ahed10#ac5: `bite daemon run` stops within 2 s of SIGTERM or SIGINT,
/// also mid-tick, leaving no half-written heartbeat.
#[test]
fn stops_between_ticks_with_a_whole_heartbeat() {
    let home = Home::new();
    home.seed_done(Duration::ZERO);
    let child = Daemon::start(home.daemon("fail", &["--interval-secs", "60"]));
    home.wait_for("the first tick's heartbeat", 90, |data| {
        data.join("indexer-state.json").exists()
    });

    assert!(stop(child, 2).success(), "a clean exit on SIGTERM");
    let written = std::fs::read(home.heartbeat()).expect("the heartbeat");
    let beat: Value = serde_json::from_slice(&written).expect("a whole heartbeat");
    assert_eq!(beat["action"], "none", "nothing was due: {beat}");
    assert_eq!(home.calls(), 0, "nothing due, so nothing started");
}

/// int-ahed10#ac5: `bite daemon run` stops within 2 s of SIGTERM or SIGINT,
/// also mid-tick, leaving no half-written heartbeat. This one sends the
/// SIGINT a terminal's Ctrl-C delivers.
#[test]
fn stops_mid_tick_with_no_half_written_heartbeat() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    let child = Daemon::start(home.daemon("sleep:60", &["--once"]));
    // The crawl has started: the tick is in its wait on the crawl, which
    // would last ten seconds.
    home.wait_for("the crawl to start", 90, |data| {
        data.join("fake-crawl-calls").exists()
    });

    let started = Instant::now();
    let status = stop_with(child, 2, libc::SIGINT);
    assert_eq!(
        status.code(),
        Some(3),
        "stopped before its tick could finish: not a failed tick (1), not a tick that ran (0); after {:?}",
        started.elapsed()
    );
    let leftovers: Vec<String> = std::fs::read_dir(home.data())
        .expect("data dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("indexer-state.json."))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temporary left behind: {leftovers:?}"
    );
    // The tick had started a crawl, so it says so before it goes: that
    // start is what spaces the next one.
    let written = std::fs::read(home.heartbeat()).expect("the heartbeat of the stopped tick");
    let beat: Value = serde_json::from_slice(&written).expect("a heartbeat that parses");
    assert_eq!(beat["action"], "spawned", "beat: {beat}");
    assert!(beat["detail"]["crawl_pid"].is_u64(), "beat: {beat}");
    assert!(
        beat["detail"].get("ingest").is_none(),
        "the ingest was cut short: {beat}"
    );
    // The crawl outlives the tick that started it: end it here.
    home.end_the_crawl();
}

/// int-ahed10#ac2: with no crawler alive and no crawl ever completed, one
/// tick starts exactly one crawl: a fresh install's first.
#[test]
fn a_never_crawled_index_gets_its_first_crawl() {
    let home = Home::new();
    let beat = tick(&home, "done", "the first tick");
    assert_eq!(beat["action"], "spawned", "tick: {beat}");
    assert_eq!(home.calls(), 1, "exactly one crawl started");
    assert_eq!(home.status()["total"], 3);
}

impl Home {
    /// The crawl state bite 0.3.0 left behind on an upgrade: a crawl that
    /// gave up after its 24-hour wait for Mail, `failures` crawls in a row,
    /// the last an hour ago.
    fn seed_old_failures(&self, failures: u64) {
        let state = json!({
            "job_id": "crawl-old",
            "state": "failed",
            "processed": 0,
            "found": 0,
            "window": "attempt 1440/1440 — gave up waiting for Mail",
            "skipped": 0,
            "failures": failures,
            "updated_at": rfc3339(now_ms() - 60 * 60_000),
        });
        std::fs::create_dir_all(self.data()).expect("data dir");
        std::fs::write(
            self.data().join("crawl-state.json"),
            serde_json::to_vec(&state).expect("old state"),
        )
        .expect("seed the old crawl state");
    }

    /// The crawl state's own failure counter.
    fn state_failures(&self) -> Option<u64> {
        let state: Value =
            serde_json::from_slice(&std::fs::read(self.data().join("crawl-state.json")).ok()?)
                .ok()?;
        state["failures"].as_u64()
    }
}

/// int-02pcn1#ac3: a daemon that has never started a crawl on this install
/// (no heartbeat) is not held by the `failures: 34` an older bite left: its
/// first tick starts a crawl, and the `done` crawl resets the counter. With
/// a heartbeat that already records a start, the same state is held by the
/// backoff, a day from the last failure, and `indexer.next` says so.
#[test]
fn a_first_crawl_is_not_held_by_failures_an_older_bite_left() {
    let home = Home::new();
    home.seed_old_failures(34);
    let beat = tick(&home, "done", "the first tick after an upgrade");
    assert_eq!(beat["action"], "spawned", "tick: {beat}");
    assert_eq!(home.calls(), 1, "exactly one crawl started");
    assert!(
        beat["crawl_started_ms"].is_u64(),
        "the start is recorded: {beat}"
    );
    home.wait_for("the crawl to end well", 30, |data| {
        last_heartbeat(data).is_some()
            && std::fs::read(data.join("crawl-state.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|state| state["state"] == "done")
    });
    assert_eq!(
        home.state_failures(),
        Some(0),
        "a done crawl resets the count"
    );
    home.end_the_crawl();

    // The same state where a daemon has already started a crawl: the ladder.
    let started = Home::new();
    started.seed_old_failures(34);
    let then = now_ms() - 2 * 60 * 60_000;
    std::fs::write(
        started.heartbeat(),
        serde_json::to_vec(&json!({
            "last_tick_ms": then,
            "action": "spawned",
            "pid": 1,
            "version": "0.6.1",
            "crawl_started_ms": then,
            "silent_failures": 0,
        }))
        .expect("heartbeat JSON"),
    )
    .expect("a heartbeat with a start");
    let child = Daemon::start(started.daemon("done", &["--interval-secs", "60"]));
    let pid = u64::from(child.id());
    started.wait_for("the daemon's first tick", 90, |data| {
        last_heartbeat(data).is_some_and(|beat| beat["pid"].as_u64() == Some(pid))
    });
    let held = last_heartbeat(&started.data()).expect("the heartbeat");
    assert_eq!(held["action"], "none", "held: {held}");
    assert_eq!(started.calls(), 0, "no crawl started");
    assert_eq!(started.state_failures(), Some(34), "the counter as it was");
    let status = started.status();
    let next = &status["indexer"]["next"];
    assert_eq!(next["action"], "crawl", "status: {status}");
    assert_eq!(next["held_by"], "backoff", "status: {status}");
    let in_ms = next["in_ms"].as_u64().expect("time to the next crawl");
    assert!(
        (22 * 60 * 60_000..=23 * 60 * 60_000).contains(&in_ms),
        "a day from the last failure, an hour ago: {status}"
    );
    assert!(stop(child, 2).success());
}

/// A stray `BITE_FAKE_CRAWL` in the environment and the real `$HOME` do
/// not make the stand-in write anywhere: it needs its binary named
/// `bite-crawl` and a directory named for it.
#[test]
fn the_stand_in_never_writes_into_the_real_home() {
    let real_home = std::env::var("HOME").expect("HOME");
    let lookalike = tempfile::tempdir().expect("a directory that is not the real data dir");
    let out = std::process::Command::new(fake_helper_path())
        .env("BITE_FAKE_CRAWL", "done")
        .env("HOME", lookalike.path())
        .stdin(Stdio::null())
        .output()
        .expect("run the fake helper under its own name");
    // It ran as a helper, read nothing from stdin and exited.
    assert!(out.status.success(), "{out:?}");
    let entries: Vec<_> = std::fs::read_dir(lookalike.path())
        .expect("the look-alike HOME")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .collect();
    assert!(
        entries.is_empty(),
        "nothing was written under the look-alike HOME: {entries:?}"
    );
    assert_ne!(real_home, lookalike.path().to_string_lossy());
}

/// A second `bite daemon run` beside a live one exits 1 at once and names
/// the holder, so a manual run cannot double-tick beside a supervisor's.
#[test]
fn a_second_daemon_is_refused() {
    let home = Home::new();
    home.seed_done(Duration::ZERO);
    let first = Daemon::start(home.daemon("fail", &["--interval-secs", "60"]));
    home.wait_for("the first tick's heartbeat", 90, |data| {
        data.join("indexer-state.json").exists()
    });

    let out = home
        .daemon("fail", &["--once", "--json"])
        .output()
        .expect("second daemon");
    assert_eq!(out.status.code(), Some(1), "refused, not started");
    let refused: Value = serde_json::from_slice(&out.stdout).expect("refusal JSON");
    assert_eq!(
        refused,
        json!({ "running_elsewhere": true, "pid": first.id() as u64 })
    );

    assert!(stop(first, 2).success(), "the holder stops cleanly");
}

/// The lock dies with its holder: after a crash the next daemon starts.
#[test]
fn the_lock_is_released_when_the_holder_dies() {
    let home = Home::new();
    home.seed_done(Duration::ZERO);
    let first = Daemon::start(home.daemon("fail", &["--interval-secs", "60"]));
    home.wait_for("the first tick's heartbeat", 90, |data| {
        data.join("indexer-state.json").exists()
    });
    // SIGKILL: no clean exit, as after a crash.
    let mut first = first.end();
    // SAFETY: this test started it.
    unsafe {
        libc::kill(first.id() as i32, libc::SIGKILL);
    }
    assert!(!first.wait().expect("reap").success());

    assert_eq!(
        tick(&home, "fail", "tick after the holder died")["action"],
        "none"
    );
}

/// A tick that cannot do what it decided says so and exits 1: the crawl
/// worker in place is this bite's, by its stamp, but cannot be started. (A
/// worker that is missing is installed instead: see
/// `a_missing_or_stale_worker_is_installed_before_any_crawl`.)
#[test]
fn a_tick_that_cannot_crawl_reports_it() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    break_worker(&home.data());

    let out = home
        .daemon("done", &["--once", "--json"])
        .output()
        .expect("run one tick");
    assert_eq!(out.status.code(), Some(1), "the tick could not run");
    let beat: Value = serde_json::from_slice(&out.stdout).expect("a heartbeat with the error");
    assert_eq!(beat["action"], "none", "nothing started: {beat}");
    assert!(
        beat["detail"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("crawler")),
        "the error names what could not start: {beat}"
    );
    let status = home.status();
    assert_eq!(
        status["indexer"]["detail"]["error"],
        beat["detail"]["error"]
    );

    // In a loop the same thing is on disk after the first tick, and a
    // daemon asked to stop still exits 0: its ticks' troubles are in the
    // heartbeat, not in the way it ends. A fresh HOME, so the start the
    // first tick above recorded does not space this one's first tick.
    let looped = Home::new();
    looped.seed_done(Duration::from_secs(20 * 60));
    break_worker(&looped.data());
    let child = Daemon::start(looped.daemon("done", &["--interval-secs", "1"]));
    looped.wait_for("the failed tick on disk", 90, |data| {
        last_heartbeat(data).is_some_and(|beat| beat["pid"].as_u64() == Some(u64::from(child.id())))
    });
    let failed = last_heartbeat(&looped.data()).expect("the heartbeat");
    assert!(
        failed["detail"]["error"].is_string(),
        "the first tick's error: {failed}"
    );
    assert!(
        stop(child, 2).success(),
        "a stop exits 0 whatever the ticks ran into"
    );
}

/// Make the crawl worker in `data` one that cannot start (its interpreter
/// does not exist), still stamped as this bite's.
fn break_worker(data: &Path) {
    let worker = data.join("bin").join("bite-crawl");
    std::fs::remove_file(&worker).expect("the worker");
    std::fs::write(&worker, "#!/nonexistent/bite-test-interpreter\n").expect("a broken worker");
    std::fs::set_permissions(
        &worker,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )
    .expect("runnable");
}

/// A crawl that finishes while the daemon lives is let go: it must not
/// linger as an exited process that still answers `kill -0`, or every
/// later tick would wait on it for good and no second crawl would ever
/// start.
#[test]
fn a_finished_crawl_does_not_linger_as_a_live_one() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    let child = Daemon::start(home.daemon("done", &["--interval-secs", "1"]));
    // The crawl's own record gives its pid. The heartbeat cannot be
    // looked to for it: with a one-second interval the tick after the
    // first overwrites its heartbeat at once, so "spawned" may never be
    // seen at all.
    home.wait_for("the crawl to be started", 90, |data| {
        first_crawl_pid_in(data).is_some()
    });
    let crawl = home.first_crawl_pid().expect("the crawl the stand-in ran");

    // The ticks after it have nothing to wait on: none of them says
    // "waited".
    home.wait_for("a tick with nothing to wait for", 90, |data| {
        last_action(data).as_deref() == Some("none")
    });
    assert!(
        !pid_alive(crawl),
        "the finished crawl was collected, not left behind as a zombie"
    );
    assert_eq!(home.calls(), 1, "and no second crawl was started for it");
    assert_eq!(home.status()["total"], 3);
    assert!(stop(child, 2).success());
}

/// A crawl that outlives the tick's wait is ingested and folded by a later
/// tick, with nobody asking.
#[test]
fn a_long_crawl_is_ingested_and_folded_by_a_later_tick() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    // Twenty-five seconds, so the crawl outlives the tick's ten-second
    // wait by a wide margin on a slow disk too.
    let child = Daemon::start(home.daemon("sleep:25", &["--interval-secs", "1"]));
    // The first tick starts the crawl and waits its ten seconds; its
    // heartbeat lives only until the next tick a second later overwrites
    // it, so what is looked for is that the crawl was started at all.
    home.wait_for("the crawl to be started", 90, |data| {
        data.join("fake-crawl-calls").exists()
    });
    assert_eq!(
        home.status()["total"],
        0,
        "nothing is indexed while the crawl runs"
    );
    home.wait_for("a tick watching the crawl", 90, |data| {
        last_action(data).as_deref() == Some("waited")
    });

    // The crawl ends about twenty-five seconds in; the next tick ingests
    // its batch, and the full-text index is folded after it. A reader can
    // land inside that tick, with the rows in and their batch not yet
    // cleared, so what is waited for is the whole of it.
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let status = home.status();
        if status["total"] == 3
            && status["fts_indexed"] == json!(true)
            && status["pending_batches"] == json!(0)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the long crawl was never indexed and folded: {status}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(stop(child, 2).success());
}

/// int-wnwg1w#ac6: when the `bite` on disk is not the one the daemon
/// started (version or content differs), the daemon exits at its next tick
/// so launchd starts the new one, and the heartbeat names the version that
/// wrote it. A bite that was deleted, with nothing in its place, does not
/// end the daemon.
#[test]
fn a_replaced_bite_makes_the_daemon_step_aside_at_its_next_tick() {
    let home = Home::new();
    let exe = home.path().join("bite");
    // A second name for the bite under test, in a place the test can
    // change: the build's own file stays as it is.
    if std::fs::hard_link(env!("CARGO_BIN_EXE_bite"), &exe).is_err() {
        std::fs::copy(env!("CARGO_BIN_EXE_bite"), &exe).expect("a copy of the bite under test");
    }
    let out = home.path().join("daemon.out");
    let mut cmd = home.daemon_from(&exe, "done", &["--interval-secs", "1", "--json"]);
    cmd.stdout(std::fs::File::create(&out).expect("the daemon's output"));
    let daemon = Daemon::start_as(cmd);
    let pid = daemon.id();
    home.wait_for("the daemon's first tick", 90, |data| {
        last_heartbeat(data).is_some_and(|beat| beat["pid"].as_u64() == Some(u64::from(pid)))
    });

    // Deleted, with nothing in its place: the daemon keeps ticking.
    let ticked_at = last_heartbeat(&home.data())
        .and_then(|beat| beat["last_tick_ms"].as_u64())
        .expect("the first heartbeat");
    std::fs::remove_file(&exe).expect("delete the bite");
    home.wait_for("a tick after the bite was deleted", 90, |data| {
        last_heartbeat(data)
            .and_then(|beat| beat["last_tick_ms"].as_u64())
            .is_some_and(|at| at > ticked_at)
    });
    assert!(
        pid_alive(pid as i32),
        "a deleted bite does not end the daemon"
    );

    // Another file in its place: the next tick is its last.
    std::fs::write(home.path().join("bite.new"), "#!/bin/sh\nexit 0\n").expect("a new file");
    std::fs::rename(home.path().join("bite.new"), &exe).expect("put it in the bite's place");
    let mut child = daemon.end();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    let status = match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(waited) => waited.expect("wait for the daemon"),
        Err(_) => {
            // SAFETY: this test started it; leave nothing behind.
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
            panic!("the daemon did not step aside within 60 s of its bite being replaced");
        }
    };
    assert_eq!(
        status.code(),
        Some(0),
        "it makes way cleanly, as a supervisor that restarts it expects"
    );
    let printed: Value = serde_json::from_slice(&std::fs::read(&out).expect("the daemon's output"))
        .expect("one JSON object on stdout");
    assert_eq!(printed["stopped"], json!(true));
    assert_eq!(
        printed["stepped_aside"]["program"],
        json!(exe.to_str().unwrap())
    );
    assert_eq!(
        printed["stepped_aside"]["version"],
        json!(env!("CARGO_PKG_VERSION"))
    );
    let beat = last_heartbeat(&home.data()).expect("the last heartbeat");
    assert_eq!(
        beat["version"],
        json!(env!("CARGO_PKG_VERSION")),
        "the heartbeat names the version that wrote it: {beat}"
    );
    assert_eq!(beat["pid"].as_u64(), Some(u64::from(pid)));
    assert_eq!(
        beat["action"],
        json!("none"),
        "nothing was done to the index"
    );
    assert_eq!(
        beat["detail"]["stepped_aside"],
        json!({
            "reason": "the bite on disk is not the one this daemon started from",
            "count": 1,
        }),
        "the heartbeat says why, counts it, and names no path: {beat}"
    );
}

/// int-6e1r07#ac1: a crawl that died days ago and left `waiting_mail`
/// behind is not the present: `crawl` reads `idle`, and the leftover is
/// `last_crawl` with its age.
#[test]
fn a_dead_crawl_reads_as_idle_with_its_leftover_as_history() {
    let home = Home::new();
    let eleven_days = Duration::from_secs(11 * 24 * 3600);
    let then = now_ms() - eleven_days.as_millis() as u64;
    std::fs::create_dir_all(home.data()).expect("data dir");
    std::fs::write(
        home.data().join("crawl-state.json"),
        serde_json::to_vec(&json!({
            "job_id": "crawl-old",
            "state": "waiting_mail",
            "processed": 0,
            "found": 0,
            "window": "seed",
            "skipped": 0,
            "failures": 272,
            "updated_at": rfc3339(then),
        }))
        .expect("state"),
    )
    .expect("leftover crawl state");

    let status = home.status();
    assert_eq!(status["crawl"]["alive"], false, "status: {status}");
    assert_eq!(status["crawl"]["state"], "idle", "status: {status}");
    let last = &status["last_crawl"];
    assert_eq!(last["state"], "waiting_mail", "status: {status}");
    assert_eq!(last["failures"], 272, "status: {status}");
    assert!(
        last["age_ms"].as_u64().unwrap_or(0) >= eleven_days.as_millis() as u64,
        "the leftover says how old it is: {status}"
    );
    // Nothing of it reads as the present: the crawl says idle and nothing more.
    let crawl = status["crawl"].as_object().expect("crawl");
    assert_eq!(crawl.len(), 2, "alive and state, nothing else: {status}");
}

/// int-6e1r07#ac1: a crawl that is alive is the present: `crawl` carries
/// its state, and there is no `last_crawl` beside it.
#[test]
fn a_live_crawl_reads_as_running() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    let beat = tick(&home, "sleep:60", "tick that starts a long crawl");
    assert_eq!(beat["action"], "spawned", "tick: {beat}");
    let pid = home.crawl_pid().expect("the crawl's pidfile");
    assert!(pid_alive(pid));

    let status = home.status();
    assert_eq!(status["crawl"]["alive"], true, "status: {status}");
    // A crawl that is alive and has written nothing yet reads as running; one
    // that has written reads as the state it wrote.
    assert!(
        ["running", "waiting_mail"]
            .iter()
            .any(|word| status["crawl"]["state"] == *word),
        "status: {status}"
    );
    assert!(status.get("last_crawl").is_none(), "status: {status}");
    home.end_the_crawl();
}

/// int-6e1r07#ac4: a daemon that has ticked and has nothing to do says when
/// it will start its next crawl, and what holds it until then.
#[test]
fn a_daemon_waiting_for_its_next_crawl_says_when() {
    let home = Home::new();
    // Finished five minutes ago: the next crawl is ten minutes away.
    home.seed_done(Duration::from_secs(5 * 60));
    let child = Daemon::start(home.daemon("done", &["--interval-secs", "1"]));
    home.wait_for("the daemon's first tick", 60, |data| {
        last_heartbeat(data).is_some()
    });

    let status = home.status();
    let indexer = &status["indexer"];
    assert_eq!(indexer["alive"], true, "status: {status}");
    // No agent is registered in this HOME, so the login item's word wins
    // over the daemon's own; the next crawl is read all the same.
    assert_eq!(indexer["state"], "not_installed", "status: {status}");
    assert_eq!(indexer["next"]["action"], "crawl", "status: {status}");
    assert_eq!(indexer["next"]["held_by"], "spacing", "status: {status}");
    let in_ms = indexer["next"]["in_ms"]
        .as_u64()
        .expect("time to the next crawl");
    assert!(
        (8 * 60_000..=10 * 60_000 + 5_000).contains(&in_ms),
        "about ten minutes: {status}"
    );
    assert_eq!(home.calls(), 0, "nothing was due, so nothing started");
    assert!(stop(child, 2).success());
}

// ── Notes and Messages in the index ──

/// One note as the Notes mirror stages it (`NotesMirror.swift`): the
/// note's id, its account, the folder as `container`, the title, the body
/// as plain text, created as `start_ms` and modified as `updated_ms`.
fn note_record(id: &str, folder: &str, title: &str, body: &str, at_ms: u64) -> Value {
    json!({
        "app": "notes",
        "id": id,
        "account": "iCloud",
        "container": folder,
        "title": title,
        "content": body,
        "start_ms": at_ms - 86_400_000,
        "updated_ms": at_ms,
    })
}

/// One message as the Messages mirror stages it (`MessagesMirror.swift`):
/// the guid as `id`, the chat identifier as `container`, the chat's name
/// as `title`, the sender's handle as `participants`, the text, and the
/// date as both `start_ms` and `updated_ms`.
fn message_record(guid: &str, chat: &str, sender: &str, text: &str, at_ms: u64) -> Value {
    json!({
        "app": "messages",
        "id": guid,
        "container": chat,
        "title": format!("Chat {chat}"),
        "content": text,
        "participants": sender,
        "start_ms": at_ms,
        "updated_ms": at_ms,
        "props": "{\"is_from_me\":false,\"service\":\"iMessage\"}",
    })
}

impl Home {
    /// Stage `records` as the worker does: `batches/<jobID>-<seq>.jsonl`,
    /// one record per line.
    fn stage(&self, job_id: &str, seq: u32, records: &[Value]) {
        let staging = self.data().join("batches");
        std::fs::create_dir_all(&staging).expect("staging dir");
        let mut lines = String::new();
        for record in records {
            lines.push_str(&record.to_string());
            lines.push('\n');
        }
        std::fs::write(staging.join(format!("{job_id}-{seq}.jsonl")), lines).expect("batch");
    }

    /// A crawl that finished a minute ago, with every mirror's entry as
    /// the worker writes it: synced, or the reason given here.
    fn seed_mirrors(&self, reasons: &[(&str, &str)]) {
        let at_ms = now_ms() - 60_000;
        let mut mirrors = json!({ "job_id": "crawl-1" });
        for source in ["calendar", "reminders", "contacts", "notes", "messages"] {
            let reason = reasons
                .iter()
                .find(|(name, _)| *name == source)
                .map(|(_, reason)| *reason);
            mirrors[source] = json!({
                "synced": reason.is_none(),
                "reason": reason,
                "at_ms": at_ms,
                "rows": if reason.is_none() { json!(2) } else { Value::Null },
                "watermark_ms": if reason.is_none() { json!(at_ms) } else { Value::Null },
            });
        }
        std::fs::create_dir_all(self.data()).expect("data dir");
        std::fs::write(
            self.data().join("crawl-state.json"),
            serde_json::to_vec(&json!({
                "job_id": "crawl-1",
                "state": "done",
                "processed": 0,
                "found": 0,
                "window": "seed",
                "skipped": 0,
                "failures": 0,
                "updated_at": rfc3339(at_ms),
                "mail_completed_at": at_ms,
                "mirrors": mirrors,
            }))
            .expect("crawl state"),
        )
        .expect("seed crawl state");
    }

    /// `bite search <query>` from the index, optionally scoped to one app.
    fn search(&self, query: &str, app: Option<&str>) -> Value {
        let mut cmd = self.bite();
        cmd.args(["search", query, "--json"]);
        if let Some(app) = app {
            cmd.args(["--app", app]);
        }
        json_of(&cmd.output().expect("run bite search"), "bite search")
    }

    /// `bite index forget` of one scope, confirmed.
    fn forget(&self, app: &str, container: &str) -> Value {
        let out = self
            .bite()
            .args([
                "index",
                "forget",
                "--app",
                app,
                "--container",
                container,
                "--yes",
                "--json",
            ])
            .output()
            .expect("run bite index forget");
        json_of(&out, "bite index forget")
    }
}

/// The rows `per_app` gives `app`, 0 when it is left out.
fn per_app_rows(status: &Value, app: &str) -> u64 {
    status["per_app"]
        .as_array()
        .expect("per_app")
        .iter()
        .find(|row| row["app"] == app)
        .and_then(|row| row["rows"].as_u64())
        .unwrap_or(0)
}

/// The hits of a search, as (app, id).
fn hit_ids(result: &Value) -> Vec<(String, String)> {
    result["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|hit| {
            (
                hit["app"].as_str().unwrap_or_default().to_string(),
                hit["id"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// int-zaz9hs#ac4: a staged batch of notes and messages, in the shape the
/// Swift mirrors stage, is ingested: `bite index status` counts both apps
/// under `per_app`, `coverage.notes` and `coverage.messages` show their rows
/// as synced, and unified search, served from the index, returns a hit of
/// each with its app, container, title and a snippet.
#[test]
fn notes_and_messages_rows_are_counted_covered_and_found() {
    let home = Home::new();
    let at = now_ms() - 3_600_000;
    home.seed_mirrors(&[]);
    home.stage(
        "crawl-1733700000",
        0,
        &[
            note_record(
                "x-coredata://N/ICNote/p1",
                "Recipes",
                "Pelican stew",
                "Simmer the pelican stew for two hours.",
                at,
            ),
            note_record(
                "x-coredata://N/ICNote/p2",
                "Work",
                "Standup",
                "Notes from the standup.",
                at,
            ),
        ],
    );
    home.stage(
        "crawl-1733700000",
        1,
        &[
            message_record(
                "G-1",
                "chat-a",
                "+15550100",
                "Bring the saffron rice tonight",
                at,
            ),
            message_record("G-2", "chat-b", "me", "On my way", at),
            message_record("G-3", "chat-b", "friend@example.com", "See you", at),
        ],
    );

    let status = home.status();
    assert_eq!(status["pending_batches"], 0, "ingested: {status}");
    assert_eq!(per_app_rows(&status, "notes"), 2, "{status}");
    assert_eq!(per_app_rows(&status, "messages"), 3, "{status}");
    assert_eq!(status["total"], 5, "{status}");
    for (source, rows) in [("notes", 2), ("messages", 3)] {
        assert_eq!(
            status["coverage"][source],
            json!({ "rows": rows, "synced": true, "reason": null }),
            "{source}: {status}"
        );
    }

    // Unified search, scoped to each app and across all of them.
    let notes = home.search("pelican", Some("notes"));
    let hit = &notes["hits"][0];
    assert_eq!(hit["app"], "notes", "{notes}");
    assert_eq!(hit["id"], "x-coredata://N/ICNote/p1", "{notes}");
    assert_eq!(hit["container"], "Recipes", "{notes}");
    assert_eq!(hit["title"], "Pelican stew", "{notes}");
    assert_eq!(
        hit["snippet"], "Simmer the pelican stew for two hours.",
        "{notes}"
    );
    let messages = home.search("saffron", Some("messages"));
    let hit = &messages["hits"][0];
    assert_eq!(hit["app"], "messages", "{messages}");
    assert_eq!(hit["id"], "G-1", "{messages}");
    assert_eq!(hit["container"], "chat-a", "{messages}");
    assert_eq!(hit["title"], "Chat chat-a", "{messages}");
    assert_eq!(hit["participants"], "+15550100", "{messages}");
    assert_eq!(
        hit["snippet"], "Bring the saffron rice tonight",
        "{messages}"
    );
    // Unscoped, each is found among everything indexed.
    for (query, expected) in [
        ("pelican", ("notes", "x-coredata://N/ICNote/p1")),
        ("saffron", ("messages", "G-1")),
    ] {
        let everywhere = hit_ids(&home.search(query, None));
        assert_eq!(
            everywhere,
            [(expected.0.to_string(), expected.1.to_string())],
            "{query}"
        );
    }
    // A scope to one app keeps the other out.
    assert!(
        hit_ids(&home.search("saffron", Some("notes"))).is_empty(),
        "a messages hit under app notes"
    );
}

/// int-zaz9hs#ac3: a crawl whose Messages mirror may not open chat.db and
/// whose Notes mirror was refused still lands its other sources: the
/// status shows both reasons in `coverage`, the rows of the sources that
/// synced, and a hint that says what to do.
#[test]
fn a_mirror_that_cannot_read_names_its_reason_beside_the_sources_that_synced() {
    let home = Home::new();
    let at = now_ms() - 3_600_000;
    home.seed_mirrors(&[
        ("notes", "needs_permission"),
        ("messages", "full_disk_access"),
    ]);
    home.stage(
        "crawl-1733700000",
        0,
        &[json!({
            "app": "calendar", "id": "E-1", "container": "Home", "title": "Dentist",
            "start_ms": at, "end_ms": at + 1_800_000, "updated_ms": at,
        })],
    );
    let status = home.status();
    assert_eq!(
        status["coverage"]["calendar"],
        json!({ "rows": 1, "synced": true, "reason": null }),
        "{status}"
    );
    assert_eq!(
        status["coverage"]["notes"],
        json!({ "rows": 0, "synced": false, "reason": "needs_permission" }),
        "{status}"
    );
    assert_eq!(
        status["coverage"]["messages"],
        json!({ "rows": 0, "synced": false, "reason": "full_disk_access" }),
        "{status}"
    );
    assert_eq!(status["coverage"]["complete"], false, "{status}");

    // The hint's first word is the indexer until one is registered: a
    // plist just written reads as starting (where there is launchd), and
    // then the hint speaks of the sources. A refusal comes first, since
    // `bite doctor --fix` has a dialog for it ...
    let agents = home.path().join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).expect("LaunchAgents");
    std::fs::write(agents.join("dev.ktesio.bite.indexer.plist"), "").expect("the plist");
    let hint = home.status()["hint"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        hint.starts_with("Notes did not sync in the last pass"),
        "{hint}"
    );
    assert!(hint.contains("`bite doctor --fix`"), "{hint}");
    // ... and with Notes granted, the hint names the Full Disk Access fix:
    // the `bite` `bite daemon status` names, never its path.
    home.seed_mirrors(&[("messages", "full_disk_access")]);
    let hint = home.status()["hint"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        hint.starts_with("Messages needs Full Disk Access, which nothing can ask for"),
        "{hint}"
    );
    assert!(
        hint.contains("the `bite` that `bite daemon status` names under `program`"),
        "{hint}"
    );
    assert!(
        hint.contains("System Settings > Privacy & Security > Full Disk Access"),
        "{hint}"
    );
    assert!(!hint.contains(&home.path().display().to_string()), "{hint}");
}

/// int-zaz9hs#ac4: `bite index forget` of one Messages chat removes its
/// rows and records the scope, and a later crawl's batch that carries the
/// chat again does not bring it back; the other chat and Notes stay. The
/// same holds for a Notes folder.
#[test]
fn a_forgotten_chat_or_folder_stays_out_of_later_crawls() {
    let home = Home::new();
    let at = now_ms() - 3_600_000;
    home.seed_mirrors(&[]);
    home.stage(
        "crawl-1733700000",
        0,
        &[
            message_record("G-1", "chat-a", "+15550100", "saffron at noon", at),
            message_record("G-2", "chat-a", "me", "saffron again", at),
            message_record("G-3", "chat-b", "friend@example.com", "saffron later", at),
            note_record("N-1", "Private", "Diary", "saffron diary", at),
            note_record("N-2", "Recipes", "Rice", "saffron rice", at),
        ],
    );
    let status = home.status();
    assert_eq!(per_app_rows(&status, "messages"), 3, "{status}");

    let forgot = home.forget("messages", "chat-a");
    assert_eq!(forgot["deleted"], 2, "{forgot}");
    let forgot = home.forget("notes", "Private");
    assert_eq!(forgot["deleted"], 1, "{forgot}");
    let status = home.status();
    assert_eq!(per_app_rows(&status, "messages"), 1, "{status}");
    assert_eq!(per_app_rows(&status, "notes"), 1, "{status}");
    let scopes = status["purge_scopes"].as_array().expect("purge_scopes");
    assert!(
        scopes
            .iter()
            .any(|s| s["app"] == "messages" && s["container"] == "chat-a"),
        "{status}"
    );

    // A later crawl stages the chat and the folder again, and something new.
    home.stage(
        "crawl-1733800000",
        0,
        &[
            message_record("G-1", "chat-a", "+15550100", "saffron at noon", at),
            message_record("G-4", "chat-a", "+15550100", "saffron news", at + 1),
            message_record(
                "G-5",
                "chat-b",
                "friend@example.com",
                "saffron soon",
                at + 1,
            ),
            note_record("N-1", "Private", "Diary", "saffron diary", at),
            note_record("N-3", "Recipes", "Paella", "saffron paella", at + 1),
        ],
    );
    let status = home.status();
    assert_eq!(status["pending_batches"], 0, "ingested: {status}");
    assert_eq!(per_app_rows(&status, "messages"), 2, "{status}");
    assert_eq!(per_app_rows(&status, "notes"), 2, "{status}");
    let mut found = hit_ids(&home.search("saffron", None));
    found.sort();
    assert_eq!(
        found,
        [
            ("messages".to_string(), "G-3".to_string()),
            ("messages".to_string(), "G-5".to_string()),
            ("notes".to_string(), "N-2".to_string()),
            ("notes".to_string(), "N-3".to_string()),
        ],
        "nothing of chat-a or Private came back"
    );
}

// ── installing the crawl worker (dec-2bv5fr) ──

impl Home {
    /// A stand-in for what `swift build` leaves: a folder with the helper
    /// and the crawl worker beside it, which `BITE_HELPER_BUILT` names.
    fn stand_in_build(&self) -> PathBuf {
        let built = self.path().join("built");
        std::fs::create_dir_all(&built).expect("the stand-in build");
        for name in ["bite-helper", "bite-crawl"] {
            std::fs::copy(fake_helper_path(), built.join(name)).expect("a stand-in binary");
        }
        built.join("bite-helper")
    }

    /// One tick, with `BITE_HELPER_BUILT` naming `built` when given: what an
    /// install the tick starts installs from.
    fn tick_with(&self, built: Option<&Path>, what: &str) -> Value {
        let mut cmd = self.daemon("done", &["--once", "--json"]);
        if let Some(built) = built {
            cmd.env("BITE_HELPER_BUILT", built);
        }
        json_of(&cmd.output().expect("run one tick"), what)
    }

    /// Wait until the install a tick started has ended, and its pidfile is
    /// still there for the next tick to judge.
    fn wait_for_the_install(&self) {
        let pid = self.install_pid().expect("the install's pidfile");
        self.wait_for("the install to end", 120, |_| !pid_alive(pid));
    }

    /// The version the crawl worker's stamp names.
    fn worker_stamp(&self) -> Option<String> {
        let stamp: Value = serde_json::from_slice(
            &std::fs::read(self.data().join("bin").join("bite-crawl.stamp")).ok()?,
        )
        .ok()?;
        stamp["bite_version"].as_str().map(str::to_string)
    }

    /// Move the last failed install back, as if `ago` had passed since.
    fn age_install(&self, ago: Duration) {
        let path = self.heartbeat();
        let mut beat: Value = serde_json::from_slice(&std::fs::read(&path).expect("heartbeat"))
            .expect("heartbeat JSON");
        beat["install_last_ms"] = json!(now_ms() - ago.as_millis() as u64);
        std::fs::write(&path, serde_json::to_vec(&beat).expect("heartbeat JSON"))
            .expect("heartbeat");
    }

    /// Register the indexer as launchd would find it: the agent's plist in
    /// this HOME. Nothing asks launchd.
    fn register_agent(&self) {
        let agents = self.path().join("Library/LaunchAgents");
        std::fs::create_dir_all(&agents).expect("LaunchAgents");
        std::fs::write(
            agents.join(format!("{}.plist", common::LABEL)),
            "<plist version=\"1.0\"><dict></dict></plist>\n",
        )
        .expect("the agent's plist");
    }
}

/// int-gmrvvh#ac3: a crawl worker another bite installed (its stamp names
/// another version) is installed before any crawl: the tick that finds it
/// starts `bite install-helper --force` and no crawl, and the tick after
/// the install sees the worker ready and starts exactly one crawl.
#[cfg(target_os = "macos")]
#[test]
fn a_missing_or_stale_worker_is_installed_before_any_crawl() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    common::stamp_worker(&home.data(), "0.0.1-another-bite");
    let built = home.stand_in_build();

    let beat = home.tick_with(Some(&built), "the tick that finds another bite's worker");
    assert_eq!(beat["action"], "none", "no crawl: {beat}");
    assert_eq!(beat["detail"]["install"], "installing", "{beat}");
    assert!(home.crawl_pid().is_none(), "no crawl was started: {beat}");
    assert_eq!(home.calls(), 0);
    home.wait_for_the_install();
    assert_eq!(
        home.worker_stamp().as_deref(),
        Some(env!("CARGO_PKG_VERSION")),
        "the install stamped the worker as this bite's"
    );

    let beat = home.tick_with(Some(&built), "the tick after the install");
    assert_eq!(beat["action"], "spawned", "the worker is ready: {beat}");
    assert!(beat["detail"].get("install").is_none(), "{beat}");
    assert!(beat.get("install_failures").is_none(), "{beat}");
    assert!(
        !home.data().join("install.pid").exists(),
        "the ended install was judged"
    );
    home.wait_for("the crawl's record", 30, |_| home.calls() == 1);
    let beat = home.tick_with(Some(&built), "a tick after the crawl");
    assert_ne!(beat["action"], "spawned", "{beat}");
    assert_eq!(home.calls(), 1, "exactly one crawl");
    assert!(
        std::fs::read_to_string(home.data().join("install-helper.log")).is_ok(),
        "the install's output is kept in the data dir"
    );
}

/// int-gmrvvh#ac3, int-gmrvvh#ac5: an install that cannot succeed (no
/// worker to copy, no toolchain) is written to the heartbeat
/// (`detail.install` `failed`, `install_failures` 1) and shown in
/// `bite index status` (`blocked`, a hint naming `bite install-helper`). It
/// goes on the failure ladder: no second install inside its hold, another
/// after it (the count climbs to 2), and one success resets it.
#[cfg(target_os = "macos")]
#[test]
fn an_impossible_install_is_shown_and_climbs_the_ladder_until_one_succeeds() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    std::fs::remove_file(home.data().join("bin").join("bite-crawl")).expect("no worker");
    std::fs::remove_file(home.data().join("bin").join("bite-crawl.stamp")).expect("no stamp");

    let beat = home.tick_with(None, "the tick that finds no worker");
    assert_eq!(beat["detail"]["install"], "installing", "{beat}");
    assert_eq!(beat["action"], "none", "{beat}");
    home.wait_for_the_install();
    let beat = home.tick_with(None, "the tick after the failed install");
    assert_eq!(beat["detail"]["install"], "failed", "{beat}");
    assert_eq!(beat["install_failures"], 1, "{beat}");
    assert!(beat["install_last_ms"].is_u64(), "{beat}");
    assert!(
        !home.data().join("install.pid").exists(),
        "a judged install leaves no pidfile"
    );
    assert_eq!(home.calls(), 0, "no crawl without a worker");

    // Inside the hold: no second install. The spawner truncates the log
    // and writes the pidfile before it answers, so neither may change.
    let log = home.data().join("install-helper.log");
    let logged = std::fs::metadata(&log)
        .expect("the install log")
        .modified()
        .ok();
    let beat = home.tick_with(None, "a tick inside the hold");
    assert_eq!(beat["detail"]["install"], "failed", "{beat}");
    assert_eq!(beat["install_failures"], 1, "{beat}");
    assert!(
        !home.data().join("install.pid").exists(),
        "no install started"
    );
    assert_eq!(
        std::fs::metadata(&log)
            .expect("the install log")
            .modified()
            .ok(),
        logged,
        "no install started"
    );

    // Shown in status, with a registered agent and a daemon launchd started.
    home.register_agent();
    let mut cmd = home.daemon("done", &["--interval-secs", "1"]);
    cmd.env("XPC_SERVICE_NAME", common::LABEL);
    let child = Daemon::start(cmd);
    home.wait_for("the daemon's first tick", 60, |data| {
        last_heartbeat(data).is_some_and(|beat| beat["pid"].as_u64() == Some(u64::from(child.id())))
    });
    let status = home.status();
    let indexer = &status["indexer"];
    assert_eq!(indexer["state"], "blocked", "status: {status}");
    assert_eq!(indexer["detail"]["install"], "failed", "status: {status}");
    assert_eq!(indexer["next"]["action"], "wait", "status: {status}");
    let hint = status["hint"].as_str().expect("a hint");
    assert!(hint.contains("`bite install-helper --force`"), "{hint}");
    assert!(
        !status
            .to_string()
            .contains(&home.path().display().to_string()),
        "no local path: {status}"
    );
    assert_eq!(
        last_heartbeat(&home.data()).expect("heartbeat")["install_failures"],
        1,
        "a restarted daemon keeps the count and its hold"
    );
    assert!(stop(child, 5).success());

    // After the hold, it tries again, and the count climbs.
    home.age_install(Duration::from_secs(16 * 60));
    let beat = home.tick_with(None, "a tick after the hold");
    assert_eq!(beat["detail"]["install"], "installing", "{beat}");
    home.wait_for_the_install();
    let beat = home.tick_with(None, "the tick after the second failure");
    assert_eq!(beat["install_failures"], 2, "{beat}");
    assert_eq!(beat["detail"]["install"], "failed", "{beat}");

    // A second failure holds 30 minutes, and one success resets it all.
    let built = home.stand_in_build();
    home.age_install(Duration::from_secs(20 * 60));
    let beat = home.tick_with(Some(&built), "a tick inside the longer hold");
    assert_eq!(beat["detail"]["install"], "failed", "{beat}");
    home.age_install(Duration::from_secs(31 * 60));
    let beat = home.tick_with(Some(&built), "a tick after the longer hold");
    assert_eq!(beat["detail"]["install"], "installing", "{beat}");
    home.wait_for_the_install();
    let beat = home.tick_with(Some(&built), "the tick after a good install");
    assert!(
        beat.get("install_failures").is_none(),
        "one success resets it: {beat}"
    );
    assert!(beat.get("install_last_ms").is_none(), "{beat}");
    assert!(beat["detail"].get("install").is_none(), "{beat}");
    assert_eq!(beat["action"], "spawned", "and the crawl starts: {beat}");
}

// ── failures that must not stop the indexer for good (int-gmrvvh) ──

/// Every file under `dir`, at any depth.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}

/// The names in `data` that start with `prefix`.
fn names_with(data: &Path, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(data)
        .expect("the data dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix))
        .collect();
    names.sort();
    names
}

/// Does the process own `path` as root? Root reads a folder at mode 000.
fn owned_by_root(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).expect("metadata").uid() == 0
}

/// Puts a folder's mode back however the test ends, so its HOME can go.
struct Mode(PathBuf, u32);

impl Drop for Mode {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(
            &self.0,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(self.1),
        );
    }
}

impl Home {
    /// Break the store's own files: every manifest of its table overwritten
    /// with bytes that are not one, as a crash mid-write or a bad disk
    /// leaves them.
    fn break_store(&self) {
        let versions = self.data().join("index.lance/entities.lance/_versions");
        let manifests = files_under(&versions);
        assert!(!manifests.is_empty(), "a store with manifests to break");
        for manifest in manifests {
            std::fs::write(manifest, b"not a manifest, not at all").expect("break a manifest");
        }
    }

    /// Edit the crawl state on disk.
    fn edit_crawl_state(&self, edit: impl FnOnce(&mut Value)) {
        let path = self.data().join("crawl-state.json");
        let mut state: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("crawl state")).expect("JSON");
        edit(&mut state);
        std::fs::write(&path, serde_json::to_vec(&state).expect("JSON")).expect("crawl state");
    }

    /// Register an agent's plist a moment ago: the hint then speaks of the
    /// index rather than of installing the indexer.
    fn register_a_moment_ago(&self) {
        let agents = self.path().join("Library/LaunchAgents");
        std::fs::create_dir_all(&agents).expect("LaunchAgents");
        std::fs::write(agents.join("dev.ktesio.bite.indexer.plist"), "").expect("the plist");
    }
}

/// int-gmrvvh#ac4: when the index store cannot be opened, the indexer moves
/// it aside (kept, not deleted), starts an empty one and crawls from
/// scratch; recorded purge scopes survive and status shows `rebuilt`.
///
/// One tick finds the store's manifests broken: it renames `index.lance`
/// to `index.lance.corrupt-<ms>` beside it, opens an empty one, ingests the
/// staged notes and messages into it (a forgotten chat's rows stay out),
/// clears the crawl state's watermark, backfill cursor and mirrors record
/// and nothing else, and records the rebuild by name. The status shows it,
/// and the next crawl the gates allow is a full one.
#[test]
fn a_store_that_cannot_be_opened_is_kept_aside_and_rebuilt_empty() {
    let home = Home::new();
    let at = now_ms() - 3_600_000;
    home.seed_mirrors(&[]);
    home.edit_crawl_state(|state| {
        state["failures"] = json!(2);
        state["backfill_edge_ms"] = json!(at - 86_400_000);
        state["backfill_complete"] = json!(true);
    });
    home.stage(
        "crawl-1733700000",
        0,
        &[
            message_record("G-1", "chat-a", "+15550100", "saffron at noon", at),
            message_record("G-2", "chat-b", "friend@example.com", "saffron later", at),
            note_record("N-1", "Recipes", "Rice", "saffron rice", at),
        ],
    );
    assert_eq!(home.status()["total"], 3, "the store before it broke");
    assert_eq!(home.forget("messages", "chat-a")["deleted"], 1);

    home.break_store();
    assert!(
        !home
            .bite()
            .args(["index", "status", "--json"])
            .output()
            .expect("status")
            .status
            .success(),
        "a store that cannot be opened is unavailable to everything but the daemon"
    );
    home.stage(
        "crawl-1733800000",
        0,
        &[
            message_record("G-1", "chat-a", "+15550100", "saffron at noon", at),
            message_record("G-4", "chat-a", "+15550100", "saffron news", at + 1),
            message_record(
                "G-5",
                "chat-b",
                "friend@example.com",
                "saffron soon",
                at + 1,
            ),
            note_record("N-2", "Recipes", "Paella", "saffron paella", at + 1),
        ],
    );

    let beat = tick(&home, "done", "the tick that finds the store broken");
    assert_eq!(beat["detail"]["rebuilt"], true, "{beat}");
    assert_eq!(beat["action"], "ingested", "{beat}");
    assert_eq!(beat["detail"]["ingest"]["rows"], 2, "{beat}");
    assert_eq!(beat["detail"]["ingest"]["skipped_purged"], 2, "{beat}");

    // Kept, not deleted, under its new name in the same folder.
    let kept = names_with(&home.data(), "index.lance.corrupt-");
    assert_eq!(kept.len(), 1, "one store kept aside: {kept:?}");
    let kept_dir = home.data().join(&kept[0]);
    assert!(
        files_under(&kept_dir.join("entities.lance/_versions"))
            .iter()
            .all(|f| std::fs::read(f).unwrap() == b"not a manifest, not at all"),
        "the old store is kept as it was"
    );
    let record: Value = serde_json::from_slice(
        &std::fs::read(home.data().join("index-rebuilt.json")).expect("the rebuild's record"),
    )
    .expect("JSON");
    assert_eq!(
        record["kept_as"], kept[0],
        "a file name, not a path: {record}"
    );
    let rebuilt_at = record["at_ms"].as_u64().expect("at_ms");

    // Only the watermark, the backfill and the mirrors are cleared.
    let state: Value = serde_json::from_slice(
        &std::fs::read(home.data().join("crawl-state.json")).expect("crawl state"),
    )
    .expect("JSON");
    for cleared in [
        "mail_completed_at",
        "backfill_edge_ms",
        "backfill_complete",
        "mirrors",
    ] {
        assert!(state.get(cleared).is_none(), "{cleared} cleared: {state}");
    }
    assert_eq!(state["failures"], 2, "everything else kept: {state}");
    assert_eq!(state["job_id"], "crawl-1", "{state}");
    assert_eq!(state["state"], "done", "{state}");
    assert!(home.data().join("purge-scopes.json").exists());

    let status = home.status();
    assert_eq!(status["total"], 2, "{status}");
    assert_eq!(per_app_rows(&status, "messages"), 1, "{status}");
    assert_eq!(status["rebuilt"]["at_ms"], rebuilt_at, "{status}");
    assert_eq!(status["rebuilt"]["kept"], json!(kept), "{status}");
    assert!(status["rebuilt"]["age_ms"].is_u64(), "{status}");
    assert!(
        status["coverage"]["mail"]["watermark_ms"].is_null(),
        "{status}"
    );
    assert!(
        status["purge_scopes"]
            .as_array()
            .is_some_and(|scopes| scopes.iter().any(|s| s["container"] == "chat-a")),
        "the purge scope survived: {status}"
    );
    let mut found = hit_ids(&home.search("saffron", None));
    found.sort();
    assert_eq!(
        found,
        [
            ("messages".to_string(), "G-5".to_string()),
            ("notes".to_string(), "N-2".to_string()),
        ],
        "nothing of the forgotten chat came back"
    );
    home.register_a_moment_ago();
    let hint = home.status()["hint"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        hint,
        format!(
            "the index was rebuilt from scratch after it could not be opened, and the old one is kept as `{}` in the data dir, safe to delete when it is not needed",
            kept[0]
        )
    );
    assert!(!hint.contains(&home.path().display().to_string()), "{hint}");

    // The next crawl the gates allow starts, with no watermark to hold it:
    // a full one, into the empty store.
    home.age_crawl_state(Duration::from_secs(20 * 60));
    let beat = tick(&home, "done", "the tick after the rebuild");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert!(beat["detail"].get("rebuilt").is_none(), "{beat}");
    assert_eq!(
        names_with(&home.data(), "index.lance.corrupt-"),
        kept,
        "one rebuild, once"
    );
}

/// One tick whose exit may be a failure (a store left broken cannot take
/// what is staged): its heartbeat.
fn tick_any(home: &Home) -> Value {
    let out = home
        .daemon("done", &["--once", "--json"])
        .output()
        .expect("run one tick");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

/// int-gmrvvh#ac4: the writer lock lives in the store's folder and moves
/// with it, so a broken store whose lock another process holds (a `bite
/// mcp` server writing, the CLI) is not moved: that writer would go on
/// writing into the store moved aside. The tick says `store_busy`, touches
/// nothing, and the first tick after the lock is let go rebuilds it.
#[test]
fn a_broken_store_whose_writer_lock_is_held_is_left_for_a_later_tick() {
    let home = Home::new();
    let at = now_ms() - 3_600_000;
    home.seed_mirrors(&[]);
    home.stage(
        "crawl-1733700000",
        0,
        &[note_record("N-1", "Recipes", "Rice", "saffron rice", at)],
    );
    assert_eq!(home.status()["total"], 1);
    home.break_store();
    // This test process is the other writer: it holds the store's lock.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.data().join("index.lance/.writer.lock"))
        .expect("the writer lock");
    fs2::FileExt::try_lock_exclusive(&lock).expect("held by this process");

    let beat = tick_any(&home);
    assert_eq!(beat["detail"]["store_busy"], true, "{beat}");
    assert!(beat["detail"].get("rebuilt").is_none(), "{beat}");
    assert!(
        names_with(&home.data(), "index.lance.corrupt-").is_empty(),
        "nothing moved aside while the lock is held"
    );
    assert!(!home.data().join("index-rebuilt.json").exists());
    assert!(home.data().join("index.lance/.writer.lock").exists());

    drop(lock);
    let beat = tick_any(&home);
    assert_eq!(beat["detail"]["rebuilt"], true, "{beat}");
    assert!(beat["detail"].get("store_busy").is_none(), "{beat}");
    assert_eq!(names_with(&home.data(), "index.lance.corrupt-").len(), 1);
}

/// int-gmrvvh#ac4: at most one rebuild in six hours. A store broken again
/// soon after a rebuild is left as it is (`rebuild_skipped: "recent"`), so
/// one that keeps failing is not moved aside on every tick; one whose
/// rebuild is six hours old is rebuilt again, and a record stamped ahead
/// of the clock counts as now.
#[test]
fn a_store_broken_again_soon_after_a_rebuild_is_left_for_six_hours() {
    const HOUR_MS: u64 = 3_600_000;
    let home = Home::new();
    let at = now_ms() - HOUR_MS;
    home.seed_mirrors(&[]);
    let note = |id: &str| note_record(id, "Recipes", id, "saffron", at);
    home.stage("crawl-1733700000", 0, &[note("N-1")]);
    assert_eq!(home.status()["total"], 1);
    home.break_store();
    let beat = tick_any(&home);
    assert_eq!(beat["detail"]["rebuilt"], true, "{beat}");

    // The new store takes rows, and breaks too.
    home.stage("crawl-1733800000", 0, &[note("N-2")]);
    assert_eq!(home.status()["total"], 1);
    home.break_store();
    let record_path = home.data().join("index-rebuilt.json");
    let set_at = |at_ms: u64| {
        let mut record: Value =
            serde_json::from_slice(&std::fs::read(&record_path).expect("the record"))
                .expect("JSON");
        record["at_ms"] = json!(at_ms);
        std::fs::write(&record_path, serde_json::to_vec(&record).unwrap()).expect("write");
    };
    for (what, at_ms) in [
        ("five hours ago", now_ms() - 5 * HOUR_MS),
        ("ahead of the clock", now_ms() + 48 * HOUR_MS),
    ] {
        set_at(at_ms);
        let beat = tick_any(&home);
        assert_eq!(
            beat["detail"]["rebuild_skipped"], "recent",
            "{what}: {beat}"
        );
        assert!(beat["detail"].get("rebuilt").is_none(), "{what}: {beat}");
        assert_eq!(
            names_with(&home.data(), "index.lance.corrupt-").len(),
            1,
            "{what}: no second store moved aside"
        );
        assert!(home.data().join("index.lance").exists(), "{what}");
    }

    set_at(now_ms() - 6 * HOUR_MS - 60_000);
    let beat = tick_any(&home);
    assert_eq!(beat["detail"]["rebuilt"], true, "{beat}");
    assert!(beat["detail"].get("rebuild_skipped").is_none(), "{beat}");
    assert_eq!(names_with(&home.data(), "index.lance.corrupt-").len(), 2);
}

/// int-gmrvvh#ac4: a store that cannot be opened for a reason around it (a
/// folder this process may not read) is not corrupt: the tick leaves it
/// where it is, says why it could not ingest, and keeps nothing aside.
#[test]
fn a_store_this_process_may_not_read_is_left_where_it_is() {
    let home = Home::new();
    let at = now_ms() - 3_600_000;
    home.seed_mirrors(&[]);
    home.stage(
        "crawl-1733700000",
        0,
        &[note_record("N-1", "Recipes", "Rice", "saffron rice", at)],
    );
    assert_eq!(home.status()["total"], 1);
    let table = home.data().join("index.lance/entities.lance");
    if owned_by_root(&home.data()) {
        eprintln!("skipped: root reads a folder at mode 000");
        return;
    }
    let _mode = Mode(table.clone(), 0o700);
    std::fs::set_permissions(
        &table,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o000),
    )
    .expect("chmod 000");
    home.stage(
        "crawl-1733800000",
        0,
        &[note_record(
            "N-2",
            "Recipes",
            "Paella",
            "saffron paella",
            at,
        )],
    );

    let out = home
        .daemon("done", &["--once", "--json"])
        .output()
        .expect("run one tick");
    let beat: Value = serde_json::from_slice(&out.stdout).expect("a heartbeat");
    assert!(beat["detail"].get("rebuilt").is_none(), "{beat}");
    assert!(
        beat["detail"]["error"].is_string(),
        "why it could not ingest: {beat}"
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "the tick could not do what it decided"
    );
    assert!(
        names_with(&home.data(), "index.lance.corrupt-").is_empty(),
        "nothing moved aside"
    );
    assert!(table.exists(), "the store is where it was");
    assert!(!home.data().join("index-rebuilt.json").exists());
    assert_eq!(
        names_with(&home.data().join("batches"), "crawl-1733800000"),
        ["crawl-1733800000-0.jsonl"],
        "the batch waits for a store it can write"
    );
}

/// Set the file at `path`'s mtime `ago` back.
fn age_mtime(path: &Path, ago: Duration) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .expect("open to age")
        .set_modified(SystemTime::now() - ago)
        .expect("set the mtime");
}

/// int-gmrvvh#ac5: no failure stops the indexer for good. A crawl state
/// that cannot be read starts no crawl while it is young, and once it has
/// been unreadable for a whole interval, by the daemon's first sighting and
/// by its mtime, a tick moves it aside as
/// `crawl-state.json.unreadable-<ms>` (kept) and the following tick starts
/// a crawl. A daemon that starts again keeps counting from the first
/// sighting, which the heartbeat carries.
#[test]
fn an_unreadable_crawl_state_is_moved_aside_after_an_interval_and_a_crawl_follows() {
    let home = Home::new();
    std::fs::create_dir_all(home.data()).expect("data dir");
    let path = home.data().join("crawl-state.json");
    let garbage: &[u8] = b"\x00\xffnot json {";
    std::fs::write(&path, garbage).expect("an unreadable crawl state");

    // Young: left alone, and no crawl starts beside it.
    let beat = tick(&home, "done", "the first sighting");
    assert_eq!(beat["action"], "none", "{beat}");
    assert!(
        beat["detail"].get("crawl_state_moved_aside").is_none(),
        "{beat}"
    );
    let first_seen = beat["unreadable_since_ms"]
        .as_u64()
        .expect("the first sighting");
    let beat = tick(&home, "done", "a second look, still young");
    assert_eq!(
        beat["unreadable_since_ms"], first_seen,
        "counted from the first: {beat}"
    );
    assert_eq!(std::fs::read(&path).expect("still there"), garbage);
    assert_eq!(home.calls(), 0, "no crawl while it cannot be read");

    // An old file seen only a moment ago is left alone too.
    age_mtime(&path, Duration::from_secs(20 * 60));
    let beat = tick(&home, "done", "an old file, seen a moment ago");
    assert!(
        beat["detail"].get("crawl_state_moved_aside").is_none(),
        "{beat}"
    );
    assert!(path.exists());

    // Unreadable for an interval, and written no later: moved aside.
    let heartbeat = home.heartbeat();
    let mut stored: Value =
        serde_json::from_slice(&std::fs::read(&heartbeat).expect("heartbeat")).expect("JSON");
    stored["unreadable_since_ms"] = json!(first_seen - 20 * 60_000);
    std::fs::write(&heartbeat, serde_json::to_vec(&stored).expect("JSON")).expect("heartbeat");
    let beat = tick(&home, "done", "the tick that moves it aside");
    assert_eq!(beat["detail"]["crawl_state_moved_aside"], true, "{beat}");
    assert_eq!(
        beat["action"], "none",
        "this tick still starts nothing: {beat}"
    );
    assert!(beat.get("unreadable_since_ms").is_none(), "{beat}");
    assert!(!path.exists(), "moved aside");
    let aside = names_with(&home.data(), "crawl-state.json.unreadable-");
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert_eq!(
        std::fs::read(home.data().join(&aside[0])).expect("kept"),
        garbage,
        "kept as it was"
    );

    // The following tick reads no crawl state: a full crawl.
    let beat = tick(&home, "done", "the tick after");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(home.calls(), 1);
}

// ── the backfill and a complete index (int-gmrvvh#ac6, int-gmrvvh#ac7) ──

/// Ends, when the test lets go of it however it ends, every stand-in crawl
/// still running from this HOME's worker, found by its path: a crawl whose
/// pidfile was rewritten or lost is stopped all the same.
struct Strays(PathBuf);

impl Drop for Strays {
    fn drop(&mut self) {
        let pattern = self.0.join("bin").join("bite-crawl");
        let _ = Command::new("/usr/bin/pkill")
            .arg("-f")
            .arg("--")
            .arg(pattern)
            .status();
    }
}

const MIN_MS: u64 = 60_000;
const DAY_MS: u64 = 86_400_000;
const HORIZON_MS: u64 = 365 * DAY_MS;
const MIRRORS: [&str; 5] = ["calendar", "reminders", "contacts", "notes", "messages"];

impl Home {
    /// Write `state` as the crawl state.
    fn seed_state(&self, state: &Value) {
        std::fs::create_dir_all(self.data()).expect("data dir");
        std::fs::write(
            self.data().join("crawl-state.json"),
            serde_json::to_vec(state).expect("state JSON"),
        )
        .expect("seed crawl state");
    }

    /// The crawl state on disk.
    fn crawl_state(&self) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(self.data().join("crawl-state.json")).ok()?).ok()
    }
}

/// A `mirrors` record: every mirror `synced` (its `at_ms` and its
/// `watermark_ms` the pass's start) or every one `pending` with the
/// watermark of the last pass in which it synced, as the worker's `begin`
/// writes it.
fn mirrors(job: &str, pass_start_ms: u64, last_sync_ms: u64, synced: bool) -> Value {
    let mut record = json!({ "job_id": job });
    for source in MIRRORS {
        record[source] = if synced {
            json!({ "synced": true, "reason": null, "at_ms": pass_start_ms, "rows": 0, "watermark_ms": pass_start_ms })
        } else {
            json!({ "synced": false, "reason": "pending", "at_ms": pass_start_ms, "rows": null, "watermark_ms": last_sync_ms })
        };
    }
    record
}

/// A crawl state as the worker leaves it: `state` written `updated_ms`, the
/// Mail watermark `watermark_ms`, the backfill cursor and `mirrors`.
fn worker_state(
    state: &str,
    updated_ms: u64,
    watermark_ms: u64,
    edge_ms: u64,
    complete: bool,
    mirrors: Value,
) -> Value {
    json!({
        "job_id": "crawl-seed", "state": state, "processed": 0, "found": 0,
        "window": "seed", "skipped": 0, "failures": 0,
        "updated_at": rfc3339(updated_ms),
        "mail_completed_at": watermark_ms,
        "backfill_edge_ms": edge_ms,
        "backfill_complete": complete,
        "mirrors": mirrors,
    })
}

/// int-gmrvvh#ac6: backfill windows run one crawl after another with no
/// `index rebuild --full`. A `done` crawl state whose Mail watermark is
/// fresh and whose backfill is pending makes a tick start the next crawl as
/// soon as the spacing lets it, and not before; the same state with the
/// backfill complete waits for the watermark and starts none. (The last
/// word is set older than the watermark so the two gates are told apart.)
#[test]
fn a_pending_backfill_starts_the_next_crawl_after_the_spacing_where_a_complete_one_waits() {
    let now = now_ms();
    let record = mirrors("crawl-seed", now - 2 * MIN_MS, now - 2 * MIN_MS, true);

    // Pending: the spacing holds a crawl the moment after the last word…
    let pending = Home::new();
    let _strays = Strays(pending.data());
    let edge = now - 100 * DAY_MS;
    pending.seed_state(&worker_state(
        "done",
        now - MIN_MS,
        now - 2 * MIN_MS,
        edge,
        false,
        record.clone(),
    ));
    let beat = tick(&pending, "done", "a tick inside the spacing");
    assert_eq!(beat["action"], "none", "{beat}");
    assert_eq!(pending.calls(), 0, "the spacing holds a pending backfill");
    // …and lets it go once the last word is an interval old, though the
    // watermark is two minutes old.
    pending.age_crawl_state(Duration::from_secs(16 * 60));
    let beat = tick(&pending, "done", "a tick past the spacing");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(pending.calls(), 1, "the next backfill crawl, exactly one");
    pending.end_the_crawl();

    // Complete: the same stamps, and the watermark holds.
    let complete = Home::new();
    let _strays = Strays(complete.data());
    complete.seed_state(&worker_state(
        "done",
        now - 16 * MIN_MS,
        now - 2 * MIN_MS,
        now - HORIZON_MS,
        true,
        record,
    ));
    let beat = tick(&complete, "done", "a tick over a complete backfill");
    assert_eq!(beat["action"], "none", "{beat}");
    assert_eq!(complete.calls(), 0, "a delta waits for the watermark");
}

/// int-gmrvvh#ac6: `bite index status` names a backfill that has not
/// reached the horizon: `coverage.mail` reads `backfill_pending` with the
/// edge, and `coverage.complete` is false though the watermark is fresh and
/// every mirror synced. At the horizon it is complete.
#[test]
fn the_status_of_a_pending_backfill_says_backfill_pending_and_not_complete() {
    let now = now_ms();
    let home = Home::new();
    let edge = now - 100 * DAY_MS;
    let record = mirrors("crawl-seed", now - MIN_MS, now - MIN_MS, true);
    home.seed_state(&worker_state(
        "done",
        now - MIN_MS,
        now - MIN_MS,
        edge,
        false,
        record.clone(),
    ));
    let status = home.status();
    let mail = &status["coverage"]["mail"];
    assert_eq!(mail["reason"], "backfill_pending", "status: {status}");
    assert_eq!(mail["synced"], false, "status: {status}");
    assert_eq!(mail["backfill_edge_ms"], edge, "status: {status}");
    assert_eq!(mail["backfill_complete"], false, "status: {status}");
    assert_eq!(status["coverage"]["complete"], false, "status: {status}");
    for source in MIRRORS {
        assert_eq!(
            status["coverage"][source]["synced"], true,
            "{source}: {status}"
        );
    }

    home.seed_state(&worker_state(
        "done",
        now - MIN_MS,
        now - MIN_MS,
        now - HORIZON_MS,
        true,
        record,
    ));
    let status = home.status();
    assert_eq!(
        status["coverage"]["mail"]["synced"], true,
        "status: {status}"
    );
    assert_eq!(status["coverage"]["complete"], true, "status: {status}");
}

/// int-gmrvvh#ac7: once `coverage.complete` is true the indexer keeps delta
/// crawling, and the status stays `complete: true` while that delta crawl
/// runs: a tick starts it after a complete pass, the worker's `begin`
/// writes every mirror `pending` over the pass before, and the status
/// still says complete (Mail `crawling`, each mirror `pending`). When the
/// hour has gone by with no completed pass, it says false.
#[test]
fn complete_stays_true_through_a_live_delta_crawl_and_turns_false_when_a_pass_is_missed() {
    let home = Home::new();
    let _strays = Strays(home.data());
    let now = now_ms();
    let last_pass = now - 16 * MIN_MS;
    home.seed_state(&worker_state(
        "done",
        last_pass,
        last_pass,
        now - HORIZON_MS,
        true,
        mirrors("crawl-seed", last_pass, last_pass, true),
    ));

    let beat = tick(&home, "sleep:60", "the tick that starts the delta crawl");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(home.calls(), 1);
    let pid = home.crawl_pid().expect("the crawl's pidfile");
    assert!(pid_alive(pid));
    // The stand-in writes a bare `running`; a real worker's carries the
    // watermark, the cursor and the record its `begin` wrote.
    home.wait_for("the stand-in's running state", 10, |_| {
        home.crawl_state()
            .is_some_and(|state| state["state"] == "running")
    });
    let begun = now_ms();
    home.seed_state(&worker_state(
        "running",
        begun,
        last_pass,
        now - HORIZON_MS,
        true,
        mirrors("crawl-live", begun, last_pass, false),
    ));
    let status = home.status();
    assert_eq!(status["crawl"]["alive"], true, "status: {status}");
    assert_eq!(status["coverage"]["complete"], true, "status: {status}");
    assert_eq!(
        status["coverage"]["mail"]["reason"], "crawling",
        "status: {status}"
    );
    assert_eq!(
        status["coverage"]["calendar"]["reason"], "pending",
        "status: {status}"
    );

    // The same live pass an hour after the last completed one: missed.
    let hour_ago = now_ms() - 61 * MIN_MS;
    home.seed_state(&worker_state(
        "running",
        now_ms(),
        hour_ago,
        now - HORIZON_MS,
        true,
        mirrors("crawl-live", now_ms(), hour_ago, false),
    ));
    let status = home.status();
    assert_eq!(status["crawl"]["alive"], true, "status: {status}");
    assert_eq!(status["coverage"]["complete"], false, "status: {status}");
    home.end_the_crawl();
}

// ── a source left out of the index (int-qb8863#ac3, int-qb8863#ac4) ──

impl Home {
    /// `bite config set <key> <value>` against this HOME.
    fn config_set(&self, key: &str, value: &str) -> Output {
        self.bite()
            .args(["config", "set", key, value])
            .output()
            .expect("run bite config set")
    }

    /// `index_exclude` as `bite config get` prints it.
    fn config_exclusion(&self) -> Value {
        let out = self
            .bite()
            .args(["config", "get", "--json"])
            .output()
            .expect("run bite config get");
        json_of(&out, "bite config get")
            .get("index_exclude")
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// Write `state` as the crawl state through a rename, so a daemon
    /// ticking beside the test never reads it half written.
    fn replace_state(&self, state: &Value) {
        let tmp = self.data().join("crawl-state.json.test-tmp");
        std::fs::write(&tmp, serde_json::to_vec(state).expect("state JSON"))
            .expect("write the crawl state");
        std::fs::rename(&tmp, self.data().join("crawl-state.json"))
            .expect("replace the crawl state");
    }

    /// The arguments the stand-in worker was started with, one entry per run.
    fn worker_args(&self) -> Vec<String> {
        std::fs::read_to_string(self.data().join("fake-crawl-args"))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }
}

/// A completed pass `ago` old: Mail current to it, its backfill done, and
/// Calendar, Reminders and Contacts synced in it; Notes and Messages never
/// ran (no entry).
fn three_synced(ago_ms: u64) -> Value {
    let at = now_ms() - ago_ms;
    let mut record = json!({ "job_id": "crawl-seed" });
    for source in ["calendar", "reminders", "contacts"] {
        record[source] =
            json!({ "synced": true, "reason": null, "at_ms": at, "rows": 0, "watermark_ms": at });
    }
    worker_state("done", at, at, at - HORIZON_MS, true, record)
}

/// int-qb8863#ac3: `bite config set index-exclude notes,messages` stores the
/// list, Mail and unknown words are refused naming the valid ones with
/// nothing written, an empty value clears it; and a crawl a long-lived
/// daemon starts after the setting changed is started with `--skip-mirrors`
/// (the list in the order the config holds it, `notes,messages`), so the
/// daemon reads the file at the spawn and not the config it cached at its
/// first tick; with nothing excluded the flag is not passed.
///
/// int-qb8863#ac4: through the real binary, with Notes and Messages left
/// out and Notes never run, `bite index status` reads `complete: true` and
/// lists Notes as `excluded`; with the setting cleared, the same state reads
/// `complete: false` and Notes `never_crawled`.
#[test]
fn a_source_left_out_is_skipped_by_the_crawl_and_never_holds_complete_back() {
    let home = Home::new();
    let _strays = Strays(home.data());
    home.replace_state(&three_synced(MIN_MS));

    // Nothing left out: Notes and Messages never ran, so not complete.
    let status = home.status();
    assert_eq!(status["coverage"]["complete"], false, "status: {status}");
    assert_eq!(status["coverage"]["notes"]["reason"], "never_crawled");

    // A long-lived daemon, its first tick done with nothing due (the last
    // pass is a minute old): it has read and cached the config by now.
    let daemon = Daemon::start(home.daemon("done", &["--interval-secs", "1"]));
    home.wait_for("the daemon's first tick", 30, |data| {
        last_action(data).is_some()
    });
    assert_eq!(home.calls(), 0, "nothing was due");

    // Mail and unknown words are refused, and nothing is written.
    for (value, says) in [
        ("mail", "Mail is the index"),
        ("notes,mail", "Mail is the index"),
        ("notes,photos", "does not know"),
    ] {
        let out = home.config_set("index-exclude", value);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{value}: refused");
        assert!(stderr.contains(says), "{value}: {stderr}");
        assert!(
            stderr.contains("calendar, reminders, contacts, notes, messages"),
            "{value}: names the valid words: {stderr}"
        );
        assert_eq!(
            home.config_exclusion(),
            Value::Null,
            "{value}: nothing written"
        );
    }
    let out = home.config_set("index-exclude", " Notes, messages ,notes");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(home.config_exclusion(), json!(["notes", "messages"]));

    // Left out: complete, with Notes never run.
    let status = home.status();
    assert_eq!(status["coverage"]["complete"], true, "status: {status}");
    assert_eq!(
        status["coverage"]["notes"],
        json!({ "rows": 0, "synced": false, "reason": "excluded" }),
        "status: {status}"
    );
    assert_eq!(status["coverage"]["messages"]["reason"], "excluded");

    // A crawl falls due; the daemon that cached the config before the
    // setting starts it with the setting.
    home.replace_state(&three_synced(20 * MIN_MS));
    home.wait_for("the daemon to start a crawl", 30, |_| {
        !home.worker_args().is_empty()
    });
    assert_eq!(
        home.worker_args(),
        vec!["--skip-mirrors notes,messages".to_string()],
        "started with the sources left out"
    );
    home.wait_for("the crawl to finish", 30, |_| {
        home.crawl_state()
            .is_some_and(|state| state["state"] == "done" && state["job_id"] != "crawl-seed")
    });
    let status = stop(daemon, 15);
    assert!(status.success(), "the daemon stops cleanly: {status:?}");

    // The worker left them out of its pass, and the index is complete.
    let state = home.crawl_state().expect("the crawl state");
    assert_eq!(state["mirrors"]["notes"]["reason"], "excluded", "{state}");
    let status = home.status();
    assert_eq!(status["coverage"]["complete"], true, "status: {status}");
    assert_eq!(status["coverage"]["notes"]["reason"], "excluded");
    assert_eq!(status["coverage"]["calendar"]["synced"], true);

    // Cleared: the same state is not complete, and Notes, whose entry says
    // `excluded` from the pass before, reads as never crawled.
    let out = home.config_set("index-exclude", "");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        home.config_exclusion(),
        Value::Null,
        "an empty value clears it"
    );
    let status = home.status();
    assert_eq!(status["coverage"]["complete"], false, "status: {status}");
    assert_eq!(status["coverage"]["notes"]["reason"], "never_crawled");
    assert_eq!(status["coverage"]["messages"]["reason"], "never_crawled");

    // And the next crawl is started without the flag.
    home.replace_state(&three_synced(20 * MIN_MS));
    home.age_heartbeat(Duration::from_secs(20 * 60));
    let beat = tick(&home, "done", "the tick with nothing left out");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(
        home.worker_args(),
        vec!["--skip-mirrors notes,messages".to_string(), String::new()],
        "no --skip-mirrors with nothing left out"
    );
}

// ── Mail's own database on disk (int-bc6pqk#ac3) ──

/// int-bc6pqk#ac3: what the indexer's worker saw of Mail's database reaches
/// `bite index status` as `mail_disk`, one of the four tokens. The stand-in
/// worker records the state `fake-mail-disk` names at its first write, as
/// the real one does before it talks to Mail, and keeps it to the end of
/// the pass; the status reads it after the crawl a tick started. A word
/// outside the four is never passed on, and the Mail disk hint gives way to
/// every other hint (here, that the indexer is not installed).
#[test]
fn index_status_shows_what_the_indexers_worker_saw_of_mails_database() {
    for token in ["ready", "no_access", "not_found", "unknown_schema"] {
        let home = Home::new();
        let _strays = Strays(home.data());
        std::fs::write(home.data().join("fake-mail-disk"), token).expect("the probe's state");
        home.seed_done(Duration::from_secs(20 * 60));
        let beat = tick(&home, "done", "a tick that starts a crawl");
        assert_eq!(beat["action"], "spawned", "{token}: {beat}");
        home.wait_for("the crawl to finish", 30, |_| {
            home.crawl_state()
                .is_some_and(|state| state["state"] == "done" && state["job_id"] != "seed")
        });
        let state = home.crawl_state().expect("the crawl state");
        assert_eq!(state["mail_disk"], token, "kept to the pass's end: {state}");
        let status = home.status();
        assert_eq!(status["mail_disk"], token, "{token}: {status}");
        assert!(
            status["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("`bite daemon install`")),
            "{token}: the indexer's own hint comes first: {status}"
        );
    }

    // No key, or a word outside the four: null, and nothing of it shown.
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    let status = home.status();
    assert!(
        status.get("mail_disk").is_some_and(Value::is_null),
        "{status}"
    );
    for other in ["/Users/someone/Library/Mail/V10", "READY", "no_access_now"] {
        let mut state = home.crawl_state().expect("the seeded state");
        state["mail_disk"] = json!(other);
        home.seed_state(&state);
        let status = home.status();
        assert!(status["mail_disk"].is_null(), "{other}: {status}");
        assert!(!status.to_string().contains(other), "{other}: {status}");
    }
}

// ── Mail read from disk (int-20h904) ──

impl Home {
    /// Move the last pass back `ago`: its last word, its Mail watermark and
    /// the daemon's crawl start, so the next tick's gates let the next pass
    /// go as a delta would after `ago`.
    fn age_last_pass(&self, ago: Duration) {
        let then = now_ms() - ago.as_millis() as u64;
        let mut state = self.crawl_state().expect("the crawl state");
        state["updated_at"] = json!(rfc3339(then));
        state["mail_completed_at"] = json!(then);
        self.seed_state(&state);
        self.age_heartbeat(ago);
    }

    /// One tick that must start a crawl, and the crawl it started finished
    /// (its own `done`, not the one before it).
    fn tick_pass(&self, behaviour: &str, what: &str) -> Value {
        let before = self.crawl_state().map(|state| state["job_id"].clone());
        let beat = tick(self, behaviour, what);
        assert_eq!(beat["action"], "spawned", "{what}: {beat}");
        self.wait_for("the pass to finish", 30, |_| {
            self.crawl_state().is_some_and(|state| {
                state["state"] == "done" && Some(&state["job_id"]) != before.as_ref()
            })
        });
        beat
    }
}

/// What the ingests of one tick report under `key`, the spawn's own and
/// the tick's together (which one ingests depends on timing).
fn ingested(beat: &Value, key: &str) -> u64 {
    ["ingested_at_start", "ingest"]
        .iter()
        .map(|at| beat["detail"][at][key].as_u64().unwrap_or(0))
        .sum()
}

/// int-20h904#ac2: after one tick of a disk pass, the unified search
/// (`bite search`, the `search` tool's path, unscoped) finds a message by a
/// word that appears only in its body, and another by a word only in its
/// title.
#[test]
fn mail_disk_pass_bodies_are_found_by_the_unified_search() {
    let home = Home::new();
    let _strays = Strays(home.data());
    let beat = home.tick_pass("disk-done", "the disk pass");
    assert_eq!(ingested(&beat, "rows"), 3, "{beat}");
    let body_only = home.search("zephyrquill", None);
    assert_eq!(
        hit_ids(&body_only),
        [("mail".to_string(), "101".to_string())],
        "found by its body: {body_only}"
    );
    assert_eq!(body_only["hits"][0]["title"], "Disk mail one");
    let title_only = home.search("larkspur", None);
    assert_eq!(
        hit_ids(&title_only),
        [("mail".to_string(), "102".to_string())],
        "found by its title: {title_only}"
    );
}

/// int-20h904#ac3: a fresh home whose first pass reads Mail from disk is
/// complete after that ONE tick: `coverage.mail.source` is `disk`, Mail is
/// synced with no backfill window, `coverage.complete` is true, and no
/// backfill key is in the crawl state (the worker wrote none, and nothing
/// on the Rust side added one). The 50,000-message count is the Swift
/// fixture's; here the shape.
#[test]
fn mail_disk_pass_completes_coverage_in_one_tick_of_a_fresh_home() {
    let home = Home::new();
    let _strays = Strays(home.data());
    assert!(home.crawl_state().is_none(), "a fresh home");
    home.tick_pass("disk-done", "the first tick");
    assert_eq!(home.calls(), 1, "one pass");
    let state = home.crawl_state().expect("the crawl state");
    let keys: Vec<&String> = state.as_object().expect("an object").keys().collect();
    assert!(
        keys.iter().all(|key| !key.starts_with("backfill_")),
        "no backfill key: {state}"
    );
    assert_eq!(state["mail_source"], "disk", "{state}");

    let status = home.status();
    let mail = &status["coverage"]["mail"];
    assert_eq!(mail["source"], "disk", "{status}");
    assert!(mail["source_reason"].is_null(), "{status}");
    assert_eq!(mail["synced"], true, "{status}");
    assert!(mail["reason"].is_null(), "{status}");
    assert_eq!(mail["backfill_complete"], true, "{status}");
    assert!(mail["backfill_edge_ms"].is_null(), "{status}");
    assert_eq!(mail["rows"], 3, "{status}");
    assert_eq!(status["coverage"]["complete"], true, "{status}");
    assert_eq!(status["pending_batches"], 0, "{status}");
    // `crawl` and `last_crawl` say nothing new of the source
    assert!(
        status["last_crawl"].get("mail_source").is_none(),
        "{status}"
    );
    assert!(status["indexer"].get("mail_source").is_none(), "{status}");
}

/// int-20h904#ac4: a message deleted or moved away in Mail between passes
/// leaves the index at the next pass: tick 1 stages three messages, tick 2
/// stages the removal of one, and the total, the count and the search all
/// drop it, while the other two stay.
#[test]
fn mail_disk_removal_drops_the_message_at_the_next_pass() {
    let home = Home::new();
    let _strays = Strays(home.data());
    home.tick_pass("disk-done", "tick 1");
    let status = home.status();
    assert_eq!(status["total"], 3, "{status}");
    assert_eq!(hit_ids(&home.search("larkspur", None)).len(), 1);

    home.age_last_pass(Duration::from_secs(20 * 60));
    let beat = home.tick_pass("disk-removal", "tick 2");
    assert_eq!(ingested(&beat, "removed"), 1, "one row went: {beat}");
    assert_eq!(ingested(&beat, "rows"), 0, "nothing was written: {beat}");
    let status = home.status();
    assert_eq!(status["total"], 2, "the total drops it: {status}");
    assert_eq!(per_app_rows(&status, "mail"), 2, "{status}");
    assert_eq!(status["coverage"]["mail"]["rows"], 2, "{status}");
    assert_eq!(status["pending_batches"], 0, "{status}");
    assert!(
        hit_ids(&home.search("larkspur", None)).is_empty(),
        "the search drops it"
    );
    assert_eq!(
        hit_ids(&home.search("zephyrquill", None)),
        [("mail".to_string(), "101".to_string())],
        "the others stay"
    );
}

/// int-20h904#ac5: when the disk path stops being ready the next pass runs
/// over Apple Events and the status says so (`coverage.mail.source`
/// `apple_events`, with the reason's token, and `mail_disk`); when it is
/// ready again the disk pass resumes, with no rebuild: the rows stay, and
/// the resumed pass's removal lands.
#[test]
fn mail_disk_fallback_to_apple_events_is_shown_and_the_disk_pass_resumes() {
    let home = Home::new();
    let _strays = Strays(home.data());
    std::fs::write(home.data().join("fake-mail-disk"), "ready").expect("the probe's state");
    home.tick_pass("disk-done", "the disk pass");
    let status = home.status();
    assert_eq!(status["coverage"]["mail"]["source"], "disk", "{status}");
    assert_eq!(status["mail_disk"], "ready", "{status}");

    // Access removed: the next pass falls back.
    std::fs::write(home.data().join("fake-mail-disk"), "no_access").expect("the probe's state");
    home.age_last_pass(Duration::from_secs(20 * 60));
    home.tick_pass("fallback:no_access", "the fallback pass");
    let status = home.status();
    let mail = &status["coverage"]["mail"];
    assert_eq!(mail["source"], "apple_events", "{status}");
    assert_eq!(mail["source_reason"], "no_access", "{status}");
    assert_eq!(
        mail["synced"], true,
        "a fallback pass still syncs Mail: {status}"
    );
    assert_eq!(status["mail_disk"], "no_access", "{status}");
    assert_eq!(
        status["total"], 6,
        "the fallback's rows beside the disk's: {status}"
    );

    // Ready again: the disk pass resumes from its snapshot, no rebuild.
    std::fs::write(home.data().join("fake-mail-disk"), "ready").expect("the probe's state");
    home.age_last_pass(Duration::from_secs(20 * 60));
    home.tick_pass("disk-removal", "the resumed disk pass");
    let status = home.status();
    let mail = &status["coverage"]["mail"];
    assert_eq!(mail["source"], "disk", "{status}");
    assert!(
        mail["source_reason"].is_null(),
        "a disk pass names no reason: {status}"
    );
    assert_eq!(status["mail_disk"], "ready", "{status}");
    assert_eq!(status["total"], 5, "the resumed pass removed 102: {status}");
    assert!(status.get("rebuilt").is_none(), "no rebuild: {status}");
    assert_eq!(home.calls(), 3, "three passes, one per tick");
}

/// A Mail record as a crawl stages it, body included.
fn mail_record(id: &str, title: &str, body: &str, at_ms: u64) -> Value {
    json!({
        "app": "mail", "id": id, "account": "main", "container": "INBOX",
        "title": title, "content": body, "participants": "a@example.com",
        "start_ms": at_ms, "updated_ms": at_ms, "read": false, "flagged": false,
    })
}

impl Home {
    /// `bite index rebuild <args>`, the stand-in worker in `behaviour`.
    fn rebuild(&self, args: &[&str], behaviour: &str) -> Value {
        let out = self
            .bite()
            .env("BITE_FAKE_CRAWL", behaviour)
            .env("BITE_FAKE_CRAWL_DIR", self.data())
            .args(["index", "rebuild"])
            .args(args)
            .arg("--json")
            .output()
            .expect("run bite index rebuild");
        json_of(&out, "bite index rebuild")
    }

    fn no_body_marker(&self) -> bool {
        self.data().join("mail-no-body").exists()
    }
}

/// tsk-p16wt0: while `bite index rebuild --no-body` is remembered (the
/// `mail-no-body` marker), a staged batch's Mail records are ingested
/// without their body, whatever staged them; the title is kept, and other
/// apps' text is not touched.
#[test]
fn a_remembered_no_body_keeps_staged_mail_bodies_out_of_the_store() {
    let home = Home::new();
    let at = now_ms() - 3_600_000;
    home.seed_mirrors(&[]);
    std::fs::write(home.data().join("mail-no-body"), b"{\"at_ms\":1}").expect("marker");
    home.stage(
        "crawl-1733700000",
        0,
        &[
            mail_record(
                "101",
                "Larkspur agenda",
                "The zephyrquill sits in this body only.",
                at,
            ),
            note_record(
                "x-coredata://N/ICNote/p1",
                "Recipes",
                "Pelican stew",
                "Simmer the quillwort stew for two hours.",
                at,
            ),
        ],
    );
    let status = home.status();
    assert_eq!(status["pending_batches"], 0, "ingested: {status}");
    assert_eq!(status["mail_bodies"], "off", "{status}");
    assert_eq!(per_app_rows(&status, "mail"), 1, "{status}");
    assert!(
        hit_ids(&home.search("zephyrquill", None)).is_empty(),
        "the Mail body never entered the store"
    );
    let titled = home.search("larkspur", Some("mail"));
    assert_eq!(
        hit_ids(&titled),
        [("mail".to_string(), "101".to_string())],
        "{titled}"
    );
    assert!(titled["hits"][0].get("snippet").is_none(), "{titled}");
    assert_eq!(
        hit_ids(&home.search("quillwort", Some("notes"))),
        [("notes".to_string(), "x-coredata://N/ICNote/p1".to_string())]
    );
}

/// tsk-p16wt0: `--no-body` is remembered and stops a crawl that is reading
/// bodies, so its own pass starts; a stand-in that stages bodies anyway gets
/// none stored. A rebuild with no flag keeps the choice; only `--with-body`
/// forgets it.
#[test]
fn no_body_is_remembered_until_with_body_and_stops_a_running_crawl() {
    let home = Home::new();
    home.seed_mirrors(&[]);
    let first = home.rebuild(&[], "live");
    assert_eq!(first["started"], true, "{first}");
    let pid = home.crawl_pid().expect("the long crawl's pidfile");
    assert!(pid_alive(pid));

    let off = home.rebuild(&["--no-body"], "disk-done");
    assert_eq!(off["stopped_crawl"]["pid"], pid, "{off}");
    assert_eq!(off["stopped_crawl"]["stopped"], true, "{off}");
    assert_eq!(off["started"], true, "{off}");
    assert!(!pid_alive(pid), "the crawl reading bodies was stopped");
    assert!(home.no_body_marker());
    let second = home.crawl_pid().expect("the new pass's pidfile");
    home.wait_for("the no-body pass to end", 20, |_| !pid_alive(second));
    assert!(
        home.worker_args()
            .last()
            .is_some_and(|args| args.contains("--no-body")),
        "{:?}",
        home.worker_args()
    );
    let status = home.status();
    assert_eq!(status["mail_bodies"], "off", "{status}");
    assert!(per_app_rows(&status, "mail") >= 3, "{status}");
    assert!(
        hit_ids(&home.search("zephyrquill", None)).is_empty(),
        "staged with a body, stored without"
    );

    // a rebuild that does not say keeps the choice
    let again = home.rebuild(&[], "disk-done");
    assert_eq!(again["started"], true, "{again}");
    assert!(again.get("stopped_crawl").is_none(), "{again}");
    assert!(home.no_body_marker(), "kept by a rebuild with no flag");
    if let Some(pid) = home.crawl_pid() {
        home.wait_for("that pass to end", 20, |_| !pid_alive(pid));
    }

    // only --with-body forgets it
    home.rebuild(&["--with-body"], "disk-done");
    assert!(!home.no_body_marker(), "forgotten by --with-body");
    home.end_the_crawl();
    assert!(home.status().get("mail_bodies").is_none());
}

/// tsk-p16wt0: `bite index wipe` stops a live crawl and waits for it before
/// removing the files, so nothing writes the crawl state back.
#[test]
fn a_wipe_stops_a_live_crawl_before_it_removes_the_files() {
    let home = Home::new();
    home.seed_mirrors(&[]);
    home.rebuild(&[], "live");
    let pid = home.crawl_pid().expect("the long crawl's pidfile");
    assert!(pid_alive(pid));
    let out = home
        .bite()
        .args(["index", "wipe", "--yes", "--json"])
        .output()
        .expect("run bite index wipe");
    let wiped = json_of(&out, "bite index wipe");
    assert_eq!(wiped["wiped"], true, "{wiped}");
    assert!(wiped.get("crawl_still_running").is_none(), "{wiped}");
    assert!(!pid_alive(pid), "the crawl was stopped");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!home.data().join("crawl-state.json").exists());
    assert!(!home.data().join("crawl.pid").exists());
}
