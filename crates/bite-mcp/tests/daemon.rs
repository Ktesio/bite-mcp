//! End-to-end tests of the resident indexer's tick, `bite daemon run`: the
//! real `bite` binary against a temporary HOME with a stand-in crawl
//! worker. Never the real data dir.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// The fake helper is a bin of bite-bridge; locate it in the shared target
/// dir (the same lookup as mcp_smoke.rs).
fn fake_helper_path() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe");
    let dir = exe.parent().expect("test exe dir");
    let candidate = profile_dir_from(dir).join("bite-fake-helper");
    assert!(
        candidate.exists(),
        "bite-fake-helper not built at {} — run `cargo test --workspace`",
        candidate.display()
    );
    candidate
}

/// `target/<profile>/` from the directory the test binary runs from
/// (Cargo ≤1.99: `deps/`; Cargo 1.100: `build/<package>/<hash>/out/`).
fn profile_dir_from(dir: &Path) -> PathBuf {
    if dir.ends_with("out") {
        let mut profile = dir.to_path_buf();
        profile.pop();
        profile.pop();
        profile.pop();
        if profile.ends_with("build") {
            profile.pop();
            return profile;
        }
    }
    dir.ancestors().nth(1).expect("target dir").to_path_buf()
}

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

impl Home {
    fn new() -> Self {
        let home = Home {
            dir: tempfile::tempdir().expect("temp HOME"),
        };
        std::fs::create_dir_all(home.data().join("bin")).expect("bin dir");
        std::fs::copy(
            fake_helper_path(),
            home.data().join("bin").join("bite-crawl"),
        )
        .expect("install the stand-in crawl worker");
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
    /// so no verb compiles or starts it.
    fn bite(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
        cmd.env("HOME", self.path())
            .env("BITE_HELPER_BIN", fake_helper_path())
            .env_remove("BITE_FAKE_SCENARIO")
            .stdin(Stdio::null());
        cmd
    }

    /// `bite daemon run`, with the stand-in crawl worker in `behaviour`.
    fn daemon(&self, behaviour: &str, args: &[&str]) -> Command {
        let mut cmd = self.bite();
        cmd.env("BITE_FAKE_CRAWL", behaviour);
        cmd.arg("daemon").arg("run").args(args);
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
fn stop(mut child: Child, secs: u64) -> std::process::ExitStatus {
    let pid = child.id() as i32;
    kill(pid);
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

fn quiet(mut cmd: Command) -> Child {
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    cmd.spawn().expect("start the daemon")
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
    assert_eq!(
        beat["detail"]["ingest"]["rows"], 3,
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

/// int-ahed10#ac5: `bite daemon run` stops within 2 s of SIGTERM or SIGINT,
/// also mid-tick, leaving no half-written heartbeat.
#[test]
fn stops_between_ticks_with_a_whole_heartbeat() {
    let home = Home::new();
    home.seed_done(Duration::ZERO);
    let child = quiet(home.daemon("fail", &["--interval-secs", "60"]));
    home.wait_for("the first tick's heartbeat", 30, |data| {
        data.join("indexer-state.json").exists()
    });

    assert!(stop(child, 2).success(), "a clean exit on SIGTERM");
    let written = std::fs::read(home.heartbeat()).expect("the heartbeat");
    let beat: Value = serde_json::from_slice(&written).expect("a whole heartbeat");
    assert_eq!(beat["action"], "none", "nothing was due: {beat}");
    assert_eq!(home.calls(), 0, "nothing due, so nothing started");
}

/// int-ahed10#ac5: `bite daemon run` stops within 2 s of SIGTERM or SIGINT,
/// also mid-tick, leaving no half-written heartbeat.
#[test]
fn stops_mid_tick_with_no_half_written_heartbeat() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    let child = quiet(home.daemon("sleep:60", &["--once"]));
    // The crawl has started: the tick is in its wait on the crawl, which
    // would last ten seconds.
    home.wait_for("the crawl to start", 30, |data| {
        data.join("fake-crawl-calls").exists()
    });

    let started = Instant::now();
    assert!(
        stop(child, 2).success(),
        "a clean exit on SIGTERM mid-tick, after {:?}",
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
    if home.heartbeat().exists() {
        let written = std::fs::read(home.heartbeat()).expect("the heartbeat");
        serde_json::from_slice::<Value>(&written).expect("a heartbeat that parses");
    }
    // The crawl outlives the tick that started it: end it here.
    home.end_the_crawl();
}

/// A second `bite daemon run` beside a live one exits 1 at once and names
/// the holder, so a manual run cannot double-tick beside a supervisor's.
#[test]
fn a_second_daemon_is_refused() {
    let home = Home::new();
    home.seed_done(Duration::ZERO);
    let first = quiet(home.daemon("fail", &["--interval-secs", "60"]));
    home.wait_for("the first tick's heartbeat", 30, |data| {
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
    let mut first = quiet(home.daemon("fail", &["--interval-secs", "60"]));
    home.wait_for("the first tick's heartbeat", 30, |data| {
        data.join("indexer-state.json").exists()
    });
    // SIGKILL: no clean exit, as after a crash.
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

/// A tick that cannot do what it decided says so and exits 1: with no crawl
/// worker installed there is nothing to start.
#[test]
fn a_tick_that_cannot_crawl_reports_it() {
    let home = Home::new();
    home.seed_done(Duration::from_secs(20 * 60));
    std::fs::remove_file(home.data().join("bin").join("bite-crawl")).expect("no worker");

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
            .is_some_and(|e| e.contains("bite-crawl")),
        "the error names what is missing: {beat}"
    );
    let status = home.status();
    assert_eq!(
        status["indexer"]["detail"]["error"],
        beat["detail"]["error"]
    );
}
