//! The resident indexer over two simulated days: the real `bite` binary,
//! one `bite daemon run --once` per tick (every tick a fresh process, as a
//! daemon launchd relaunches is), the stand-in crawl worker writing the
//! crawl state the way the real one does, and a clock the test moves. Never
//! the real data dir.
//!
//! The clock is the stamps on disk: `advance` moves every stamp a tick reads
//! (the crawl state's `updated_at`, watermark, backfill edge and mirrors,
//! the heartbeat's tick and crawl start, the access-granted stamp, the
//! rebuild record and the pidfiles' mtimes) back by the time that passes,
//! so the next tick, reading the real clock, sees that time gone by;
//! `step_back` moves them forward, as a clock stepped back does.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

#[allow(dead_code)] // each test binary takes the part of this it needs
mod common;

use common::fake_helper_path;

const MIN_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MIN_MS;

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
    // SAFETY: signal 0 only probes; the pid came from this test's crawls.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// `at` moved by `by_ms`, never below the epoch.
fn moved(at: u64, by_ms: i64) -> u64 {
    (at as i64).saturating_add(by_ms).max(0) as u64
}

/// Move the number at `value`, when it is one.
fn move_number(value: Option<&mut Value>, by_ms: i64) {
    if let Some(value) = value {
        if let Some(at) = value.as_u64() {
            *value = json!(moved(at, by_ms));
        }
    }
}

/// Edit the JSON file at `path` when there is one that parses, and put it
/// back through a temporary and a rename, so a reader never sees half of it.
fn edit_json(path: &Path, edit: impl FnOnce(&mut Value)) {
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
        return;
    };
    edit(&mut value);
    let tmp = path.with_extension("timeline.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&value).expect("JSON")).expect("write the temporary");
    std::fs::rename(&tmp, path).expect("put the file back");
}

/// Move the file's mtime by `by_ms`, when there is one.
fn move_mtime(path: &Path, by_ms: i64) {
    let Ok(modified) = std::fs::metadata(path).and_then(|meta| meta.modified()) else {
        return;
    };
    let at = if by_ms < 0 {
        modified - Duration::from_millis(by_ms.unsigned_abs())
    } else {
        modified + Duration::from_millis(by_ms as u64)
    };
    if let Ok(file) = std::fs::File::options().write(true).open(path) {
        let _ = file.set_modified(at);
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

/// One note as the Notes mirror stages it.
fn note(id: &str, folder: &str, title: &str, at_ms: u64) -> Value {
    json!({
        "app": "notes", "id": id, "account": "iCloud", "container": folder,
        "title": title, "content": format!("{title}, written down"),
        "start_ms": at_ms - 86_400_000, "updated_ms": at_ms,
    })
}

/// The two days: a temporary HOME with the stand-in worker installed and
/// the indexer registered, the simulated time gone by, and what was seen of
/// the crawls along the way. Whatever ends the test, every stand-in crawl
/// started from this HOME's worker is stopped, found by its path.
struct Timeline {
    dir: tempfile::TempDir,
    /// The simulated time gone by: every `advance` less every `step_back`.
    elapsed_ms: i64,
    /// The most crawlers seen alive at once, after any tick.
    most_alive: usize,
    /// The step under way, for the messages.
    label: &'static str,
}

impl Drop for Timeline {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/pkill")
            .arg("-f")
            .arg("--")
            .arg(self.worker())
            .status();
    }
}

impl Timeline {
    fn new() -> Self {
        let timeline = Timeline {
            dir: tempfile::tempdir().expect("temp HOME"),
            elapsed_ms: 0,
            most_alive: 0,
            label: "setup",
        };
        common::install_worker(&timeline.data(), &fake_helper_path());
        // Registered, as `bite daemon install` leaves it: the status then
        // reads the daemon's own state while one is alive.
        let agents = timeline.dir.path().join("Library/LaunchAgents");
        std::fs::create_dir_all(&agents).expect("LaunchAgents");
        std::fs::write(
            timeline.plist(),
            "<plist version=\"1.0\"><dict></dict></plist>\n",
        )
        .expect("the agent's plist");
        timeline
    }

    /// Run one named step of the timeline.
    fn step(&mut self, label: &'static str, action: impl FnOnce(&mut Timeline)) {
        self.label = label;
        eprintln!(
            "timeline: {:>6.2} h  {label}",
            self.elapsed_ms as f64 / HOUR_MS as f64
        );
        action(self);
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("Library/Application Support/bite")
    }

    fn worker(&self) -> PathBuf {
        self.data().join("bin").join("bite-crawl")
    }

    fn plist(&self) -> PathBuf {
        self.dir
            .path()
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", common::LABEL))
    }

    /// `bite` against this HOME, with no toolchain for an install to find.
    fn bite(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
        cmd.env("HOME", self.dir.path())
            .env("BITE_HELPER_BIN", fake_helper_path())
            .env_remove("BITE_FAKE_SCENARIO")
            .env_remove("XPC_SERVICE_NAME")
            .stdin(Stdio::null());
        common::no_toolchain(&mut cmd);
        cmd
    }

    /// `bite daemon run`, with the stand-in worker in `mode`.
    fn daemon(&self, mode: &str, args: &[&str]) -> Command {
        let mut cmd = self.bite();
        cmd.env("BITE_FAKE_CRAWL", mode)
            .env("BITE_FAKE_CRAWL_DIR", self.data())
            .args(["daemon", "run"])
            .args(args);
        cmd
    }

    /// One tick: `bite daemon run --once` with the worker in `mode`. Every
    /// tick is a fresh process. After it, the crawlers alive are counted.
    fn tick(&mut self, mode: &str, what: &str) -> Value {
        let what = format!("{}: {what}", self.label);
        let out = self
            .daemon(mode, &["--once", "--json"])
            .output()
            .expect("run one tick");
        let beat = json_of(&out, &what);
        self.observe(&what);
        beat
    }

    /// One tick by a daemon that stays alive after it, as launchd's does,
    /// so `bite index status` reads the daemon's own state; then it is
    /// stopped. The tick and the status, in that order.
    fn witnessed(&mut self, mode: &str, what: &str) -> (Value, Value) {
        let what = format!("{}: {what}", self.label);
        let mut cmd = self.daemon(mode, &["--interval-secs", "3600"]);
        cmd.env("XPC_SERVICE_NAME", common::LABEL);
        let daemon = common::Started::start(cmd);
        let pid = u64::from(daemon.id());
        let heartbeat = self.data().join("indexer-state.json");
        wait_for(&format!("{what}: the daemon's tick"), 120, || {
            read_json(&heartbeat).is_some_and(|beat| beat["pid"].as_u64() == Some(pid))
        });
        let beat = read_json(&heartbeat).expect("the heartbeat");
        self.observe(&what);
        let status = self.status_read();
        assert!(
            daemon.stop(10).success(),
            "{what}: the daemon stops cleanly"
        );
        (beat, status)
    }

    /// `bite index status`, with the agent's plist dated now (registered a
    /// moment ago: `starting`), so with no daemon alive its hint speaks of
    /// the index rather than of a registered agent nobody runs.
    fn status(&self) -> Value {
        if let Ok(file) = std::fs::File::options().write(true).open(self.plist()) {
            file.set_modified(SystemTime::now())
                .expect("date the plist");
        }
        self.status_read()
    }

    fn status_read(&self) -> Value {
        let out = self
            .bite()
            .args(["index", "status", "--json"])
            .output()
            .expect("run bite index status");
        json_of(&out, &format!("{}: bite index status", self.label))
    }

    /// How often the stand-in worker was started.
    fn calls(&self) -> usize {
        std::fs::read_to_string(self.data().join("fake-crawl-calls"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn crawl_state(&self) -> Option<Value> {
        read_json(&self.data().join("crawl-state.json"))
    }

    fn crawl_pid(&self) -> Option<i32> {
        std::fs::read_to_string(self.data().join("crawl.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// The stand-in crawls alive now, found by this HOME's worker path and
    /// left out when they have exited and only wait to be collected.
    fn live_crawlers(&self) -> Vec<i32> {
        let out = Command::new("/usr/bin/pgrep")
            .arg("-f")
            .arg("--")
            .arg(self.worker())
            .output()
            .expect("run pgrep");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .filter(|pid: &i32| {
                Command::new("/bin/ps")
                    .args(["-o", "stat=", "-p", &pid.to_string()])
                    .output()
                    .map(|out| {
                        let stat = String::from_utf8_lossy(&out.stdout);
                        !stat.trim().is_empty() && !stat.trim().starts_with('Z')
                    })
                    .unwrap_or(false)
            })
            .collect()
    }

    /// Count the crawlers alive: never more than one, at any tick.
    fn observe(&mut self, what: &str) {
        let alive = self.live_crawlers();
        self.most_alive = self.most_alive.max(alive.len());
        assert!(
            alive.len() <= 1,
            "{what}: two crawls at once: {alive:?} (simulated {:.2} h)",
            self.elapsed_ms as f64 / HOUR_MS as f64
        );
    }

    /// Let `ms` of simulated time pass.
    fn advance(&mut self, ms: u64) {
        self.elapsed_ms += ms as i64;
        self.shift(-(ms as i64));
    }

    /// Step the clock back by `ms`: every stamp moves that far ahead.
    fn step_back(&mut self, ms: u64) {
        self.elapsed_ms -= ms as i64;
        self.shift(ms as i64);
    }

    /// Move every stamp a tick or a status reads by `by_ms`.
    fn shift(&self, by_ms: i64) {
        let data = self.data();
        edit_json(&data.join("crawl-state.json"), |state| {
            if let Some(at) = state["updated_at"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            {
                state["updated_at"] =
                    json!(rfc3339(moved(at.timestamp_millis().max(0) as u64, by_ms)));
            }
            for key in ["mail_completed_at", "backfill_edge_ms"] {
                move_number(state.get_mut(key), by_ms);
            }
            if let Some(mirrors) = state.get_mut("mirrors").and_then(Value::as_object_mut) {
                for entry in mirrors.values_mut().filter_map(Value::as_object_mut) {
                    move_number(entry.get_mut("at_ms"), by_ms);
                    move_number(entry.get_mut("watermark_ms"), by_ms);
                }
            }
        });
        edit_json(&data.join("indexer-state.json"), |beat| {
            for key in [
                "last_tick_ms",
                "crawl_started_ms",
                "install_last_ms",
                "unreadable_since_ms",
            ] {
                move_number(beat.get_mut(key), by_ms);
            }
        });
        for stamp in ["access-granted", "index-rebuilt.json"] {
            edit_json(&data.join(stamp), |value| {
                move_number(value.get_mut("at_ms"), by_ms)
            });
        }
        for pidfile in ["crawl.pid", "install.pid"] {
            move_mtime(&data.join(pidfile), by_ms);
        }
    }

    /// Let a crawl the stand-in holds (`live`, `waiting_mail`) go on to its
    /// end, and wait until it has gone.
    fn release(&self, crawl: i32) {
        std::fs::write(self.data().join("fake-crawl-release"), "").expect("release the crawl");
        wait_for(
            &format!("{}: the released crawl to end", self.label),
            60,
            || !pid_alive(crawl),
        );
    }

    /// What `bite daemon probe` leaves when it finds access granted, the
    /// file `record_access_granted` writes: `{"at_ms": now}`.
    fn grant_access(&self) {
        std::fs::write(
            self.data().join("access-granted"),
            serde_json::to_vec(&json!({ "at_ms": now_ms() })).expect("JSON"),
        )
        .expect("the access-granted stamp");
    }

    /// Stage `records` as a mirror does.
    fn stage(&self, job: &str, records: &[Value]) {
        let staging = self.data().join("batches");
        std::fs::create_dir_all(&staging).expect("staging dir");
        let lines: String = records.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(staging.join(format!("{job}-0.jsonl")), lines).expect("batch");
    }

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

    /// Every manifest of the store's table overwritten with bytes that are
    /// not one, as a crash mid-write or a bad disk leaves them.
    fn break_store(&self) {
        let mut manifests = Vec::new();
        let mut dirs = vec![self.data().join("index.lance/entities.lance/_versions")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("the store's versions") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    manifests.push(path);
                }
            }
        }
        assert!(!manifests.is_empty(), "a store with manifests to break");
        for manifest in manifests {
            std::fs::write(manifest, b"not a manifest, not at all").expect("break a manifest");
        }
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Wait until `ready` holds, for at most `secs`: only for a process to
/// start or end, never for the simulated time.
fn wait_for(what: &str, secs: u64, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// int-41hzr6#ac1 (the goal's own check, in its simulated form): from a fresh
/// install with the indexer installed, `coverage.complete` becomes true with
/// no manual command (the backfill continues by itself, no `rebuild --full`),
/// and it still reads complete after two simulated days that include a stall,
/// a denial, crashes, a sleep (a wake and a clock step back) and a killed
/// daemon. Whether a real Mac reaches it after a real day of sleep and logout
/// is a manual check the person runs (docs/setup.md).
///
/// int-gmrvvh#ac8: one end-to-end test with the stand-in worker and a
/// simulated clock walks a 48-hour timeline (stall, denial, crash, wake,
/// recovery) and ends with `coverage.complete` true and never more than one
/// live crawl.
///
/// On the way it holds int-gmrvvh#ac1 (a SIGKILLed daemon's relaunch starts
/// no second crawl beside the live one it left), int-gmrvvh#ac5 (failures
/// climb the ladder to `backoff` with its end time, one success resets
/// them, and none stops the indexer) and int-gmrvvh#ac7 (a complete index
/// keeps delta crawling on the interval and stays `complete: true`, also
/// while a delta runs). After every tick the crawlers alive are counted.
#[test]
fn a_two_day_timeline_of_stalls_denials_crashes_and_wakes_ends_complete() {
    let mut tl = Timeline::new();
    tl.step("1. t=0, a fresh install's first crawl", first_crawl);
    tl.step(
        "2. +20 min, the backfill goes on by itself",
        backfill_continues,
    );
    tl.step("3. +1 h, +2 h, delta crawls stay complete", delta_crawls);
    tl.step("4. a stall: Mail not answering for 26 h", stall);
    tl.step("5. a denial, lifted by a grant", denial);
    tl.step("6. crashes and failures on the ladder", crashes);
    tl.step("7. a wake after 8 h, a clock stepped back", wake);
    tl.step("8. a daemon SIGKILLed mid-crawl", kill);
    tl.step("9. a store that cannot be opened", corrupt_store);
    tl.step("10. back to complete, kept to 48 h", end_complete);
}

/// t=0: no crawl state. The first tick starts the first crawl, which walks
/// the lead window and leaves the backfill pending: not complete, and the
/// hint says the index is catching up.
fn first_crawl(tl: &mut Timeline) {
    assert!(tl.crawl_state().is_none(), "a fresh install");
    let beat = tl.tick("partial", "the first tick");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.calls(), 1);
    let status = tl.status();
    let mail = &status["coverage"]["mail"];
    assert_eq!(status["total"], 3, "the first batch is in: {status}");
    assert_eq!(mail["reason"], "backfill_pending", "{status}");
    assert_eq!(mail["backfill_complete"], false, "{status}");
    assert_eq!(status["coverage"]["complete"], false, "{status}");
    let hint = status["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("catching up on older Mail"), "{status}");
}

/// The pending backfill starts the next crawl by itself once the spacing
/// has passed, and not before, with no `index rebuild --full`; that crawl
/// reaches the horizon and every source is synced: complete. A Notes
/// folder forgotten here must stay out of the store rebuilt in step 9.
fn backfill_continues(tl: &mut Timeline) {
    tl.advance(5 * MIN_MS);
    let beat = tl.tick("done", "a tick inside the spacing");
    assert_eq!(beat["action"], "none", "{beat}");
    assert_eq!(tl.calls(), 1, "the spacing holds the next backfill crawl");

    tl.advance(15 * MIN_MS);
    let beat = tl.tick("done", "a tick past the spacing");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.calls(), 2, "one more crawl, started by the daemon");
    let status = tl.status();
    let coverage = &status["coverage"];
    assert_eq!(coverage["mail"]["backfill_complete"], true, "{status}");
    assert_eq!(coverage["mail"]["synced"], true, "{status}");
    for source in ["calendar", "reminders", "contacts", "notes", "messages"] {
        assert_eq!(coverage[source]["synced"], true, "{source}: {status}");
    }
    assert_eq!(coverage["complete"], true, "{status}");

    let at = now_ms() - HOUR_MS;
    tl.stage(
        "crawl-notes",
        &[
            note("N-1", "Private", "Diary", at),
            note("N-2", "Recipes", "Paella", at),
        ],
    );
    assert_eq!(tl.status()["pending_batches"], 0);
    assert_eq!(tl.forget("notes", "Private")["deleted"], 1);
}

/// A complete index keeps delta crawling on the interval and stays
/// complete, and while a delta crawl is alive the status still says
/// complete (the latch of dec-5av4k8), with Mail `crawling` and each mirror
/// `pending`.
fn delta_crawls(tl: &mut Timeline) {
    tl.advance(40 * MIN_MS);
    let beat = tl.tick("done", "the delta at 1 h");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.status()["coverage"]["complete"], true);

    tl.advance(20 * MIN_MS);
    let calls = tl.calls();
    let beat = tl.tick("live", "a delta crawl that keeps running");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.calls(), calls + 1);
    let crawl = tl.crawl_pid().expect("the live crawl's pidfile");
    let status = tl.status();
    assert_eq!(status["crawl"]["alive"], true, "{status}");
    assert_eq!(status["coverage"]["complete"], true, "latched: {status}");
    assert_eq!(status["coverage"]["mail"]["reason"], "crawling", "{status}");
    assert_eq!(
        status["coverage"]["calendar"]["reason"], "pending",
        "{status}"
    );
    tl.release(crawl);
    let beat = tl.tick("done", "the tick after the live delta ended");
    assert_ne!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.calls(), calls + 1);
    assert_eq!(tl.status()["coverage"]["complete"], true);

    tl.advance(40 * MIN_MS);
    let beat = tl.tick("done", "the delta at 2 h");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.status()["coverage"]["complete"], true);
}

/// A crawl waits for a Mail that does not answer, for 26 h. No tick starts
/// a second crawl beside it; the index falls behind (complete false); when
/// the wait gives up `failed`, the ladder's first rung holds the next
/// crawl for an interval.
fn stall(tl: &mut Timeline) {
    tl.advance(16 * MIN_MS);
    let beat = tl.tick("waiting_mail", "the crawl that waits for Mail");
    assert_eq!(beat["action"], "spawned", "{beat}");
    let crawl = tl.crawl_pid().expect("the waiting crawl's pidfile");
    let calls = tl.calls();
    assert_eq!(
        tl.crawl_state().expect("crawl state")["state"],
        "waiting_mail"
    );
    for hour in (2..=26).step_by(2) {
        tl.advance(2 * HOUR_MS);
        let beat = tl.tick("done", "a tick during the stall");
        assert_eq!(beat["action"], "waited", "{hour} h in: {beat}");
        assert_eq!(tl.calls(), calls, "{hour} h in: no second crawl");
        assert_eq!(tl.live_crawlers(), [crawl], "{hour} h in");
        if hour == 2 {
            let status = tl.status();
            assert_eq!(status["crawl"]["state"], "waiting_mail", "{status}");
            assert_eq!(
                status["coverage"]["mail"]["reason"], "waiting_mail",
                "{status}"
            );
            assert_eq!(status["coverage"]["complete"], false, "behind: {status}");
        }
    }
    tl.release(crawl);
    let state = tl.crawl_state().expect("crawl state");
    assert_eq!(state["state"], "failed", "{state}");
    assert_eq!(state["failures"], 1, "{state}");
    let beat = tl.tick("done", "the tick after the wait gave up");
    assert_eq!(
        beat["action"], "none",
        "one interval before the next: {beat}"
    );
    assert_eq!(tl.calls(), calls);
    let status = tl.status();
    assert_eq!(status["last_crawl"]["state"], "failed", "{status}");
    assert_eq!(status["coverage"]["complete"], false, "{status}");
}

/// Mail's automation is refused: the crawl writes `blocked` with its
/// reason, failures as they were. The indexer reads `blocked`, the next
/// probe is held 5 minutes, ticks inside the hold start nothing, and an
/// access granted lifts it at the next tick: a done crawl follows.
fn denial(tl: &mut Timeline) {
    tl.advance(16 * MIN_MS);
    let calls = tl.calls();
    let (beat, status) = tl.witnessed("blocked:needs_permission", "the tick that is refused");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.calls(), calls + 1);
    let state = tl.crawl_state().expect("crawl state");
    assert_eq!(state["state"], "blocked", "{state}");
    assert_eq!(state["reason"], "needs_permission", "{state}");
    assert_eq!(state["failures"], 1, "a block is no failure: {state}");
    let indexer = &status["indexer"];
    assert_eq!(indexer["state"], "blocked", "{status}");
    assert_eq!(indexer["next"]["action"], "crawl", "{status}");
    assert!(
        ["spacing", "own_start"].contains(&indexer["next"]["held_by"].as_str().unwrap_or("")),
        "held by the block's own hold: {status}"
    );
    let in_ms = indexer["next"]["in_ms"].as_u64().expect("in_ms");
    assert!(
        (3 * MIN_MS..=5 * MIN_MS).contains(&in_ms),
        "5 minutes for needs_permission: {status}"
    );
    assert_eq!(
        status["coverage"]["mail"]["reason"], "needs_permission",
        "{status}"
    );
    assert_eq!(status["last_crawl"]["probe"], "mail_automation:-1743");
    let hint = status["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("not allowed to automate Mail"), "{status}");

    tl.advance(2 * MIN_MS);
    let beat = tl.tick("done", "a tick inside the hold");
    assert_eq!(beat["action"], "none", "{beat}");
    assert_eq!(tl.calls(), calls + 1);

    tl.grant_access();
    let beat = tl.tick("done", "the tick after the grant");
    assert_eq!(beat["action"], "spawned", "lifted at once: {beat}");
    assert_eq!(tl.calls(), calls + 2);
    let state = tl.crawl_state().expect("crawl state");
    assert_eq!(state["state"], "done", "{state}");
    assert_eq!(state["failures"], 0, "{state}");
    assert_eq!(tl.status()["coverage"]["complete"], true);
}

/// The worker crashes three times, with no terminal state: each crash is a
/// silent failure, and each is followed by another try one interval later.
/// Then the worker's own failures climb the ladder until `indexer.state`
/// reads `backoff`, held past the interval with its end time ahead, a tick
/// inside it starts nothing, and one success resets every count.
///
/// The silent count reads 1 across these ticks, not 3: a relaunched daemon
/// takes the start its heartbeat inherited as already counted (the safe
/// under-count `run` documents), and every tick here is a relaunch, so the
/// crawl state's counter is what carries the ladder past the eager bound.
fn crashes(tl: &mut Timeline) {
    for crash in 1..=3 {
        tl.advance(16 * MIN_MS);
        let calls = tl.calls();
        let beat = tl.tick("crash", "a tick after a crash");
        assert_eq!(beat["action"], "spawned", "crash {crash} is tried: {beat}");
        assert_eq!(tl.calls(), calls + 1);
        if crash > 1 {
            assert!(
                beat["silent_failures"].as_u64().unwrap_or(0) >= 1,
                "the crash before counts: {beat}"
            );
        }
    }
    let failures = |beat: &Value, tl: &Timeline| {
        tl.crawl_state().expect("crawl state")["failures"]
            .as_u64()
            .unwrap_or(0)
            + beat["silent_failures"].as_u64().unwrap_or(0)
    };
    let mut held = None;
    for _ in 0..10 {
        tl.advance(16 * MIN_MS);
        let beat = tl.tick("fail", "a tick on the ladder");
        if beat["action"] != "spawned" {
            held = Some(beat);
            break;
        }
    }
    let held = held.expect("the ladder holds a crawl past the interval");
    assert!(
        failures(&held, tl) >= 6,
        "past the eager bound, 30 minutes: {held}"
    );
    assert_eq!(held["action"], "none", "{held}");

    let (beat, status) = tl.witnessed("done", "a tick in the backoff");
    assert_eq!(beat["action"], "none", "{beat}");
    let indexer = &status["indexer"];
    assert_eq!(indexer["state"], "backoff", "{status}");
    assert_eq!(indexer["next"]["held_by"], "backoff", "{status}");
    assert!(
        indexer["next"]["at_ms"].as_u64().expect("at_ms") > now_ms(),
        "the end of the backoff is ahead: {status}"
    );
    assert!(
        indexer["silent_failures"].as_u64().unwrap_or(0) >= 1,
        "{status}"
    );

    let calls = tl.calls();
    tl.advance(15 * MIN_MS);
    let beat = tl.tick("done", "the tick after the backoff");
    assert_eq!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.calls(), calls + 1);
    tl.advance(MIN_MS);
    let (beat, status) = tl.witnessed("done", "the tick after a success");
    assert_eq!(beat["silent_failures"], 0, "reset: {beat}");
    assert_eq!(status["indexer"]["state"], "idle", "reset: {status}");
    assert_eq!(status["last_crawl"]["failures"], 0, "{status}");
    assert_eq!(status["coverage"]["complete"], true, "{status}");
}

/// After 8 h asleep the very next tick crawls, with no interval of waiting:
/// exactly one crawl starts on it. A clock stepped back 2 h then holds the
/// next crawl until the stamps are behind it again: across the ticks that
/// follow exactly one crawl starts, on the tick that finds the stamps half
/// an hour behind, and never two at once.
///
/// What this cannot cover: every tick here is a `--once` run at a clock the
/// test sets, so the sleep between ticks of a running daemon (`sleep_until`,
/// which schedules by wall-clock time and wakes within one interval after
/// the machine sleeps) is not exercised end to end; it is unit-tested in
/// daemon.rs only.
fn wake(tl: &mut Timeline) {
    tl.advance(8 * HOUR_MS);
    let calls = tl.calls();
    let beat = tl.tick("done", "the first tick after the wake");
    assert_eq!(beat["action"], "spawned", "at once: {beat}");
    assert_eq!(
        tl.calls() - calls,
        1,
        "exactly one crawl started on the wake tick"
    );

    tl.step_back(2 * HOUR_MS);
    let calls = tl.calls();
    let beat = tl.tick("done", "the tick right after the step back");
    assert_eq!(beat["action"], "none", "{beat}");
    assert_eq!(tl.calls(), calls, "the step back holds the next crawl");
    for _ in 0..5 {
        tl.advance(30 * MIN_MS);
        tl.tick("done", "a tick after the step back");
    }
    assert_eq!(
        tl.calls() - calls,
        1,
        "one crawl once the stamps are behind the clock again: {} started",
        tl.calls() - calls
    );
}

/// A real `bite daemon run` starts a crawl and is SIGKILLed while it runs.
/// The relaunched daemon's first tick resumes beside it: no second crawl.
fn kill(tl: &mut Timeline) {
    tl.advance(16 * MIN_MS);
    let calls = tl.calls();
    let mut cmd = tl.daemon("live", &["--interval-secs", "3600"]);
    cmd.env("XPC_SERVICE_NAME", common::LABEL);
    let daemon = common::Started::start(cmd);
    let pid = u64::from(daemon.id());
    let heartbeat = tl.data().join("indexer-state.json");
    wait_for("the daemon's tick that starts a crawl", 120, || {
        read_json(&heartbeat)
            .is_some_and(|beat| beat["pid"].as_u64() == Some(pid) && beat["action"] == "spawned")
    });
    tl.observe("the daemon's tick");
    let crawl = tl.crawl_pid().expect("the crawl's pidfile");
    assert_eq!(tl.calls(), calls + 1);
    // SAFETY: SIGKILL to the daemon this test started: a crash.
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    assert!(!daemon.stop(10).success(), "killed, not stopped");
    assert!(pid_alive(crawl), "the crawl outlives the daemon");

    let beat = tl.tick("done", "the relaunched daemon's first tick");
    assert_eq!(beat["action"], "waited", "{beat}");
    assert_eq!(tl.calls(), calls + 1, "no second crawl beside the live one");
    assert_eq!(tl.live_crawlers(), [crawl]);
    tl.release(crawl);
    let beat = tl.tick("done", "the tick after the crawl ended");
    assert_ne!(beat["action"], "spawned", "{beat}");
    assert_eq!(tl.calls(), calls + 1);
    assert_eq!(tl.status()["coverage"]["complete"], true);
}

/// The store's manifests are garbage: one tick moves it aside and rebuilds
/// (status `rebuilt`), the forgotten Notes folder stays out of the new
/// store when the next pass stages it again, and the index is no longer
/// complete: its watermark and backfill were cleared.
fn corrupt_store(tl: &mut Timeline) {
    assert!(tl.live_crawlers().is_empty(), "no crawl alive");
    tl.break_store();
    let at = now_ms() - HOUR_MS;
    tl.stage(
        "crawl-notes-again",
        &[
            note("N-1", "Private", "Diary", at),
            note("N-2", "Recipes", "Paella", at),
        ],
    );
    tl.advance(16 * MIN_MS);
    let beat = tl.tick("partial", "the tick that finds the store broken");
    assert_eq!(beat["detail"]["rebuilt"], true, "{beat}");
    let status = tl.status();
    assert!(status["rebuilt"]["at_ms"].is_u64(), "{status}");
    assert_eq!(
        status["rebuilt"]["kept"].as_array().map(Vec::len),
        Some(1),
        "{status}"
    );
    assert!(
        status["purge_scopes"]
            .as_array()
            .is_some_and(|scopes| scopes
                .iter()
                .any(|s| s["app"] == "notes" && s["container"] == "Private")),
        "the purge scope survived: {status}"
    );
    let notes = status["per_app"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["app"] == "notes"))
        .and_then(|row| row["rows"].as_u64());
    assert_eq!(notes, Some(1), "the forgotten folder stayed out: {status}");
    assert_eq!(status["coverage"]["complete"], false, "{status}");
}

/// The crawls after the rebuild bring the index back to complete, and the
/// deltas on the interval keep it so to the end of the two days. At no
/// tick of the whole run were two crawlers alive.
fn end_complete(tl: &mut Timeline) {
    let mut complete = false;
    for _ in 0..6 {
        tl.advance(16 * MIN_MS);
        tl.tick("done", "a crawl after the rebuild");
        if tl.status()["coverage"]["complete"] == true {
            complete = true;
            break;
        }
    }
    assert!(complete, "the rebuilt index is complete again");
    while tl.elapsed_ms < 48 * HOUR_MS as i64 {
        tl.advance(HOUR_MS);
        let beat = tl.tick("done", "an hourly delta");
        assert_eq!(beat["action"], "spawned", "{beat}");
        assert_eq!(tl.status()["coverage"]["complete"], true);
    }
    let status = tl.status();
    assert_eq!(status["coverage"]["complete"], true, "{status}");
    assert!(tl.elapsed_ms >= 48 * HOUR_MS as i64);
    assert!(tl.most_alive <= 1, "never two crawls at once");
    assert!(tl.live_crawlers().is_empty(), "nothing left running");
}
