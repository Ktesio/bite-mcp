//! Helper binary lifecycle: locate → install → provide a spawned `Bridge`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bite_bridge::{Bridge, BridgeError};

/// Resolution order:
/// 1. `BITE_HELPER_BIN` env (tests / power users)
/// 2. stable install path (TCC grants stick to this location)
/// 3. `BITE_HELPER_BUILT` env, a built helper copied to the stable path
/// 4. compile-on-demand from the packaged Swift sources
///
/// 3 and 4 install under the install lock, as `install_helper` does, and
/// look at the stable path again once they hold it: another bite may have
/// installed it while this one waited.
pub fn ensure_helper() -> Result<PathBuf, BridgeError> {
    if let Ok(p) = std::env::var("BITE_HELPER_BIN") {
        let path = PathBuf::from(&p);
        if path.exists() {
            return Ok(path);
        }
        return Err(BridgeError::spawn(format!(
            "BITE_HELPER_BIN points to missing file: {p}"
        )));
    }

    let stable = bite_core::config::helper_install_path();
    if stable.exists() {
        return Ok(stable);
    }
    let _lock = take_install_lock(&bite_core::config::data_dir(), INSTALL_LOCK_WAIT)?;
    if stable.exists() {
        return Ok(stable);
    }

    if let Ok(baked) = std::env::var("BITE_HELPER_BUILT") {
        let path = PathBuf::from(&baked);
        if path.exists() {
            return install_from(&path, &stable);
        }
    }

    compile_on_demand(&stable)
}

/// How long an install waits for another one to finish: a Swift build
/// takes minutes, so a second `bite install-helper` (a daemon's beside a
/// person's) waits for the first rather than building beside it.
pub(crate) const INSTALL_LOCK_WAIT: Duration = Duration::from_secs(20 * 60);

/// The install lock's file in the data dir: one install at a time, across
/// every bite process.
pub const INSTALL_LOCK: &str = "install.lock";

/// Held for the whole of an install.
pub(crate) struct InstallLock {
    _file: std::fs::File,
}

/// Take the install lock in `data`, waiting up to `wait` for an install
/// that holds it to end. The lock file is private (0600) and never opened
/// through a link. A wait that runs out is an error that says so.
pub(crate) fn take_install_lock(
    data: &std::path::Path,
    wait: Duration,
) -> Result<InstallLock, BridgeError> {
    use std::os::unix::fs::OpenOptionsExt;
    bite_core::fsops::ensure_private_dir(data).map_err(|e| BridgeError::spawn(e.to_string()))?;
    let path = data.join(INSTALL_LOCK);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| BridgeError::spawn(format!("cannot open the install lock: {e}")))?;
    let deadline = Instant::now() + wait;
    loop {
        if fs2::FileExt::try_lock_exclusive(&file).is_ok() {
            return Ok(InstallLock { _file: file });
        }
        if Instant::now() >= deadline {
            return Err(BridgeError::spawn(format!(
                "another `bite install-helper` is still installing after {} s of waiting for it; \
                 run `bite install-helper --force` again once it has ended",
                wait.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `bite install-helper [--force]`, under the install lock for the whole
/// of it: a second install waits for the first (`INSTALL_LOCK_WAIT`), then
/// does its own.
pub fn install_helper(force: bool) -> Result<PathBuf, BridgeError> {
    install_helper_in(
        &bite_core::config::data_dir(),
        &bite_core::config::helper_install_path(),
        std::env::var("BITE_HELPER_BUILT").ok().map(PathBuf::from),
        force,
        INSTALL_LOCK_WAIT,
    )
}

/// `install_helper` in `data`, installing at `stable`, from `baked` when it
/// names a built helper.
fn install_helper_in(
    data: &std::path::Path,
    stable: &std::path::Path,
    baked: Option<PathBuf>,
    force: bool,
    wait: Duration,
) -> Result<PathBuf, BridgeError> {
    let _lock = take_install_lock(data, wait)?;
    // First, garbage-collect scratch dirs abandoned by builds that didn't
    // exit cleanly (crash/kill mid-compile). Runs on EVERY invocation —
    // including the non-forced early return — so stale scratch can't
    // outlive the helper it was meant to build.
    sweep_stale_scratch_in(data, std::time::SystemTime::now());
    let stable = stable.to_path_buf();
    let baked = baked.filter(|baked| baked.exists());
    if stable.exists() && !force {
        if let Some(baked) = baked.filter(|baked| newer(baked, &stable)) {
            return install_from(&baked, &stable);
        }
        return Ok(stable);
    }
    if let Some(baked) = baked {
        return install_from(&baked, &stable);
    }
    compile_on_demand(&stable)
}

fn newer(a: &std::path::Path, b: &std::path::Path) -> bool {
    let mtime = |p: &std::path::Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0)
    };
    mtime(a) > mtime(b)
}

fn install_from(src: &PathBuf, stable: &PathBuf) -> Result<PathBuf, BridgeError> {
    if let Some(parent) = stable.parent() {
        bite_core::fsops::ensure_private_dir(parent)
            .map_err(|e| BridgeError::spawn(e.to_string()))?;
    }
    // preserve the binary (and its TCC identity) when content is unchanged
    if !path_exists_with_same_content(src, stable) {
        place(src, stable).map_err(|e| BridgeError::spawn(format!("install helper: {e}")))?;
        // sign is the LAST metadata/bytes mutation — remember the final
        // pair so the next compare can short-circuit on the marker
        write_install_marker(src, stable);
    }
    // The crawler binary ships alongside the helper, and is looked at on
    // its own: a changed worker beside an unchanged helper is installed
    // too (dec-2bv5fr), or the daemon would run another bite's worker.
    if let Some(crawl_src) = src.parent().map(|d| d.join("bite-crawl")) {
        if crawl_src.exists() {
            install_worker(&crawl_src, &stable.with_file_name("bite-crawl"))?;
        }
    }
    Ok(stable.clone())
}

/// Install the crawl worker at `dst` when it differs from `src`, and stamp
/// it with this bite's version (`bite-crawl.stamp`), whether it was copied
/// or already the same: the stamp is what a daemon's tick reads to know the
/// worker is the one this bite builds (`crawl_worker_state`). The stamp is
/// written last, once the worker in place is whole and signed.
fn install_worker(src: &PathBuf, dst: &PathBuf) -> Result<(), BridgeError> {
    if !path_exists_with_same_content(src, dst) {
        place(src, dst).map_err(|e| BridgeError::spawn(format!("install crawl binary: {e}")))?;
        write_install_marker(src, dst);
    }
    write_worker_stamp(&worker_stamp_path(dst))
        .map_err(|e| BridgeError::spawn(format!("stamp the crawl binary: {e}")))
}

/// Tells one `place` temp file from another in this process.
static PLACE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Put a copy of `src` at `dst` whole: copied to a temp file of its own in
/// the same folder, made executable and ad-hoc signed there, then renamed
/// over `dst` in one step. Whoever runs `dst` (a server spawning the
/// helper, `index rebuild` spawning the worker) runs the old binary or the
/// new one, never half of one or one not signed yet, and a process running
/// the old one keeps its own file: overwriting the bytes of a running
/// binary in place gets it killed by macOS. A temp file left by a failure
/// is removed.
fn place(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dst.with_file_name(format!(
        ".{name}.installing-{}-{}",
        std::process::id(),
        PLACE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let placed = (|| {
        let mut from = std::fs::File::open(src)?;
        // Created new, never through a link or over a file left there.
        let mut to = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        std::io::copy(&mut from, &mut to)?;
        to.sync_all()?;
        drop(to);
        set_exec(&tmp);
        adhoc_sign(&tmp, &name);
        std::fs::rename(&tmp, dst)
    })();
    if placed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    placed
}

/// The file name of the worker's stamp, beside it in `bin/`.
pub const WORKER_STAMP: &str = "bite-crawl.stamp";

/// The stamp beside the worker at `worker`.
fn worker_stamp_path(worker: &std::path::Path) -> PathBuf {
    worker.with_file_name(WORKER_STAMP)
}

/// `{"bite_version": "<this bite's version>"}`, 0600 through the private
/// writer, after the worker is in place.
fn write_worker_stamp(path: &std::path::Path) -> std::io::Result<()> {
    let stamp = serde_json::json!({ "bite_version": env!("CARGO_PKG_VERSION") });
    bite_core::fsops::write_private(path, &serde_json::to_vec(&stamp)?)
}

/// Is the crawl worker in the data dir the one this bite builds?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState {
    /// It is there, executable, and stamped with this bite's version.
    Ready,
    /// There is no worker.
    Missing,
    /// There is one, but it is not executable, or its stamp is absent,
    /// unreadable or names another version: another bite installed it.
    Stale,
}

/// The crawl worker's state in `data_dir` (`bin/bite-crawl` and its stamp).
/// The stamp is read as a plain file of a sane size, never through a link.
pub fn crawl_worker_state(data_dir: &std::path::Path) -> WorkerState {
    use std::os::unix::fs::PermissionsExt;
    let worker = data_dir.join("bin").join("bite-crawl");
    let meta = match std::fs::metadata(&worker) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return WorkerState::Missing,
        Err(_) => return WorkerState::Stale,
    };
    let executable = meta.is_file() && meta.permissions().mode() & 0o111 != 0;
    let stamp = crate::daemon::read_state_file(&worker_stamp_path(&worker))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    worker_state_of(true, executable, stamp.as_ref(), env!("CARGO_PKG_VERSION"))
}

/// The rule itself, on what was read. Pure.
pub fn worker_state_of(
    present: bool,
    executable: bool,
    stamp: Option<&serde_json::Value>,
    version: &str,
) -> WorkerState {
    if !present {
        return WorkerState::Missing;
    }
    let stamped = stamp
        .and_then(|stamp| stamp.get("bite_version"))
        .and_then(serde_json::Value::as_str)
        == Some(version);
    if executable && stamped {
        WorkerState::Ready
    } else {
        WorkerState::Stale
    }
}

fn compile_on_demand(stable: &PathBuf) -> Result<PathBuf, BridgeError> {
    // PER-INVOCATION scratch (`swift-build-<pid>`): two MCP clients
    // cold-starting, or doctor racing install-helper, each build isolated —
    // nobody's cleanup can delete another process's in-flight build state.
    let scratch = bite_core::config::data_dir().join(scratch_name(std::process::id()));
    let result = compile_into(&scratch, stable);
    // Wipe our OWN scratch on every clean exit — success or failure: the
    // artifacts worth keeping are the installed binaries (bin/) and the
    // build diagnostics printed above, not the object-file intermediates.
    // A crash/kill mid-build skips this drop-point; that dir is caught by
    // the 24 h stale sweep (install-helper start) and `bite doctor`.
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

fn compile_into(scratch: &std::path::Path, stable: &PathBuf) -> Result<PathBuf, BridgeError> {
    // packaged sources live next to the binary's crate manifest (baked path)
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("swift");
    if !src_dir.join("Package.swift").exists() {
        return Err(BridgeError::spawn(format!(
            "no compiled helper and no Swift sources at {}; reinstall bite-mcp",
            src_dir.display()
        )));
    }
    // The build output is staged into the TCC-granted install dir, so the
    // swift driver is resolved through secure-path rules — a binary planted
    // in a writable PATH entry must never compile what bite installs.
    let swift = crate::toolchain::resolve_swift().map_err(BridgeError::spawn)?;
    let status = Command::new(&swift)
        .args([
            "build",
            "-c",
            "release",
            "--package-path",
            src_dir.to_str().unwrap(),
            "--scratch-path",
            scratch.to_str().unwrap(),
        ])
        .status()
        .map_err(|e| BridgeError::spawn(format!("cannot run swift build: {e}")))?;
    if !status.success() {
        return Err(BridgeError::spawn("swift build failed — see output above"));
    }
    let bin_dir = Command::new(&swift)
        .args([
            "build",
            "--show-bin-path",
            "-c",
            "release",
            "--package-path",
            src_dir.to_str().unwrap(),
            "--scratch-path",
            scratch.to_str().unwrap(),
        ])
        .output()
        .map_err(|e| BridgeError::spawn(e.to_string()))?;
    let bin_dir = String::from_utf8_lossy(&bin_dir.stdout).trim().to_string();
    let built = PathBuf::from(&bin_dir).join("bite-helper");
    if !built.exists() {
        return Err(BridgeError::spawn("swift build produced no bite-helper"));
    }
    install_from(&built, stable)
}

/// Scratch dir name for this process's on-demand build.
pub(crate) fn scratch_name(pid: u32) -> String {
    format!("swift-build-{pid}")
}

/// Matches the legacy FIXED scratch (`swift-build`, pre per-pid naming) and
/// every per-invocation `swift-build-<pid>`. The dash terminator keeps
/// sibling names (`swift-builds`, `swift-builder`) from matching.
pub(crate) fn is_swift_build_scratch(name: &str) -> bool {
    name == "swift-build" || name.starts_with("swift-build-")
}

/// A scratch dir abandoned this long is from a dead build, not a live one.
pub(crate) const SCRATCH_STALE_AFTER_SECS: u64 = 24 * 3600;

/// Age test for one scratch dir. A future mtime (clock skew) is never stale.
pub(crate) fn scratch_is_stale(
    modified: std::time::SystemTime,
    now: std::time::SystemTime,
) -> bool {
    now.duration_since(modified)
        .map(|d| d.as_secs() > SCRATCH_STALE_AFTER_SECS)
        .unwrap_or(false)
}

/// Delete decision for one scratch entry; unknown mtime → keep (can't prove
/// it's stale).
fn should_sweep_scratch(
    modified: Option<std::time::SystemTime>,
    now: std::time::SystemTime,
) -> bool {
    modified.is_some_and(|m| scratch_is_stale(m, now))
}

/// All swift-build scratch dirs currently present under `root`.
pub(crate) fn swift_build_scratches_in(root: &std::path::Path) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .map(|it| {
            it.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .map(is_swift_build_scratch)
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Remove `swift-build*` dirs under `root` older than the stale threshold —
/// leftovers from builds that died without a clean exit. Age-based, so an
/// in-flight concurrent build (seconds old) is never touched.
pub(crate) fn sweep_stale_scratch_in(root: &std::path::Path, now: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !is_swift_build_scratch(&name) {
            continue;
        }
        let path = entry.path();
        let modified = std::fs::symlink_metadata(&path)
            .and_then(|m| m.modified())
            .ok();
        if should_sweep_scratch(modified, now) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// Metadata fingerprint of one side of the install compare.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq, Debug, Clone)]
struct SideMeta {
    len: u64,
    /// (secs since UNIX_EPOCH, nanos); None = pre-epoch or unreadable mtime
    mtime: Option<(i64, u32)>,
}

/// Remembered (src, dst) metadata of the last CONFIRMED-identical install,
/// written to `<dst>.install-meta` in the same 0700 dir. Plain metadata
/// equality can never hold on the real install path — `install_from` runs
/// codesign AFTER `fs::copy`, rewriting the installed binary's bytes, size
/// AND mtime — so the fast path must compare against this snapshot, not
/// against live metadata.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq, Debug, Clone)]
struct InstallMarker {
    src: SideMeta,
    dst: SideMeta,
}

fn install_meta_path(dst: &std::path::Path) -> std::path::PathBuf {
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    dst.with_file_name(format!("{name}.install-meta"))
}

fn side_meta(path: &std::path::Path) -> Option<SideMeta> {
    let m = std::fs::metadata(path).ok()?;
    Some(SideMeta {
        len: m.len(),
        mtime: m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs() as i64, d.subsec_nanos())),
    })
}

/// Best-effort marker write (ignore errors: the fast path just misses and
/// falls back to the byte compare).
fn write_install_marker(src: &std::path::Path, dst: &std::path::Path) {
    let Some(src_meta) = side_meta(src) else {
        return;
    };
    let Some(dst_meta) = side_meta(dst) else {
        return;
    };
    let marker = InstallMarker {
        src: src_meta,
        dst: dst_meta,
    };
    let Ok(text) = serde_json::to_string(&marker) else {
        return;
    };
    let _ = bite_core::fsops::write_private(&install_meta_path(dst), text.as_bytes());
}

fn read_install_marker(dst: &std::path::Path) -> Option<InstallMarker> {
    let text = std::fs::read_to_string(install_meta_path(dst)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Preserve the installed binary (and its TCC identity) when content is
/// unchanged. Fast path: both sides' (size, mtime) still match the marker
/// written at the last confirmed-identical install (after copy+sign, when
/// the signed binary's metadata is final) — no multi-MB byte read. The
/// accepted trade-off remains, but narrower than plain metadata equality:
/// a pair matching the REMEMBERED metadata is trusted without re-reading
/// the bytes — the trust is in our own post-sign snapshot (which survives
/// codesign, where live-metadata equality never could), and a stale
/// snapshot is simply a miss, never a false negative. A marker miss falls
/// back to the authoritative byte compare; when the bytes say "same", the
/// marker is refreshed so later checks short-circuit.
fn path_exists_with_same_content(src: &PathBuf, dst: &PathBuf) -> bool {
    if !dst.exists() {
        return false;
    }
    let marker = read_install_marker(dst);
    if let (Some(marker), Some(src_meta), Some(dst_meta)) = (marker, side_meta(src), side_meta(dst))
    {
        if marker.src == src_meta && marker.dst == dst_meta {
            return true;
        }
    }
    let same = std::fs::read(src)
        .map(|a| a == std::fs::read(dst).unwrap_or_default())
        .unwrap_or(false);
    if same {
        write_install_marker(src, dst);
    }
    same
}

fn set_exec(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = std::fs::set_permissions(path, perms);
    }
}

/// Ad-hoc sign `path` as `identifier`: the name it is installed under, not
/// the temp file's, which codesign would take by default.
fn adhoc_sign(path: &std::path::Path, identifier: &str) {
    // ad-hoc signature keeps Gatekeeper happy for locally built helpers;
    // resolved securely so a planted `codesign` can't intercept the signing
    // of the TCC-granted helper binary
    if let Some(codesign) = crate::toolchain::resolve_codesign() {
        let _ = Command::new(&codesign)
            .args(["--force", "--sign", "-", "--identifier", identifier])
            .arg(path)
            .status();
    }
}

/// Process-wide bridge (spawned lazily, reused). Interior-mutable: request
/// threads fetch `Arc<Bridge>` clones and the lock is held only for the
/// (rare) spawn or the clone — never across a helper round-trip, so a slow
/// or wedged Apple Events call cannot stall unrelated requests.
pub struct BridgeHandle {
    bridge: Mutex<Option<Arc<Bridge>>>,
}

impl BridgeHandle {
    pub fn new() -> Self {
        Self {
            bridge: Mutex::new(None),
        }
    }

    pub fn get(&self) -> Result<Arc<Bridge>, BridgeError> {
        let mut guard = self.bridge.lock().unwrap();
        if guard.is_none() {
            let path = ensure_helper()?;
            let bridge = Bridge::spawn(path.to_string_lossy().to_string())?;
            bridge.set_notification_handler(Arc::new(|method, params| {
                crate::jobs::handle_notification(method, params);
                if method == "job_progress" {
                    // opportunistically ingest staged batches while a crawl runs
                    let _ = crate::index::ingest_pending();
                }
            }));
            *guard = Some(Arc::new(bridge));
        }
        Ok(Arc::clone(guard.as_ref().unwrap()))
    }

    /// Recycle ONLY the generation `observed` failed on. A sibling request
    /// thread may already have respawned a fresh helper after the same
    /// crash — killing that new generation for an old one's failure would
    /// needlessly fail its in-flight calls. The old child is killed
    /// outright (not merely dropped) so a wedged helper dies immediately
    /// even while other callers still hold clones of it.
    pub fn reset_if_same(&self, observed: &Arc<Bridge>) {
        let mut guard = self.bridge.lock().unwrap();
        let is_current = guard
            .as_ref()
            .map(|current| Arc::ptr_eq(current, observed))
            .unwrap_or(false);
        if is_current {
            if let Some(old) = guard.take() {
                old.kill_child();
            }
        }
    }

    /// Reset after a helper exit so the next call respawns (for owners that
    /// hold the handle exclusively, e.g. one-shot CLI verbs).
    pub fn reset(&mut self) {
        self.reset_current();
    }

    fn reset_current(&self) {
        if let Some(old) = self.bridge.lock().unwrap().take() {
            old.kill_child();
        }
    }
}

impl Default for BridgeHandle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_names_are_pid_suffixed() {
        assert_eq!(scratch_name(1234), "swift-build-1234");
    }

    #[test]
    fn scratch_match_includes_legacy_excludes_siblings() {
        assert!(is_swift_build_scratch("swift-build")); // legacy fixed dir
        assert!(is_swift_build_scratch("swift-build-1"));
        assert!(is_swift_build_scratch("swift-build-999999"));
        assert!(!is_swift_build_scratch("swift-builds"));
        assert!(!is_swift_build_scratch("swift-builder"));
        assert!(!is_swift_build_scratch("bin"));
        assert!(!is_swift_build_scratch("index.lance"));
        assert!(!is_swift_build_scratch(""));
    }

    #[test]
    fn stale_means_older_than_24h() {
        let now = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let h24 = std::time::Duration::from_secs(SCRATCH_STALE_AFTER_SECS);
        assert!(!scratch_is_stale(
            now - (h24 - std::time::Duration::from_secs(1)),
            now
        ));
        assert!(scratch_is_stale(
            now - (h24 + std::time::Duration::from_secs(1)),
            now
        ));
        // future mtime (clock skew) → never stale
        assert!(!scratch_is_stale(now + h24, now));
        // unknown mtime → keep (can't prove staleness)
        assert!(!should_sweep_scratch(None, now));
    }

    #[test]
    fn scratch_listing_globs_the_prefix() {
        let root = tempfile::Builder::new()
            .prefix("bite-helper-tests-")
            .tempdir()
            .unwrap();
        std::fs::create_dir_all(root.path().join("swift-build-7")).unwrap();
        std::fs::create_dir_all(root.path().join("swift-build")).unwrap();
        std::fs::create_dir_all(root.path().join("bin")).unwrap();
        let mut got: Vec<_> = swift_build_scratches_in(root.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        got.sort();
        assert_eq!(got, vec!["swift-build", "swift-build-7"]);
        assert!(swift_build_scratches_in(&root.path().join("missing")).is_empty());
    }

    #[test]
    fn sweep_removes_only_stale_scratch_dirs() {
        let root = tempfile::Builder::new()
            .prefix("bite-helper-tests-")
            .tempdir()
            .unwrap();
        let stale_pid = root.path().join(scratch_name(999));
        let fresh_pid = root.path().join(scratch_name(998));
        let stale_legacy = root.path().join("swift-build");
        let unrelated = root.path().join("keep-me");
        for d in [&stale_pid, &fresh_pid, &stale_legacy, &unrelated] {
            std::fs::create_dir_all(d).unwrap();
        }
        backdate(&stale_pid);
        backdate(&stale_legacy);
        backdate(&unrelated); // old, but not a scratch name → untouched
        sweep_stale_scratch_in(root.path(), std::time::SystemTime::now());
        assert!(!stale_pid.exists(), "stale per-pid scratch swept");
        assert!(!stale_legacy.exists(), "stale legacy scratch swept");
        assert!(fresh_pid.exists(), "fresh scratch kept (live build risk)");
        assert!(unrelated.exists(), "non-scratch dirs untouched");
    }

    #[test]
    fn sweep_on_missing_root_is_a_noop() {
        sweep_stale_scratch_in(
            std::path::Path::new("/nonexistent-bite-test"),
            std::time::SystemTime::now(),
        );
    }

    /// Set mtime to Jan 1 2020 (`-t` works on both BSD and GNU touch).
    fn backdate(path: &std::path::Path) {
        let ok = Command::new("touch")
            .args(["-t", "202001010000"])
            .arg(path)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "touch -t failed for {}", path.display());
    }

    /// int-gmrvvh#ac3: the worker is the one this bite builds only when it
    /// is there, runnable, and stamped with this bite's version.
    #[test]
    fn worker_state_reads_presence_mode_and_stamp() {
        let ours = serde_json::json!({ "bite_version": "1.2.3" });
        let other = serde_json::json!({ "bite_version": "1.2.2" });
        let no_version = serde_json::json!({ "version": "1.2.3" });
        let cases: [(bool, bool, Option<&serde_json::Value>, WorkerState); 7] = [
            (false, false, None, WorkerState::Missing),
            (false, true, Some(&ours), WorkerState::Missing),
            (true, true, Some(&ours), WorkerState::Ready),
            (true, false, Some(&ours), WorkerState::Stale),
            (true, true, None, WorkerState::Stale),
            (true, true, Some(&other), WorkerState::Stale),
            (true, true, Some(&no_version), WorkerState::Stale),
        ];
        for (present, executable, stamp, want) in cases {
            assert_eq!(
                worker_state_of(present, executable, stamp, "1.2.3"),
                want,
                "present {present}, executable {executable}, stamp {stamp:?}"
            );
        }
    }

    /// int-gmrvvh#ac3: the state as read from a data dir: a stamp that is
    /// a link or unreadable is no stamp.
    #[test]
    fn crawl_worker_state_reads_the_data_dir() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::Builder::new()
            .prefix("bite-worker-state-")
            .tempdir()
            .unwrap();
        let bin = data.path().join("bin");
        assert_eq!(crawl_worker_state(data.path()), WorkerState::Missing);
        std::fs::create_dir_all(&bin).unwrap();
        let worker = bin.join("bite-crawl");
        std::fs::write(&worker, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            crawl_worker_state(data.path()),
            WorkerState::Stale,
            "no stamp"
        );
        write_worker_stamp(&bin.join(WORKER_STAMP)).unwrap();
        assert_eq!(crawl_worker_state(data.path()), WorkerState::Ready);
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            crawl_worker_state(data.path()),
            WorkerState::Stale,
            "not runnable"
        );
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A stamp through a link is not read.
        let real = data.path().join("elsewhere.stamp");
        std::fs::rename(bin.join(WORKER_STAMP), &real).unwrap();
        std::os::unix::fs::symlink(&real, bin.join(WORKER_STAMP)).unwrap();
        assert_eq!(
            crawl_worker_state(data.path()),
            WorkerState::Stale,
            "a link"
        );
        std::fs::remove_file(bin.join(WORKER_STAMP)).unwrap();
        std::fs::write(bin.join(WORKER_STAMP), b"{not json").unwrap();
        assert_eq!(
            crawl_worker_state(data.path()),
            WorkerState::Stale,
            "garbage"
        );
    }

    /// int-gmrvvh#ac3: a changed worker beside an unchanged helper is
    /// installed, and stamped; an unchanged one is stamped again.
    #[test]
    fn install_from_installs_a_changed_worker_beside_an_unchanged_helper() {
        let dir = tempfile::Builder::new()
            .prefix("bite-install-worker-")
            .tempdir()
            .unwrap();
        let built = dir.path().join("built");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(built.join("bite-helper"), b"helper v1").unwrap();
        std::fs::write(built.join("bite-crawl"), b"worker v1").unwrap();
        let (src, stable) = (built.join("bite-helper"), bin.join("bite-helper"));

        install_from(&src, &stable).unwrap();
        assert_eq!(std::fs::read(bin.join("bite-crawl")).unwrap(), b"worker v1");
        let stamp: serde_json::Value =
            serde_json::from_slice(&std::fs::read(bin.join(WORKER_STAMP)).unwrap()).unwrap();
        assert_eq!(stamp["bite_version"], env!("CARGO_PKG_VERSION"));

        // The helper is the same; the worker changed.
        std::fs::write(built.join("bite-crawl"), b"worker v2, longer").unwrap();
        std::fs::remove_file(bin.join(WORKER_STAMP)).unwrap();
        install_from(&src, &stable).unwrap();
        assert_eq!(
            std::fs::read(bin.join("bite-crawl")).unwrap(),
            b"worker v2, longer",
            "a changed worker is installed though the helper is unchanged"
        );
        assert!(bin.join(WORKER_STAMP).exists(), "and stamped again");
    }

    /// dec-2bv5fr: whoever runs the worker while it is being installed runs
    /// a whole one: the old or the new, never half of one. A reader reads the
    /// destination over and over while installs swap two versions of a
    /// few MiB under it; every read is one of them, byte for byte.
    #[test]
    fn a_binary_being_installed_is_never_seen_half_written() {
        let dir = tempfile::Builder::new()
            .prefix("bite-install-place-")
            .tempdir()
            .unwrap();
        let (a, b, dst) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("bite-crawl"),
        );
        let size = 4 << 20;
        let one = vec![b'1'; size];
        let two = vec![b'2'; size + 4096];
        std::fs::write(&a, &one).unwrap();
        std::fs::write(&b, &two).unwrap();
        install_worker(&a, &dst).unwrap();

        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (dst, done, one, two) = (dst.clone(), Arc::clone(&done), one.clone(), two.clone());
            std::thread::spawn(move || {
                let mut reads = 0;
                while !done.load(Ordering::SeqCst) {
                    let seen = std::fs::read(&dst).expect("the destination is always there");
                    assert!(
                        seen == one || seen == two,
                        "a read saw {} bytes that are neither version",
                        seen.len()
                    );
                    reads += 1;
                }
                reads
            })
        };
        for round in 0..12 {
            let src = if round % 2 == 0 { &b } else { &a };
            install_worker(src, &dst).unwrap();
        }
        done.store(true, Ordering::SeqCst);
        assert!(reader.join().expect("the reader") > 0);
        assert_eq!(std::fs::read(&dst).unwrap(), one, "the last install won");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".installing-"))
            .collect();
        assert!(leftovers.is_empty(), "no temp file left: {leftovers:?}");
    }

    /// A built helper and worker in `built`, for an install to copy.
    fn built_pair(root: &std::path::Path, worker: &[u8]) -> PathBuf {
        let built = root.join("built");
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(built.join("bite-helper"), b"helper").unwrap();
        std::fs::write(built.join("bite-crawl"), worker).unwrap();
        built.join("bite-helper")
    }

    /// dec-2bv5fr: two `install-helper --force` at once (a daemon's and a
    /// person's) take turns on the install lock, and both end with the
    /// worker ready.
    #[test]
    fn two_installs_at_once_both_end_with_a_ready_worker() {
        let root = tempfile::Builder::new()
            .prefix("bite-install-twice-")
            .tempdir()
            .unwrap();
        let data = root.path().join("data");
        let baked = built_pair(root.path(), &vec![b'w'; 1 << 20]);
        let stable = data.join("bin").join("bite-helper");
        let installs: Vec<_> = (0..2)
            .map(|_| {
                let (data, stable, baked) = (data.clone(), stable.clone(), baked.clone());
                std::thread::spawn(move || {
                    install_helper_in(&data, &stable, Some(baked), true, Duration::from_secs(60))
                })
            })
            .collect();
        for install in installs {
            let installed = install.join().expect("an install").expect("it succeeded");
            assert_eq!(installed, stable);
        }
        assert_eq!(crawl_worker_state(&data), WorkerState::Ready);
        assert_eq!(
            std::fs::read(data.join("bin").join("bite-crawl")).unwrap(),
            vec![b'w'; 1 << 20]
        );
    }

    /// An install that finds the lock held waits, and says so when the
    /// wait runs out, touching nothing.
    #[test]
    fn an_install_waits_for_the_lock_and_says_so_when_it_runs_out() {
        let root = tempfile::Builder::new()
            .prefix("bite-install-lock-")
            .tempdir()
            .unwrap();
        let data = root.path().join("data");
        let baked = built_pair(root.path(), b"worker");
        let stable = data.join("bin").join("bite-helper");
        let held = take_install_lock(&data, Duration::ZERO).expect("the lock");
        let err = install_helper_in(
            &data,
            &stable,
            Some(baked.clone()),
            true,
            Duration::from_millis(300),
        )
        .expect_err("the lock is held");
        assert!(
            err.to_string()
                .contains("another `bite install-helper` is still installing"),
            "{err}"
        );
        assert!(!stable.exists(), "nothing installed while it waited");
        drop(held);
        install_helper_in(
            &data,
            &stable,
            Some(baked),
            true,
            Duration::from_millis(300),
        )
        .expect("free once the first lets go");
        assert_eq!(crawl_worker_state(&data), WorkerState::Ready);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(data.join(INSTALL_LOCK))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the lock file is private");
    }

    #[test]
    fn install_marker_fast_path_fallback_and_refresh() {
        let dir = tempfile::Builder::new()
            .prefix("bite-helper-compare-")
            .tempdir()
            .unwrap();
        let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));

        // dst missing → must copy
        std::fs::write(&src, b"identical").unwrap();
        assert!(!path_exists_with_same_content(&src, &dst));

        // first compare (no marker yet): the byte compare says "same" →
        // true, AND the confirmed pair is remembered in the sidecar marker
        std::fs::write(&dst, b"identical").unwrap();
        assert!(path_exists_with_same_content(&src, &dst));
        assert!(
            install_meta_path(&dst).exists(),
            "a confirmed pair must be remembered"
        );
        let recorded_src = side_meta(&src).unwrap();
        let restore_mtime = |path: &std::path::Path, meta: &SideMeta| {
            let t = meta
                .mtime
                .map(|(s, n)| {
                    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(s as u64, n)
                })
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let f = std::fs::File::open(path).unwrap();
            f.set_times(std::fs::FileTimes::new().set_modified(t))
                .unwrap();
        };

        // marker HIT short-circuits: bytes now DIFFER but (size, mtime)
        // still match the remembered pair — a byte compare would say
        // "different", so a true answer can only come from the marker
        std::fs::write(&src, b"identicaL").unwrap(); // same 9 bytes length
        restore_mtime(&src, &recorded_src);
        assert!(
            path_exists_with_same_content(&src, &dst),
            "marker hit must win over the byte compare"
        );

        // src changed (size no longer matches the marker) → byte-compare
        // fallback reports "different"
        std::fs::write(&src, b"now-longer").unwrap();
        assert!(!path_exists_with_same_content(&src, &dst));

        // dst changed (mtime no longer matches the marker) while bytes are
        // identical → fallback says "same" AND the marker is REFRESHED to
        // the new metadata, so a later check short-circuits again
        let fresh = std::time::SystemTime::now();
        let f = std::fs::File::open(&dst).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(fresh))
            .unwrap();
        drop(f);
        std::fs::write(&src, b"identical").unwrap(); // bytes match dst again
        assert!(path_exists_with_same_content(&src, &dst));
        let marker = read_install_marker(&dst).expect("marker present after refresh");
        assert_eq!(
            marker.dst,
            side_meta(&dst).unwrap(),
            "marker refreshed to the NEW dst metadata"
        );
        assert_eq!(marker.src, side_meta(&src).unwrap());
    }
}
