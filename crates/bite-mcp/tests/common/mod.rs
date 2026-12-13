//! Shared by the end-to-end tests of the indexer as a login item: a
//! recording stand-in for launchctl, a guard for a process a test starts,
//! and the fake helper. No test asks anything of the real launchd or
//! writes under the real `~/Library/LaunchAgents`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The label the tests expect bite to use, written out here rather than
/// read back from the binary, so a label that changes fails a test.
pub const LABEL: &str = "dev.ktesio.bite.indexer";

/// Where the stand-in appends every call it is given.
pub const LOG: &str = "BITE_FAKE_LAUNCHCTL_LOG";

/// The file whose presence stands for "launchd holds the label".
pub const HELD: &str = "BITE_FAKE_LAUNCHCTL_HELD";

/// Names the one subcommand (`print`, `bootstrap`, `bootout`, `submit`) the stand-in
/// refuses, the way launchctl does; `already-loaded` has `bootstrap`
/// refuse while holding the label, as it does when a second install
/// loses the race.
pub const FAIL: &str = "BITE_FAKE_LAUNCHCTL_FAIL";

/// When set, the account has no desktop session: `print` and `bootout`
/// answer 112 ("Bad request."), as launchctl does then.
pub const NO_SESSION: &str = "BITE_FAKE_LAUNCHCTL_NO_SESSION";

/// Seconds launchd takes to let go of an agent it was asked to. Unset, it
/// has let go by the time `bootout` returns; set, a moment later, as with
/// a daemon that is in the middle of a tick.
pub const RELEASE_S: &str = "BITE_FAKE_LAUNCHCTL_RELEASE_S";

/// The fake helper is a bin of bite-bridge; locate it in the shared target
/// dir (the same lookup as mcp_smoke.rs and daemon.rs), and build it when
/// a targeted run left it out.
pub fn fake_helper_path() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe");
    let dir = exe.parent().expect("test exe dir");
    let candidate = profile_dir_from(dir).join("bite-fake-helper");
    ensure_fake_helper(&candidate);
    assert!(
        candidate.exists(),
        "bite-fake-helper not built at {}",
        candidate.display()
    );
    candidate
}

/// Build the stand-in when it is not there. `cargo test -p bite-mcp
/// --test <name>` builds only this package, and the stand-in is a bin of
/// bite-bridge; only a whole-workspace build puts it in place. Tests that
/// ask at once take turns on cargo's own lock.
pub fn ensure_fake_helper(candidate: &Path) {
    if candidate.exists() {
        return;
    }
    let profile = profile_dir_from(
        std::env::current_exe()
            .expect("test exe")
            .parent()
            .expect("test exe dir"),
    );
    // The profile this test binary was built for, and its target when it
    // has one, so the stand-in lands beside it.
    let mut args = vec![
        "build".to_string(),
        "--manifest-path".to_string(),
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../Cargo.toml")
            .display()
            .to_string(),
        "-p".to_string(),
        "bite-bridge".to_string(),
        "--bin".to_string(),
        "bite-fake-helper".to_string(),
        "--quiet".to_string(),
    ];
    let name = profile
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    match name.as_deref() {
        Some("debug") => {}
        Some("release") => args.push("--release".to_string()),
        Some(other) => args.extend(["--profile".to_string(), other.to_string()]),
        None => {}
    }
    if let (Some(triple), Some(parent)) = (
        profile.parent().and_then(|p| p.file_name()),
        profile.parent().and_then(|p| p.parent()),
    ) {
        if parent.file_name().is_some_and(|n| n == "target") {
            args.extend([
                "--target".to_string(),
                triple.to_string_lossy().into_owned(),
            ]);
        }
    }
    let built = Command::new(env!("CARGO")).args(&args).status();
    assert!(
        built.as_ref().is_ok_and(|status| status.success()),
        "cannot build bite-fake-helper for the tests ({args:?}): {built:?}"
    );
}

/// Install `worker` as the crawl worker in the data dir `data`
/// (`bin/bite-crawl`, runnable) and stamp it as `install-helper` does, with
/// this bite's version, so a daemon's tick takes it for the worker this bite
/// builds and starts no install.
pub fn install_worker(data: &Path, worker: &Path) {
    let bin = data.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let path = bin.join("bite-crawl");
    std::fs::copy(worker, &path).expect("install the stand-in crawl worker");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("make the stand-in runnable");
    stamp_worker(data, env!("CARGO_PKG_VERSION"));
}

/// Stamp the crawl worker in `data` as installed by the bite of `version`.
pub fn stamp_worker(data: &Path, version: &str) {
    let bin = data.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    std::fs::write(
        bin.join("bite-crawl.stamp"),
        format!("{{\"bite_version\":\"{version}\"}}"),
    )
    .expect("stamp the crawl worker");
}

/// Keep `cmd` from ever running a real Swift build: an install it starts
/// finds no toolchain at once (no Swift on PATH but the stock shim, and a
/// developer dir that does not exist, so the shim and `xcrun` fail fast),
/// and no baked helper unless the test names one.
pub fn no_toolchain(cmd: &mut Command) {
    cmd.env("PATH", "/usr/bin:/bin")
        .env("DEVELOPER_DIR", "/nonexistent-bite-test-developer-dir")
        .env_remove("BITE_HELPER_BUILT");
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

const STAND_IN: &str = r#"#!/bin/sh
# A recording stand-in for launchctl. Every call is appended to the log
# file as one line of arguments. `print` answers from the held marker,
# `bootstrap` sets it and `bootout` clears it, as launchd holds,
# registers and forgets a service, and it exits with launchd's own codes:
# `print` 113 and `bootout` 3 for a service that is not held.
# BITE_FAKE_LAUNCHCTL_FAIL names the one subcommand that refuses, as
# launchd does, with a code that is neither answer. `submit` holds a
# one-shot job under its label (the held marker with `.probe`), and
# `remove` lets go of it, 3 when there is none, as launchctl answers.
printf '%s\n' "$*" >> "$BITE_FAKE_LAUNCHCTL_LOG" || exit 70
if [ -n "$BITE_FAKE_LAUNCHCTL_NO_SESSION" ] && { [ "$1" = print ] || [ "$1" = bootout ]; }; then
  echo "Bad request." >&2
  exit 112
fi
if [ "$1" = bootstrap ] && [ "$BITE_FAKE_LAUNCHCTL_FAIL" = already-loaded ]; then
  # Another install registered this very text first: launchd holds it and says so.
  : > "$BITE_FAKE_LAUNCHCTL_HELD"
  echo "Bootstrap failed: 5: Input/output error" >&2
  exit 5
fi
if [ -n "$BITE_FAKE_LAUNCHCTL_FAIL" ] && [ "$1" = "$BITE_FAKE_LAUNCHCTL_FAIL" ]; then
  case "$1" in
    bootstrap) echo "Bootstrap failed: 5: Input/output error" >&2 ;;
    bootout) echo "Boot-out failed: 5: Input/output error" >&2 ;;
    submit) echo "Submitting job failed: 5: Input/output error" >&2 ;;
    *) echo "Could not find service: bad request" >&2 ;;
  esac
  exit 5
fi
case "$1" in
  print)
    [ -e "$BITE_FAKE_LAUNCHCTL_HELD" ] && exit 0
    echo "Could not find service in domain for user" >&2
    exit 113 ;;
  bootstrap) : > "$BITE_FAKE_LAUNCHCTL_HELD"; exit 0 ;;
  bootout)
    [ -e "$BITE_FAKE_LAUNCHCTL_HELD" ] || { echo "Boot-out failed: 3: No such process" >&2; exit 3; }
    # Detached from this script's streams, or the caller would wait for it.
    if [ -n "$BITE_FAKE_LAUNCHCTL_RELEASE_S" ]; then
      ( sleep "$BITE_FAKE_LAUNCHCTL_RELEASE_S"; rm -f "$BITE_FAKE_LAUNCHCTL_HELD" ) </dev/null >/dev/null 2>&1 &
    else
      rm -f "$BITE_FAKE_LAUNCHCTL_HELD"
    fi
    exit 0 ;;
  submit) : > "$BITE_FAKE_LAUNCHCTL_HELD.probe"; exit 0 ;;
  remove)
    [ -e "$BITE_FAKE_LAUNCHCTL_HELD.probe" ] || { echo "Could not find specified service" >&2; exit 3; }
    rm -f "$BITE_FAKE_LAUNCHCTL_HELD.probe"
    exit 0 ;;
esac
echo "unknown subcommand: $1" >&2
exit 64
"#;

/// Write the stand-in into `dir` and return the path a `bite` run is
/// pointed at through `BITE_LAUNCHCTL`.
pub fn stand_in(dir: &Path) -> PathBuf {
    let path = dir.join("launchctl");
    std::fs::write(&path, STAND_IN).expect("write the launchctl stand-in");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("make the stand-in runnable");
    path
}

/// Point `cmd`, a `bite` about to run against `home`, at the stand-in and
/// give it the three files the stand-in keeps there.
pub fn stand_in_env(cmd: &mut Command, launchctl: &Path, home: &Path) {
    cmd.env("BITE_LAUNCHCTL", launchctl)
        .env(LOG, home.join("launchctl.log"))
        .env(HELD, home.join("launchctl-held"))
        .env_remove(FAIL)
        .env_remove(NO_SESSION)
        .env_remove(RELEASE_S);
}

/// A process a test started. It ends when the test lets go of it, however
/// the test ends: a panic must not leave a daemon ticking for good.
pub struct Started(Option<Child>);

impl Started {
    /// Start `cmd` with its output dropped.
    pub fn start(mut cmd: Command) -> Self {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        Started(Some(cmd.spawn().expect("start the process")))
    }

    pub fn id(&self) -> u32 {
        self.0.as_ref().expect("the process was ended").id()
    }

    /// Ask it to stop and wait: gone well within `secs`, or the test
    /// fails and nothing is left behind.
    pub fn stop(mut self, secs: u64) -> std::process::ExitStatus {
        let mut child = self.0.take().expect("the process was ended");
        let pid = child.id() as i32;
        // SAFETY: a plain SIGTERM to a process this test started.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait());
        });
        match rx.recv_timeout(Duration::from_secs(secs)) {
            Ok(waited) => waited.expect("wait for the process"),
            Err(_) => {
                // SAFETY: this test started it; leave nothing behind.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
                panic!("the process did not stop within {secs} s of SIGTERM");
            }
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
