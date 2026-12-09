//! `bite daemon probe`: ask macOS, once, whether bite may control Mail, and
//! leave a grant where the indexer finds it.
//!
//! This is the one command that may show the Mail automation dialog
//! (dec-b3hffa): the indexer and the crawl worker only ever check, and a
//! crawl that finds no access writes `blocked` and waits for a person. A
//! person runs this, or launchd runs it on their behalf when `bite doctor
//! --fix` submits it as a job of its own (dec-83tkc1), so the grant lands
//! on the program launchd runs, the identity the indexer's crawls have.
//!
//! It runs `bite-crawl --probe-mail --ask` with the data dir as its working
//! directory, with those fixed arguments and nothing else, under a deadline:
//! the dialogs wait on a person, and a person may be away. What it prints is tokens only, read
//! the way the status reads a blocked crawl's (dec-39q2g1).
//!
//! With the same `--ask` the worker then asks for Calendar, Reminders and
//! Contacts, each only when nobody has been asked yet, since the crawl's
//! mirrors only read what macOS holds; their grants are passed on beside
//! the Mail verdict, which they never change.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

/// How long the worker may wait for a person before the probe gives up.
/// The worker asks up to five times in a row (Mail, then each of Calendar,
/// Reminders, Contacts and Notes' automation not yet decided), and each ask
/// may wait five minutes for its answer, so the deadline covers the whole
/// sequence (5 x 5 minutes) with five minutes of slack: a Mail grant given
/// after three minutes must not end as `timed_out`, with no stamp, because
/// a mirror's dialog was still open when a shorter deadline ran out.
/// Messages is never asked: Full Disk Access has no dialog.
pub const DEADLINE: Duration = Duration::from_secs(30 * 60);

/// How long the worker's output may still be read once it has exited. A
/// grandchild it left holding the pipe would otherwise keep the read, and
/// so the probe, from ever ending; past this, what was read is what counts.
const READ_GRACE: Duration = Duration::from_secs(3);

/// At most this much of the worker's output is kept: it prints one line.
const READ_LIMIT: usize = 64 * 1024;

/// The arguments `bite-crawl` is given: the probe, and the one flag that
/// lets it ask.
const ASK: [&str; 2] = ["--probe-mail", "--ask"];

/// What `bite daemon probe` prints, as one JSON object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verdict {
    /// bite may control Mail: `authorized`, or `no_accounts` (Mail
    /// answered; it has nothing configured).
    pub granted: bool,
    /// `bite-crawl`'s word (`authorized` | `no_accounts` |
    /// `denied_or_empty`), or this command's own when there was none:
    /// `not_installed`, `timed_out`, `failed`, `unknown`.
    pub mail_automation: String,
    /// Why not, as a token (`needs_permission`, `mail_not_running`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The check that failed and its code, as a token
    /// (`mail_automation:-1743`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    /// Whether each mirror may now read its source, after the worker asked
    /// for the ones nobody had been asked about (`Mirrors.askForAccess`).
    /// Only when the worker printed exactly these five booleans.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mirrors: Option<MirrorGrants>,
}

/// The mirrors' grants as the worker printed them after asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MirrorGrants {
    pub calendar: bool,
    pub reminders: bool,
    pub contacts: bool,
    /// Notes' automation is allowed.
    pub notes: bool,
    /// chat.db can be read: Full Disk Access, which nothing asks for.
    pub messages: bool,
}

impl MirrorGrants {
    /// `value` when it is an object of exactly `calendar`, `reminders`,
    /// `contacts`, `notes` and `messages`, each a boolean; anything else is
    /// no answer. Pure.
    fn from_value(value: Option<&Value>) -> Option<Self> {
        let object = value?.as_object()?;
        if object.len() != 5 {
            return None;
        }
        let flag = |key: &str| object.get(key).and_then(Value::as_bool);
        Some(MirrorGrants {
            calendar: flag("calendar")?,
            reminders: flag("reminders")?,
            contacts: flag("contacts")?,
            notes: flag("notes")?,
            messages: flag("messages")?,
        })
    }
}

impl Verdict {
    fn not_granted(word: &str) -> Self {
        Verdict {
            granted: false,
            mail_automation: word.to_string(),
            reason: None,
            probe: None,
            mirrors: None,
        }
    }
}

/// Where the crawl worker is: the data dir's `bin/bite-crawl`, the path
/// `bite doctor` and the crawls use.
pub fn crawl_bin() -> PathBuf {
    bite_core::config::data_dir().join("bin").join("bite-crawl")
}

/// The verdict in what `bite-crawl --probe-mail` printed. Pure. Only its
/// own three words are taken as they are; anything else reads `unknown`,
/// and `reason` and `probe` only as tokens, so no free text from the
/// worker reaches whoever reads this. `mirrors` is passed on as five
/// booleans, or not at all; it never changes the Mail verdict.
pub fn verdict_from(stdout: &[u8]) -> Verdict {
    let text = String::from_utf8_lossy(stdout);
    let parsed = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .and_then(|line| serde_json::from_str::<Value>(line).ok());
    let Some(parsed) = parsed else {
        return Verdict::not_granted("unknown");
    };
    let word = parsed
        .get("mail_automation")
        .and_then(Value::as_str)
        .filter(|word| matches!(*word, "authorized" | "no_accounts" | "denied_or_empty"))
        .unwrap_or("unknown");
    let granted = matches!(word, "authorized" | "no_accounts");
    let token = |key: &str, ok: fn(&str) -> bool| {
        parsed
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !granted && ok(text))
            .map(str::to_string)
    };
    Verdict {
        granted,
        mail_automation: word.to_string(),
        reason: token("reason", crate::index::is_reason_token),
        probe: token("probe", crate::daemon::is_probe_token),
        mirrors: MirrorGrants::from_value(parsed.get("mirrors")),
    }
}

/// How asking ended when there was no answer to read.
#[derive(Debug)]
enum Unanswered {
    /// Nobody answered within the deadline: the worker was ended.
    TimedOut,
    /// The worker could not be run, or waited for.
    Failed(std::io::Error),
}

/// Run `crawl` with the probe's fixed arguments, in `cwd`, and return what
/// it printed, ending it when it outlasts `deadline`.
fn ask(crawl: &Path, cwd: &Path, deadline: Duration) -> Result<Vec<u8>, Unanswered> {
    let mut child = Command::new(crawl)
        .args(ASK)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(Unanswered::Failed)?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    // The reader hands over what it reads as it reads it, so a pipe held
    // open past the worker's exit costs at most READ_GRACE, never the
    // output already read. It ends with the pipe; it is never joined.
    let (chunks, read) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut total = 0;
        while total < READ_LIMIT {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total += n;
                    if chunks.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });
    let until = Instant::now() + deadline;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= until => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Unanswered::TimedOut);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Unanswered::Failed(e));
            }
        }
    }
    Ok(collect(&read, READ_GRACE))
}

/// What the reader hands over until the pipe closes or `grace` runs out,
/// whichever is first, cut to READ_LIMIT.
fn collect(read: &mpsc::Receiver<Vec<u8>>, grace: Duration) -> Vec<u8> {
    let until = Instant::now() + grace;
    let mut out = Vec::new();
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match read.recv_timeout(left) {
            Ok(chunk) => out.extend_from_slice(&chunk),
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    out.truncate(READ_LIMIT);
    out
}

/// `bite daemon probe`: the exit code (0 granted, 2 not) and the verdict.
/// A grant is stamped for the indexer (`access-granted`), whose next tick
/// lifts a blocked crawl at once.
pub fn run() -> (i32, Value) {
    let data = bite_core::config::data_dir();
    let crawl = crawl_bin();
    let verdict = if !crawl.is_file() {
        eprintln!(
            "error: the crawl worker (bite-crawl) is not installed, so nothing can ask macOS for Mail\n  fix: run `bite install-helper --force`, then `bite daemon probe` again"
        );
        Verdict::not_granted("not_installed")
    } else {
        // The worker is installed, so the data dir it lives in is there.
        match ask(&crawl, &data, DEADLINE) {
            Ok(stdout) => verdict_from(&stdout),
            Err(Unanswered::TimedOut) => {
                eprintln!(
                    "bite daemon probe: nobody answered macOS's dialogs within {} minutes; run it again when you are at the Mac",
                    DEADLINE.as_secs() / 60
                );
                Verdict::not_granted("timed_out")
            }
            Err(Unanswered::Failed(e)) => {
                eprintln!("error: cannot run the crawl worker (bite-crawl): {e}");
                Verdict::not_granted("failed")
            }
        }
    };
    if verdict.granted {
        crate::daemon::record_access_granted();
    }
    let code = if verdict.granted { 0 } else { 2 };
    (code, serde_json::to_value(&verdict).unwrap_or(Value::Null))
}

/// Whether this process has already asked launchd to remove its job.
static LEFT: AtomicBool = AtomicBool::new(false);

/// After the verdict is printed: a probe launchd started is a job
/// `launchctl submit` keeps alive, which launchd would start again ten
/// seconds after every exit, so it removes itself, on every way out of
/// `bite daemon probe` (see `LeaveOnDrop`). launchd ends this process as
/// it does, which is why nothing may come after this. A probe a person
/// runs from a shell has that shell for a parent, and asks nothing of
/// launchd. It runs at most once per process, panics on nothing, and every
/// failure in it is ignored: it may run while a panic unwinds.
pub fn leave_launchd() {
    once(&LEFT, || {
        if !crate::login_item::available() || !crate::daemon::started_by_launchd() {
            return;
        }
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        // An override that is refused still leaves the job to remove: the
        // system launchctl is the one launchd submitted it through.
        let launchctl = crate::login_item::launchctl_path()
            .unwrap_or_else(|_| PathBuf::from(crate::login_item::LAUNCHCTL));
        crate::login_item::clear_probe_job(&launchctl);
    });
}

/// `act`, unless `flag` says it already ran in this process.
fn once(flag: &AtomicBool, act: impl FnOnce()) {
    if !flag.swap(true, Ordering::SeqCst) {
        act();
    }
}

/// Runs its action when dropped: `bite daemon probe` holds one around
/// everything it does, so an error return or a panic still removes the
/// probe's launchd job (`LeaveOnDrop::launchd()`), which would otherwise
/// be started again ten seconds later, and again after that.
pub struct LeaveOnDrop(fn());

impl LeaveOnDrop {
    /// The guard that calls `leave_launchd`.
    pub fn launchd() -> Self {
        LeaveOnDrop(leave_launchd)
    }
}

impl Drop for LeaveOnDrop {
    fn drop(&mut self) {
        (self.0)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The worker's verdicts, and what each reads as.
    #[test]
    fn the_verdict_is_read_from_the_workers_words_and_tokens_only() {
        let cases: [(&str, Value); 8] = [
            (
                r#"{"mail_automation": "authorized", "accounts": 2, "asked": true}"#,
                json!({ "granted": true, "mail_automation": "authorized" }),
            ),
            (
                r#"{"mail_automation": "no_accounts", "accounts": 0}"#,
                json!({ "granted": true, "mail_automation": "no_accounts" }),
            ),
            (
                r#"{"mail_automation": "denied_or_empty", "accounts": -1, "reason": "needs_permission", "probe": "mail_automation:-1743", "asked": true}"#,
                json!({
                    "granted": false,
                    "mail_automation": "denied_or_empty",
                    "reason": "needs_permission",
                    "probe": "mail_automation:-1743",
                }),
            ),
            (
                r#"{"mail_automation": "denied_or_empty", "reason": "mail_not_running", "probe": "mail_automation:-600"}"#,
                json!({
                    "granted": false,
                    "mail_automation": "denied_or_empty",
                    "reason": "mail_not_running",
                    "probe": "mail_automation:-600",
                }),
            ),
            // Free text never passes as a token.
            (
                r#"{"mail_automation": "denied_or_empty", "reason": "see /Users/me", "probe": "mail_automation:-1743 /x"}"#,
                json!({ "granted": false, "mail_automation": "denied_or_empty" }),
            ),
            // A word the worker does not write is no grant.
            (
                r#"{"mail_automation": "granted!", "reason": "needs_permission"}"#,
                json!({
                    "granted": false,
                    "mail_automation": "unknown",
                    "reason": "needs_permission",
                }),
            ),
            (
                "",
                json!({ "granted": false, "mail_automation": "unknown" }),
            ),
            (
                "not json\n",
                json!({ "granted": false, "mail_automation": "unknown" }),
            ),
        ];
        for (printed, expected) in cases {
            assert_eq!(
                serde_json::to_value(verdict_from(printed.as_bytes())).unwrap(),
                expected,
                "{printed}"
            );
        }
        // A granted verdict carries no reason, whatever else was printed.
        let v = verdict_from(br#"{"mail_automation": "authorized", "reason": "needs_permission"}"#);
        assert_eq!(v.reason, None);
    }

    /// The mirrors the worker asked for are passed on as five booleans
    /// (Messages: chat.db is readable, nothing asked), beside the Mail
    /// verdict and never in place of it; anything that is not exactly those
    /// five booleans is left out.
    #[test]
    fn the_mirrors_are_passed_on_as_five_booleans_only() {
        let v = verdict_from(
            br#"{"mail_automation": "authorized", "accounts": 1, "asked": true, "mirrors": {"calendar": true, "reminders": false, "contacts": true, "notes": true, "messages": false}}"#,
        );
        assert_eq!(
            serde_json::to_value(&v).unwrap(),
            json!({
                "granted": true,
                "mail_automation": "authorized",
                "mirrors": {
                    "calendar": true,
                    "reminders": false,
                    "contacts": true,
                    "notes": true,
                    "messages": false,
                },
            })
        );
        // A refused Mail keeps its verdict; the mirrors ride along.
        let v = verdict_from(
            br#"{"mail_automation": "denied_or_empty", "reason": "needs_permission", "probe": "mail_automation:-1743", "mirrors": {"calendar": false, "reminders": false, "contacts": false, "notes": false, "messages": true}}"#,
        );
        assert!(!v.granted);
        assert_eq!(v.reason.as_deref(), Some("needs_permission"));
        assert_eq!(
            v.mirrors,
            Some(MirrorGrants {
                calendar: false,
                reminders: false,
                contacts: false,
                notes: false,
                messages: true,
            })
        );
        for mirrors in [
            r#""yes""#,
            r#"[true, true, true, true, true]"#,
            r#"{"calendar": true, "reminders": true}"#,
            r#"{"calendar": true, "reminders": true, "contacts": true}"#,
            r#"{"calendar": true, "reminders": true, "contacts": true, "notes": true}"#,
            r#"{"calendar": true, "reminders": true, "contacts": true, "notes": true, "messages": "true"}"#,
            r#"{"calendar": true, "reminders": true, "contacts": true, "notes": true, "photos": true}"#,
            r#"{"calendar": true, "reminders": true, "contacts": true, "notes": true, "messages": true, "photos": true}"#,
            r#"null"#,
        ] {
            let printed = format!(r#"{{"mail_automation": "authorized", "mirrors": {mirrors}}}"#);
            let v = verdict_from(printed.as_bytes());
            assert_eq!(v.mirrors, None, "{mirrors}");
            assert!(
                serde_json::to_value(&v).unwrap().get("mirrors").is_none(),
                "{mirrors}"
            );
        }
        // Without the ask there is no `mirrors`.
        assert_eq!(
            verdict_from(br#"{"mail_automation": "authorized"}"#).mirrors,
            None
        );
    }

    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("bite-crawl");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("the stand-in");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("runnable");
        path
    }

    /// The worker is given the probe's fixed arguments, and what it prints
    /// is read whole.
    #[test]
    fn the_worker_is_asked_with_fixed_arguments() {
        let dir = tempfile::tempdir().expect("temp dir");
        let crawl = script(
            dir.path(),
            r#"printf '{"mail_automation": "authorized", "args": "%s"}\n' "$*""#,
        );
        let out = ask(&crawl, dir.path(), Duration::from_secs(30)).expect("an answer");
        let printed: Value = serde_json::from_slice(&out).expect("JSON");
        assert_eq!(printed["args"], "--probe-mail --ask");
    }

    /// The worker runs with the directory it is given (the data dir, in
    /// `run`) as its working directory.
    #[test]
    fn the_worker_runs_in_the_given_directory() {
        let bin = tempfile::tempdir().expect("temp dir");
        let cwd = tempfile::tempdir().expect("temp dir");
        let crawl = script(
            bin.path(),
            r#"printf '{"mail_automation": "authorized", "cwd": "%s"}\n' "$(pwd -P)""#,
        );
        let out = ask(&crawl, cwd.path(), Duration::from_secs(30)).expect("an answer");
        let printed: Value = serde_json::from_slice(&out).expect("JSON");
        assert_eq!(
            Path::new(printed["cwd"].as_str().expect("a path")),
            cwd.path().canonicalize().expect("the dir").as_path()
        );
    }

    /// A grandchild the worker left holding its stdout does not hold the
    /// probe: what the worker printed before it exited is read, and the
    /// probe moves on within the grace.
    #[test]
    fn a_pipe_held_past_the_workers_exit_does_not_hold_the_probe() {
        let dir = tempfile::tempdir().expect("temp dir");
        let crawl = script(
            dir.path(),
            r#"sleep 20 &
printf '{"mail_automation": "authorized"}\n'
exit 0"#,
        );
        let started = Instant::now();
        let out = ask(&crawl, dir.path(), Duration::from_secs(30)).expect("an answer");
        assert!(
            started.elapsed() < READ_GRACE + Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(
            verdict_from(&out).granted,
            "{}",
            String::from_utf8_lossy(&out)
        );
    }

    /// The deadline covers the worker asking five times in a row (Mail,
    /// Calendar, Reminders, Contacts and Notes), five minutes each, with
    /// slack.
    #[test]
    fn the_deadline_covers_five_dialogs_in_a_row() {
        assert!(DEADLINE > 5 * Duration::from_secs(5 * 60));
    }

    fn leave_on_drop_count() -> usize {
        LEAVES.load(Ordering::SeqCst)
    }

    static LEAVES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn count_leave() {
        LEAVES.fetch_add(1, Ordering::SeqCst);
    }

    /// The probe's job is left on every way out: an error return through
    /// `?` and a panic both drop the guard, which calls its action.
    #[test]
    fn the_guard_leaves_on_an_error_return_and_on_a_panic() {
        fn probe_that_fails() -> Result<i32, String> {
            let _job = LeaveOnDrop(count_leave);
            Err("stdout is closed".to_string())?;
            Ok(0)
        }
        let before = leave_on_drop_count();
        assert!(probe_that_fails().is_err());
        assert_eq!(leave_on_drop_count(), before + 1);
        let unwound = std::panic::catch_unwind(|| {
            let _job = LeaveOnDrop(count_leave);
            panic!("the verdict could not be built");
        });
        assert!(unwound.is_err());
        assert_eq!(leave_on_drop_count(), before + 2);
    }

    /// Leaving launchd runs once per process, however many ways out reach it.
    #[test]
    fn leaving_runs_once() {
        let flag = AtomicBool::new(false);
        let mut ran = 0;
        once(&flag, || ran += 1);
        once(&flag, || ran += 1);
        assert_eq!(ran, 1);
    }

    /// A dialog nobody answers does not hold the command for good.
    #[test]
    fn a_worker_that_outlasts_the_deadline_is_ended() {
        let dir = tempfile::tempdir().expect("temp dir");
        let crawl = script(dir.path(), "exec sleep 30");
        let started = Instant::now();
        let out = ask(&crawl, dir.path(), Duration::from_millis(300));
        assert!(matches!(out, Err(Unanswered::TimedOut)), "{out:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// int-s3zjz1#ac4: no other source file of bite's names the argument
    /// that lets the worker ask, outside its tests: this module is the one
    /// place a dialog may come from. The word is built from pieces so this
    /// test is not a second place.
    #[test]
    fn only_this_module_lets_the_worker_ask() {
        let ask = ["-", "-ask"].concat();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        for entry in std::fs::read_dir(&src).expect("the sources") {
            let path = entry.expect("an entry").path();
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            seen += 1;
            let text = std::fs::read_to_string(&path).expect("read it");
            let prod = text
                .find("\n#[cfg(test)]")
                .map_or(text.as_str(), |cut| &text[..cut]);
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name == "probe.rs" {
                assert!(prod.contains(&ask), "the probe still asks");
            } else {
                assert!(
                    !prod.contains(&ask),
                    "{name} names `{ask}` outside its tests: only probe.rs may let the worker ask"
                );
            }
        }
        assert!(seen > 10, "the sources were not found: {}", src.display());
    }
}
