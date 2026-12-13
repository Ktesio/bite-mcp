//! End-to-end tests of the indexer as a login item: the real `bite`
//! against a temporary HOME, with launchctl replaced by a recording
//! stand-in. No test asks anything of the real launchd or writes under the
//! real `~/Library/LaunchAgents`.
//!
//! Only the test of a platform without launchd runs anywhere but macOS;
//! the rest of this file, and its helpers, are macOS's.

// On other platforms those helpers are compiled out with their tests.
#![cfg_attr(not(target_os = "macos"), allow(dead_code, unused_imports))]

#[allow(dead_code)] // each test binary takes the part of this it needs
mod common;

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use common::LABEL;

/// These tests register the bite under test as a login item, and write
/// the plist under a temporary HOME: both are refused for a file, or in a
/// folder, other accounts can write or own. Said up front, once, rather
/// than as a refusal in every test.
#[cfg(target_os = "macos")]
fn trust_the_build() {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: `geteuid` only reads the process's effective user id.
    let euid = unsafe { libc::geteuid() };
    let trusted = |what: &str, path: &Path, file: bool| {
        let meta = std::fs::symlink_metadata(path)
            .or_else(|_| std::fs::metadata(path))
            .expect("stat");
        let loose = meta.mode() & 0o777 & 0o022 != 0;
        let foreign = meta.uid() != 0 && meta.uid() != euid;
        let privileged = file && meta.mode() & 0o7000 != 0;
        assert!(
            !(loose || foreign || privileged),
            "{what} is, or is in a folder that is, writable by others, foreign-owned or setuid ({}): \
             `bite daemon install` refuses to register it and these tests cannot run here. \
             Build in a folder of your own, and keep the temp folder (TMPDIR) private",
            path.display()
        );
    };
    let exe = std::fs::canonicalize(env!("CARGO_BIN_EXE_bite")).expect("the bite under test");
    trusted("the bite under test", &exe, true);
    for ancestor in exe.ancestors().skip(1) {
        trusted("the build tree", ancestor, false);
    }
    let scratch = std::fs::canonicalize(std::env::temp_dir()).expect("the temp folder");
    for ancestor in scratch.ancestors() {
        trusted("the temp folder", ancestor, false);
    }
}

/// A temporary HOME with launchctl's stand-in, so every `bite` run from it
/// records what it would have asked launchd.
struct Home {
    dir: tempfile::TempDir,
    launchctl: PathBuf,
}

impl Home {
    fn new() -> Self {
        #[cfg(target_os = "macos")]
        trust_the_build();
        let dir = tempfile::tempdir().expect("temp HOME");
        let launchctl = common::stand_in(dir.path());
        Home { dir, launchctl }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Where launchd reads the agent for this account.
    fn plist(&self) -> PathBuf {
        self.path()
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist"))
    }

    /// `bite` against this HOME, with launchctl replaced.
    fn bite(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
        cmd.env("HOME", self.path()).stdin(Stdio::null());
        common::stand_in_env(&mut cmd, &self.launchctl, self.path());
        cmd
    }

    /// `bite daemon <verb> --json`.
    fn daemon(&self, verb: &str) -> Output {
        self.bite()
            .args(["daemon", verb, "--json"])
            .output()
            .expect("run bite daemon")
    }

    /// Every call the stand-in was given, as `bite` gave it.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.path().join("launchctl.log"))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// What the stand-in says launchd holds.
    fn held(&self) -> bool {
        self.path().join("launchctl-held").exists()
    }

    /// As if someone ran `launchctl bootout` by hand.
    fn boot_out_by_hand(&self) {
        std::fs::remove_file(self.path().join("launchctl-held")).expect("forget the service");
    }
}

/// The account `bite` names in launchd's domain, as the test sees it.
fn uid() -> u32 {
    // SAFETY: `geteuid` only reads.
    unsafe { libc::geteuid() }
}

/// The JSON a successful `bite` command printed.
fn ok(out: &Output, what: &str) -> Value {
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

/// What `stderr` said, for the tests of a refused command.
fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// What identifies a file on disk: its inode, its time and its bytes.
/// Equal before and after a command that must change no file.
fn stamp(path: &Path) -> (u64, i64, Vec<u8>) {
    let meta = std::fs::metadata(path).expect("the file is there");
    (
        meta.ino(),
        meta.mtime_nsec(),
        std::fs::read(path).expect("read the file"),
    )
}

/// The file itself, whatever its time: the same inode and the same bytes.
fn identity(path: &Path) -> (u64, Vec<u8>) {
    let (ino, _, bytes) = stamp(path);
    (ino, bytes)
}

/// Date the plist `when`. The window in which a registered agent with no
/// daemon reads as starting is this test's to open or close, not the
/// machine's load.
fn set_plist_time(plist: &Path, when: SystemTime) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(plist)
        .expect("open the plist")
        .set_modified(when)
        .expect("date the plist");
}

/// `/usr/bin/plutil`, the plist reader that ships with macOS.
fn plutil(args: &[&str]) -> Output {
    Command::new("/usr/bin/plutil")
        .args(args)
        .output()
        .expect("run plutil")
}

/// Wait until `ready` holds, for at most `secs`. A deadline for the test's
/// own sake: it is far above what a loaded runner needs, never a ceiling a
/// correct daemon can miss.
fn wait_until(what: &str, secs: u64, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// int-wnwg1w#ac1: `bite daemon install` writes the plist under
/// `~/Library/LaunchAgents` with its label, KeepAlive, RunAtLoad, a stable
/// absolute program path and `daemon run` as arguments, bootstraps it
/// through `/bin/launchctl`, and a second run changes no file and makes no
/// bootstrap call.
///
/// int-wnwg1w#ac2: every launchctl call takes an injected path and is
/// asserted against a recording stand-in, never through PATH lookup.
///
/// int-wnwg1w#ac3: `bite daemon uninstall` boots the agent out and removes
/// the plist; `bite daemon status` prints JSON with `installed`, `alive`,
/// `pid` and `version`, and `program`, the `bite` the registered agent
/// runs, read back from its plist.
#[cfg(target_os = "macos")]
#[test]
fn install_bootstraps_once_and_uninstall_boots_out() {
    let home = Home::new();
    let domain = format!("gui/{}", uid());
    let plist = home.plist();
    let plist_text = plist.display().to_string();
    let exe = env!("CARGO_BIN_EXE_bite");

    // Nothing is registered, and nothing is alive.
    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(
        status,
        json!({
            "available": true,
            "installed": false,
            "alive": false,
            "pid": null,
            "version": null,
            "by_hand": false,
            "state": "not_installed",
            "label": LABEL,
            "plist": plist_text,
            "program": null,
        })
    );
    assert!(home.calls().is_empty(), "status asks nothing of launchd");

    // The first install: the file, then one bootstrap.
    let first = home.daemon("install");
    let report = ok(&first, "bite daemon install");
    // The bite under test is a build-tree binary, and the report says so
    // after its JSON, not inside it.
    let printed = said(&first);
    let json_at = printed.find("{").expect("the JSON");
    let note_at = printed
        .find("note: this bite is a build-tree binary")
        .expect("the note for a build-tree bite");
    assert!(
        note_at > json_at,
        "the note comes after the JSON: {printed}"
    );
    assert_eq!(
        report,
        json!({
            "installed": true,
            "changed": true,
            "bootstrapped": true,
            "label": LABEL,
            "plist": plist_text,
        })
    );
    assert_eq!(
        home.calls(),
        [
            format!("print {domain}/{LABEL}"),
            format!("bootstrap {domain} {plist_text}"),
        ],
        "the label is looked up first, then the plist is handed to launchd by its path"
    );
    assert!(home.held(), "launchd holds the label");
    let text = std::fs::read_to_string(&plist).expect("the plist");
    assert!(
        text.contains(&format!("\t<key>Label</key>\n\t<string>{LABEL}</string>\n")),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "\t\t<string>{exe}</string>\n\t\t<string>daemon</string>\n\t\t<string>run</string>\n"
        )),
        "the program is the absolute path of the bite that ran, then `daemon run`:\n{text}"
    );
    assert!(
        text.contains("\t<key>KeepAlive</key>\n\t<true/>\n"),
        "{text}"
    );
    assert!(
        text.contains("\t<key>RunAtLoad</key>\n\t<true/>\n"),
        "{text}"
    );
    let mode = std::fs::metadata(&plist)
        .expect("the plist")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "the plist is this account's alone to write");
    // The reader launchd ships with accepts the file and reads back what
    // the test read in the text.
    let lint = plutil(&["-lint", &plist_text]);
    assert!(lint.status.success(), "{}", said(&lint));
    let read = plutil(&[
        "-extract",
        "ProgramArguments",
        "json",
        "-o",
        "-",
        &plist_text,
    ]);
    assert!(read.status.success(), "{}", said(&read));
    assert_eq!(
        serde_json::from_slice::<Value>(&read.stdout).expect("plutil prints JSON"),
        json!([exe, "daemon", "run"])
    );

    // The second run: no file change and no bootstrap.
    let before = stamp(&plist);
    let report = ok(&home.daemon("install"), "bite daemon install again");
    assert_eq!(report["changed"], false);
    assert_eq!(report["bootstrapped"], false);
    assert_eq!(home.calls()[2..], [format!("print {domain}/{LABEL}")]);
    assert_eq!(stamp(&plist), before, "a second run changes no file");

    // Installed, with no daemon alive yet: starting, never a problem. The
    // plist is dated to now first, after the checks that it was not
    // touched, so the window is this test's to say.
    set_plist_time(&plist, SystemTime::now());
    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(
        status,
        json!({
            "available": true,
            "installed": true,
            "alive": false,
            "pid": null,
            "version": null,
            "by_hand": false,
            "state": "starting",
            "label": LABEL,
            "plist": plist_text,
            "program": exe,
        })
    );

    // Uninstall: launchd first, then the file.
    let report = ok(&home.daemon("uninstall"), "bite daemon uninstall");
    assert_eq!(
        report,
        json!({ "installed": false, "removed": true, "booted_out": true })
    );
    assert_eq!(home.calls()[3], format!("bootout {domain}/{LABEL}"));
    assert!(!plist.exists(), "the plist is gone");
    assert!(!home.held(), "launchd let go of the label");
    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(status["installed"], false);
    assert_eq!(status["state"], "not_installed");
    assert_eq!(status["program"], Value::Null, "no agent, no program");

    // With nothing left to remove it still ends well, and says so.
    let report = ok(&home.daemon("uninstall"), "bite daemon uninstall again");
    assert_eq!(
        report,
        json!({ "installed": false, "removed": false, "booted_out": false })
    );
}

/// int-wnwg1w#ac1: a plist launchd let go of is registered again, and
/// still no file is written: the same file, the same bytes. It is dated
/// to now, so the agent reads as starting again rather than as not
/// running from the moment it is registered.
#[cfg(target_os = "macos")]
#[test]
fn a_bootout_by_hand_is_repaired_without_rewriting_the_plist() {
    let home = Home::new();
    let domain = format!("gui/{}", uid());
    ok(&home.daemon("install"), "bite daemon install");
    set_plist_time(
        &home.plist(),
        SystemTime::now() - Duration::from_secs(3_600),
    );
    let before = identity(&home.plist());

    home.boot_out_by_hand();
    let report = ok(&home.daemon("install"), "bite daemon install");
    assert_eq!(report["changed"], false);
    assert_eq!(report["bootstrapped"], true);
    assert_eq!(
        home.calls()[2..],
        [
            format!("print {domain}/{LABEL}"),
            format!("bootstrap {domain} {}", home.plist().display()),
        ]
    );
    assert_eq!(identity(&home.plist()), before, "no file was written");
    assert!(home.held());
    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(status["state"], "starting", "{status}");
}

/// int-wnwg1w#ac1: a plist that says something else, as after bite moved,
/// is rewritten, and registered again because launchd still ran the old
/// one.
#[cfg(target_os = "macos")]
#[test]
fn a_changed_plist_is_rewritten_and_registered_again() {
    let home = Home::new();
    let domain = format!("gui/{}", uid());
    let plist = home.plist();
    let plist_text = plist.display().to_string();
    ok(&home.daemon("install"), "bite daemon install");
    let canonical = std::fs::read_to_string(&plist).expect("the plist");
    std::fs::write(&plist, format!("{canonical}<!-- someone edited this -->\n"))
        .expect("edit the plist");

    let report = ok(&home.daemon("install"), "bite daemon install");
    assert_eq!(report["changed"], true);
    assert_eq!(report["bootstrapped"], true);
    assert_eq!(
        home.calls()[2..],
        [
            format!("print {domain}/{LABEL}"),
            format!("bootout {domain}/{LABEL}"),
            // launchd is asked whether it has let go before the new one
            // is registered; with the stand-in it has, at once.
            format!("print {domain}/{LABEL}"),
            format!("bootstrap {domain} {plist_text}"),
        ]
    );
    assert_eq!(
        std::fs::read_to_string(&plist).expect("the plist"),
        canonical
    );
    assert!(home.held());
}

/// A launchctl that refuses to register is reported in its own words, and
/// the plist it was given stays, so the next install only registers it.
#[cfg(target_os = "macos")]
#[test]
fn a_refusing_launchctl_is_reported_and_the_plist_stays() {
    let home = Home::new();
    let plist = home.plist();
    let out = home
        .bite()
        .env(common::FAIL, "bootstrap")
        .args(["daemon", "install", "--json"])
        .output()
        .expect("run bite daemon install");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    let said = said(&out);
    assert!(
        said.contains("launchctl could not register the indexer"),
        "{said}"
    );
    assert!(
        said.contains("Bootstrap failed: 5: Input/output error"),
        "{said}"
    );
    assert!(
        said.contains(&format!("launchctl print gui/{}/{LABEL}", uid())),
        "the fix names where to look: {said}"
    );
    assert!(plist.exists(), "the file is in place");
    assert!(!home.held(), "launchd did not take it");

    let report = ok(&home.daemon("install"), "bite daemon install");
    assert_eq!(report["changed"], false, "the text was already right");
    assert_eq!(report["bootstrapped"], true);
    assert!(home.held());
}

/// int-wnwg1w#ac2: launchctl is never looked up on PATH. A bare name is
/// refused before anything runs, and a planted `launchctl` earlier on PATH
/// is never started. The decoy is run once by hand first, so its silence
/// afterwards means something.
#[cfg(target_os = "macos")]
#[test]
fn launchctl_is_never_looked_up_on_path() {
    let home = Home::new();
    let decoy_dir = home.path().join("decoy");
    std::fs::create_dir_all(&decoy_dir).expect("decoy dir");
    let marker = home.path().join("the-decoy-ran");
    // The marker's path goes in through the environment, as the stand-in
    // takes its paths: a HOME with a quote in it must not break the script.
    std::fs::write(
        decoy_dir.join("launchctl"),
        "#!/bin/sh\ntouch \"$THE_DECOY_RAN\"\n",
    )
    .expect("plant the decoy");
    std::fs::set_permissions(
        decoy_dir.join("launchctl"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("make the decoy runnable");
    let path = format!("{}/usr/bin:/bin", decoy_dir.display());

    // The positive control: the decoy does leave a mark when it runs.
    let decoy = Command::new(decoy_dir.join("launchctl"))
        .env("THE_DECOY_RAN", &marker)
        .output()
        .expect("run the decoy");
    assert!(decoy.status.success(), "{}", said(&decoy));
    assert!(
        marker.exists(),
        "the decoy works, so its silence below is bite's doing"
    );
    std::fs::remove_file(&marker).expect("clear the mark");

    let set_to = |set_to: &str| {
        home.bite()
            .env("PATH", &path)
            .env("THE_DECOY_RAN", &marker)
            .env("BITE_LAUNCHCTL", set_to)
            .args(["daemon", "install", "--json"])
            .output()
            .expect("run bite daemon install")
    };

    let out = set_to("launchctl");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(
        said(&out).contains("BITE_LAUNCHCTL must be an absolute path"),
        "{}",
        said(&out)
    );

    let out = set_to("/nonexistent/launchctl");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(
        said(&out).contains("BITE_LAUNCHCTL points to a missing file"),
        "{}",
        said(&out)
    );

    assert!(!marker.exists(), "the decoy on PATH never ran");
    assert!(!home.plist().exists(), "nothing was installed");
}

/// int-wnwg1w#ac1, what "a stable absolute program path" has to mean: a
/// `bite` in a folder other accounts can write is not registered, and
/// launchd is not asked. Only the folder is loosened: a link shares the
/// build's own file, and its mode stays as it is.
#[cfg(target_os = "macos")]
#[test]
fn a_bite_in_a_folder_others_can_write_is_not_registered() {
    let home = Home::new();
    let loose = home.path().join("shared");
    std::fs::create_dir_all(&loose).expect("a shared folder");
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o777))
        .expect("anyone can write it");
    let exe = loose.join("bite");
    // A link when the temp folder and the build share a volume, a copy
    // when they do not (the mode is kept either way).
    if std::fs::hard_link(env!("CARGO_BIN_EXE_bite"), &exe).is_err() {
        std::fs::copy(env!("CARGO_BIN_EXE_bite"), &exe).expect("a copy of the bite under test");
    }

    let mut cmd = Command::new(&exe);
    cmd.env("HOME", home.path()).stdin(Stdio::null());
    common::stand_in_env(&mut cmd, &home.launchctl, home.path());
    let out = cmd
        .args(["daemon", "install", "--json"])
        .output()
        .expect("run bite daemon install");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    let said = said(&out);
    assert!(said.contains("refusing to register"), "{said}");
    assert!(said.contains("group- or world-writable"), "{said}");
    assert!(
        said.contains("~/.cargo/bin"),
        "the fix names a safe place: {said}"
    );
    assert!(!home.plist().exists(), "nothing was written");
    assert!(home.calls().is_empty(), "launchd was not asked");
}

/// int-wnwg1w#ac3: `bite daemon status` names the daemon that is alive,
/// its pid and the version that is running; with none alive the two are
/// null.
#[cfg(target_os = "macos")]
#[test]
fn status_names_the_daemon_that_is_alive() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let mut cmd = home.bite();
    // No worker is installed here, so its ticks start an install of one:
    // it must fail fast, never run a real Swift build.
    common::no_toolchain(&mut cmd);
    cmd.args(["daemon", "run", "--interval-secs", "1", "--json"]);
    let daemon = common::Started::start(cmd);
    let heartbeat = home
        .path()
        .join("Library/Application Support/bite/indexer-state.json");
    wait_until("the daemon's first tick", 60, || {
        std::fs::read(&heartbeat)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|beat| beat["pid"].as_u64() == Some(u64::from(daemon.id())))
    });

    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(status["alive"], true);
    assert_eq!(status["pid"].as_u64(), Some(u64::from(daemon.id())));
    assert_eq!(status["version"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(status["state"], "running");
    assert_eq!(status["installed"], true);
    // int-6e1r07: nothing but this test started it, so launchd did not.
    assert_eq!(status["by_hand"], true);
    let index = ok(
        &home
            .bite()
            .args(["index", "status", "--json"])
            .output()
            .expect("run bite index status"),
        "bite index status",
    );
    assert_eq!(index["indexer"]["by_hand"], true, "status: {index}");
    // The program is `bite daemon status`'s alone: what reaches a client
    // names no local path (dec-8rh1vh).
    assert_eq!(status["program"], json!(env!("CARGO_BIN_EXE_bite")));
    assert!(
        !index.to_string().contains(env!("CARGO_BIN_EXE_bite")),
        "status: {index}"
    );
    // With an agent registered and a daemon alive, `state` is the
    // daemon's own word, not the login item's.
    assert!(
        ["idle", "running", "blocked", "backoff"]
            .iter()
            .any(|word| index["indexer"]["state"] == *word),
        "status: {index}"
    );
    assert!(
        index["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("started by hand")),
        "status: {index}"
    );
    // doctor names it and counts it: a registered agent whose daemon is
    // run by hand has launchd's own copy give way every few seconds.
    let doctor = setup_bite(&home)
        .args(["doctor", "--json"])
        .output()
        .expect("run bite doctor");
    assert_eq!(
        doctor.status.code(),
        Some(2),
        "a daemon by hand under a registered agent is a problem: {}",
        said(&doctor)
    );
    let report: Value = serde_json::from_slice(&doctor.stdout).expect("doctor JSON");
    assert_eq!(report["indexer"]["by_hand"], true, "report: {report}");
    let human = setup_bite(&home)
        .arg("doctor")
        .output()
        .expect("run bite doctor");
    assert!(
        said(&human).contains("run by hand, not by launchd"),
        "{}",
        said(&human)
    );

    daemon.stop(10);
    // Dated to now: inside its window, the agent reads as starting.
    set_plist_time(&home.plist(), SystemTime::now());
    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(status["alive"], false);
    assert_eq!(status["pid"], json!(null));
    assert_eq!(status["version"], json!(null));
    assert_eq!(status["by_hand"], false, "none alive, none by hand");
    assert_eq!(status["state"], "starting");
    // Aged past it, with still no daemon: not running.
    set_plist_time(
        &home.plist(),
        SystemTime::now() - Duration::from_secs(3_600),
    );
    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(status["state"], "not_running");
}

/// int-wnwg1w#ac3: where there is no launchd, the commands say so instead
/// of looking for it: status answers with the same keys, and the two that
/// change something exit 1.
#[cfg(not(target_os = "macos"))]
#[test]
fn where_there_is_no_launchd_the_commands_say_so() {
    let home = Home::new();
    let status = ok(&home.daemon("status"), "bite daemon status");
    assert_eq!(
        status,
        json!({
            "available": false,
            "installed": false,
            "alive": false,
            "pid": null,
            "version": null,
            "by_hand": false,
            "state": "unavailable",
            "label": null,
            "plist": null,
            "program": null,
        })
    );
    for verb in ["install", "uninstall"] {
        let out = home.daemon(verb);
        assert_eq!(out.status.code(), Some(1), "bite daemon {verb}");
        assert!(
            said(&out).contains("needs launchd, which is macOS only"),
            "{}",
            said(&out)
        );
    }
    assert!(home.calls().is_empty(), "the stand-in was never run");
}

/// A `bite` run that reaches what `bite setup` reaches, with nothing real
/// in reach: the fake helper stands in for the helper and the crawl
/// worker, launchctl is the stand-in, no agent CLI is on PATH, and the
/// temp folder is this HOME's own, since setup and doctor sweep stale
/// scratch in `$TMPDIR`.
fn setup_bite(home: &Home) -> Command {
    let fake_helper = common::fake_helper_path();
    let tmp = home.path().join("tmp");
    std::fs::create_dir_all(&tmp).expect("the HOME's temp folder");
    let mut cmd = home.bite();
    cmd.env("BITE_HELPER_BIN", &fake_helper)
        .env("BITE_HELPER_BUILT", &fake_helper)
        .env("TMPDIR", tmp)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME");
    cmd
}

/// int-wnwg1w#ac4: `bite doctor` lists the indexer with its state and
/// names `bite daemon install` when it is not installed; `bite setup`
/// leaves it installed.
#[cfg(target_os = "macos")]
#[test]
fn doctor_names_the_command_and_setup_leaves_the_indexer_installed() {
    let home = Home::new();
    let run =
        |args: &[&str]| -> Output { setup_bite(&home).args(args).output().expect("run bite") };

    // Not installed: the JSON says so, the report names the command, and
    // doctor registers nothing.
    let report = ok(&run(&["doctor", "--json"]), "bite doctor --json");
    assert_eq!(report["indexer"]["state"], "not_installed");
    assert_eq!(report["indexer"]["installed"], false);
    let human = run(&["doctor"]);
    assert!(
        said(&human).contains("run `bite daemon install`"),
        "{}",
        said(&human)
    );
    assert!(!home.plist().exists(), "doctor registers nothing");
    assert!(home.calls().is_empty(), "doctor asks nothing of launchd");

    // setup registers it, after the helper.
    let out = run(&["setup", "--yes"]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let printed = said(&out);
    let helper_at = printed
        .find("installing native helper")
        .expect("the helper stage");
    let indexer_at = printed
        .find("registering the indexer login item")
        .expect("the indexer stage");
    assert!(
        helper_at < indexer_at,
        "the indexer is registered after the helper:\n{printed}"
    );
    assert!(
        home.plist().exists(),
        "bite setup leaves the indexer installed"
    );
    assert!(home.held(), "launchd holds the label");
    assert_eq!(
        home.calls(),
        [
            format!("print gui/{}/{LABEL}", uid()),
            format!("bootstrap gui/{} {}", uid(), home.plist().display()),
        ]
    );

    // Doctor after: installed, and nothing left to name. With the
    // stand-in nothing ever starts the daemon, and on a loaded machine
    // the starting window can close between two of these runs: the plist
    // is dated to now before each.
    set_plist_time(&home.plist(), SystemTime::now());
    let report = ok(&run(&["doctor", "--json"]), "bite doctor --json");
    assert_eq!(report["indexer"]["installed"], true);
    assert_eq!(report["indexer"]["state"], "starting");
    set_plist_time(&home.plist(), SystemTime::now());
    let human = run(&["doctor"]);
    assert!(
        !said(&human).contains("run `bite daemon install`"),
        "the command is named only while the indexer is not installed: {}",
        said(&human)
    );
    // The note about Mail access is printed for a registration that
    // started the indexer, and not for one that found it registered.
    assert!(
        printed.contains("if the first crawl stops as `blocked`, `bite doctor` names why"),
        "{printed}"
    );
    let again = run(&["setup", "--yes"]);
    assert_eq!(again.status.code(), Some(0), "{}", said(&again));
    let again = said(&again);
    assert!(again.contains("already registered"), "{again}");
    assert!(
        !again.contains("if the first crawl stops as `blocked`"),
        "{again}"
    );
    assert_eq!(home.calls()[2..], [format!("print gui/{}/{LABEL}", uid())]);
}

/// int-wnwg1w#ac3: a launchd that will not let go of the agent is
/// reported as the failure it is, and the plist is removed all the same,
/// so nothing registers the indexer at the next login.
#[cfg(target_os = "macos")]
#[test]
fn a_refused_bootout_is_reported_and_the_plist_is_removed_all_the_same() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let out = home
        .bite()
        .env(common::FAIL, "bootout")
        .args(["daemon", "uninstall", "--json"])
        .output()
        .expect("run bite daemon uninstall");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    let said = said(&out);
    assert!(
        said.contains(
            "the indexer's plist is removed, but launchctl could not let go of the indexer"
        ),
        "{said}"
    );
    assert!(said.contains("Input/output error"), "{said}");
    assert!(
        said.contains(&format!("launchctl bootout gui/{}/{LABEL}", uid())),
        "the fix names the command: {said}"
    );
    assert!(
        !home.plist().exists(),
        "nothing registers the indexer at the next login"
    );
    assert!(home.held(), "and launchd, in this story, still holds it");

    // Once launchd lets go there is nothing left to remove, and it ends
    // well.
    let report = ok(&home.daemon("uninstall"), "bite daemon uninstall");
    assert_eq!(
        report,
        json!({ "installed": false, "removed": false, "booted_out": true })
    );
    assert!(!home.held());
}

/// int-wnwg1w#ac3: an agent whose plist is already gone is still booted
/// out, and the report says which of the two was left to do.
#[cfg(target_os = "macos")]
#[test]
fn an_agent_whose_plist_is_gone_is_still_booted_out() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    std::fs::remove_file(home.plist()).expect("the plist is gone by hand");
    let report = ok(&home.daemon("uninstall"), "bite daemon uninstall");
    assert_eq!(
        report,
        json!({ "installed": false, "removed": false, "booted_out": true })
    );
    assert!(!home.held(), "launchd let go of it");
}

/// launchd asked whether it holds the indexer, and refusing for another
/// reason, is no answer: nothing is written and nothing is registered.
#[cfg(target_os = "macos")]
#[test]
fn a_print_launchctl_refuses_is_no_answer() {
    let home = Home::new();
    let out = home
        .bite()
        .env(common::FAIL, "print")
        .args(["daemon", "install", "--json"])
        .output()
        .expect("run bite daemon install");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(
        said(&out).contains("launchctl could not say whether it holds the indexer"),
        "{}",
        said(&out)
    );
    assert!(!home.plist().exists(), "nothing was written");
    assert_eq!(
        home.calls(),
        [format!("print gui/{}/{LABEL}", uid())],
        "and nothing else was asked"
    );
}

/// int-wnwg1w#ac1: a plist that says something else is rewritten only
/// once launchd has let go of the old one. When it will not, nothing
/// changes: the next run finds the old text and tries again.
#[cfg(target_os = "macos")]
#[test]
fn a_refused_bootout_while_rewriting_changes_nothing() {
    let home = Home::new();
    let plist = home.plist();
    ok(&home.daemon("install"), "bite daemon install");
    let canonical = std::fs::read_to_string(&plist).expect("the plist");
    let edited = format!("{canonical}<!-- someone edited this -->\n");
    std::fs::write(&plist, &edited).expect("edit the plist");

    let out = home
        .bite()
        .env(common::FAIL, "bootout")
        .args(["daemon", "install", "--json"])
        .output()
        .expect("run bite daemon install");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(
        said(&out).contains("launchctl could not let go of the indexer"),
        "{}",
        said(&out)
    );
    assert_eq!(
        std::fs::read_to_string(&plist).expect("the plist"),
        edited,
        "the old text is left for the next run"
    );
    assert!(home.held());

    let report = ok(&home.daemon("install"), "bite daemon install");
    assert_eq!(report["changed"], true, "the next run rewrites it");
    assert_eq!(report["bootstrapped"], true);
    assert_eq!(
        std::fs::read_to_string(&plist).expect("the plist"),
        canonical
    );
    assert!(home.held());
}

/// int-wnwg1w#ac4: `bite setup` exits 2 when the indexer could not be
/// registered, and says why.
#[cfg(target_os = "macos")]
#[test]
fn setup_exits_2_when_the_indexer_could_not_be_registered() {
    let home = Home::new();
    let out = setup_bite(&home)
        .env(common::FAIL, "bootstrap")
        .args(["setup", "--yes"])
        .output()
        .expect("run bite setup");
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    let said = said(&out);
    assert!(
        said.contains("registering the indexer login item"),
        "{said}"
    );
    assert!(
        said.contains("launchctl could not register the indexer"),
        "{said}"
    );
    assert!(
        home.plist().exists(),
        "the plist is in place for the next try"
    );
}

/// int-wnwg1w#ac1: launchd is given time to let go of the old agent
/// before the rewritten one is registered, so that the registration is
/// not refused as already loaded. In this story it takes two seconds.
#[cfg(target_os = "macos")]
#[test]
fn a_rewrite_waits_for_launchd_to_let_go_before_it_registers_again() {
    let home = Home::new();
    let domain = format!("gui/{}", uid());
    let plist = home.plist();
    ok(&home.daemon("install"), "bite daemon install");
    let canonical = std::fs::read_to_string(&plist).expect("the plist");
    std::fs::write(&plist, format!("{canonical}<!-- someone edited this -->\n"))
        .expect("edit the plist");

    let report = ok(
        &home
            .bite()
            .env(common::RELEASE_S, "2")
            .args(["daemon", "install", "--json"])
            .output()
            .expect("run bite daemon install"),
        "bite daemon install",
    );
    assert_eq!(report["changed"], true);
    assert_eq!(report["bootstrapped"], true);
    let calls = home.calls();
    let asked = calls
        .iter()
        .position(|call| call == &format!("bootout {domain}/{LABEL}"))
        .expect("launchd was asked to let go");
    let registered = asked
        + 1
        + calls[asked + 1..]
            .iter()
            .position(|call| call.starts_with("bootstrap "))
            .expect("and the new one was registered after that");
    let between = &calls[asked + 1..registered];
    assert!(
        between
            .iter()
            .all(|call| call == &format!("print {domain}/{LABEL}")),
        "only `print` was asked in between: {between:?}"
    );
    assert!(
        between.len() >= 2,
        "and launchd was waited for, not assumed: {between:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&plist).expect("the plist"),
        canonical
    );
    std::thread::sleep(Duration::from_millis(1_000));
    assert!(home.held(), "launchd holds the new agent");
}

/// int-wnwg1w#ac1: an account with no desktop session (over SSH, or not
/// logged in at the screen) has nowhere to register a login item: said
/// so, in those words, and nothing is written.
#[cfg(target_os = "macos")]
#[test]
fn an_account_with_no_desktop_session_is_told_so() {
    let home = Home::new();
    let out = home
        .bite()
        .env(common::NO_SESSION, "1")
        .args(["daemon", "install", "--json"])
        .output()
        .expect("run bite daemon install");
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    let said = said(&out);
    assert!(
        said.contains("has no desktop session on this Mac"),
        "{said}"
    );
    assert!(
        said.contains("desktop session"),
        "the fix says where to run it: {said}"
    );
    assert!(!home.plist().exists(), "nothing was written");
    assert_eq!(
        home.calls(),
        [format!("print gui/{}/{LABEL}", uid())],
        "and nothing else was asked"
    );
}

/// int-wnwg1w#ac3: with no desktop session there is nothing launchd
/// holds, so an uninstall only removes the plist, and ends well.
#[cfg(target_os = "macos")]
#[test]
fn an_uninstall_with_no_desktop_session_removes_the_plist_and_ends_well() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let out = home
        .bite()
        .env(common::NO_SESSION, "1")
        .args(["daemon", "uninstall", "--json"])
        .output()
        .expect("run bite daemon uninstall");
    let report = ok(&out, "bite daemon uninstall");
    assert_eq!(
        report,
        json!({ "installed": false, "removed": true, "booted_out": false })
    );
    assert!(!home.plist().exists());
}

/// int-wnwg1w#ac1: two installs at once, and the one that loses the race
/// is refused as "already loaded" by a launchd that holds this very text:
/// the indexer is registered, and that install says so rather than
/// failing.
#[cfg(target_os = "macos")]
#[test]
fn an_install_that_lost_the_race_to_another_one_is_no_failure() {
    let home = Home::new();
    let out = home
        .bite()
        .env(common::FAIL, "already-loaded")
        .args(["daemon", "install", "--json"])
        .output()
        .expect("run bite daemon install");
    let report = ok(&out, "bite daemon install");
    assert_eq!(report["installed"], true);
    assert_eq!(report["changed"], true);
    assert_eq!(report["bootstrapped"], true);
    assert!(home.held(), "launchd holds the label");
    assert_eq!(
        std::fs::read_to_string(home.plist()).expect("the plist"),
        agent_plist_of(env!("CARGO_BIN_EXE_bite")),
        "with this install's text"
    );
}

/// The plist text `bite` writes for `program`, as the tests know it.
fn agent_plist_of(program: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>Label</key>\n\t<string>{LABEL}</string>\n\t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{program}</string>\n\t\t<string>daemon</string>\n\t\t<string>run</string>\n\t</array>\n\t<key>KeepAlive</key>\n\t<true/>\n\t<key>RunAtLoad</key>\n\t<true/>\n\t<key>ProcessType</key>\n\t<string>Background</string>\n</dict>\n</plist>\n",
        program = program.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;"),
    )
}

/// The data dir of a `bite` run against `home`.
fn data_dir(home: &Home) -> PathBuf {
    home.path()
        .join("Library")
        .join("Application Support")
        .join("bite")
}

/// Leave `state` as the crawl state, as a worker writes it.
fn crawl_state(home: &Home, state: Value) {
    let data = data_dir(home);
    std::fs::create_dir_all(&data).expect("the data dir");
    std::fs::write(data.join("crawl-state.json"), state.to_string()).expect("the crawl state");
}

/// A crawl that waits for the person to grant Mail automation.
fn blocked_for_permission() -> Value {
    json!({
        "state": "blocked",
        "reason": "needs_permission",
        "probe": "mail_automation:-1743",
        "failures": 0,
    })
}

/// A stand-in crawl worker in the data dir: it records its arguments in
/// `crawl.log` and prints `verdict`, as `bite-crawl --probe-mail` does.
fn fake_crawl(home: &Home, verdict: Value) {
    let bin = data_dir(home).join("bin");
    std::fs::create_dir_all(&bin).expect("the bin dir");
    let path = bin.join("bite-crawl");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncat <<'JSON'\n{verdict}\nJSON\n",
            home.path().join("crawl.log").display()
        ),
    )
    .expect("the stand-in worker");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("make it runnable");
}

/// Every set of arguments the stand-in worker was given.
fn crawl_calls(home: &Home) -> Vec<String> {
    std::fs::read_to_string(home.path().join("crawl.log"))
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// `bite doctor` with `open` replaced by a stand-in that records the URL
/// it is given, so no test opens System Settings.
fn doctor(home: &Home, args: &[&str]) -> Output {
    doctor_cmd(home)
        .args(args)
        .output()
        .expect("run bite doctor")
}

/// `bite doctor`, not yet run, with `open` replaced.
fn doctor_cmd(home: &Home) -> Command {
    let open = home.path().join("open");
    std::fs::write(
        &open,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
            home.path().join("open.log").display()
        ),
    )
    .expect("the open stand-in");
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755))
        .expect("make it runnable");
    let mut cmd = setup_bite(home);
    cmd.env("BITE_OPEN", &open).arg("doctor");
    cmd
}

/// The panes the open stand-in was asked for.
fn opened(home: &Home) -> Vec<String> {
    std::fs::read_to_string(home.path().join("open.log"))
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

const AUTOMATION_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation";

/// int-s3zjz1#ac5: `bite doctor --fix` with a crawl blocked for Mail
/// automation and the indexer registered opens the Automation pane once
/// and asks launchd, through the injected launchctl, to run `bite daemon
/// probe` as the indexer: a leftover probe is removed, then the probe is
/// submitted under its own label with fixed arguments. The crawl is still
/// blocked until the indexer sees the grant, so doctor exits 2.
#[cfg(target_os = "macos")]
#[test]
fn doctor_fix_asks_launchd_to_run_the_probe_as_the_indexer() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let before = home.calls().len();
    crawl_state(&home, blocked_for_permission());
    set_plist_time(&home.plist(), SystemTime::now());

    let out = doctor(&home, &["--fix", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    let report: Value = serde_json::from_slice(&out.stdout).expect("the JSON report");
    assert_eq!(report["crawl_block"]["reason"], "needs_permission");
    assert_eq!(report["crawl_block"]["probe"], "mail_automation:-1743");
    let label = format!("{LABEL}.probe");
    assert_eq!(
        home.calls()[before..],
        [
            format!("remove {label}"),
            format!(
                "submit -l {label} -- {} daemon probe",
                env!("CARGO_BIN_EXE_bite")
            ),
        ]
    );
    assert_eq!(opened(&home), [AUTOMATION_PANE], "the pane opens once");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr
            .contains("asked launchd to run the probe as the indexer: answer the dialog for Mail"),
        "{stderr}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("asked launchd"),
        "stdout carries the JSON only"
    );

    // Again: the probe launchd holds from the first run is removed first.
    let again = doctor(&home, &["--fix", "--json"]);
    assert_eq!(again.status.code(), Some(2), "{}", said(&again));
    assert_eq!(home.calls()[before + 2], format!("remove {label}"));
    assert!(home.path().join("launchctl-held.probe").exists());
}

/// int-s3zjz1#ac5: with no indexer registered there is no program to
/// grant: doctor opens the pane, asks launchd nothing and says to install
/// the indexer first.
#[cfg(target_os = "macos")]
#[test]
fn doctor_fix_with_no_indexer_says_to_install_it_first() {
    let home = Home::new();
    crawl_state(&home, blocked_for_permission());
    let out = doctor(&home, &["--fix"]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(home.calls().is_empty(), "launchd was asked nothing");
    assert_eq!(opened(&home), [AUTOMATION_PANE]);
    assert!(
        said(&out).contains("the indexer is not installed: run `bite daemon install`"),
        "{}",
        said(&out)
    );
}

/// int-s3zjz1#ac5: a launchd that refuses the probe is reported in its
/// words, the pane is open all the same, and doctor still exits 2.
#[cfg(target_os = "macos")]
#[test]
fn doctor_fix_reports_a_refused_probe_and_exits_2() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    crawl_state(&home, blocked_for_permission());
    let out = doctor_cmd(&home)
        .env(common::FAIL, "submit")
        .arg("--fix")
        .output()
        .expect("run bite doctor");
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    let printed = said(&out);
    assert!(
        printed.contains("could not ask launchd to run the probe as the indexer"),
        "{printed}"
    );
    assert!(printed.contains("Input/output error"), "{printed}");
    assert!(
        printed.contains("crawl blocked: the indexer may not control Mail"),
        "the report still names the block and its fix: {printed}"
    );
    assert_eq!(opened(&home), [AUTOMATION_PANE]);
    assert!(home
        .calls()
        .iter()
        .any(|call| call.starts_with(&format!("submit -l {LABEL}.probe -- "))));
}

/// dec-b3hffa: the crawl's mirrors only read what macOS holds, so a
/// Calendar nobody was asked about stays `needs_permission` until `bite
/// doctor --fix` has launchd run the probe as the indexer, which asks for
/// it too. A done crawl with that mirror is not a problem (exit 0); the
/// fix runs the same launchctl calls as for a Mail block and opens only
/// the Calendars pane.
#[cfg(target_os = "macos")]
#[test]
fn doctor_fix_asks_for_a_mirror_that_needs_permission_as_the_indexer() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let before = home.calls().len();
    let entry = |synced: bool, reason: Value| json!({ "synced": synced, "reason": reason, "at_ms": 1, "rows": if synced { json!(4) } else { Value::Null } });
    crawl_state(
        &home,
        json!({
            "state": "done",
            "failures": 0,
            "mirrors": {
                "job_id": "crawl-1",
                "calendar": entry(false, json!("needs_permission")),
                "reminders": entry(true, Value::Null),
                "contacts": entry(false, json!("timeout")),
            },
        }),
    );
    set_plist_time(&home.plist(), SystemTime::now());

    let out = doctor(&home, &["--fix", "--json"]);
    let report = ok(&out, "bite doctor --fix --json");
    assert_eq!(report["crawl_block"], Value::Null);
    assert_eq!(report["problems"], 0, "a mirror is coverage, not a problem");
    let label = format!("{LABEL}.probe");
    assert_eq!(
        home.calls()[before..],
        [
            format!("remove {label}"),
            format!(
                "submit -l {label} -- {} daemon probe",
                env!("CARGO_BIN_EXE_bite")
            ),
        ]
    );
    assert_eq!(
        opened(&home),
        ["x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars"],
        "only the Calendars pane"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "asked launchd to run the probe as the indexer: answer the dialog for Calendar;"
        ),
        "{stderr}"
    );

    // Without --fix nothing is asked and nothing opens.
    let calls = home.calls().len();
    let out = doctor(&home, &["--json"]);
    ok(&out, "bite doctor --json");
    assert_eq!(home.calls().len(), calls, "doctor asks nothing of launchd");
    assert_eq!(opened(&home).len(), 1, "and opens nothing more");
}

/// A mirror's entry in the crawl state's `mirrors` record.
fn mirror_entry(synced: bool, reason: Value) -> Value {
    json!({
        "synced": synced,
        "reason": reason,
        "at_ms": 1,
        "rows": if synced { json!(4) } else { Value::Null },
        "watermark_ms": Value::Null,
    })
}

/// int-zaz9hs#ac3, dec-b3hffa: a Messages mirror that may not open chat.db
/// says `full_disk_access`, which nothing can ask for: `bite doctor --fix`
/// opens only the Full Disk Access pane, says the grant is added by hand
/// to the `bite` `bite daemon status` names under `program`, and asks
/// launchd nothing.
/// It is coverage, not a problem: exit 0.
#[cfg(target_os = "macos")]
#[test]
fn doctor_fix_opens_full_disk_access_for_messages_and_asks_nothing() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let before = home.calls().len();
    crawl_state(
        &home,
        json!({
            "state": "done",
            "failures": 0,
            "mirrors": {
                "job_id": "crawl-1",
                "calendar": mirror_entry(true, Value::Null),
                "reminders": mirror_entry(true, Value::Null),
                "contacts": mirror_entry(true, Value::Null),
                "notes": mirror_entry(true, Value::Null),
                "messages": mirror_entry(false, json!("full_disk_access")),
            },
        }),
    );
    set_plist_time(&home.plist(), SystemTime::now());

    let out = doctor(&home, &["--fix", "--json"]);
    let report = ok(&out, "bite doctor --fix --json");
    assert_eq!(report["problems"], 0, "a mirror is coverage, not a problem");
    assert_eq!(
        home.calls()[before..],
        [] as [String; 0],
        "no launchctl: the probe asks nothing about Full Disk Access"
    );
    assert_eq!(
        opened(&home),
        ["x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"],
        "only the Full Disk Access pane"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Messages needs Full Disk Access, which nothing can ask for"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the `bite` that `bite daemon status` names under `program`"),
        "{stderr}"
    );
    assert!(stderr.contains("not to `bite-crawl`"), "{stderr}");
    assert_eq!(
        report["indexer"]["program"],
        json!(env!("CARGO_BIN_EXE_bite")),
        "the program the grant goes to"
    );
    assert!(!stderr.contains("asked launchd"), "{stderr}");
}

/// int-zaz9hs#ac3: a Notes mirror whose automation was refused or never
/// asked says `needs_permission`: `bite doctor --fix` has launchd run the
/// probe as the indexer, which asks for Notes, and opens only the
/// Automation pane. Exit 0: a mirror is coverage.
#[cfg(target_os = "macos")]
#[test]
fn doctor_fix_asks_for_notes_as_the_indexer_through_the_automation_pane() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let before = home.calls().len();
    crawl_state(
        &home,
        json!({
            "state": "done",
            "failures": 0,
            "mirrors": {
                "job_id": "crawl-1",
                "calendar": mirror_entry(true, Value::Null),
                "reminders": mirror_entry(true, Value::Null),
                "contacts": mirror_entry(true, Value::Null),
                "notes": mirror_entry(false, json!("needs_permission")),
                "messages": mirror_entry(true, Value::Null),
            },
        }),
    );
    set_plist_time(&home.plist(), SystemTime::now());

    let out = doctor(&home, &["--fix", "--json"]);
    let report = ok(&out, "bite doctor --fix --json");
    assert_eq!(report["problems"], 0, "a mirror is coverage, not a problem");
    let label = format!("{LABEL}.probe");
    assert_eq!(
        home.calls()[before..],
        [
            format!("remove {label}"),
            format!(
                "submit -l {label} -- {} daemon probe",
                env!("CARGO_BIN_EXE_bite")
            ),
        ]
    );
    assert_eq!(opened(&home), [AUTOMATION_PANE], "only the Automation pane");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "asked launchd to run the probe as the indexer: answer the dialog for Notes \
             (with Notes open);"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("Full Disk Access"), "{stderr}");
}

/// int-s3zjz1#ac5: `bite doctor` exits 2 while the crawl is blocked and 0
/// once it is done, and without `--fix` asks nothing: no launchctl, no
/// pane, and the worker's Mail check never with the flag that asks.
#[cfg(target_os = "macos")]
#[test]
fn doctor_exits_2_while_a_crawl_is_blocked_and_0_after() {
    let home = Home::new();
    fake_crawl(
        &home,
        json!({ "mail_automation": "authorized", "accounts": 1 }),
    );
    crawl_state(&home, blocked_for_permission());
    let out = doctor(&home, &[]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(
        said(&out).contains(
            "crawl blocked: the indexer may not control Mail (probe mail_automation:-1743)"
        ),
        "{}",
        said(&out)
    );
    assert!(
        said(&out).contains("run `bite doctor --fix`"),
        "{}",
        said(&out)
    );
    let report: Value =
        serde_json::from_slice(&doctor(&home, &["--json"]).stdout).expect("the JSON report");
    assert_eq!(report["crawl_block"]["reason"], "needs_permission");
    assert_eq!(report["problems"], 1);

    crawl_state(&home, json!({ "state": "done", "failures": 0 }));
    let out = doctor(&home, &["--json"]);
    let report = ok(&out, "bite doctor --json");
    assert_eq!(report["crawl_block"], Value::Null);
    assert_eq!(report["problems"], 0);

    assert!(home.calls().is_empty(), "doctor asks nothing of launchd");
    assert!(opened(&home).is_empty(), "and opens nothing");
    let asked = crawl_calls(&home);
    assert!(
        asked.iter().any(|args| args == "--probe-mail"),
        "the worker's Mail check ran: {asked:?}"
    );
    // Beside it, the Mail disk probe (int-bc6pqk#ac3), which asks nothing.
    assert!(
        asked
            .iter()
            .all(|args| args == "--probe-mail" || args == "--mail-disk-probe"),
        "never with the flag that asks: {asked:?}"
    );
}

/// int-s3zjz1#ac5: `bite daemon probe` runs the worker's probe with the
/// flag that asks, prints the verdict in tokens, and stamps a grant where
/// the indexer finds it: exit 0. A refusal is exit 2 and stamps nothing.
#[cfg(target_os = "macos")]
#[test]
fn daemon_probe_records_a_grant_and_reports_a_refusal() {
    let home = Home::new();
    let stamp = data_dir(&home).join("access-granted");

    // No worker installed: said, with the fix, and exit 2.
    let out = home
        .bite()
        .args(["daemon", "probe", "--json"])
        .output()
        .expect("run bite daemon probe");
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    let verdict: Value = serde_json::from_slice(&out.stdout).expect("the verdict");
    assert_eq!(
        verdict,
        json!({ "granted": false, "mail_automation": "not_installed" })
    );
    assert!(
        said(&out).contains("bite install-helper --force"),
        "{}",
        said(&out)
    );

    // Refused: the reason and the probe, as tokens; nothing stamped.
    fake_crawl(
        &home,
        json!({
            "mail_automation": "denied_or_empty",
            "accounts": -1,
            "reason": "needs_permission",
            "probe": "mail_automation:-1743",
            "asked": true,
        }),
    );
    let out = home
        .bite()
        .args(["daemon", "probe", "--json"])
        .output()
        .expect("run bite daemon probe");
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    let verdict: Value = serde_json::from_slice(&out.stdout).expect("the verdict");
    assert_eq!(
        verdict,
        json!({
            "granted": false,
            "mail_automation": "denied_or_empty",
            "reason": "needs_permission",
            "probe": "mail_automation:-1743",
        })
    );
    assert!(!stamp.exists(), "a refusal stamps nothing");

    // Granted: stamped, exit 0.
    fake_crawl(
        &home,
        json!({ "mail_automation": "authorized", "accounts": 2, "asked": true }),
    );
    let verdict = ok(
        &home
            .bite()
            .args(["daemon", "probe", "--json"])
            .output()
            .expect("run bite daemon probe"),
        "bite daemon probe",
    );
    assert_eq!(
        verdict,
        json!({ "granted": true, "mail_automation": "authorized" })
    );
    let stamped: Value =
        serde_json::from_slice(&std::fs::read(&stamp).expect("the stamp")).expect("JSON");
    assert!(
        stamped["at_ms"].as_u64().is_some_and(|at| at > 0),
        "{stamped}"
    );

    assert_eq!(
        crawl_calls(&home),
        ["--probe-mail --ask", "--probe-mail --ask"],
        "the worker is asked with fixed arguments"
    );
    assert!(
        home.calls().is_empty(),
        "a probe a person runs asks nothing of launchd"
    );
}

// ── Mail's own database on disk (int-bc6pqk#ac3) ──

const FULL_DISK_ACCESS_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// The stand-in crawl worker (the fake helper, named `bite-crawl`) in the
/// data dir, its Mail disk probe answering `said`: a state token, or a
/// whole report to print as it is. Installed once: a binary copied over
/// in place may be refused at its next start (its code signature).
fn mail_disk_worker(home: &Home, said: &str) {
    let data = data_dir(home);
    if !data.join("bin").join("bite-crawl").exists() {
        common::install_worker(&data, &common::fake_helper_path());
    }
    std::fs::write(data.join("fake-mail-disk"), said).expect("the probe's answer");
}

/// The clock as the worker stamps `mail_disk_at_ms`, `ago` back.
fn stamp_ms(ago: Duration) -> u64 {
    (SystemTime::now() - ago)
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("after the epoch")
        .as_millis() as u64
}

/// A crawl state whose `mail_disk` the indexer's worker stamped a minute
/// ago: fresh, so doctor and the status show it.
fn done_with_mail_disk(token: &str) -> Value {
    json!({
        "state": "done", "failures": 0, "mail_disk": token,
        "mail_disk_at_ms": stamp_ms(Duration::from_secs(60)),
    })
}

/// The `mail disk reads` lines of a human report.
fn mail_disk_lines(out: &Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains("mail disk reads"))
        .map(str::to_string)
        .collect()
}

/// int-bc6pqk#ac3: `bite doctor` reports Mail's database in two views, the
/// probe it runs as its child (this terminal) and the crawl state's token
/// (the indexer), each one of the four tokens, and exits 0 for every one:
/// a fallback to Apple Events is not a problem. The human line is ✓ or ○,
/// never ✗, says whose view it is, and splits when the views differ. A
/// probe that prints anything but its report is no view. Nothing is
/// opened and launchd is asked nothing.
#[cfg(target_os = "macos")]
#[test]
fn doctor_reports_mail_disk_in_two_views_and_exits_0_for_each_state() {
    let home = Home::new();
    for token in ["ready", "no_access", "not_found", "unknown_schema"] {
        mail_disk_worker(&home, token);
        crawl_state(&home, done_with_mail_disk(token));
        let out = doctor(&home, &["--json"]);
        let report = ok(&out, &format!("bite doctor --json ({token})"));
        assert_eq!(
            report["mail_disk"],
            json!({ "terminal": token, "indexer": token }),
            "{token}"
        );
        assert_eq!(report["problems"], 0, "{token}: {report}");

        let out = doctor(&home, &[]);
        assert_eq!(out.status.code(), Some(0), "{token}: {}", said(&out));
        let lines = mail_disk_lines(&out);
        assert_eq!(lines.len(), 1, "{token}: {lines:?}");
        assert!(
            lines[0].contains("mail disk reads (this terminal and the indexer)"),
            "{token}: {lines:?}"
        );
        assert!(
            lines[0].contains(if token == "ready" { '✓' } else { '○' }),
            "{token}: {lines:?}"
        );
        assert!(!lines[0].contains('✗'), "{token}: {lines:?}");
    }
    let out = doctor(&home, &[]);
    assert!(
        said(&out).contains("`bite doctor --mail-disk`"),
        "unknown_schema names the command: {}",
        said(&out)
    );

    // The views differ: one line each, the terminal's saying so.
    mail_disk_worker(&home, "no_access");
    crawl_state(&home, done_with_mail_disk("ready"));
    let out = doctor(&home, &[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let lines = mail_disk_lines(&out);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains("○") && lines[0].contains("(this terminal)"),
        "{lines:?}"
    );
    assert!(
        lines[1].contains("✓") && lines[1].contains("(the indexer)"),
        "{lines:?}"
    );
    let printed = said(&out);
    assert!(printed.contains("Full Disk Access"), "{printed}");
    assert!(printed.contains("`bite doctor --fix`"), "{printed}");
    assert!(
        printed.contains("checks the terminal doctor runs in, not the indexer"),
        "{printed}"
    );

    // A probe that prints a value is no view; a crawl state without the
    // key is none either.
    mail_disk_worker(
        &home,
        r#"{"count_ms":0,"layout":null,"open_ms":1,"state":"ready","subject":"Dinner on Friday"}"#,
    );
    crawl_state(&home, json!({ "state": "done", "failures": 0 }));
    let out = doctor(&home, &["--json"]);
    let report = ok(&out, "bite doctor --json");
    assert_eq!(
        report["mail_disk"],
        json!({ "terminal": null, "indexer": null })
    );
    assert!(!said(&out).contains("Dinner"), "{}", said(&out));
    assert!(mail_disk_lines(&doctor(&home, &[])).is_empty());

    assert!(home.calls().is_empty(), "doctor asks nothing of launchd");
    assert!(opened(&home).is_empty(), "and opens nothing");
}

/// int-bc6pqk#ac3: `bite doctor --mail-disk` runs the worker's probe with
/// `--schema` and prints its report, table and column names and counts
/// only, with a note on stderr of what it holds and how to send it. A
/// report off its shape (a field that holds a value, a table name with a
/// space or a slash, an unknown state) prints nothing on stdout, says so
/// and exits 1, and so does a data dir with no worker.
#[cfg(target_os = "macos")]
#[test]
fn doctor_mail_disk_prints_the_schema_report_and_refuses_any_other() {
    let home = Home::new();
    let out = doctor(&home, &["--mail-disk"]);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(out.stdout.is_empty(), "{}", said(&out));
    assert!(
        said(&out).contains("`bite install-helper --force`"),
        "{}",
        said(&out)
    );

    mail_disk_worker(&home, "ready");
    let out = doctor(&home, &["--mail-disk", "--json"]);
    let report = ok(&out, "bite doctor --mail-disk --json");
    assert_eq!(
        report,
        json!({
            "count_ms": 2,
            "layout": "envelope-v1",
            "open_ms": 1,
            "skipped_names": 0,
            "state": "ready",
            "tables": [
                { "name": "addresses", "columns": ["ROWID", "address", "comment"], "rows": 3 },
                { "name": "messages", "columns": ["ROWID", "subject", "sender", "date_received", "mailbox", "read"], "rows": 3 },
            ],
        })
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("only table and column names, row counts and timings: no mail"),
        "{stderr}"
    );
    assert!(stderr.contains("attach it to an issue"), "{stderr}");
    // Without --json the same report, pretty.
    let out = doctor(&home, &["--mail-disk"]);
    let pretty: Value = serde_json::from_slice(&out.stdout).expect("the report");
    assert_eq!(pretty, report);
    assert!(String::from_utf8_lossy(&out.stdout).contains("\n  "));

    for (what, printed) in [
        (
            "a field that holds a value",
            r#"{"count_ms":0,"layout":null,"open_ms":1,"state":"ready","tables":[{"name":"messages","columns":["subject"],"rows":1,"sample":"Dinner on Friday"}]}"#,
        ),
        (
            "a table name that is not a string",
            r#"{"count_ms":0,"layout":null,"open_ms":1,"state":"ready","tables":[{"name":["Dinner on Friday"],"columns":[],"rows":1}]}"#,
        ),
        (
            "an unknown stop",
            r#"{"count_ms":0,"layout":null,"open_ms":1,"state":"unknown_schema","stopped":"Users/someone","tables":[]}"#,
        ),
        (
            "an unknown state",
            r#"{"count_ms":0,"layout":null,"open_ms":1,"state":"Dinner on Friday","tables":[]}"#,
        ),
    ] {
        mail_disk_worker(&home, printed);
        let out = doctor(&home, &["--mail-disk"]);
        assert_eq!(out.status.code(), Some(1), "{what}: {}", said(&out));
        assert!(out.stdout.is_empty(), "{what}: {}", said(&out));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("the probe's output was not the expected shape"),
            "{what}: {stderr}"
        );
        assert!(
            !stderr.contains("Dinner") && !stderr.contains("someone"),
            "{what}: {stderr}"
        );
    }

    // A name that may not print as it reads is replaced and counted, and
    // the report, most needed when the layout is unknown, still prints.
    mail_disk_worker(
        &home,
        r#"{"count_ms":0,"layout":null,"open_ms":1,"skipped_names":1,"state":"unknown_schema","tables":[{"name":"Dinner \"on\" Friday","columns":["ok col","caf\u00e9"],"rows":1}]}"#,
    );
    let out = doctor(&home, &["--mail-disk", "--json"]);
    let report = ok(&out, "bite doctor --mail-disk --json, a name replaced");
    assert_eq!(
        report["tables"],
        json!([{ "name": "<unprintable name>", "columns": ["ok col", "<unprintable name>"], "rows": 1 }])
    );
    assert_eq!(report["skipped_names"], 3, "{report}");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(
        !printed.contains("Dinner") && !printed.contains("caf"),
        "{printed}"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("`skipped_names` counts names"),
        "{}",
        said(&out)
    );
    assert!(home.calls().is_empty(), "launchd was asked nothing");
    assert!(opened(&home).is_empty(), "nothing was opened");
}

/// int-bc6pqk#ac3, dec-6z25pd: with the indexer's view `no_access`, `bite
/// doctor --fix` opens only the Full Disk Access pane, says the grant goes
/// to the `bite` `bite daemon status` names, and asks launchd nothing:
/// nothing can ask for Full Disk Access. The terminal's view opens
/// nothing: it is not what reads Mail for the index. Exit 0 both times.
#[cfg(target_os = "macos")]
#[test]
fn doctor_fix_opens_full_disk_access_for_the_indexers_mail_disk_and_asks_nothing() {
    let home = Home::new();
    ok(&home.daemon("install"), "bite daemon install");
    let before = home.calls().len();
    mail_disk_worker(&home, "ready");
    crawl_state(&home, done_with_mail_disk("no_access"));
    set_plist_time(&home.plist(), SystemTime::now());

    let out = doctor(&home, &["--fix", "--json"]);
    let report = ok(&out, "bite doctor --fix --json");
    assert_eq!(report["problems"], 0, "{report}");
    assert_eq!(
        report["mail_disk"],
        json!({ "terminal": "ready", "indexer": "no_access" })
    );
    assert_eq!(
        home.calls()[before..],
        [] as [String; 0],
        "no launchctl: nothing asks for Full Disk Access"
    );
    assert_eq!(opened(&home), [FULL_DISK_ACCESS_PANE], "only that pane");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Mail's own database needs Full Disk Access"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the `bite` that `bite daemon status` names under `program`"),
        "{stderr}"
    );
    assert!(!stderr.contains("asked launchd"), "{stderr}");

    // The terminal without it and the indexer with it: nothing opens.
    mail_disk_worker(&home, "no_access");
    crawl_state(&home, done_with_mail_disk("ready"));
    set_plist_time(&home.plist(), SystemTime::now());
    let out = doctor(&home, &["--fix", "--json"]);
    ok(&out, "bite doctor --fix --json");
    assert_eq!(opened(&home).len(), 1, "nothing more opened");
    assert_eq!(home.calls()[before..], [] as [String; 0]);

    // The indexer's `no_access` stamped over an hour ago, ahead of the
    // clock, or not at all: not fresh, so unknown, and nothing opens.
    for at in [
        json!(stamp_ms(Duration::from_secs(2 * 3600))),
        json!(stamp_ms(Duration::ZERO) + 2 * 3600 * 1000),
        Value::Null,
    ] {
        crawl_state(
            &home,
            json!({ "state": "done", "failures": 0, "mail_disk": "no_access", "mail_disk_at_ms": at }),
        );
        set_plist_time(&home.plist(), SystemTime::now());
        let out = doctor(&home, &["--fix", "--json"]);
        let report = ok(&out, "bite doctor --fix --json, a stale token");
        assert_eq!(
            report["mail_disk"]["indexer"],
            Value::Null,
            "{at}: {report}"
        );
        assert_eq!(opened(&home).len(), 1, "{at}: nothing more opened");
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains("Mail's own database needs"),
            "{at}"
        );
    }
}
