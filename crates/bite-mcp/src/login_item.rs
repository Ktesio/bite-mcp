//! The indexer as a login item: a per-user launchd agent that starts `bite
//! daemon run` at login and is kept alive by launchd, so the index stays
//! current while no client is open and comes back after logout, login and
//! a crash. `bite daemon install` and `bite setup` register it, `bite
//! daemon uninstall` removes it and `bite daemon status` reports it.
//!
//! Nothing is written under `~/Library/LaunchAgents` and nothing is asked
//! of launchd until one of those commands runs. The plist is text from a
//! pure function, so what launchd is given is pinned by a test, and every
//! launchctl call goes through one runner that is handed the path of the
//! binary to run: `/bin/launchctl`, never a lookup on PATH. Only a `bite`
//! that root or this account alone can change is registered, and each of
//! launchd's answers is told from a refusal.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use bite_bridge::BridgeError;
use serde::Serialize;

use crate::daemon::Heartbeat;
use bite_core::BiteError;

/// The agent's label in launchd: reverse-DNS of the product's site, then
/// the product, then the piece. It is what a person reads in
/// `launchctl print`, Activity Monitor and the system log when looking
/// for what is keeping Mail busy.
pub const LABEL: &str = "dev.ktesio.bite.indexer";

/// Where launchctl is. The one absolute path; tests put a stand-in there
/// through `launchctl_path`.
pub const LAUNCHCTL: &str = "/bin/launchctl";

/// How long after its plist was written an installed agent with no live
/// daemon reads as starting rather than not running: `bite setup` runs
/// doctor at once after installing it, and a loaded Mac takes a moment to
/// start the job.
pub const STARTING_MS: u64 = 30_000;

/// Whether this platform has launchd. Known at compile time: the commands
/// report `available: false` elsewhere, instead of looking for a binary
/// that is not there.
pub fn available() -> bool {
    cfg!(target_os = "macos")
}

/// The plist launchd is given: its label, the program it runs and how it
/// is kept running.
///
/// `program` is an absolute path, because launchd starts the job with no
/// shell and a PATH of system folders only. `KeepAlive` brings the daemon
/// back whatever it exited with, so a crash and the exit of a daemon whose
/// bite was replaced both end in launchd starting it again. `RunAtLoad`
/// starts it when the agent is registered and at every login.
/// `ProcessType` `Background` asks launchd for low priority for the job
/// and the crawls it starts: an indexer must never be what makes the Mac
/// feel slow.
pub fn agent_plist(program: &str, label: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{program}</string>\n\
         \t\t<string>daemon</string>\n\
         \t\t<string>run</string>\n\
         \t</array>\n\
         \t<key>KeepAlive</key>\n\
         \t<true/>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>ProcessType</key>\n\
         \t<string>Background</string>\n\
         </dict>\n\
         </plist>\n",
        label = xml(label),
        program = xml(program),
    )
}

/// `text` as content of a plist string: an ampersand or a bracket in a
/// path would otherwise be read as markup.
fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Where launchd reads the agent of `label` for the account whose home
/// folder is `home`: it loads every plist there at login.
pub fn plist_path(home: &Path, label: &str) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{label}.plist"))
}

/// The home folder of the account bite runs for, or None when it cannot
/// be told. Not defaulted to a shared folder: a plist anyone could plant
/// there must not read as a registered agent.
pub fn home_dir() -> Option<PathBuf> {
    dirs::home_dir().filter(|home| home.is_absolute())
}

/// The agent's plist, where this account's launchd looks for it.
pub fn agent_plist_path() -> Option<PathBuf> {
    home_dir().map(|home| plist_path(&home, LABEL))
}

/// May the crawls be left to the daemon? Read, never asked of launchd.
/// Only while the indexer is on duty (see `on_duty`), so an MCP server can
/// ask on every Mail search.
/// How long ago the daemon may have ticked and still count as on duty. A
/// daemon whose pid is up but that has not ticked for a quarter of an
/// hour is wedged (a hung ingest, a fold that never ends); leaving the
/// crawls to it would leave the index stale with nobody saying so.
pub const ON_DUTY_TICK_MS: u64 = 15 * 60_000;

/// May the crawls be left to the daemon? Read, never asked of launchd.
/// Only while the indexer is on duty (see `on_duty`), so an MCP server can
/// ask on every Mail search.
pub fn agent_on_duty() -> bool {
    // Nowhere without launchd, and nothing is read, and no process is
    // asked of, until the plist says an agent is registered at all.
    if !available() || !agent_plist_path().is_some_and(|plist| plist.is_file()) {
        return false;
    }
    let status = agent_status();
    let answering = status.alive && status.tick_age_ms.is_some_and(|age| age <= ON_DUTY_TICK_MS);
    on_duty(status.installed, answering, status.state == State::Starting)
}

/// Is the indexer on duty, so that this process may leave the crawls to
/// it? It is when an agent is registered and its daemon is alive, or was
/// registered a moment ago and may be starting. A registered agent whose
/// daemon never came up, or that launchd let go of by hand, is not: then
/// the lazy spawn is back, as with no agent at all, because otherwise
/// nothing would start a crawl and the index would go stale with nobody
/// saying so. A daemon that is not there cannot be raced. Pure.
pub fn on_duty(installed: bool, alive: bool, starting: bool) -> bool {
    installed && (alive || starting)
}

/// The `bite` the agent runs: this one, by the path it was started from.
/// Symlinks are left as they are on purpose. A package manager's
/// `bin/bite` is one, and it points at the new version after an upgrade,
/// where the folder the old version lived in is gone. What matters to
/// launchd is that the path is absolute.
pub fn program_path() -> Result<PathBuf, BiteError> {
    let exe = std::env::current_exe().map_err(|e| {
        refusal(
            "daemon_program_unknown",
            format!("cannot find the path of this bite: {e}"),
            "run `bite daemon install` again; if it keeps failing, `bite doctor` says more",
        )
    })?;
    plist_program(&exe)
        .map(Path::to_path_buf)
        .map_err(|reason| {
            refusal(
                "daemon_program_unusable",
                reason,
                "start bite by a path a plist can name, then run `bite daemon install` again",
            )
        })
}

/// `exe` when launchd can start it as it is and the plist can say it: an
/// absolute path, and text a plist string may hold. A path that is not
/// UTF-8, or holds a control character, would be written as something
/// else or make launchd reject the file, and `install` would still say it
/// had registered the agent.
fn plist_program(exe: &Path) -> Result<&Path, String> {
    if !exe.is_absolute() {
        return Err(format!(
            "this bite was started by a relative path ({}), which launchd cannot start: run it by its absolute path to install the indexer",
            exe.display()
        ));
    }
    let text = exe.to_str().ok_or_else(|| {
        format!(
            "the path of this bite is not text macOS can name in a plist ({}): install it under a path that is",
            exe.display()
        )
    })?;
    // A carriage return is refused too: a plist reader normalizes it to
    // a line feed, so the path it reads back would be another one.
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
    {
        return Err(format!(
            "the path of this bite holds a control character ({}): install it under a path that does not",
            exe.display()
        ));
    }
    Ok(exe)
}

/// Is `program` a file only root or this account can change? A login item
/// runs at every login, whatever else is going on, so the `bite` it names
/// must not live where another account could replace it and have
/// something else run as this account. The rules are the ones the
/// toolchain lookup holds `swiftc` to: every folder on the way, and the
/// file itself, is root's or this account's and is not writable by group
/// or others. A symlink is followed, and where it leads is held to the
/// same rules, so a package manager's `bin/bite` is fine.
pub fn trusted_program(program: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let account = euid();
    trusted_as_written(program, account)?;
    let folder = program
        .parent()
        .ok_or_else(|| "it has no folder".to_string())?;
    let real_folder =
        std::fs::canonicalize(folder).map_err(|e| format!("its folder cannot be found ({e})"))?;
    owned_folder(&real_folder)?;
    crate::toolchain::trust_chain(&real_folder, Some(account))?;
    let real = std::fs::canonicalize(program).map_err(|e| format!("it cannot be found ({e})"))?;
    let meta = std::fs::metadata(&real).map_err(|e| format!("it cannot be read ({e})"))?;
    crate::toolchain::trust_file(false, meta.is_file(), meta.mode() & 0o777)?;
    trusted_owner(meta.mode(), meta.uid(), account)?;
    let target = real
        .parent()
        .ok_or_else(|| "it has no folder".to_string())?;
    crate::toolchain::trust_chain(target, Some(account))
}

/// `MNT_IGNORE_OWNERSHIP` from macOS's `sys/mount.h`, said here rather
/// than taken from `libc` at the call, so that the rule reads on every
/// platform; a test ties it to `libc`'s where `libc` has it.
#[cfg(target_os = "macos")]
const MNT_IGNORE_OWNERSHIP: u32 = 0x0020_0000;

/// Pure: do these `statfs` flags say the volume ignores ownership?
#[cfg(target_os = "macos")]
fn ignores_ownership(flags: u32) -> bool {
    flags & MNT_IGNORE_OWNERSHIP != 0
}

/// Whether the volume `folder` is on ignores ownership, with where it is
/// mounted for the message. None when the volume cannot be asked: which
/// is everywhere but macOS, where `statfs` has neither the flag nor the
/// mount point name, and where no login item is registered anyway.
fn volume_ignores_ownership(folder: &Path) -> Option<(bool, String)> {
    #[cfg(target_os = "macos")]
    let answer = volume_ignores_ownership_on_macos(folder);
    #[cfg(not(target_os = "macos"))]
    let answer = {
        let _ = folder;
        None
    };
    answer
}

#[cfg(target_os = "macos")]
fn volume_ignores_ownership_on_macos(folder: &Path) -> Option<(bool, String)> {
    // SAFETY: `statfs` only reads, into a buffer the size of its own
    // type, from a path built by this process; the mount point name in
    // the buffer is NUL-terminated by the kernel.
    unsafe {
        let path = std::ffi::CString::new(folder.as_os_str().as_encoded_bytes()).ok()?;
        let mut buf: libc::statfs = std::mem::zeroed();
        if libc::statfs(path.as_ptr(), &mut buf) != 0 {
            return None;
        }
        let mounted_on = std::ffi::CStr::from_ptr(buf.f_mntonname.as_ptr())
            .to_string_lossy()
            .into_owned();
        Some((ignores_ownership(buf.f_flags), mounted_on))
    }
}

/// A folder on a volume that ignores ownership (the default for external
/// and network disks) is refused for a login item: every file there
/// counts as the caller's own, so "root's or this account's, and not
/// writable by others" would say nothing.
fn owned_folder(folder: &Path) -> Result<(), String> {
    match volume_ignores_ownership(folder) {
        Some((true, mounted_on)) => Err(format!(
            "it is on the volume {mounted_on}, which ignores ownership, so every file there counts as anyone's \
             (turn \"Ignore ownership on this volume\" off for it in the Finder, or install bite on the startup disk)"
        )),
        _ => Ok(()),
    }
}

/// Every folder that holds a component of `path` as it is written. The
/// canonical chain alone is not enough: a symlinked folder on the way is
/// an entry in the folder it was written in, and whoever can write that
/// folder can point it somewhere else before the next login. Each folder
/// on the way is resolved, since a symlink is held by the real folder it
/// leads to, and held to the same rule. A path with `.` or `..` in it is
/// refused: it need not be written that way.
fn trusted_as_written(path: &Path, euid: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if path.components().any(|c| {
        !matches!(
            c,
            std::path::Component::RootDir | std::path::Component::Normal(_)
        )
    }) {
        return Err(
            "its path is not written plainly (it holds `.` or `..`, or is relative)".into(),
        );
    }
    for folder in path.ancestors().skip(1) {
        let real = std::fs::canonicalize(folder)
            .map_err(|e| format!("its folder {} cannot be found ({e})", folder.display()))?;
        let meta = std::fs::metadata(&real)
            .map_err(|e| format!("its folder {} cannot be read ({e})", real.display()))?;
        crate::toolchain::trust_dir(meta.mode() & 0o777, meta.uid(), Some(euid))
            .map_err(|reason| format!("{reason} ({} on the way to it)", folder.display()))?;
    }
    Ok(())
}

/// The file itself: not writable by group or others, root's or this
/// account's, and not setuid or setgid (launchd would run it that way at
/// every login).
fn trusted_owner(mode: u32, owner: u32, euid: u32) -> Result<(), String> {
    if mode & 0o7000 != 0 {
        return Err("it is setuid or setgid".into());
    }
    if mode & 0o022 != 0 {
        return Err("it is writable by group or others".into());
    }
    if owner != 0 && owner != euid {
        return Err(format!(
            "it is owned by uid {owner} (neither root nor this account)"
        ));
    }
    Ok(())
}

/// This process's effective user id, the account launchd's domain is
/// named for.
pub fn euid() -> u32 {
    // SAFETY: `geteuid` only reads the process's effective user id.
    unsafe { libc::geteuid() }
}

/// Make sure `~/Library/LaunchAgents` is there, with the modes macOS
/// gives it: `Library` 0700 and `LaunchAgents` 0755. Said outright,
/// because `create_dir_all` gives whatever the umask allows, and a
/// `LaunchAgents` that group or others can write lets any local account
/// register an agent for this one.
fn ensure_launch_agents_dir(home: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let library = home.join("Library");
    if !library.exists() {
        std::fs::DirBuilder::new().mode(0o700).create(&library)?;
    }
    let agents = library.join("LaunchAgents");
    if !agents.exists() {
        std::fs::DirBuilder::new()
            .mode(0o755)
            .create(&agents)
            .and_then(|()| {
                // Said again: the umask may have taken bits from the mode
                // given above, and launchd must be able to walk in.
                std::fs::set_permissions(&agents, std::fs::Permissions::from_mode(0o755))
            })?;
    }
    Ok(())
}

/// Root registering the agent for another account (`sudo bite daemon
/// install`: macOS's sudo keeps HOME) would write a root-owned plist into
/// that account's folder and ask root's launchd domain for it. Refused
/// before anything is written, as the daemon's lock refuses root over
/// another account's data dir.
pub(crate) fn refuse_root_for_another_account(what: &str) -> Result<(), BiteError> {
    use std::os::unix::fs::MetadataExt;
    let euid = euid();
    let home = home_dir();
    let owner = home
        .as_ref()
        .and_then(|home| std::fs::symlink_metadata(home).ok())
        .map(|meta| meta.uid());
    if root_over_another_account(euid, owner) {
        return Err(refusal(
            "daemon_not_this_account",
            format!(
                "{what} as root would write the login item into {} as root and register it in root's launchd domain",
                home.map(|home| home.display().to_string()).unwrap_or_else(|| "?".into())
            ),
            "run it as the account that logs in, not with sudo",
        ));
    }
    Ok(())
}

/// Pure: root, in a home folder that is not root's.
fn root_over_another_account(euid: u32, home_owner: Option<u32>) -> bool {
    euid == 0 && home_owner.is_some_and(|owner| owner != 0)
}

/// An error that says what was refused and how to get it.
fn refusal(code: &str, message: impl Into<String>, fix: impl Into<String>) -> BiteError {
    let mut err = BridgeError::new(code, message);
    err.fix = Some(fix.into());
    BiteError(err)
}

/// Where launchctl is: the one absolute path, or `BITE_LAUNCHCTL` when it
/// is one too and the file is there. A bare name is refused: nothing here
/// is ever looked up on PATH, so a `launchctl` planted in a writable PATH
/// entry cannot take the call.
pub fn launchctl_path() -> Result<PathBuf, BiteError> {
    let Some(set) = std::env::var_os("BITE_LAUNCHCTL") else {
        return Ok(Path::new(LAUNCHCTL).to_path_buf());
    };
    let path = PathBuf::from(&set);
    if !path.is_absolute() {
        return Err(refusal(
            "launchctl_override_refused",
            format!(
                "BITE_LAUNCHCTL must be an absolute path, not {:?}: launchctl is never looked up on PATH",
                set.to_string_lossy()
            ),
            "unset BITE_LAUNCHCTL, or point it at a launchctl by its absolute path",
        ));
    }
    if !path.is_file() {
        return Err(refusal(
            "launchctl_override_refused",
            format!(
                "BITE_LAUNCHCTL points to a missing file: {:?}",
                set.to_string_lossy()
            ),
            "unset BITE_LAUNCHCTL, or point it at a launchctl that is there",
        ));
    }
    Ok(path)
}

/// The launchd domain of the account `uid` is logged in as: its `gui`
/// session, where a user's agents live and come back at login.
pub fn domain(uid: u32) -> String {
    format!("gui/{uid}")
}

/// The service `print` and `bootout` name: the domain and the label.
fn service(uid: u32) -> String {
    format!("{}/{}", domain(uid), LABEL)
}

/// What launchctl exits with when `print` is asked about a service
/// launchd does not hold ("Could not find service").
const PRINT_NOT_HELD: i32 = 113;

/// What it exits with when `bootout` is asked for one ("Boot-out failed:
/// 3: No such process").
const BOOTOUT_NOT_HELD: i32 = 3;

/// What `print` exits with when the account has no desktop session on
/// this Mac ("Bad request."): an SSH login, or an account not logged in
/// at the screen.
const PRINT_NO_DESKTOP_SESSION: i32 = 112;

/// How long launchd may take to let go of an agent it was asked to: its
/// ExitTimeOut, and a little.
const RELEASE_WAIT_MS: u64 = 25_000;
const RELEASE_STEP_MS: u64 = 100;

/// How far ahead of now a plist's time may be and still count as written
/// then. Further ahead, the clock has stepped back or the file came from
/// another machine, and its time says nothing about when the agent was
/// registered.
const FUTURE_TOLERANCE_MS: u64 = 5_000;

/// One launchctl call, by absolute path. `Err` only when launchctl could
/// not be run at all.
fn run_launchctl(launchctl: &Path, verb: &str, args: &[&str]) -> Result<Output, BiteError> {
    Command::new(launchctl).args(args).output().map_err(|e| {
        refusal(
            "launchctl_unavailable",
            format!(
                "cannot run {} to {verb} the indexer: {e}",
                launchctl.display()
            ),
            "`bite daemon install` and `bite daemon uninstall` need macOS's launchd",
        )
    })
}

/// launchctl ran and refused in a way that is neither answer. Said in its
/// own words, from stderr, or from stdout when stderr is empty.
fn launchctl_refused(uid: u32, what: &str, output: &Output) -> BiteError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let said = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    refusal(
        "launchctl_refused",
        format!("launchctl could not {what}: {said}"),
        format!("`launchctl print {}` says what launchd holds", service(uid)),
    )
}

/// Does launchd hold the label? Only "Could not find service" says no.
/// Any other refusal is no answer, and is reported as one.
fn held(launchctl: &Path, uid: u32) -> Result<bool, BiteError> {
    let out = run_launchctl(launchctl, "look for", &["print", &service(uid)])?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(PRINT_NOT_HELD) => Ok(false),
        Some(PRINT_NO_DESKTOP_SESSION) => Err(refusal(
            "daemon_no_desktop_session",
            format!(
                "this account (uid {uid}) has no desktop session on this Mac, and a login item belongs to one that is logged in at the screen"
            ),
            "run it from a terminal in that account's desktop session, not over SSH or from a system context",
        )),
        _ => Err(launchctl_refused(
            uid,
            "say whether it holds the indexer (launchctl print)",
            &out,
        )),
    }
}

/// `bootout` returns when launchd has been asked, not always when it has
/// let go: a daemon in the middle of a tick takes a moment to exit. Waited
/// for, so that a registration which follows is not refused as already
/// loaded.
fn wait_released(launchctl: &Path, uid: u32) -> Result<(), BiteError> {
    let deadline = Instant::now() + Duration::from_millis(RELEASE_WAIT_MS);
    loop {
        if !held(launchctl, uid)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(refusal(
                "launchctl_refused",
                format!(
                    "launchd did not let go of the indexer within {} s of being asked: nothing was written, and the indexer stays stopped until this is run again",
                    RELEASE_WAIT_MS / 1000
                ),
                format!(
                    "`launchctl print {}` says whether it still does; run `bite daemon install` again once it does not",
                    service(uid)
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(RELEASE_STEP_MS));
    }
}

/// Register the plist with launchd, which also starts it (RunAtLoad).
/// Register the plist with launchd, which also starts it (RunAtLoad).
/// Another `bite daemon install` running at the same moment may have
/// registered this very text first: launchd then refuses with "already
/// loaded", which is no failure while launchd holds the label and the
/// plist on disk is this text.
fn register(launchctl: &Path, uid: u32, plist: &Path, text: &[u8]) -> Result<(), BiteError> {
    let path = plist.display().to_string();
    let out = run_launchctl(launchctl, "register", &["bootstrap", &domain(uid), &path])?;
    if out.status.success() {
        return Ok(());
    }
    let refused = launchctl_refused(uid, "register the indexer (launchctl bootstrap)", &out);
    let registered_already =
        held(launchctl, uid).unwrap_or(false) && std::fs::read(plist).ok().as_deref() == Some(text);
    if registered_already {
        Ok(())
    } else {
        Err(refused)
    }
}

/// Stop the agent and forget the label. `Ok(true)`: launchd held it and
/// let go. `Ok(false)`: it held nothing under the label. `Err`: it refused
/// for another reason, or could not be run.
fn bootout(launchctl: &Path, uid: u32) -> Result<bool, BiteError> {
    let out = run_launchctl(launchctl, "stop", &["bootout", &service(uid)])?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(BOOTOUT_NOT_HELD) => Ok(false),
        // Nothing can be held in a session that does not exist, as over
        // SSH to an account that is not at the screen.
        Some(PRINT_NO_DESKTOP_SESSION) => Ok(false),
        _ => Err(launchctl_refused(
            uid,
            "let go of the indexer (launchctl bootout)",
            &out,
        )),
    }
}

/// Is the folder the plist goes into, and every folder on the way to it,
/// this account's alone to write? Created with the right modes or not, a
/// `LaunchAgents` that group or others can write lets any local account
/// replace the plist before launchd reads it, at this registration and at
/// every login.
fn trusted_folder(plist: &Path) -> Result<(), BiteError> {
    let folder = plist.parent().ok_or_else(|| {
        refusal(
            "daemon_plist_unwritable",
            "the plist has no folder",
            "report this: the plist's path has no folder",
        )
    })?;
    let real = std::fs::canonicalize(folder).map_err(|e| {
        refusal(
            "daemon_plist_unwritable",
            format!("cannot find {}: {e}", folder.display()),
            "make `~/Library/LaunchAgents`, then run `bite daemon install` again",
        )
    })?;
    owned_folder(&real).map_err(|reason| {
        refusal(
            "daemon_untrusted_folder",
            format!(
                "refusing to write the indexer's login item into {folder}: {reason}",
                folder = real.display()
            ),
            "keep your home folder on a volume that does not ignore ownership",
        )
    })?;
    trusted_as_written(folder, euid()).map_err(|reason| {
        refusal(
            "daemon_untrusted_folder",
            format!(
                "refusing to write the indexer's login item into {folder}: {reason}",
                folder = folder.display()
            ),
            "make every folder on the way to `~/Library/LaunchAgents` yours alone to write, then run `bite daemon install` again",
        )
    })?;
    crate::toolchain::trust_chain(&real, Some(euid())).map_err(|reason| {
        refusal(
            "daemon_untrusted_folder",
            format!(
                "refusing to write the indexer's login item into {folder}: {reason}",
                folder = real.display()
            ),
            "make it yours alone to write (`chmod 700 ~/Library; chmod 755 ~/Library/LaunchAgents`), then run `bite daemon install` again",
        )
    })
}

/// The home folder of the account whose login item is being changed.
/// Refused when it is not known or not absolute: a relative HOME would
/// get a plist relative to wherever bite was started, and launchd reads a
/// relative path from the root.
fn account_home(what: &str) -> Result<PathBuf, BiteError> {
    match home_dir() {
        Some(home) => Ok(home),
        None => Err(refusal(
            "daemon_no_home",
            format!(
                "{what} cannot tell whose login item to change: HOME is {:?}, and launchd needs a path under the account's home folder",
                std::env::var("HOME").unwrap_or_default()
            ),
            "run it as the account does, with HOME set to that account's home folder",
        )),
    }
}

/// How old the plist is, from its time and now. None with no time, and
/// for one further ahead of now than a clock's step: a plist from the
/// future says nothing about when the agent was registered, and must not
/// keep it reading as starting for as long as the clock is behind. Pure.
pub fn plist_age_ms(now_ms: u64, written_ms: Option<u64>) -> Option<u64> {
    let written = written_ms?;
    (now_ms + FUTURE_TOLERANCE_MS >= written).then(|| now_ms.saturating_sub(written))
}

/// Date the plist to now. The window in which a registered agent with no
/// daemon yet reads as starting counts from the registration, and one
/// that wrote nothing (launchd had let go of the agent) would otherwise
/// count from whenever the file was written, and read as not running at
/// once. Best effort: the time is no reason to fail a registration that
/// took.
fn mark_registered(plist: &Path) {
    let dated = std::fs::OpenOptions::new()
        .write(true)
        .open(plist)
        .and_then(|file| file.set_modified(std::time::SystemTime::now()));
    if let Err(e) = dated {
        eprintln!(
            "bite daemon: cannot date the plist {}: {e}; the agent will read as not running, not starting, until a tick is seen",
            plist.display()
        );
    }
}

/// What `bite daemon install` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallReport {
    pub installed: bool,
    /// The plist was written: it was absent or said something else.
    pub changed: bool,
    /// launchd was asked to register the agent.
    pub bootstrapped: bool,
    pub label: &'static str,
    pub plist: String,
    /// Said after the report, for a person: not part of the JSON.
    #[serde(skip_serializing)]
    pub note: Option<String>,
}

/// What a person should know about the `bite` that was registered: a
/// build-tree binary is replaced by every `cargo build` (the daemon then
/// steps aside, and launchd starts the new one) and removed by
/// `cargo clean`. Said, not refused: a developer may want the indexer on
/// a build.
pub fn build_tree_note(program: &Path) -> Option<String> {
    let tree = crate::doctor::detect_dev_target_at(program)?;
    Some(format!(
        "note: this bite is a build-tree binary, so the indexer runs it only for as long as the tree stands: every `cargo build` here restarts the indexer, and `cargo clean` leaves it with nothing to run. To keep it, install bite outside {}",
        tree.root
    ))
}

/// What `bite daemon uninstall` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UninstallReport {
    pub installed: bool,
    /// The plist was there and is gone.
    pub removed: bool,
    /// launchd held the agent and let go of it.
    pub booted_out: bool,
}

/// What `install` does about what it found. Pure, so the rule behind "a
/// second run changes no file and makes no bootstrap call" is a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPlan {
    /// The plist is this text and launchd holds the label: nothing to
    /// write and nothing to ask.
    Leave,
    /// The plist is this text but launchd let go of it (a `bootout` by
    /// hand): register it, and write nothing.
    Bootstrap,
    /// The plist is absent or says something else, for another `bite`:
    /// write it, then register it again.
    Rewrite,
}

pub fn install_plan(existing: Option<&[u8]>, text: &[u8], held: bool) -> InstallPlan {
    match existing {
        Some(on_disk) if on_disk == text => {
            if held {
                InstallPlan::Leave
            } else {
                InstallPlan::Bootstrap
            }
        }
        _ => InstallPlan::Rewrite,
    }
}

/// `bite daemon install` for the account whose home is `home`, running
/// `program` through the launchctl at `launchctl`.
pub fn install_with(
    launchctl: &Path,
    home: &Path,
    program: &Path,
    uid: u32,
) -> Result<InstallReport, BiteError> {
    // First, before launchd is asked anything: what gets registered has to
    // be this account's own `bite`, or root's.
    trusted_program(program).map_err(|reason| {
        refusal(
            "daemon_untrusted_program",
            format!("refusing to register {program} as a login item: {reason}", program = program.display()),
            "install bite where only you or root can write, for example ~/.cargo/bin or a package manager's prefix, then run `bite daemon install` again",
        )
    })?;
    let text = agent_plist(&program.display().to_string(), LABEL);
    let plist = plist_path(home, LABEL);
    // The folder too, before launchd is asked anything: in every plan the
    // plist is read from it, and a refused registration must not first
    // have stopped an indexer that was running.
    ensure_launch_agents_dir(home).map_err(|e| {
        refusal(
            "daemon_plist_unwritable",
            format!("cannot create {}: {e}", plist.display()),
            "make `~/Library` yours and not writable by others, then run `bite daemon install` again",
        )
    })?;
    trusted_folder(&plist)?;
    let existing = std::fs::read(&plist).ok();
    let held = held(launchctl, uid)?;
    let report = |changed, bootstrapped| InstallReport {
        installed: true,
        changed,
        bootstrapped,
        label: LABEL,
        plist: plist.display().to_string(),
        note: build_tree_note(program),
    };
    match install_plan(existing.as_deref(), text.as_bytes(), held) {
        InstallPlan::Leave => Ok(report(false, false)),
        InstallPlan::Bootstrap => {
            register(launchctl, uid, &plist, text.as_bytes())?;
            mark_registered(&plist);
            Ok(report(false, true))
        }
        InstallPlan::Rewrite => {
            // launchd keeps the job it loaded from the old text until it
            // is let go of, and is let go of before the file changes. A
            // refusal then changes nothing: the next run finds the old
            // text, and rewrites again. Written first, a refusal would
            // leave the new text under a job launchd still runs the old
            // way, and a later run would find nothing left to do.
            if held {
                bootout(launchctl, uid)?;
                wait_released(launchctl, uid)?;
            }
            // The file: it is what launchd reads at every login, and a
            // registration that did not take is healed by running this
            // again, which finds the text in place and only bootstraps.
            bite_core::fsops::write_private(&plist, text.as_bytes()).map_err(|e| {
                refusal(
                    "daemon_plist_unwritable",
                    format!("cannot write {}: {e}", plist.display()),
                    "check that the folder is yours and the disk is not full, then run `bite daemon install` again",
                )
            })?;
            register(launchctl, uid, &plist, text.as_bytes())?;
            Ok(report(true, true))
        }
    }
}

/// `bite daemon uninstall` for the account whose home is `home`, through
/// the launchctl at `launchctl`.
pub fn uninstall_with(
    launchctl: &Path,
    home: &Path,
    uid: u32,
) -> Result<UninstallReport, BiteError> {
    // Always, whatever `print` would say: one call, and a job launchd
    // holds under this label is stopped. Then the file, so nothing
    // registers it at the next login, whatever launchd answered: an
    // agent launchd would not let go of keeps coming back, and that is
    // reported as the failure it is rather than left under a "removed".
    let booted_out = bootout(launchctl, uid);
    let removed = match std::fs::remove_file(plist_path(home, LABEL)) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(refusal(
                "daemon_plist_unremovable",
                format!("cannot remove the indexer's plist: {e}"),
                "remove `~/Library/LaunchAgents/dev.ktesio.bite.indexer.plist` by hand, so nothing registers the indexer at the next login",
            ))
        }
    };
    match booted_out {
        Ok(booted_out) => Ok(UninstallReport {
            installed: false,
            removed,
            booted_out,
        }),
        Err(mut refusal) => {
            refusal.0.message = format!(
                "the indexer's plist is {}, but {}",
                if removed { "removed" } else { "already gone" },
                refusal.0.message
            );
            refusal.0.fix = Some(format!(
                "`launchctl bootout {}` by hand ends what launchd still holds",
                service(uid)
            ));
            Err(refusal)
        }
    }
}

/// What only an explicit command can do, where there is no launchd.
fn unavailable(what: &str) -> BiteError {
    let mut err = BridgeError::new(
        "daemon_unavailable",
        format!("{what} needs launchd, which is macOS only"),
    );
    err.fix = Some(
        "elsewhere `bite daemon run` can run under another supervisor that restarts it".to_string(),
    );
    BiteError(err)
}

/// `bite daemon install`: register the indexer for this account, running
/// the `bite` that was started.
pub fn install() -> Result<InstallReport, BiteError> {
    if !available() {
        return Err(unavailable("bite daemon install"));
    }
    refuse_root_for_another_account("bite daemon install")?;
    let home = account_home("bite daemon install")?;
    let launchctl = launchctl_path()?;
    let program = program_path()?;
    let mut report = install_with(&launchctl, &home, &program, euid())?;
    if let Some(warning) = home_warning(&home) {
        report.note = Some(match report.note.take() {
            Some(note) => format!("{note}\n{warning}"),
            None => warning,
        });
    }
    Ok(report)
}

/// The directory service's home folder for this account, which is the one
/// launchd reads login items from. None when it cannot be told.
fn directory_home() -> Option<PathBuf> {
    // SAFETY: `getpwuid_r` only reads, into a buffer of this process's
    // and a struct it zeroes first, and writes a pointer to that struct
    // into `result`; `pw_dir` is NUL-terminated by the C library.
    unsafe {
        let mut pwd: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0 as libc::c_char; 16 * 1024];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `getuid` only reads.
        let rc = libc::getpwuid_r(
            libc::getuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        );
        if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        Some(PathBuf::from(
            std::ffi::CStr::from_ptr(pwd.pw_dir)
                .to_string_lossy()
                .into_owned(),
        ))
    }
}

/// HOME pointing somewhere else than the account's home folder: launchd
/// would read a different `Library/LaunchAgents` at the next login, and
/// the registration would quietly stop coming back.
fn home_warning(home: &Path) -> Option<String> {
    let registered_from = std::fs::canonicalize(home).ok()?;
    let account_home = std::fs::canonicalize(directory_home()?).ok()?;
    (registered_from != account_home).then(|| {
        format!(
            "note: HOME is {}, but this account's home folder is {}: launchd reads login items from {}/Library/LaunchAgents, so this one does not come back after logout. Run it with HOME set to the account's home folder",
            home.display(),
            account_home.display(),
            account_home.display()
        )
    })
}

/// `bite daemon uninstall`: stop the indexer and forget it.
pub fn uninstall() -> Result<UninstallReport, BiteError> {
    if !available() {
        return Err(unavailable("bite daemon uninstall"));
    }
    refuse_root_for_another_account("bite daemon uninstall")?;
    let home = account_home("bite daemon uninstall")?;
    let launchctl = launchctl_path()?;
    uninstall_with(&launchctl, &home, euid())
}

/// The label of the one-shot job `bite doctor --fix` has launchd run:
/// the indexer's, and `.probe`. It reads as bite's in `launchctl list`,
/// beside the agent it asks for.
pub fn probe_label() -> String {
    format!("{LABEL}.probe")
}

/// What `run_probe_as_indexer` asked of launchd.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProbeRun {
    /// The label the probe runs under.
    pub label: String,
    /// launchd held a probe job from an earlier run, and let go of it.
    pub replaced: bool,
}

/// Have launchd run `<program> daemon probe` as a job of its own, so the
/// Mail dialog it may raise is answered for the program launchd runs, the
/// identity the indexer's crawls have, and not for the terminal `bite
/// doctor --fix` was typed into (dec-83tkc1).
///
/// `launchctl submit` rather than a second plist: a plist would be written
/// under `~/Library/LaunchAgents`, registered, and removed again for one
/// run, and a crash between those steps leaves a login item behind.
/// `submit` takes no file. It is deprecated but still there; a macOS that
/// drops it refuses the call, which comes back as a `launchctl_refused`
/// error in launchd's words, with the Settings pane already opened. A
/// submitted job is kept alive (launchd starts it again ten seconds after
/// every exit, measured on macOS 27), so `bite daemon probe` removes its
/// own job when launchd started it, and a leftover one is removed here
/// first: `submit` keeps the job it already holds under a label, and
/// would not run this program.
///
/// The arguments are fixed: the label, `--`, the program and `daemon
/// probe`; no shell and no text from anywhere else. `program` is held to
/// the rules `bite daemon install` holds it to, since launchd runs it as
/// this account.
pub fn run_probe_as_indexer(
    launchctl: &Path,
    uid: u32,
    program: &Path,
) -> Result<ProbeRun, BiteError> {
    trusted_program(program).map_err(|reason| {
        refusal(
            "daemon_untrusted_program",
            format!(
                "refusing to have launchd run {program} for the probe: {reason}",
                program = program.display()
            ),
            "install bite where only you or root can write, run `bite daemon install`, then `bite doctor --fix` again",
        )
    })?;
    let program = plist_program(program)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(|| {
            refusal(
                "daemon_program_unusable",
                format!(
                    "launchd cannot be handed the path of this bite ({})",
                    program.display()
                ),
                "start bite by an absolute path that is plain text, then run `bite doctor --fix` again",
            )
        })?;
    let label = probe_label();
    // A leftover probe: "Could not find service" (3) is the usual answer,
    // and any other is no reason not to try the submit, which says more.
    let replaced = run_launchctl(launchctl, "clear the last probe of", &["remove", &label])?
        .status
        .success();
    let out = run_launchctl(
        launchctl,
        "run the probe as",
        &["submit", "-l", &label, "--", program, "daemon", "probe"],
    )?;
    if !out.status.success() {
        let mut refused =
            launchctl_refused(uid, "run the probe as the indexer (launchctl submit)", &out);
        refused.0.fix = Some(format!(
            "nothing asked for Mail: `launchctl print {}/{label}` says what launchd holds; then run `bite doctor --fix` again",
            domain(uid)
        ));
        return Err(refused);
    }
    Ok(ProbeRun { label, replaced })
}

/// Remove the probe's one-shot job: what `bite daemon probe` does last
/// when launchd started it, or launchd would run it again every ten
/// seconds. launchd ends the process that asks, so nothing may follow
/// this call. Best effort: a job that is already gone is what was asked.
pub fn clear_probe_job(launchctl: &Path) {
    let _ = run_launchctl(launchctl, "clear the probe of", &["remove", &probe_label()]);
}

/// How the indexer is, in the one word `bite doctor` and `bite daemon
/// status` show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No launchd on this platform.
    Unavailable,
    /// No agent is registered.
    NotInstalled,
    /// Registered, with no daemon yet and no reason to worry.
    Starting,
    /// Registered, and its daemon is alive.
    Running,
    /// Registered, and no daemon is alive: launchd could not start it, or
    /// it keeps failing.
    NotRunning,
}

/// What `bite daemon status` prints, and `indexer` in `bite doctor`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgentStatus {
    pub available: bool,
    pub installed: bool,
    /// A daemon is alive: the one that wrote the heartbeat.
    pub alive: bool,
    /// The daemon that is alive, when one is.
    pub pid: Option<u32>,
    /// The version of the daemon that is alive, when one is.
    pub version: Option<String>,
    /// The daemon that is alive was not started by launchd: someone ran
    /// `bite daemon run` themselves. False with none alive.
    pub by_hand: bool,
    pub state: State,
    pub label: Option<&'static str>,
    /// Where the agent's plist is, or would be.
    pub plist: Option<String>,
    /// The `bite` the registered agent runs, by the absolute path its
    /// plist names: the program a Full Disk Access grant goes to. Null with
    /// no agent registered, or a plist that cannot be read or names no
    /// path a plist may hold. Not in `bite index status` (dec-8rh1vh).
    pub program: Option<String>,
    /// How long ago the daemon that is alive ticked. For `on_duty`; not
    /// printed, as `indexer` in `bite index status` says it already.
    #[serde(skip_serializing)]
    pub tick_age_ms: Option<u64>,
}

impl AgentStatus {
    /// What `bite doctor` counts as a problem: an agent that is registered
    /// and has no daemon, or one whose daemon is run by hand, so launchd's
    /// own copy gives way to it every few seconds. Not installed is a
    /// warning, the way an agent CLI that is detected and not registered
    /// is: without the agent the lazy spawn still refreshes the index, and
    /// a daemon run by hand under no agent has nothing racing it.
    pub fn is_problem(&self) -> bool {
        self.state == State::NotRunning || (self.installed && self.by_hand)
    }
}

/// The agent's state from what was read. Pure.
pub fn agent_state(
    available: bool,
    installed: bool,
    plist_age_ms: Option<u64>,
    alive: bool,
) -> State {
    if !available {
        State::Unavailable
    } else if !installed {
        State::NotInstalled
    } else if alive {
        State::Running
    } else if plist_age_ms.is_some_and(|age| age <= STARTING_MS) {
        State::Starting
    } else {
        State::NotRunning
    }
}

/// Whether the daemon that is alive was run by hand: its heartbeat says
/// launchd did not start it. False with none alive, and with a heartbeat
/// that does not say (written before the field existed). The one rule behind
/// `by_hand` in `bite daemon status`, `bite doctor` and `bite index status`.
pub fn run_by_hand(alive: bool, beat: Option<&Heartbeat>) -> bool {
    alive && beat.is_some_and(|beat| beat.by_launchd == Some(false))
}

/// The status from what was read. Pure; the caller reads and probes.
pub fn agent_status_from(
    available: bool,
    plist: Option<String>,
    installed: bool,
    plist_age_ms: Option<u64>,
    beat: Option<&Heartbeat>,
    daemon_alive: bool,
) -> AgentStatus {
    let alive = daemon_alive && beat.is_some();
    AgentStatus {
        available,
        installed,
        alive,
        pid: beat.filter(|_| alive).map(|beat| beat.pid),
        version: beat.filter(|_| alive).map(|beat| beat.version.clone()),
        by_hand: run_by_hand(alive, beat),
        state: agent_state(available, installed, plist_age_ms, alive),
        label: available.then_some(LABEL),
        plist,
        program: None,
        tick_age_ms: None,
    }
}

/// The program a plist `agent_plist` wrote runs: the first string of its
/// `ProgramArguments`, read back as text and held to what `plist_program`
/// holds a path to (absolute, no control character). None for anything
/// else, so a plist edited by hand or cut short names no program. Pure.
pub fn registered_program(plist: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(plist).ok()?;
    let (_, after_key) = text.split_once("<key>ProgramArguments</key>")?;
    let after_array = after_key.trim_start().strip_prefix("<array>")?;
    let inside = after_array.trim_start().strip_prefix("<string>")?;
    let (escaped, _) = inside.split_once("</string>")?;
    let program = unxml(escaped)?;
    plist_program(Path::new(&program)).ok()?;
    Some(program)
}

/// The text of a plist string `xml` escaped, or None when it holds markup
/// or an entity `xml` does not write.
fn unxml(text: &str) -> Option<String> {
    if text.contains('<') || text.contains('>') {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (entity, plain) = [
            ("&amp;", '&'),
            ("&lt;", '<'),
            ("&gt;", '>'),
            ("&quot;", '"'),
        ]
        .into_iter()
        .find(|(entity, _)| rest.starts_with(entity))?;
        out.push(plain);
        rest = &rest[entity.len()..];
    }
    out.push_str(rest);
    Some(out)
}

/// The agent as things are now: the plist, the heartbeat a daemon wrote
/// and whether that daemon is still up. Nothing is asked of launchd, so
/// this is as cheap on a doctor run as on a status run.
pub fn agent_status() -> AgentStatus {
    let available = available();
    let path = agent_plist_path();
    let installed = path.as_ref().is_some_and(|path| path.is_file());
    let written_ms = path
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|meta| meta.modified().ok())
        .and_then(|written| {
            written
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|since| since.as_millis() as u64)
        });
    let plist_age_ms = plist_age_ms(crate::index::now_ms(), written_ms);
    let beat = crate::daemon::read_heartbeat(&crate::daemon::heartbeat_path());
    let daemon_alive = beat
        .as_ref()
        .is_some_and(crate::daemon::daemon_alive_cached);
    // Read as the state files are: a plain file of a sane size, never
    // through a link.
    let program = path
        .as_ref()
        .filter(|_| available && installed)
        .and_then(|path| crate::daemon::read_state_file(path).ok())
        .and_then(|text| registered_program(&text));
    let mut status = agent_status_from(
        available,
        path.filter(|_| available)
            .map(|path| path.display().to_string()),
        installed,
        plist_age_ms,
        beat.as_ref(),
        daemon_alive,
    );
    status.program = program;
    if daemon_alive {
        let now = crate::index::now_ms();
        status.tick_age_ms = beat.map(|beat| now.saturating_sub(beat.last_tick_ms));
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::Action;
    use serde_json::json;

    /// int-wnwg1w#ac2: the plist text comes from a pure function and a
    /// test pins its label and keys.
    #[test]
    fn the_plist_holds_the_label_the_program_and_how_to_run_it() {
        let text = agent_plist("/Users/x/.cargo/bin/bite", LABEL);
        // Every key, in order, and no other.
        let keys: Vec<&str> = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("<key>")?.strip_suffix("</key>"))
            .collect();
        assert_eq!(
            keys,
            [
                "Label",
                "ProgramArguments",
                "KeepAlive",
                "RunAtLoad",
                "ProcessType"
            ],
            "{text}"
        );
        assert!(
            text.contains(&format!("\t<key>Label</key>\n\t<string>{LABEL}</string>\n")),
            "{text}"
        );
        assert!(
            text.contains(
                "\t<key>ProgramArguments</key>\n\
                 \t<array>\n\
                 \t\t<string>/Users/x/.cargo/bin/bite</string>\n\
                 \t\t<string>daemon</string>\n\
                 \t\t<string>run</string>\n\
                 \t</array>\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("\t<key>KeepAlive</key>\n\t<true/>\n"),
            "{text}"
        );
        assert!(
            text.contains("\t<key>RunAtLoad</key>\n\t<true/>\n"),
            "{text}"
        );
        assert!(
            text.contains("\t<key>ProcessType</key>\n\t<string>Background</string>\n"),
            "{text}"
        );
        assert!(
            text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist "),
            "{text}"
        );
        assert!(text.ends_with("</dict>\n</plist>\n"), "{text}");
    }

    /// int-wnwg1w#ac2: the label is one fixed value, so what a person sees
    /// in launchctl is the same on every Mac.
    #[test]
    fn the_label_reads_as_bites_in_launchctl() {
        assert_eq!(LABEL, "dev.ktesio.bite.indexer");
        assert_eq!(LAUNCHCTL, "/bin/launchctl");
        assert!(LABEL.is_ascii() && !LABEL.contains(char::is_whitespace));
    }

    #[test]
    fn the_plist_escapes_a_path_launchd_would_read_as_markup() {
        let text = agent_plist("/Users/a&b/<bite>/\"bite\"", "dev.ktesio.bite&co");
        assert!(
            text.contains("<string>/Users/a&amp;b/&lt;bite&gt;/&quot;bite&quot;</string>"),
            "{text}"
        );
        assert!(
            text.contains("<string>dev.ktesio.bite&amp;co</string>"),
            "{text}"
        );
        assert!(!text.contains("<bite>"), "{text}");
    }

    #[test]
    fn the_plist_lives_under_launch_agents() {
        assert_eq!(
            plist_path(Path::new("/Users/x"), "dev.ktesio.bite.indexer"),
            PathBuf::from("/Users/x/Library/LaunchAgents/dev.ktesio.bite.indexer.plist")
        );
    }

    #[test]
    fn launchd_is_macos_only() {
        assert_eq!(available(), cfg!(target_os = "macos"));
    }

    /// int-wnwg1w#ac2: Apple's own plist reader accepts the text and reads
    /// back the program and the arguments, so a test and launchd agree on
    /// what the plist says.
    #[cfg(target_os = "macos")]
    #[test]
    fn plutil_reads_the_plist_as_launchd_will() {
        let program = "/tmp/a&b/bite";
        let file = tempfile::Builder::new()
            .prefix("bite-agent-")
            .suffix(".plist")
            .tempfile()
            .expect("temp plist");
        std::fs::write(file.path(), agent_plist(program, LABEL)).expect("write the plist");
        let path = file.path().display().to_string();
        let lint = std::process::Command::new("/usr/bin/plutil")
            .args(["-lint", &path])
            .output()
            .expect("run plutil");
        assert!(
            lint.status.success(),
            "plutil -lint: {}{}",
            String::from_utf8_lossy(&lint.stdout),
            String::from_utf8_lossy(&lint.stderr)
        );
        // The whole plist as Apple's reader sees it: `plutil` prints a
        // dictionary as JSON (a lone string or boolean it refuses).
        let out = std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-", &path])
            .output()
            .expect("run plutil");
        assert!(
            out.status.success(),
            "plutil -convert json: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("plutil prints JSON"),
            json!({
                "Label": LABEL,
                "ProgramArguments": [program, "daemon", "run"],
                "KeepAlive": true,
                "RunAtLoad": true,
                "ProcessType": "Background",
            })
        );
    }

    /// int-wnwg1w#ac1: a second run changes no file and makes no bootstrap
    /// call. The rule behind it, with nothing but bytes and launchd's
    /// answer.
    #[test]
    fn a_registered_agent_is_left_alone_and_an_unregistered_one_is_registered() {
        use InstallPlan::{Bootstrap, Leave, Rewrite};
        assert_eq!(install_plan(Some(b"plist"), b"plist", true), Leave);
        assert_eq!(install_plan(Some(b"plist"), b"plist", false), Bootstrap);
        assert_eq!(install_plan(Some(b"old plist"), b"plist", true), Rewrite);
        assert_eq!(install_plan(Some(b"old plist"), b"plist", false), Rewrite);
        assert_eq!(install_plan(None, b"plist", true), Rewrite);
        assert_eq!(install_plan(None, b"plist", false), Rewrite);
    }

    #[test]
    fn the_state_follows_the_plist_its_age_and_the_daemon() {
        assert_eq!(agent_state(false, false, None, false), State::Unavailable);
        assert_eq!(agent_state(true, false, None, false), State::NotInstalled);
        // A daemon someone runs by hand, under no agent.
        assert_eq!(agent_state(true, false, Some(0), true), State::NotInstalled);
        assert_eq!(agent_state(true, true, Some(0), true), State::Running);
        assert_eq!(
            agent_state(true, true, Some(STARTING_MS), false),
            State::Starting
        );
        assert_eq!(
            agent_state(true, true, Some(STARTING_MS + 1), false),
            State::NotRunning
        );
        // Registered, with no time to count from: not running.
        assert_eq!(agent_state(true, true, None, false), State::NotRunning);
    }

    /// int-wnwg1w#ac3: the JSON has `installed`, `alive`, `pid` and
    /// `version`, every key is always there, and `pid` and `version` speak
    /// of the daemon that is alive.
    #[test]
    fn the_status_names_the_daemon_that_is_alive_and_nothing_else() {
        let beat = Heartbeat {
            last_tick_ms: 7,
            action: Action::None,
            pid: 4242,
            version: "0.6.0".to_string(),
            crawl_started_ms: None,
            silent_failures: 0,
            detail: serde_json::Value::Null,
            by_launchd: Some(true),
            install_failures: 0,
            install_last_ms: None,
            unreadable_since_ms: None,
        };
        let plist = Some("/Users/x/Library/LaunchAgents/dev.ktesio.bite.indexer.plist".to_string());
        let status = |installed, age, beat: Option<&Heartbeat>, alive| {
            serde_json::to_value(agent_status_from(
                true,
                plist.clone(),
                installed,
                age,
                beat,
                alive,
            ))
            .expect("JSON")
        };
        assert_eq!(
            status(true, Some(1_000), Some(&beat), true),
            json!({
                "available": true,
                "installed": true,
                "alive": true,
                "pid": 4242,
                "version": "0.6.0",
                "by_hand": false,
                "state": "running",
                "label": LABEL,
                "plist": "/Users/x/Library/LaunchAgents/dev.ktesio.bite.indexer.plist",
                "program": null,
            })
        );
        let not_running = json!({
            "available": true,
            "installed": true,
            "alive": false,
            "pid": null,
            "version": null,
            "by_hand": false,
            "state": "not_running",
            "label": LABEL,
            "plist": "/Users/x/Library/LaunchAgents/dev.ktesio.bite.indexer.plist",
            "program": null,
        });
        // A daemon that is gone leaves its heartbeat: the pid and the
        // version are not spoken of as alive.
        assert_eq!(status(true, Some(60_000), Some(&beat), false), not_running);
        assert_eq!(status(true, Some(60_000), None, false), not_running);
        // A daemon by hand, under no agent.
        let by_hand = Heartbeat {
            by_launchd: Some(false),
            ..beat.clone()
        };
        assert_eq!(
            status(false, None, Some(&by_hand), true),
            json!({
                "available": true,
                "installed": false,
                "alive": true,
                "pid": 4242,
                "version": "0.6.0",
                "by_hand": true,
                "state": "not_installed",
                "label": LABEL,
                "plist": "/Users/x/Library/LaunchAgents/dev.ktesio.bite.indexer.plist",
                "program": null,
            })
        );
        assert_eq!(
            agent_status_from(false, None, false, None, None, false),
            AgentStatus {
                available: false,
                installed: false,
                alive: false,
                pid: None,
                version: None,
                by_hand: false,
                state: State::Unavailable,
                label: None,
                plist: None,
                program: None,
                tick_age_ms: None,
            }
        );
    }

    /// int-6e1r07 (dec-tezz3e): a registered agent whose daemon is run by
    /// hand is a problem too; under no agent it stays a warning.
    #[test]
    fn a_daemon_by_hand_under_a_registered_agent_is_a_problem() {
        let beat = |by_launchd: bool| Heartbeat {
            last_tick_ms: 7,
            action: Action::None,
            pid: 4242,
            version: "0.6.0".to_string(),
            crawl_started_ms: None,
            silent_failures: 0,
            detail: serde_json::Value::Null,
            by_launchd: Some(by_launchd),
            install_failures: 0,
            install_last_ms: None,
            unreadable_since_ms: None,
        };
        let status = |installed, by_launchd| {
            agent_status_from(
                true,
                None,
                installed,
                Some(60_000),
                Some(&beat(by_launchd)),
                true,
            )
        };
        assert!(status(true, false).by_hand);
        assert!(status(true, false).is_problem());
        assert!(!status(true, true).by_hand);
        assert!(!status(true, true).is_problem());
        // Nothing races a daemon run by hand when no agent is registered.
        assert!(status(false, false).by_hand);
        assert!(!status(false, false).is_problem());
        // None alive: nothing is by hand, whatever the heartbeat says.
        assert!(!run_by_hand(false, Some(&beat(false))));
        assert!(!run_by_hand(true, None));
        // A heartbeat written before the field says nothing of who started
        // the daemon, and a healthy install is not named as run by hand.
        let unsaid = Heartbeat {
            by_launchd: None,
            ..beat(true)
        };
        assert!(!run_by_hand(true, Some(&unsaid)));
        assert!(
            !agent_status_from(true, None, true, Some(60_000), Some(&unsaid), true).is_problem()
        );
    }

    #[test]
    fn only_an_agent_without_a_daemon_is_a_problem() {
        let status = |state| AgentStatus {
            available: true,
            installed: state != State::NotInstalled,
            alive: state == State::Running,
            pid: None,
            version: None,
            by_hand: false,
            state,
            label: Some(LABEL),
            plist: None,
            program: None,
            tick_age_ms: None,
        };
        assert!(!status(State::Unavailable).is_problem());
        assert!(!status(State::NotInstalled).is_problem());
        assert!(!status(State::Starting).is_problem());
        assert!(!status(State::Running).is_problem());
        assert!(status(State::NotRunning).is_problem());
    }

    /// `program` in `bite daemon status`: the path the plist names, read
    /// back as `agent_plist` wrote it, and nothing for a plist that names
    /// no path a plist may hold.
    #[test]
    fn the_registered_program_is_read_back_from_the_plist() {
        for program in ["/opt/homebrew/bin/bite", "/tmp/a&b <c> \"d\"/bite"] {
            assert_eq!(
                registered_program(agent_plist(program, LABEL).as_bytes()).as_deref(),
                Some(program)
            );
        }
        let refused = |program: &str| registered_program(agent_plist(program, LABEL).as_bytes());
        assert_eq!(refused("bite"), None, "a relative path");
        assert_eq!(refused("/opt/bi\rte"), None, "a control character");
        assert_eq!(registered_program(b"not a plist"), None);
        assert_eq!(registered_program(b"\xff\xfe"), None);
        assert_eq!(
            registered_program(
                b"<key>ProgramArguments</key><array><string>/opt/&apos;/bite</string>"
            ),
            None,
            "an entity agent_plist never writes"
        );
        assert_eq!(
            registered_program(b"<key>ProgramArguments</key><array><string>/opt/bite"),
            None,
            "cut short"
        );
    }

    #[test]
    fn a_program_launchd_cannot_start_or_a_plist_cannot_say_is_refused() {
        assert_eq!(
            plist_program(Path::new("/opt/homebrew/bin/bite")),
            Ok::<&Path, String>(Path::new("/opt/homebrew/bin/bite"))
        );
        let refused = |exe: &Path| plist_program(exe).expect_err("it is refused");
        assert!(refused(Path::new("bite")).contains("relative path"));
        assert!(
            refused(Path::new("./target/debug/bite")).contains("absolute path"),
            "macOS makes a relative start absolute, so this is a guard for elsewhere"
        );
        // The control characters a plist string may hold, and the rest.
        assert!(plist_program(Path::new("/opt/bi\tte")).is_ok());
        assert!(plist_program(Path::new("/opt/a&b dir/bite")).is_ok());
        assert!(refused(Path::new("/opt/bi\0te")).contains("control character"));
        // A carriage return would read back as a line feed.
        assert!(refused(Path::new("/opt/bi\rbite")).contains("control character"));
        let not_text = PathBuf::from(
            <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"/opt/caf\xe9/bite"),
        );
        assert!(refused(&not_text).contains("not text"));
    }

    /// Only a `bite` that root or this account alone can change is
    /// registered: a login item runs at every login, so where it lives is
    /// held to the toolchain lookup's rules.
    #[test]
    fn only_a_bite_nobody_else_can_change_is_registered() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let program = dir.path().join("bite");
        std::fs::write(&program, "#!/bin/sh\n").expect("a program");
        let mode = |path: &Path, bits: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits))
                .expect("set the mode");
        };
        mode(&program, 0o755);
        trusted_program(&program).expect("this account's own folder and file");

        // A symlink to it, as a package manager's `bin/bite` is: followed,
        // and where it leads is what counts.
        let link = dir.path().join("bin").join("bite");
        std::fs::create_dir_all(link.parent().expect("bin")).expect("bin dir");
        std::os::unix::fs::symlink(&program, &link).expect("a symlink");
        trusted_program(&link).expect("a symlink is followed");

        // Writable by others: the file, then its folder.
        mode(&program, 0o777);
        assert!(trusted_program(&program)
            .expect_err("others can write it")
            .contains("writable by group or others"));
        mode(&program, 0o755);
        mode(dir.path(), 0o777);
        assert!(trusted_program(&program)
            .expect_err("others can replace it")
            .contains("group- or world-writable"));
        mode(dir.path(), 0o700);

        // Not a program, or not there.
        mode(&program, 0o644);
        assert!(trusted_program(&program)
            .expect_err("not runnable")
            .contains("not executable"));
        let gone = dir.path().join("gone");
        std::os::unix::fs::symlink("/nonexistent/bite", &gone).expect("a dangling symlink");
        assert!(trusted_program(&gone)
            .expect_err("dangling")
            .contains("cannot be found"));

        // A symlinked folder on the way, written down in a folder others
        // can write: the chain it leads to is fine, and whoever writes
        // that folder can point it elsewhere before the next login.
        let way = dir.path().join("way");
        std::fs::create_dir_all(&way).expect("a folder on the way");
        std::fs::copy(&program, way.join("bite")).expect("a copy");
        mode(&way.join("bite"), 0o755);
        let shared = tempfile::tempdir().expect("temp dir");
        mode(shared.path(), 0o777);
        std::os::unix::fs::symlink(&way, shared.path().join("L")).expect("a symlinked folder");
        assert!(trusted_program(&shared.path().join("L").join("bite"))
            .expect_err("the folder the symlink is written in is loose")
            .contains("on the way to it"),);

        // Setuid or setgid: launchd would run it that way at every login.
        mode(&program, 0o4755);
        assert!(trusted_program(&program)
            .expect_err("setuid")
            .contains("setuid or setgid"));
        mode(&program, 0o755);

        // A path with `..` in it is not written plainly.
        assert!(trusted_program(Path::new("/opt/../opt/homebrew/bin/bite"))
            .expect_err("not plain")
            .contains("not written plainly"),);

        // A symlink into a folder others can write.
        let loose = tempfile::tempdir().expect("temp dir");
        std::fs::copy(&program, loose.path().join("bite")).expect("a copy");
        mode(&program, 0o755);
        mode(&loose.path().join("bite"), 0o755);
        mode(loose.path(), 0o777);
        let to_loose = dir.path().join("to-loose");
        std::os::unix::fs::symlink(loose.path().join("bite"), &to_loose).expect("a symlink");
        assert!(trusted_program(&to_loose)
            .expect_err("it leads somewhere anyone can write")
            .contains("group- or world-writable"));
    }

    /// int-wnwg1w#ac5: the indexer is on duty while it is registered and
    /// its daemon is alive, or it was registered a moment ago. Registered
    /// with no daemon, it is not: then the lazy spawn is all there is.
    #[test]
    fn the_indexer_is_on_duty_only_while_registered_and_live_or_just_registered() {
        assert!(!on_duty(false, false, false), "not registered");
        assert!(
            !on_duty(false, true, false),
            "a daemon by hand, under no agent"
        );
        assert!(on_duty(true, true, false), "registered, its daemon alive");
        assert!(on_duty(true, false, true), "registered a moment ago");
        assert!(
            !on_duty(true, false, false),
            "registered, and no daemon came"
        );
    }

    #[test]
    fn launch_agents_is_created_private_to_this_account() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().expect("temp home");
        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("it is there")
                .permissions()
                .mode()
                & 0o777
        };
        ensure_launch_agents_dir(home.path()).expect("create it");
        let library = mode(&home.path().join("Library"));
        let agents = mode(&home.path().join("Library/LaunchAgents"));
        assert_eq!(
            library & 0o077,
            0,
            "Library is this account's alone: {library:o}"
        );
        assert_eq!(
            agents & 0o022,
            0,
            "LaunchAgents is not writable by group or others: {agents:o}"
        );
        assert_ne!(agents & 0o111, 0, "and can be walked into: {agents:o}");
        // Again: nothing changes, nothing fails.
        ensure_launch_agents_dir(home.path()).expect("create it again");
        assert_eq!(mode(&home.path().join("Library/LaunchAgents")), agents);
    }

    #[test]
    fn root_is_refused_over_another_accounts_home() {
        assert!(
            !root_over_another_account(501, Some(501)),
            "this account's own"
        );
        assert!(!root_over_another_account(501, Some(0)), "not root's doing");
        assert!(
            !root_over_another_account(0, Some(0)),
            "root in its own home"
        );
        assert!(!root_over_another_account(0, None), "no home to speak of");
        assert!(
            root_over_another_account(0, Some(501)),
            "sudo kept the user's HOME"
        );
    }

    #[test]
    fn a_plist_from_the_future_says_nothing_about_when_the_agent_was_registered() {
        const NOW: u64 = 1_800_000_000_000;
        assert_eq!(plist_age_ms(NOW, None), None, "no time to count from");
        assert_eq!(plist_age_ms(NOW, Some(NOW)), Some(0));
        assert_eq!(plist_age_ms(NOW, Some(NOW - 30_000)), Some(30_000));
        // A clock's step back is tolerated, and counted as just written.
        assert_eq!(plist_age_ms(NOW, Some(NOW + FUTURE_TOLERANCE_MS)), Some(0));
        // Further ahead: another machine's clock, or a long step back.
        assert_eq!(plist_age_ms(NOW, Some(NOW + FUTURE_TOLERANCE_MS + 1)), None);
    }

    /// int-wnwg1w#ac1, what "a stable absolute program path" has to mean:
    /// the flag that says a volume ignores ownership is the one
    /// sys/mount.h names, and no other bit reads as it.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_ownership_flag_is_the_one_sys_mount_names() {
        assert_eq!(MNT_IGNORE_OWNERSHIP, libc::MNT_IGNORE_OWNERSHIP as u32);
        assert!(ignores_ownership(MNT_IGNORE_OWNERSHIP));
        assert!(ignores_ownership(MNT_IGNORE_OWNERSHIP | 1));
        assert!(!ignores_ownership(0));
        // Other bits sys/mount.h defines in that word.
        assert!(!ignores_ownership(libc::MNT_LOCAL as u32));
        assert!(!ignores_ownership(libc::MNT_JOURNALED as u32));
    }

    #[test]
    fn the_service_is_the_domain_and_the_label() {
        assert_eq!(domain(501), "gui/501");
        assert_eq!(service(501), "gui/501/dev.ktesio.bite.indexer");
    }

    /// A launchctl that records its arguments, one call per line, and
    /// refuses `submit` when `refuse` is set; and a `bite` this account
    /// alone can change, in the same folder.
    fn probe_scene(refuse: bool) -> (tempfile::TempDir, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let log = dir.path().join("calls");
        let launchctl = dir.path().join("launchctl");
        let refusal = if refuse {
            "[ \"$1\" = submit ] && { echo 'Submitting job failed: 5: Input/output error' >&2; exit 5; }\n"
        } else {
            ""
        };
        std::fs::write(
            &launchctl,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{refusal}[ \"$1\" = remove ] && exit 3\nexit 0\n",
                log.display()
            ),
        )
        .expect("the stand-in");
        let program = dir.path().join("bite");
        std::fs::write(&program, "#!/bin/sh\n").expect("a program");
        for path in [&launchctl, &program] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
                .expect("runnable");
        }
        (dir, launchctl, program)
    }

    fn calls_in(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("calls"))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// int-s3zjz1#ac5: the probe is a one-shot job under the indexer's
    /// label and `.probe`, with fixed arguments: a leftover is removed,
    /// then the program is submitted with `daemon probe`.
    #[test]
    fn the_probe_is_submitted_under_its_own_label_with_fixed_arguments() {
        assert_eq!(probe_label(), "dev.ktesio.bite.indexer.probe");
        let (dir, launchctl, program) = probe_scene(false);
        let run = run_probe_as_indexer(&launchctl, 501, &program).expect("submitted");
        assert_eq!(
            run,
            ProbeRun {
                label: "dev.ktesio.bite.indexer.probe".to_string(),
                replaced: false,
            },
            "`remove` found nothing (3), and that is no failure"
        );
        assert_eq!(
            calls_in(dir.path()),
            [
                "remove dev.ktesio.bite.indexer.probe".to_string(),
                format!(
                    "submit -l dev.ktesio.bite.indexer.probe -- {} daemon probe",
                    program.display()
                ),
            ]
        );
    }

    #[test]
    fn a_refused_submit_is_reported_in_launchds_words() {
        let (dir, launchctl, program) = probe_scene(true);
        let err = run_probe_as_indexer(&launchctl, 501, &program).expect_err("refused");
        assert_eq!(err.code(), "launchctl_refused");
        assert!(
            err.0.message.contains("Input/output error"),
            "{}",
            err.0.message
        );
        assert!(
            err.0
                .fix
                .as_deref()
                .is_some_and(|fix| fix.contains("gui/501/dev.ktesio.bite.indexer.probe")),
            "{:?}",
            err.0.fix
        );
        assert_eq!(calls_in(dir.path()).len(), 2);
    }

    #[test]
    fn an_untrusted_program_is_refused_before_launchd_is_asked() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, launchctl, program) = probe_scene(false);
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o777))
            .expect("loosen it");
        let err = run_probe_as_indexer(&launchctl, 501, &program).expect_err("refused");
        assert_eq!(err.code(), "daemon_untrusted_program");
        assert!(calls_in(dir.path()).is_empty(), "launchd was asked nothing");
    }
}
