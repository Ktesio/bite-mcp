//! `bite doctor` — prompt-free environment check with per-app permission states.

use crate::clients;
use crate::helper::BridgeHandle;
use crate::login_item::{AgentStatus, State};
use serde_json::Value;

const RESET: &str = "\x1b[0m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const RED: &str = "\x1b[31m";
const DIM: &str = "\x1b[2m";

/// Everything `bite doctor` learned about the environment, plus the sizes of
/// the cleanup it performed. Collected once; rendered either as the classic
/// human report or as one compact JSON object (`bite doctor --json`) for
/// scripts/CI. The exit-code contract is shared: 0 = clean, 2 = problems.
#[derive(serde::Serialize, Debug)]
pub struct DoctorReport {
    /// `sw_vers` detail, e.g. `macOS 15 (major 15)`; None = not macOS 13+.
    pub os: Option<String>,
    /// `xcrun -f swiftc` path; None = no Swift toolchain (informational —
    /// only needed for source-compile installs, never counts as a problem).
    pub toolchain: Option<String>,
    pub helper: HelperStatus,
    /// Per-app permission status. Empty when the helper is down (nothing was
    /// probed) — check `helper.ok` before reading meaning into it.
    pub apps: Vec<AppStatus>,
    /// Crawler Mail-automation probe; None when `bite-crawl` isn't installed.
    pub crawler_mail: Option<CrawlerMailStatus>,
    /// The crawl waits for a person: its state is `blocked` and no crawler
    /// is alive. None otherwise.
    pub crawl_block: Option<CrawlBlock>,
    /// Whether Mail's own database can be read on disk, as this terminal
    /// and as the indexer see it (int-bc6pqk#ac3). Never a problem: Mail is
    /// read through Apple Events where the disk cannot be.
    pub mail_disk: MailDiskViews,
    /// The indexer as a login item: registered, and whether its daemon is
    /// alive. The object `bite daemon status` prints.
    pub indexer: AgentStatus,
    pub storage: StorageReport,
    /// Build-tree usage — Some only when this exe sits under a cargo
    /// workspace `target/` (a dev checkout); None for installed copies.
    pub dev_target: Option<DevTarget>,
    pub clients: Vec<ClientStatus>,
    /// Count of failed checks — the human `N issue(s) found` and exit code 2.
    pub problems: usize,
}

#[derive(serde::Serialize, Debug)]
pub struct HelperStatus {
    pub ok: bool,
    /// Stable helper path when the bridge came up.
    pub path: Option<String>,
    pub capabilities: Vec<String>,
    /// Rendered error when the helper is missing/broken.
    pub error: Option<String>,
}

#[derive(serde::Serialize, Debug)]
pub struct AppStatus {
    pub app: String,
    /// Raw `sys.probe` state (or `error` when the probe itself failed).
    pub state: String,
    /// Whether the state is workable (a pending first-use prompt is fine).
    pub ok: bool,
    /// Human context for the state, when there is any.
    pub note: Option<String>,
}

#[derive(serde::Serialize, Debug)]
pub struct CrawlerMailStatus {
    /// `authorized` | `no_accounts` | `denied` | `failed`
    pub state: String,
    /// Raw probe output for the denied case.
    pub detail: Option<String>,
}

/// A crawl that waits for a person (dec-39q2g1), in tokens only: what the
/// crawl state file says, never its free text (dec-8rh1vh).
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct CrawlBlock {
    /// `needs_permission` | `mail_not_running` | another token; `unknown`
    /// when the file names none.
    pub reason: String,
    /// The check that failed and its code (`mail_automation:-1743`), when
    /// the file names one.
    pub probe: Option<String>,
    /// How long ago the worker wrote it.
    pub age_ms: Option<u64>,
}

/// The two views of Mail's own database on disk (dec-7hgssw), each one of
/// `ready`, `no_access`, `not_found` or `unknown_schema` (the tokens of
/// `crate::index::MAIL_DISK_STATES`), or None when that view has nothing
/// to say. Tokens only: no path, account or mailbox (dec-8rh1vh).
#[derive(serde::Serialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MailDiskViews {
    /// `bite-crawl --mail-disk-probe` run as a child of doctor, so it
    /// speaks for the terminal doctor runs in, not the indexer. None when
    /// the worker is not installed, could not run or did not finish in
    /// time, or printed anything but the probe's report.
    pub terminal: Option<&'static str>,
    /// The crawl state's `mail_disk`: what the indexer's worker saw when
    /// its last pass began. None with no crawl state or no such token.
    pub indexer: Option<&'static str>,
}

#[derive(serde::Serialize, Debug)]
pub struct StorageReport {
    pub data_dir: String,
    pub total_bytes: u64,
    pub index_bytes: u64,
    pub bin_bytes: u64,
    pub batches_bytes: u64,
    pub batches_pending: usize,
    pub batches_quarantined: usize,
    /// Stale swift-build scratch dirs doctor removed just now (it always
    /// cleans those itself; the rest is reported, never deleted).
    pub scratch_removed_count: usize,
    pub scratch_removed_bytes: u64,
    /// Fresh scratch present — a build may be in progress; left alone.
    pub scratch_in_progress: usize,
    /// Stale scratch but no installed helper; the next
    /// `bite install-helper` run removes it.
    pub scratch_pending_install_count: usize,
    pub scratch_pending_install_bytes: u64,
    /// `bite-*` entries still in $TMPDIR after the sweep (fresh or unknown
    /// mtime; reported >50).
    pub tmpdir_bite_entries: usize,
    /// Stale `bite-*` $TMPDIR scratch doctor removed just now — leaked test
    /// litter (killed/panicked runs) older than the same stale window the
    /// swift-build sweep uses.
    pub tmpdir_swept_count: usize,
    pub tmpdir_swept_bytes: u64,
}

#[derive(serde::Serialize, Debug)]
pub struct ClientStatus {
    pub key: String,
    pub display: String,
    /// Binary on PATH or config file found.
    pub detected: bool,
    /// MCP server entry written into the client's config.
    pub installed: bool,
}

/// Build-tree disk usage when this binary runs straight out of a cargo
/// workspace checkout (`target/debug` / `target/release`). Informational —
/// the README's "run `cargo clean` when it hurts" note now has a number
/// next to it. None for installed copies (no `target/` ancestor).
#[derive(serde::Serialize, Debug)]
pub struct DevTarget {
    /// The workspace root carrying the `Cargo.toml`.
    pub root: String,
    /// du-style size of `target/`, raw bytes.
    pub target_bytes: u64,
}

pub fn run(fix: bool, probe: bool, json_out: bool) -> Result<i32, bite_core::BiteError> {
    if probe {
        // stderr on purpose: stdout may carry the --json report. The probe
        // live-tests Apple Events, which can raise TCC prompts — say so
        // BEFORE it happens, not just in docs.
        eprintln!(
            "note: --probe live-tests Mail/Notes/Messages Apple Events — macOS permission prompts may appear"
        );
    }
    let report = collect(fix, probe)?;

    if json_out {
        // One compact JSON object on stdout; trailing newline via println.
        println!("{}", serde_json::to_string(&report).unwrap_or_default());
    } else {
        print!("{}", render_human(&report));
    }
    if report.problems == 0 {
        Ok(0)
    } else {
        Ok(2)
    }
}

/// Gather the full report. Side effects are unchanged from the classic
/// behavior: `--fix` opens System Settings panes for denied permissions and
/// stale swift-build scratch dirs are swept (they're pure garbage once the
/// stable helper exists).
fn collect(fix: bool, probe: bool) -> Result<DoctorReport, bite_core::BiteError> {
    let mut problems = 0usize;

    // ── OS ──
    let os = (|| {
        let out = std::process::Command::new("sw_vers")
            .args(["-productVersion"])
            .output()
            .ok()?;
        let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let major: u32 = v.split('.').next()?.parse().ok()?;
        Some(format!("macOS {v} (major {major})"))
    })();
    if os.is_none() {
        problems += 1;
    }

    // ── Swift toolchain (only needed for source-compile installs) ──
    fn probe_toolchain() -> Option<String> {
        // Secure resolution: a `swiftc` planted in a writable PATH entry is
        // not evidence of a real toolchain. Falls back to xcrun (from its
        // fixed /usr/bin location) with the reported path validated.
        match crate::toolchain::secure_which("swiftc") {
            crate::toolchain::Found::Trusted(path) => Some(path.display().to_string()),
            _ => crate::toolchain::xcrun_find("swiftc").map(|p| p.display().to_string()),
        }
    }
    let toolchain = probe_toolchain();

    // ── Helper ──
    let handle = BridgeHandle::new();
    let helper = match handle.get() {
        Ok(bridge) => {
            let caps = bridge.capabilities();
            HelperStatus {
                ok: true,
                path: Some(bridge.helper_path.clone()),
                capabilities: caps,
                error: None,
            }
        }
        Err(e) => {
            problems += 1;
            HelperStatus {
                ok: false,
                path: None,
                capabilities: Vec::new(),
                error: Some(bite_core::BiteError(e).render()),
            }
        }
    };

    // ── Per-app permission probes (no prompts unless --probe) ──
    let mut apps = Vec::new();
    if helper.ok {
        for app in [
            "calendar",
            "reminders",
            "contacts",
            "mail",
            "notes",
            "messages",
        ] {
            let params = serde_json::json!({ "app": app, "probe": probe });
            let result = handle.get().and_then(|b| {
                b.call_timeout(
                    "sys.probe",
                    &params,
                    std::time::Duration::from_secs(if probe { 60 } else { 10 }),
                )
            });
            match result {
                Ok(v) => {
                    let state = v["state"].as_str().unwrap_or("unknown").to_string();
                    let (ok, note) = app_state_note(&state);
                    if !ok {
                        problems += 1;
                    }
                    apps.push(AppStatus {
                        app: app.to_string(),
                        state,
                        ok,
                        note,
                    });
                }
                Err(e) => {
                    problems += 1;
                    apps.push(AppStatus {
                        app: app.to_string(),
                        state: "error".to_string(),
                        ok: false,
                        note: Some(bite_core::BiteError(e).render()),
                    });
                }
            }
        }
    }

    // ── Crawler Mail-automation identity ──
    // bite-crawl is a separate binary with its own TCC identity: Mail may be
    // granted to the helper but denied to the crawler (silent empty results).
    let mut crawler_mail = None;
    let crawl_bin = bite_core::config::data_dir().join("bin").join("bite-crawl");
    if crawl_bin.exists() {
        let out = std::process::Command::new(&crawl_bin)
            .arg("--probe-mail")
            .output();
        crawler_mail = Some(match out {
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stdout);
                if text.contains("no_accounts") {
                    // Mail answered fine — it just has nothing configured.
                    // Not a TCC problem; don't send users permission-chasing.
                    CrawlerMailStatus {
                        state: "no_accounts".to_string(),
                        detail: None,
                    }
                } else if text.contains("authorized") {
                    CrawlerMailStatus {
                        state: "authorized".to_string(),
                        detail: None,
                    }
                } else {
                    CrawlerMailStatus {
                        state: "denied".to_string(),
                        detail: Some(text.trim().to_string()),
                    }
                }
            }
            Err(_) => CrawlerMailStatus {
                state: "failed".to_string(),
                detail: None,
            },
        });
    }
    // ── Indexer (login item) ──
    // Read from the plist, the heartbeat and `ps`; doctor asks nothing of
    // launchd. Not installed is a warning that names the command, the way
    // an agent CLI that is detected but not configured is shown: without
    // the login item the lazy spawn still refreshes the index. Registered
    // with no daemon is a problem: something that should work does not.
    let indexer = crate::login_item::agent_status();
    problems = problems_with_indexer(problems, &indexer);
    // With no indexer registered the terminal's probe is the only Mail
    // check there is, and a denied crawler is a REAL problem (silent empty
    // Mail results once indexing starts): exit 2, matching the rendered ✗.
    // With one registered, the crawls run as the indexer, and its own
    // access shows below as a blocked crawl (dec-mt50hq): a terminal that
    // was never granted is a note, not a problem `--fix` could not clear.
    // Pure and extracted so production can't silently stop counting while
    // the suite stays green.
    problems = problems_with_crawler(problems, &crawler_mail, indexer.installed);

    // ── A crawl that waits for a person ──
    // Read from the crawl state file, as tokens; nothing is asked of Mail.
    // Blocked with no crawler alive is a problem: the index stops growing
    // until a person acts. The indexer re-probes on its own, so the count
    // clears once access is granted or Mail is opened.
    let seen = crate::daemon::read_crawl_state_from(&bite_core::config::data_dir());
    let crawl_block =
        crawl_block_from(&seen, crate::index::crawl_running(), crate::index::now_ms());
    problems = problems_with_crawl_block(problems, &crawl_block);

    // ── Mail's own database on disk (int-bc6pqk#ac3) ──
    // Two views: the worker's probe run from here (this terminal's access)
    // and the token the indexer's worker left in the crawl state (its own).
    // Neither is a problem: Mail is read through Apple Events without it.
    let state = read_crawl_state_json();
    let mail_disk = MailDiskViews {
        terminal: crawl_bin
            .exists()
            .then(|| run_mail_disk_probe(&crawl_bin, false, MAIL_DISK_PROBE_TIMEOUT).ok())
            .flatten()
            .and_then(|out| mail_disk_report(&out, false))
            .and_then(|report| crate::index::mail_disk_token(report.get("state"))),
        indexer: crate::index::mail_disk_from_state(state.as_ref(), crate::index::now_ms()),
    };
    problems = problems_with_mail_disk(problems, &mail_disk);

    if fix {
        // Panes are deduped and settings-blind states skipped (see
        // fix_panes), and opened after every probe, so the checks above
        // stay pure. A crawl blocked for Mail automation needs the
        // Automation pane, which the apps may already have asked for; a
        // mirror whose last run needed a permission needs its own pane
        // and the probe, which asks for it as the indexer. Such a mirror
        // is coverage the status reports, not a problem: only the block
        // counts.
        // Full Disk Access (Messages) has no dialog: its pane opens, the
        // person adds the program by hand, and the probe is not run for it.
        // A source the person left out of the index (dec-ksw310) gets no
        // pane and no ask: nothing will read it (int-qb8863#ac4).
        // The indexer without Full Disk Access for Mail's database opens
        // the same pane, once, and asks nothing either (dec-6z25pd).
        let excluded = bite_core::config::excluded_sources().sources;
        let mirrors = mirrors_needing_permission(state.as_ref(), &excluded);
        let full_disk_access = needs_full_disk_access(state.as_ref(), &excluded);
        let mail_disk_access = mail_disk_needs_full_disk_access(&mail_disk);
        let asks = asks_from(crawl_block.as_ref(), mirrors);
        let block_fix = block_fix(&asks, &indexer);
        for pane in panes_to_open(
            &apps,
            &asks,
            full_disk_access || mail_disk_access,
            &excluded,
        ) {
            open_settings_pane(pane);
        }
        if full_disk_access {
            eprintln!("        {YELLOW}→ {FULL_DISK_ACCESS_NOTE}{RESET}");
        }
        if mail_disk_access {
            eprintln!("        {YELLOW}→ {MAIL_DISK_ACCESS_NOTE}{RESET}");
        }
        ask_as_indexer(block_fix, &asks);
    }

    // ── Storage ──
    let storage = collect_storage();
    let dev_target = collect_dev_target();

    // ── Agent clients ──
    let mut client_status = Vec::new();
    for spec in clients::clients() {
        client_status.push(ClientStatus {
            key: spec.key.to_string(),
            display: spec.display.to_string(),
            detected: spec.detect(),
            installed: spec.installed(),
        });
    }

    Ok(DoctorReport {
        os,
        toolchain,
        helper,
        apps,
        crawler_mail,
        crawl_block,
        mail_disk,
        indexer,
        storage,
        dev_target,
        clients: client_status,
        problems,
    })
}

/// Map a raw `sys.probe` state to (workable?, human note). A pending
/// first-use prompt is fine; denials and missing apps are not. Unknown
/// states stay workable and surface themselves as the note.
fn app_state_note(state: &str) -> (bool, Option<String>) {
    match state {
        "authorized" | "write_only" => (true, None),
        "not_determined" | "will_prompt_on_first_use" => (
            true,
            Some("a system prompt appears on first use".to_string()),
        ),
        "denied" | "restricted" => (false, Some("denied in System Settings".to_string())),
        "denied_or_unavailable" => (false, Some("denied or app missing".to_string())),
        "app_missing" => (false, Some("app not installed".to_string())),
        _ => (true, Some(state.to_string())),
    }
}

/// Does this crawler Mail-probe state count toward the exit-code contract?
/// Only an explicit `denied` is a problem: `no_accounts` is a healthy
/// system, and a probe that failed to RUN is not evidence of denial.
fn crawler_state_is_problem(state: &str) -> bool {
    state == "denied"
}

/// Problems counted from the crawler Mail probe: only an explicit `denied`
/// adds one; healthy, account-less and failed-to-run probes — and no probe
/// at all (bite-crawl not installed, `None`) — add nothing, and so does a
/// denied one while the indexer is registered: it speaks for the terminal.
fn problems_with_crawler(
    base: usize,
    crawler: &Option<CrawlerMailStatus>,
    indexer_registered: bool,
) -> usize {
    let denied = crawler
        .as_ref()
        .is_some_and(|c| crawler_state_is_problem(&c.state));
    base + usize::from(denied && !indexer_registered)
}

/// System Settings panes `--fix` should open for the collected app states.
/// One pane per DISTINCT Settings surface (mail/notes/messages all share
/// the single `Privacy_Automation` pane — opening it once per denied app
/// used to stack three identical windows) and none for states a Settings
/// pane cannot fix (an app that isn't installed has no checkbox to grant),
/// nor for a source the person left out of the index (`excluded`,
/// dec-ksw310): nothing reads it, so nothing needs the grant.
fn fix_panes(apps: &[AppStatus], excluded: &[String]) -> Vec<&'static str> {
    let mut panes: Vec<&'static str> = Vec::new();
    for a in apps {
        if a.ok || a.state == "app_missing" || excluded.contains(&a.app) {
            continue;
        }
        let pane = pane_for(&a.app);
        if !panes.contains(&pane) {
            panes.push(pane);
        }
    }
    panes
}

/// The System Settings pane that grants `app`: its own for the native
/// frameworks, the Automation pane for the apps bite scripts.
fn pane_for(app: &str) -> &'static str {
    match app {
        "calendar" => "Privacy_Calendars",
        "reminders" => "Privacy_Reminders",
        "contacts" => "Privacy_Contacts",
        _ => "Privacy_Automation",
    }
}

/// The crawl's mirrors, in the order a pass runs them.
const MIRRORS: [&str; 5] = ["calendar", "reminders", "contacts", "notes", "messages"];

/// The mirrors whose source the probe asks for (`Mirrors.askForAccess`):
/// every one but Messages, whose Full Disk Access has no dialog.
const ASKED_MIRRORS: [&str; 4] = ["calendar", "reminders", "contacts", "notes"];

/// The Settings pane of Full Disk Access, which nothing can ask for.
const FULL_DISK_ACCESS_PANE: &str = "Privacy_AllFiles";

/// The crawl state file as JSON, or None when it is missing or unreadable.
fn read_crawl_state_json() -> Option<Value> {
    let path = bite_core::config::data_dir().join("crawl-state.json");
    let text = crate::daemon::read_state_file(&path).ok()?;
    serde_json::from_slice(&text).ok()
}

/// The mirrors among `sources` whose entry in the crawl state's `mirrors`
/// record names `wanted`, but those the person left out of the index
/// (`excluded`, dec-ksw310): an entry from before the setting is history.
/// A reason is read only as a token. Pure.
fn mirrors_with_reason(
    state: Option<&Value>,
    sources: &[&'static str],
    wanted: &str,
    excluded: &[String],
) -> Vec<&'static str> {
    let Some(record) = state
        .and_then(|state| state.get("mirrors"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    sources
        .iter()
        .copied()
        .filter(|source| !excluded.iter().any(|left_out| left_out == source))
        .filter(|source| {
            record
                .get(*source)
                .and_then(|entry| entry.get("reason"))
                .and_then(Value::as_str)
                .is_some_and(|reason| crate::index::is_reason_token(reason) && reason == wanted)
        })
        .collect()
}

/// The mirrors whose last run was `needs_permission`: the ones `--fix`
/// asks for through the probe (Calendar, Reminders, Contacts and Notes'
/// automation), but those left out of the index. Pure.
fn mirrors_needing_permission(state: Option<&Value>, excluded: &[String]) -> Vec<&'static str> {
    mirrors_with_reason(state, &ASKED_MIRRORS, "needs_permission", excluded)
}

/// Whether a mirror's last run was `full_disk_access` (Messages): `--fix`
/// opens the Full Disk Access pane for it and asks nothing, since macOS
/// has no dialog for that grant. Not when Messages is left out of the
/// index. Pure.
fn needs_full_disk_access(state: Option<&Value>, excluded: &[String]) -> bool {
    !mirrors_with_reason(state, &MIRRORS, "full_disk_access", excluded).is_empty()
}

/// What `--fix` asks macOS for through the probe: Mail when the crawl is
/// blocked for it, and each mirror whose last run needed a permission.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Asks {
    mail: bool,
    mirrors: Vec<&'static str>,
}

impl Asks {
    fn any(&self) -> bool {
        self.count() > 0
    }

    /// How many dialogs to expect.
    fn count(&self) -> usize {
        usize::from(self.mail) + self.mirrors.len()
    }

    /// The dialogs to expect, by app name: "Mail", "Mail and Calendar",
    /// "Calendar, Reminders and Contacts". Notes' dialog comes only while
    /// Notes is open (a closed Notes answers -600), so its item says so.
    fn dialogs(&self) -> String {
        let mut names: Vec<&str> = Vec::new();
        if self.mail {
            names.push("Mail");
        }
        for source in &self.mirrors {
            names.push(match *source {
                "calendar" => "Calendar",
                "reminders" => "Reminders",
                "notes" => NOTES_DIALOG,
                _ => "Contacts",
            });
        }
        match names.split_last() {
            None => String::new(),
            Some((last, [])) => (*last).to_string(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        }
    }

    /// What `--fix` tells a person to answer once launchd runs the probe.
    /// The probe asks for Mail, then for each of Calendar, Reminders,
    /// Contacts and Notes nobody has decided yet: with no mirror known to
    /// need a permission, that is what it says; with some known, it names
    /// the dialogs to expect.
    fn to_answer(&self) -> String {
        if self.mirrors.is_empty() {
            format!(
                "the dialog for Mail, and those for any of Calendar, Reminders, Contacts and \
                 {NOTES_DIALOG} not yet decided; the indexer picks them up on its own"
            )
        } else {
            let many = self.count() > 1;
            format!(
                "the {} for {}; the indexer picks {} up on its own",
                if many { "dialogs" } else { "dialog" },
                self.dialogs(),
                if many { "them" } else { "it" },
            )
        }
    }
}

/// Notes in the list of dialogs to answer: the probe's Apple Event only
/// raises Notes' dialog while Notes is open.
const NOTES_DIALOG: &str = "Notes (with Notes open)";

/// Pure: what `--fix` asks for, from the block and the mirrors that need
/// a permission.
fn asks_from(block: Option<&CrawlBlock>, mirrors: Vec<&'static str>) -> Asks {
    Asks {
        mail: block.is_some_and(|block| block.reason == "needs_permission"),
        mirrors,
    }
}

/// The crawl's block, when the crawl state says `blocked` and no crawler
/// is alive (a live one is the indexer's re-probe, and writes its own
/// word). Pure.
fn crawl_block_from(
    seen: &crate::daemon::Seen,
    crawler_alive: bool,
    now_ms: u64,
) -> Option<CrawlBlock> {
    (seen.state == "blocked" && !crawler_alive).then(|| CrawlBlock {
        reason: seen.reason.clone().unwrap_or_else(|| "unknown".to_string()),
        probe: seen.probe.clone(),
        age_ms: seen.updated_at_ms.map(|at| now_ms.saturating_sub(at)),
    })
}

/// Problems counted from the crawl's block: one while it waits for a
/// person, whatever the reason. Pure and extracted like
/// `problems_with_crawler`.
fn problems_with_crawl_block(base: usize, block: &Option<CrawlBlock>) -> usize {
    base + usize::from(block.is_some())
}

/// What `--fix` does about a missing permission of the crawl's: Mail for
/// a blocked crawl, or a mirror's source (dec-83tkc1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockFix {
    /// Nothing to ask for: nothing is blocked, or it is blocked for
    /// something no Settings pane grants (Mail not running), and no mirror
    /// needs a permission. The report's hint is all there is.
    Nothing,
    /// Something to ask for with the indexer registered: open the panes
    /// and have launchd run the probe as the indexer.
    AskAsIndexer,
    /// Something to ask for with no indexer registered: open the panes,
    /// and say to install the indexer first, since a dialog asked from
    /// here would grant this terminal, not the program that crawls.
    InstallFirst,
    /// Something to ask for where there is no launchd: the panes.
    PaneOnly,
}

/// Pure: the fix for what there is to ask for, given the indexer.
fn block_fix(asks: &Asks, indexer: &AgentStatus) -> BlockFix {
    if !asks.any() {
        BlockFix::Nothing
    } else if !indexer.available {
        BlockFix::PaneOnly
    } else if indexer.installed {
        BlockFix::AskAsIndexer
    } else {
        BlockFix::InstallFirst
    }
}

/// Every pane `--fix` opens, each once: the apps' (`fix_panes`), the
/// Automation pane for a crawl blocked for Mail automation, the pane of
/// each mirror that needs a permission (Notes' is the Automation pane),
/// and the Full Disk Access pane for a mirror that needs it; none for a
/// source left out of the index (`excluded`). Pure.
fn panes_to_open(
    apps: &[AppStatus],
    asks: &Asks,
    full_disk_access: bool,
    excluded: &[String],
) -> Vec<&'static str> {
    let mut panes = fix_panes(apps, excluded);
    let asked = asks
        .mail
        .then_some("Privacy_Automation")
        .into_iter()
        .chain(asks.mirrors.iter().map(|source| pane_for(source)))
        .chain(full_disk_access.then_some(FULL_DISK_ACCESS_PANE));
    for pane in asked {
        if !panes.contains(&pane) {
            panes.push(pane);
        }
    }
    panes
}

/// What `--fix` says when a mirror needs Full Disk Access. No path: the
/// program is the one `bite daemon status` names under `program`. The
/// grant goes to that `bite`, which the crawl worker runs under, not to
/// `bite-crawl`.
const FULL_DISK_ACCESS_NOTE: &str = "Messages needs Full Disk Access, which nothing can ask for: \
     add the `bite` that `bite daemon status` names under `program` (the crawl worker runs \
     under it, so the grant goes to that `bite`, not to `bite-crawl`) by hand in the Full Disk \
     Access pane that opened; the indexer reads Messages at its next pass";

// ── Mail's own database on disk (int-bc6pqk#ac3, dec-7hgssw) ──

/// How long doctor waits for the worker's plain Mail disk probe, which
/// only opens the database and reads its table and column names.
const MAIL_DISK_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long `bite doctor --mail-disk` waits: the schema report also counts
/// every table's rows, which takes longer on a large mailbox.
const MAIL_DISK_SCHEMA_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// The most of the probe's output doctor reads: its report is names and
/// counts, far below this.
const MAIL_DISK_PROBE_MAX_BYTES: u64 = 1024 * 1024;

/// What `--fix` says when the indexer may not read Mail's database. No
/// path: the program is the one `bite daemon status` names.
const MAIL_DISK_ACCESS_NOTE: &str = "Mail's own database needs Full Disk Access to be read on \
     disk, which nothing can ask for: add the `bite` that `bite daemon status` names under \
     `program` (the crawl worker runs under it, so the grant goes to that `bite`, not to \
     `bite-crawl`) by hand in the Full Disk Access pane that opened; nothing breaks without it, \
     since Mail is read through Apple Events";

/// Run `worker --mail-disk-probe [--schema]` as a child of this process,
/// with fixed arguments and no stdin, and return what it printed when it
/// exits 0 within `timeout`. A child still running at the deadline is
/// killed. The error says what went wrong, with no path.
fn run_mail_disk_probe(
    worker: &std::path::Path,
    schema: bool,
    timeout: std::time::Duration,
) -> Result<Vec<u8>, &'static str> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};

    let mut cmd = Command::new(worker);
    cmd.arg("--mail-disk-probe");
    if schema {
        cmd.arg("--schema");
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "could not be run")?;
    let stdout = child.stdout.take().ok_or("could not be read")?;
    // Read on a thread, so a probe that prints more than a pipe holds is
    // not stalled while this one waits for it to exit.
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.take(MAIL_DISK_PROBE_MAX_BYTES).read_to_end(&mut out);
        out
    });
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().map_err(|_| "could not be read")?;
                return if status.success() {
                    Ok(out)
                } else {
                    Err("ended with an error")
                };
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("did not finish in time");
            }
        }
    }
}

/// A name in the probe's report that can be shown: a table's or a column's,
/// 1 to 128 bytes of printable ASCII with no quote (`"`, `'`, `` ` ``), no
/// backslash and no control character, and no whitespace but single spaces
/// between words. Anything else may be a value, or may not print as it
/// reads, and is shown as `UNPRINTABLE_NAME`.
fn is_schema_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| (b' '..=b'~').contains(&b) && !matches!(b, b'"' | b'\'' | b'`' | b'\\'))
        && !name.starts_with(' ')
        && !name.ends_with(' ')
        && !name.contains("  ")
}

/// What a name `is_schema_name` refuses is shown as, counted in
/// `skipped_names`.
const UNPRINTABLE_NAME: &str = "<unprintable name>";

/// Why the worker's probe stopped short (`stopped`): its deadline, or more
/// tables than it examines.
const MAIL_DISK_STOPS: [&str; 2] = ["deadline", "too_many_tables"];

/// A layout's name, as the worker's list of layouts names it
/// (`envelope-v1`).
fn is_layout_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The probe's output, checked against the shape dec-sq1dyx gives it and
/// rebuilt from what was checked, keys sorted: `state` (one of the four
/// tokens), `layout` (a layout name or null), `open_ms` and `count_ms`
/// (non-negative integers), `stopped` when the worker sent one (one of
/// `MAIL_DISK_STOPS`) and, with `schema` only, `tables`, each
/// `{name, columns, rows}` with `rows` an integer or null, and
/// `skipped_names`. A table or column name that `is_schema_name` refuses
/// does not refuse the report, which is most needed when the layout is
/// unknown: it is shown as `UNPRINTABLE_NAME` and counted in
/// `skipped_names`, on top of the names the worker already left out (its
/// own `skipped_names`, 0 when it sent none). Any other key, anywhere, or
/// any value of another shape (a name that is not a string included)
/// refuses the whole report: what is printed is names and counts, never a
/// value from the database. Pure.
fn mail_disk_report(bytes: &[u8], schema: bool) -> Option<Value> {
    use serde_json::{Map, Value as V};

    let report: V = serde_json::from_slice(bytes).ok()?;
    let report = report.as_object()?;
    let required: &[&str] = if schema {
        &["count_ms", "layout", "open_ms", "state", "tables"]
    } else {
        &["count_ms", "layout", "open_ms", "state"]
    };
    let optional: &[&str] = if schema {
        &["skipped_names", "stopped"]
    } else {
        &["stopped"]
    };
    if !required.iter().all(|key| report.contains_key(*key))
        || !report
            .keys()
            .all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
    {
        return None;
    }
    let state = crate::index::mail_disk_token(report.get("state"))?;
    let layout = match &report["layout"] {
        V::Null => V::Null,
        V::String(name) if is_layout_name(name) => V::String(name.clone()),
        _ => return None,
    };
    let open_ms = report["open_ms"].as_u64()?;
    let count_ms = report["count_ms"].as_u64()?;
    let stopped = match report.get("stopped") {
        None => None,
        Some(word) => Some(
            *MAIL_DISK_STOPS
                .iter()
                .find(|stop| word.as_str() == Some(**stop))?,
        ),
    };
    // Inserted in sorted order, so the keys come out sorted whether or not
    // the map keeps insertion order.
    let mut out = Map::new();
    out.insert("count_ms".to_string(), V::from(count_ms));
    out.insert("layout".to_string(), layout);
    out.insert("open_ms".to_string(), V::from(open_ms));
    if schema {
        let mut skipped = match report.get("skipped_names") {
            None => 0,
            Some(count) => count.as_u64()?,
        };
        let mut shown = |name: &V| -> Option<V> {
            let name = name.as_str()?;
            Some(if is_schema_name(name) {
                V::from(name)
            } else {
                skipped = skipped.saturating_add(1);
                V::from(UNPRINTABLE_NAME)
            })
        };
        let mut tables = Vec::new();
        for table in report["tables"].as_array()? {
            let table = table.as_object()?;
            let mut keys: Vec<&str> = table.keys().map(String::as_str).collect();
            keys.sort_unstable();
            if keys != ["columns", "name", "rows"] {
                return None;
            }
            let name = shown(&table["name"])?;
            let mut columns = Vec::new();
            for column in table["columns"].as_array()? {
                columns.push(shown(column)?);
            }
            let rows = match &table["rows"] {
                V::Null => V::Null,
                rows => V::from(rows.as_u64()?),
            };
            let mut entry = Map::new();
            entry.insert("columns".to_string(), V::Array(columns));
            entry.insert("name".to_string(), name);
            entry.insert("rows".to_string(), rows);
            tables.push(V::Object(entry));
        }
        out.insert("skipped_names".to_string(), V::from(skipped));
        out.insert("state".to_string(), V::from(state));
        if let Some(stopped) = stopped {
            out.insert("stopped".to_string(), V::from(stopped));
        }
        out.insert("tables".to_string(), V::Array(tables));
    } else {
        out.insert("state".to_string(), V::from(state));
        if let Some(stopped) = stopped {
            out.insert("stopped".to_string(), V::from(stopped));
        }
    }
    Some(V::Object(out))
}

/// Problems counted from Mail's database on disk: none, whatever either
/// view says. A database that cannot be read, or is laid out as this bite
/// does not know, sends Mail reads through Apple Events, which work
/// (dec-bjyev8). Pure and extracted like `problems_with_crawler`, so a
/// change that starts counting it fails a test.
fn problems_with_mail_disk(base: usize, _views: &MailDiskViews) -> usize {
    base
}

/// Whether `--fix` opens the Full Disk Access pane for Mail's database:
/// only when the indexer's own view is `no_access`. The terminal's view is
/// this terminal's, and the indexer is what reads Mail. Pure.
fn mail_disk_needs_full_disk_access(views: &MailDiskViews) -> bool {
    views.indexer == Some("no_access")
}

/// `bite doctor --mail-disk`: run the worker's probe with `--schema` and
/// print its report, once it is checked to hold only table and column
/// names, row counts and timings (int-bc6pqk#ac2, #ac3), for a person to
/// share. stdout carries the report only; what it is and how to send it
/// go to stderr. Exit 0 with a report, 1 without.
pub fn mail_disk_schema(json_out: bool) -> Result<i32, bite_core::BiteError> {
    let worker = bite_core::config::data_dir().join("bin").join("bite-crawl");
    if !worker.exists() {
        eprintln!(
            "the crawl worker is not installed, so Mail's database cannot be probed: run \
             `bite install-helper --force`"
        );
        return Ok(1);
    }
    let printed = match run_mail_disk_probe(&worker, true, MAIL_DISK_SCHEMA_TIMEOUT) {
        Ok(printed) => printed,
        Err(why) => {
            eprintln!("the probe {why}");
            return Ok(1);
        }
    };
    let Some(report) = mail_disk_report(&printed, true) else {
        eprintln!("the probe's output was not the expected shape");
        return Ok(1);
    };
    let text = if json_out {
        report.to_string()
    } else {
        serde_json::to_string_pretty(&report).unwrap_or_default()
    };
    println!("{text}");
    eprintln!(
        "note: this shows only table and column names, row counts and timings: no mail, no \
         address, no path and no account. To send it, save it with `bite doctor --mail-disk > \
         mail-disk.json`, look it over, and attach it to an issue at \
         https://github.com/ktesio/bite-mcp/issues"
    );
    if report["state"] == "no_access" {
        eprintln!(
            "note: it reads Mail's database as this terminal, which has no Full Disk Access: \
             grant it in System Settings > Privacy & Security > Full Disk Access and run it again \
             to see the tables"
        );
    }
    if report["skipped_names"].as_u64().is_some_and(|n| n > 0) {
        eprintln!(
            "note: `skipped_names` counts names that could not be shown as they are: they read \
             `{UNPRINTABLE_NAME}`, or are left out when they hold a NUL"
        );
    }
    match report["stopped"].as_str() {
        Some("deadline") => eprintln!(
            "note: the probe stopped at its deadline, so the report is partial and the state is \
             unknown_schema"
        ),
        Some(_) => eprintln!(
            "note: the database has more tables than the probe examines, so the report lists the \
             first of them and the state is unknown_schema"
        ),
        None => {}
    }
    Ok(0)
}

/// The human lines for Mail's database on disk: one `mail disk reads`
/// line saying whose view it is, or one per view when they differ. ✓ for
/// `ready` and ○ for the rest, never ✗: none of them is a problem. None
/// when neither view has a token.
fn mail_disk_lines(views: &MailDiskViews) -> Option<String> {
    let line = |token: &str, whose: &str| -> String {
        let label = format!("mail disk reads ({whose})");
        let note = match token {
            "ready" => return status_line(true, &label),
            "no_access" if whose == "this terminal" => {
                "this terminal has no Full Disk Access, so Mail is read through Apple Events here \
                 (nothing breaks); it is granted in System Settings > Privacy & Security > Full \
                 Disk Access, the pane `bite doctor --fix` opens for the indexer. This checks the \
                 terminal doctor runs in, not the indexer"
            }
            "no_access" => {
                "no Full Disk Access, so Mail is read through Apple Events (nothing breaks): add \
                 the `bite` that `bite daemon status` names under `program` in the Full Disk \
                 Access pane, which `bite doctor --fix` opens"
            }
            "unknown_schema" => {
                "Mail's database has a layout this bite does not know, so Mail is read through \
                 Apple Events: `bite doctor --mail-disk` prints its table and column names and \
                 counts (no mail) to share"
            }
            _ => "Mail's folder was not found, so Mail is read through Apple Events",
        };
        warning_line(&label, note)
    };
    match (views.terminal, views.indexer) {
        (None, None) => None,
        (Some(terminal), Some(indexer)) if terminal == indexer => {
            Some(line(indexer, "this terminal and the indexer"))
        }
        (terminal, indexer) => Some(
            [
                terminal.map(|token| line(token, "this terminal")),
                indexer.map(|token| line(token, "the indexer")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n"),
        ),
    }
}

/// Where `open` is: `/usr/bin/open`, or `BITE_OPEN` when that is an
/// absolute path to a file, which is how the tests stand in for it. Never
/// a lookup on PATH.
fn open_path() -> Option<std::path::PathBuf> {
    match std::env::var_os("BITE_OPEN") {
        None => Some(std::path::PathBuf::from("/usr/bin/open")),
        Some(set) => {
            let path = std::path::PathBuf::from(set);
            (path.is_absolute() && path.is_file()).then_some(path)
        }
    }
}

/// Open one System Settings pane. stderr on purpose: stdout may carry the
/// JSON report.
fn open_settings_pane(pane: &str) {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
    eprintln!("        {DIM}→ opening System Settings…{RESET}");
    match open_path() {
        Some(open) => {
            let _ = std::process::Command::new(open).arg(url).status();
        }
        None => eprintln!(
            "        {RED}→ BITE_OPEN is not an absolute path to a file: open {url} by hand{RESET}"
        ),
    }
}

/// `--fix` for a crawl blocked for Mail automation or a mirror that needs a
/// permission: have launchd run `bite daemon probe` as the indexer, the
/// one place the dialogs may come from, and name the dialogs to expect, or
/// say what has to come first. stderr, like the panes.
fn ask_as_indexer(fix: BlockFix, asks: &Asks) {
    match fix {
        BlockFix::Nothing | BlockFix::PaneOnly => {}
        BlockFix::InstallFirst => eprintln!(
            "        {YELLOW}→ the indexer is not installed: run `bite daemon install`, then `bite doctor --fix` again. The grant must land on the indexer's program, not on this terminal{RESET}"
        ),
        BlockFix::AskAsIndexer => {
            let asked = crate::login_item::launchctl_path().and_then(|launchctl| {
                let program = crate::login_item::program_path()?;
                crate::login_item::run_probe_as_indexer(&launchctl, uid(), &program)
            });
            match asked {
                Ok(_) => eprintln!(
                    "        {DIM}→ asked launchd to run the probe as the indexer: answer {}{RESET}",
                    asks.to_answer(),
                ),
                Err(e) => eprintln!(
                    "        {RED}→ could not ask launchd to run the probe as the indexer: {}{RESET}",
                    e.render()
                ),
            }
        }
    }
}

/// Storage overview: data-dir size breakdown, batch backlog, and temp-dir
/// litter. Informational (never prompts, never counts as a problem) — only
/// du-style sizes of the known top-level paths; nothing descends into lance
/// file formats.
fn collect_storage() -> StorageReport {
    let data = bite_core::config::data_dir();
    let batches = data.join("batches");

    let total = tree_size(&data);
    let index = tree_size(&data.join("index.lance"));
    let bin_dir = tree_size(&data.join("bin"));
    let batches_sz = tree_size(&batches);

    let pending = crate::index::staged_batch_count_in(&batches);
    let quarantined = crate::index::staged_batch_count_in(&batches.join("quarantine"));

    // leftover on-demand build scratch (`swift-build*`). Once the stable
    // helper exists the scratch is pure garbage (binaries live in bin/) and
    // doctor removes STALE instances itself; fresh ones might belong to a
    // concurrent install and are only reported.
    let mut removed: (usize, u64) = (0, 0);
    let mut in_progress = 0usize;
    let mut scratch_pending: (usize, u64) = (0, 0);
    let scratches = crate::helper::swift_build_scratches_in(&data);
    let now = std::time::SystemTime::now();
    if !scratches.is_empty() {
        let helper_installed = bite_core::config::helper_install_path().exists();
        for s in &scratches {
            let size = tree_size(s);
            let stale = std::fs::symlink_metadata(s)
                .and_then(|m| m.modified())
                .ok()
                .is_some_and(|m| crate::helper::scratch_is_stale(m, now));
            match scratch_action(true, helper_installed, stale) {
                ScratchAction::Remove => {
                    if std::fs::remove_dir_all(s).is_ok() {
                        removed = (removed.0 + 1, removed.1 + size);
                    }
                }
                ScratchAction::ReportInProgress => in_progress += 1,
                ScratchAction::ReportPendingInstall => {
                    scratch_pending = (scratch_pending.0 + 1, scratch_pending.1 + size);
                }
                ScratchAction::None => {}
            }
        }
    }

    // leaked test scratch dirs (panicked/killed runs) accumulate in $TMPDIR.
    // Same policy as the swift-build scratch above: only PROVABLY stale
    // entries (mtime older than the shared stale window) are removed;
    // anything fresh could belong to a concurrently running test binary
    // and stays (counted, reported >50).
    let now = std::time::SystemTime::now();
    let (tmp_swept, tmp_bite) = sweep_stale_bite_tmpdir(&std::env::temp_dir(), now);

    StorageReport {
        data_dir: data.display().to_string(),
        total_bytes: total,
        index_bytes: index,
        bin_bytes: bin_dir,
        batches_bytes: batches_sz,
        batches_pending: pending,
        batches_quarantined: quarantined,
        scratch_removed_count: removed.0,
        scratch_removed_bytes: removed.1,
        scratch_in_progress: in_progress,
        scratch_pending_install_count: scratch_pending.0,
        scratch_pending_install_bytes: scratch_pending.1,
        tmpdir_bite_entries: tmp_bite,
        tmpdir_swept_count: tmp_swept.0,
        tmpdir_swept_bytes: tmp_swept.1,
    }
}

/// Detect "this exe runs straight out of a cargo workspace build tree" and
/// size that tree's `target/`. The dev note in README § Development says
/// `target/` grows into many GB and `cargo clean` is the fix when it hurts
/// — doctor now shows the number so "when it hurts" is a figure, not a
/// feeling. Only matches a REAL checkout: the exe must live in
/// `<workspace>/target/{debug,release}` and the workspace must carry a
/// `Cargo.toml`; installed copies (homebrew, `~/.local/bin`, …) sit in bin
/// dirs like `/usr/local/bin` and never match, so they stay quiet.
/// Informational only — never a problem, never prompts.
fn collect_dev_target() -> Option<DevTarget> {
    detect_dev_target_at(&std::env::current_exe().ok()?)
}

/// Same detection with an explicit exe path (unit-testable).
pub(crate) fn detect_dev_target_at(exe: &std::path::Path) -> Option<DevTarget> {
    let profile = exe.parent()?; // …/target/<profile>
    if !matches!(profile.file_name()?.to_str()?, "debug" | "release") {
        return None;
    }
    let target = profile.parent()?; // …/target
    if target.file_name()?.to_str()? != "target" {
        return None;
    }
    let root = target.parent()?; // the workspace root
    if !root.join("Cargo.toml").is_file() {
        return None;
    }
    Some(DevTarget {
        root: root.display().to_string(),
        target_bytes: tree_size(&target.join("debug")) + tree_size(&target.join("release")),
    })
}

/// The classic human report, byte-for-byte the pre-JSON output (plus the
/// honest-warning upgrade: a missing toolchain shows ○, not ✗).
fn render_human(report: &DoctorReport) -> String {
    let mut out = String::new();
    macro_rules! line {
        ($($arg:tt)*) => {{
            out.push_str(&format!($($arg)*));
            out.push('\n');
        }};
    }

    line!("bite doctor");
    line!("{DIM}{}{RESET}", "─".repeat(60));

    // ── OS / toolchain ──
    match &report.os {
        Some(detail) => {
            line!("{}", status_line(true, "macOS 13+"));
            line!("        {DIM}{detail}{RESET}");
        }
        None => line!("{}", status_line(false, "macOS 13+")),
    }
    match &report.toolchain {
        Some(detail) => {
            line!("{}", status_line(true, "Xcode Command Line Tools"));
            line!("        {DIM}{detail}{RESET}");
        }
        None => line!(
            "{}",
            warning_line(
                "Xcode Command Line Tools",
                "not found — needed only to compile the helper from source; \
                 installs from prebuilt binaries don't need it"
            )
        ),
    }

    // ── Helper ──
    if report.helper.ok {
        let path = report.helper.path.as_deref().unwrap_or("?");
        line!("{}", status_line(true, &format!("native helper ({path})")));
        line!(
            "        {DIM}capabilities: {}{RESET}",
            report.helper.capabilities.join(", ")
        );
    } else {
        line!("{}", status_line(false, "native helper"));
        line!(
            "        {RED}{}{RESET}",
            report.helper.error.as_deref().unwrap_or_default()
        );
        // the fix is always printed: a broken helper blocks everything, and
        // the hint costs one line — gating it behind --fix used to leave
        // plain `bite doctor` runs with a red ✗ and no next step
        line!("        {DIM}→ run: bite install-helper --force{RESET}");
    }

    // ── Indexer (login item) ──
    line!("{}", indexer_lines(&report.indexer, uid()));

    // ── Per-app permission probes ──
    line!("");
    for app in &report.apps {
        line!("{}", status_line(app.ok, &app.app));
        if let Some(note) = &app.note {
            let color = if app.ok { DIM } else { RED };
            line!("        {color}{note}{RESET}");
        }
    }

    // ── Crawler Mail-automation identity ──
    if let Some(crawl) = &report.crawler_mail {
        match crawl.state.as_str() {
            "no_accounts" => {
                line!("{}", status_line(true, "crawler Mail automation"));
                line!("        {DIM}Mail has no accounts configured — nothing to index{RESET}");
            }
            "authorized" => {
                line!("{}", status_line(true, "crawler Mail automation"));
            }
            "denied" => {
                // a registered indexer's crawls do not run as this terminal,
                // so its denial is a note, not the ✗ that exit 2 stands on
                if report.indexer.installed {
                    line!("  {YELLOW}○{RESET} crawler Mail automation (this terminal)");
                } else {
                    line!("{}", status_line(false, "crawler Mail automation"));
                }
                line!(
                    "        {YELLOW}{}{RESET}",
                    crawl.detail.as_deref().unwrap_or_default()
                );
                line!(
                    "        {DIM}→ this checks the terminal doctor runs in, not the indexer, and shows no dialog; \
                     the indexer's own access shows as a blocked crawl, which `bite doctor --fix` fixes{RESET}"
                );
            }
            _ => {
                line!("        {DIM}probe failed to run{RESET}");
            }
        }
    }

    // ── A crawl that waits for a person ──
    if let Some(block) = &report.crawl_block {
        line!("{}", crawl_block_lines(block));
    }

    // ── Mail's own database on disk ──
    if let Some(lines) = mail_disk_lines(&report.mail_disk) {
        line!("{lines}");
    }

    // ── Storage ──
    line!("");
    let s = &report.storage;
    line!("{}", status_line(true, "storage"));
    line!(
        "        {DIM}data dir {} — {} (index.lance {}, bin {}, batches {}){RESET}",
        s.data_dir,
        human_size(s.total_bytes),
        human_size(s.index_bytes),
        human_size(s.bin_bytes),
        human_size(s.batches_bytes),
    );
    if s.batches_pending > 0 || s.batches_quarantined > 0 {
        line!(
            "        {DIM}batches: {} pending, {} quarantined{RESET}",
            s.batches_pending,
            s.batches_quarantined
        );
    }
    if s.scratch_removed_count > 0 {
        line!(
            "        {DIM}removed {} stale swift-build scratch ({}) — build garbage; binaries live in bin/{RESET}",
            s.scratch_removed_count,
            human_size(s.scratch_removed_bytes),
        );
    }
    if s.scratch_in_progress > 0 {
        line!(
            "        {YELLOW}{} swift-build scratch present — a build may be in progress; left alone{RESET}",
            s.scratch_in_progress,
        );
    }
    if s.scratch_pending_install_count > 0 {
        line!(
            "        {YELLOW}{} swift-build scratch present ({}) — the next `bite install-helper` run removes it{RESET}",
            s.scratch_pending_install_count,
            human_size(s.scratch_pending_install_bytes),
        );
    }
    if s.tmpdir_swept_count > 0 {
        line!(
            "        {DIM}removed {} stale bite-* entry in $TMPDIR ({}) — leaked test scratch{RESET}",
            s.tmpdir_swept_count,
            human_size(s.tmpdir_swept_bytes),
        );
    }
    if s.tmpdir_bite_entries > 50 {
        line!(
            "        {YELLOW}{} bite-* entries in $TMPDIR — likely leaked test scratch dirs, safe to delete{RESET}",
            s.tmpdir_bite_entries,
        );
    }
    // ── cargo build tree (dev checkouts only; installed copies skip) ──
    if let Some(dt) = &report.dev_target {
        line!(
            "        {DIM}cargo target {} — `cargo clean` reclaims it{RESET}",
            human_size(dt.target_bytes)
        );
    }

    // ── Agent clients ──
    line!("");
    for c in &report.clients {
        let (icon, color) = if c.installed {
            ("✓", GREEN)
        } else if c.detected {
            ("○", YELLOW)
        } else {
            (" ", DIM)
        };
        line!(
            "  {color}{icon}{RESET} {deg:<11} {DIM}{key}{RESET}",
            deg = c.display,
            key = c.key
        );
        if c.detected && !c.installed {
            line!("      {DIM}→ run `bite setup` to register the MCP server{RESET}");
        }
    }

    line!("{DIM}{}{RESET}", "─".repeat(60));
    if report.problems == 0 {
        line!("{GREEN}all checks passed{RESET}");
    } else {
        line!("{YELLOW}{} issue(s) found{RESET}", report.problems);
    }
    out
}

/// du-style byte size of a path: metadata-only walk, symlinks not followed,
/// absent paths are 0. Fast enough for the known data-dir paths.
fn tree_size(path: &std::path::Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if !ft.is_symlink() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

/// `1.2 MB`-style human-readable size (base-1024).
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

/// Sweep stale `bite-*` scratch out of `dir` ($TMPDIR). Leaked test scratch
/// (panicked/killed runs) is litter, but deleting is gated on PROOF: only
/// entries whose mtime is older than the stale window the swift-build sweep
/// shares are removed. Fresh entries may belong to a concurrently running
/// test binary; unknown mtime can't prove anything. Returns what was swept
/// (count, bytes) and how many `bite-*` entries remain.
fn sweep_stale_bite_tmpdir(
    dir: &std::path::Path,
    now: std::time::SystemTime,
) -> ((usize, u64), usize) {
    let mut swept = (0usize, 0u64);
    let mut remaining = 0usize;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (swept, remaining);
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("bite-") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            remaining += 1;
            continue;
        };
        let stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|d| d.as_secs() > crate::helper::SCRATCH_STALE_AFTER_SECS);
        if stale {
            let size = if meta.is_dir() {
                tree_size(&path)
            } else {
                meta.len()
            };
            let gone = if meta.is_dir() {
                std::fs::remove_dir_all(&path).is_ok()
            } else {
                std::fs::remove_file(&path).is_ok()
            };
            if gone {
                swept = (swept.0 + 1, swept.1 + size);
                continue;
            }
        }
        remaining += 1;
    }
    (swept, remaining)
}

/// What doctor should do with a leftover swift-build scratch dir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScratchAction {
    /// nothing present
    None,
    /// helper installed + stale: pure build garbage → doctor deletes it
    Remove,
    /// fresh scratch (helper or not): could be a concurrent install's
    /// in-flight build → report only, never delete
    ReportInProgress,
    /// no installed helper + stale: report; install-helper's start sweep
    /// will remove it on the next run
    ReportPendingInstall,
}

/// Pure decision for one scratch dir. Deletion fires ONLY when the stable
/// helper is installed (the scratch's whole purpose is producing that
/// binary — with it present the scratch is garbage) AND the dir is stale
/// (a fresh one may belong to a live concurrent build).
fn scratch_action(present: bool, helper_installed: bool, stale: bool) -> ScratchAction {
    if !present {
        ScratchAction::None
    } else if helper_installed && stale {
        ScratchAction::Remove
    } else if helper_installed {
        ScratchAction::ReportInProgress
    } else if stale {
        ScratchAction::ReportPendingInstall
    } else {
        ScratchAction::ReportInProgress
    }
}

fn status_line(ok: bool, label: &str) -> String {
    let (icon, color) = if ok { ("✓", GREEN) } else { ("✗", RED) };
    format!("  {color}{icon}{RESET} {label}")
}

/// The account doctor runs for, to name the service in launchd.
fn uid() -> u32 {
    crate::login_item::euid()
}

/// Pure and extracted like `problems_with_crawler`, so production cannot
/// stop counting while the suite stays green: only an agent that is
/// registered with no daemon is a problem.
fn problems_with_indexer(base: usize, indexer: &AgentStatus) -> usize {
    if indexer.is_problem() {
        base + 1
    } else {
        base
    }
}

/// The indexer's lines in the human report: one status line, and the next
/// step under it when there is one. Each state is a test.
fn indexer_lines(indexer: &AgentStatus, uid: u32) -> String {
    let label = indexer.label.unwrap_or(crate::login_item::LABEL);
    match indexer.state {
        State::Unavailable => {
            format!("        {DIM}indexer: needs launchd, which this system does not have{RESET}")
        }
        State::NotInstalled => match indexer.pid {
            // A daemon someone runs by hand. Registering the indexer
            // beside it would have launchd start a second one every few
            // seconds, each giving way to the first.
            Some(pid) => warning_line(
                "indexer",
                &format!(
                    "not installed, and a daemon someone runs by hand is alive (pid {pid}): \
                     stop it before `bite daemon install`, or launchd keeps starting a \
                     second one that gives way to it"
                ),
            ),
            None => warning_line(
                "indexer",
                "not installed — the index is refreshed only when a client reads mail; \
                 run `bite daemon install`",
            ),
        },
        // The daemon that is alive was not started by launchd, so
        // launchd's own copy gives way to it every few seconds: a problem,
        // like an agent with no daemon at all.
        State::Running if indexer.by_hand => format!(
            "{}\n        {DIM}→ stop it, or run `bite daemon uninstall`; launchd starts \
             its own copy every few seconds and that one gives way to it{RESET}",
            status_line(
                false,
                &format!(
                    "indexer ({label}, pid {}, run by hand, not by launchd)",
                    indexer.pid.unwrap_or_default()
                )
            )
        ),
        State::Running => {
            // `agent_status_from` sets both whenever the daemon is alive.
            debug_assert!(
                indexer.pid.is_some() && indexer.version.is_some(),
                "a running indexer names its daemon: {indexer:?}"
            );
            status_line(
                true,
                &format!(
                    "indexer ({label}, pid {}, bite {})",
                    indexer.pid.unwrap_or_default(),
                    indexer.version.as_deref().unwrap_or("?")
                ),
            )
        }
        State::Starting => status_line(true, &format!("indexer ({label}, starting)")),
        State::NotRunning => format!(
            "{}\n        {DIM}→ `launchctl print gui/{uid}/{label}` says why; then \
             `bite daemon uninstall` and `bite daemon install`{RESET}",
            status_line(false, &format!("indexer ({label}, not running)"))
        ),
    }
}

/// The blocked crawl's lines in the human report: a failing status line
/// naming the reason, and the fix under it. Tokens only.
fn crawl_block_lines(block: &CrawlBlock) -> String {
    let probe = block
        .probe
        .as_deref()
        .map(|probe| format!(" (probe {probe})"))
        .unwrap_or_default();
    let (what, fix) = match block.reason.as_str() {
        "needs_permission" => (
            "crawl blocked: the indexer may not control Mail",
            "run `bite doctor --fix`: it opens Settings and has launchd run the probe as \
             the indexer, whose dialog asks for the process that crawls",
        ),
        "mail_not_running" => (
            "crawl blocked: Mail is not running",
            "open Mail; bite never opens it, and the indexer resumes within minutes",
        ),
        _ => ("crawl blocked", "`bite index status` says more"),
    };
    let what = if matches!(
        block.reason.as_str(),
        "needs_permission" | "mail_not_running"
    ) {
        format!("{what}{probe}")
    } else {
        format!("{what} ({}){probe}", block.reason)
    };
    format!("{}\n        {DIM}→ {fix}{RESET}", status_line(false, &what))
}

/// Warning variant of the `status_line` family: yellow ○ + a DIM note on
/// the next line. Warnings are honest-but-not-failing — they never count
/// toward `problems`/exit 2, so the icon must not read as an error (a red
/// ✗ for something doctor deliberately does not count lied about the exit
/// code).
fn warning_line(label: &str, note: &str) -> String {
    format!("  {YELLOW}○{RESET} {label}\n        {DIM}{note}{RESET}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn human_size_units() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1024 * 1024 * 37), "37.0 MB");
        assert_eq!(human_size(1024u64.pow(3) * 2), "2.0 GB");
    }

    #[test]
    fn tree_size_sums_files_and_skips_symlinks() {
        let dir = tempfile::Builder::new()
            .prefix("bite-doctor-tests-")
            .tempdir()
            .unwrap();
        std::fs::write(dir.path().join("a"), vec![0u8; 100]).unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub").join("b"), vec![0u8; 50]).unwrap();
        // a big regular file that must be counted only ONE — the symlink to
        // it must not be followed into a second count
        let target = dir.path().join("target");
        std::fs::write(&target, vec![0u8; 4096]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, dir.path().join("link")).unwrap();
        assert_eq!(tree_size(dir.path()), 100 + 50 + 4096);
        assert_eq!(tree_size(&dir.path().join("missing")), 0);
    }

    #[test]
    fn tmpdir_sweep_only_provably_stale() {
        let dir = tempfile::Builder::new()
            .prefix("bite-doctor-tests-")
            .tempdir()
            .unwrap();
        // fresh entries → kept (a concurrent test binary may own them)
        std::fs::create_dir(dir.path().join("bite-clients-live")).unwrap();
        std::fs::write(dir.path().join("bite-fresh-file"), b"").unwrap();
        // non-bite entries → never touched, never counted
        std::fs::create_dir(dir.path().join("unrelated")).unwrap();
        std::fs::create_dir(dir.path().join("biteBUTnot")).unwrap();

        let (swept, remaining) = sweep_stale_bite_tmpdir(dir.path(), std::time::SystemTime::now());
        assert_eq!(swept, (0, 0));
        assert_eq!(remaining, 2); // only the fresh bite-* pair
        assert!(dir.path().join("bite-clients-live").exists());
        assert!(dir.path().join("bite-fresh-file").exists());
        assert!(dir.path().join("unrelated").exists());

        // stale dir + stale file (mtime forced past the window) → swept,
        // with sizes (tree for dirs, len for files) and names still exact
        #[cfg(unix)]
        {
            std::fs::create_dir(dir.path().join("bite-index-1")).unwrap();
            std::fs::write(dir.path().join("bite-fifo-42"), vec![0u8; 100]).unwrap();
            std::fs::write(dir.path().join("bite-index-1").join("leaf"), vec![0u8; 28]).unwrap();
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
            for name in ["bite-index-1", "bite-fifo-42"] {
                let f = std::fs::File::open(dir.path().join(name)).unwrap();
                f.set_times(std::fs::FileTimes::new().set_modified(old))
                    .unwrap();
            }
            let (swept, remaining) =
                sweep_stale_bite_tmpdir(dir.path(), std::time::SystemTime::now());
            assert_eq!(swept, (2, 128)); // dir tree (28) + file (100)
            assert_eq!(remaining, 2);
            assert!(!dir.path().join("bite-index-1").exists());
            assert!(!dir.path().join("bite-fifo-42").exists());
        }

        // missing dir → zero swept, zero remaining, no panic
        let (swept, remaining) =
            sweep_stale_bite_tmpdir(&dir.path().join("missing"), std::time::SystemTime::now());
        assert_eq!(swept, (0, 0));
        assert_eq!(remaining, 0);
    }

    #[test]
    fn tmpdir_sweep_boundary_is_exclusive() {
        #[cfg(unix)]
        {
            let dir = tempfile::Builder::new()
                .prefix("bite-doctor-tests-")
                .tempdir()
                .unwrap();
            let p = dir.path().join("bite-edge");
            std::fs::write(&p, b"x").unwrap();
            let mtime = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
            let f = std::fs::File::open(&p).unwrap();
            f.set_times(std::fs::FileTimes::new().set_modified(mtime))
                .unwrap();
            drop(f);
            let h24 = std::time::Duration::from_secs(crate::helper::SCRATCH_STALE_AFTER_SECS);
            // exactly 24h old — the policy is strictly `>`, so it must stay
            let (swept, remaining) = sweep_stale_bite_tmpdir(dir.path(), mtime + h24);
            assert_eq!(swept, (0, 0));
            assert_eq!(remaining, 1);
            // one second past the window → gone
            let (swept, remaining) = sweep_stale_bite_tmpdir(
                dir.path(),
                mtime + h24 + std::time::Duration::from_secs(1),
            );
            assert_eq!(swept, (1, 1));
            assert_eq!(remaining, 0);
            assert!(!p.exists());
        }
    }

    #[test]
    fn scratch_delete_only_when_installed_and_stale() {
        use ScratchAction as A;
        // nothing present → nothing to do, regardless of state
        assert_eq!(scratch_action(false, false, false), A::None);
        assert_eq!(scratch_action(false, true, true), A::None);
        // installed + stale → doctor deletes the garbage
        assert_eq!(scratch_action(true, true, true), A::Remove);
        // installed + FRESH → possibly a concurrent install's live build:
        // report only (deleting would reintroduce the concurrent-install race)
        assert_eq!(scratch_action(true, true, false), A::ReportInProgress);
        // not installed + stale → report; install-helper's start sweep removes it
        assert_eq!(scratch_action(true, false, true), A::ReportPendingInstall);
        // not installed + fresh → recent failed/in-progress compile: report only
        assert_eq!(scratch_action(true, false, false), A::ReportInProgress);
    }

    #[test]
    fn app_state_mapping_workable_vs_denied() {
        // granted (incl. write-only Mail) → clean, no note
        assert_eq!(app_state_note("authorized"), (true, None));
        assert_eq!(app_state_note("write_only"), (true, None));
        // pending first-use prompt is fine — that's the normal fresh install
        assert_eq!(
            app_state_note("not_determined"),
            (
                true,
                Some("a system prompt appears on first use".to_string())
            )
        );
        assert_eq!(
            app_state_note("will_prompt_on_first_use"),
            (
                true,
                Some("a system prompt appears on first use".to_string())
            )
        );
        // denials and missing apps are the real problems
        assert_eq!(
            app_state_note("denied"),
            (false, Some("denied in System Settings".to_string()))
        );
        assert_eq!(
            app_state_note("restricted"),
            (false, Some("denied in System Settings".to_string()))
        );
        assert_eq!(
            app_state_note("denied_or_unavailable"),
            (false, Some("denied or app missing".to_string()))
        );
        assert_eq!(
            app_state_note("app_missing"),
            (false, Some("app not installed".to_string()))
        );
        // unknown future states stay workable and surface themselves
        assert_eq!(
            app_state_note("someday_new_state"),
            (true, Some("someday_new_state".to_string()))
        );
    }

    /// The indexer in `state`, as a report carries it.
    fn indexer_in(state: State) -> AgentStatus {
        let registered = matches!(state, State::Starting | State::Running | State::NotRunning);
        AgentStatus {
            available: state != State::Unavailable,
            installed: registered,
            alive: state == State::Running,
            pid: (state == State::Running).then_some(4242),
            version: (state == State::Running).then(|| "0.6.0".to_string()),
            by_hand: false,
            state,
            label: (state != State::Unavailable).then_some(crate::login_item::LABEL),
            plist: (state != State::Unavailable)
                .then(|| "/Users/x/Library/LaunchAgents/dev.ktesio.bite.indexer.plist".to_string()),
            program: registered.then(|| "/x/.cargo/bin/bite".to_string()),
            tick_age_ms: None,
        }
    }

    fn sample_report() -> DoctorReport {
        DoctorReport {
            os: Some("macOS 15 (major 15)".to_string()),
            toolchain: Some("/usr/bin/swiftc".to_string()),
            helper: HelperStatus {
                ok: true,
                path: Some("/x/bite/bin/bite-helper".to_string()),
                capabilities: vec!["calendar".to_string(), "mail".to_string()],
                error: None,
            },
            apps: vec![
                AppStatus {
                    app: "calendar".to_string(),
                    state: "authorized".to_string(),
                    ok: true,
                    note: None,
                },
                AppStatus {
                    app: "reminders".to_string(),
                    state: "denied".to_string(),
                    ok: false,
                    note: Some("denied in System Settings".to_string()),
                },
            ],
            crawler_mail: Some(CrawlerMailStatus {
                state: "denied".to_string(),
                detail: Some("not authorized".to_string()),
            }),
            crawl_block: None,
            mail_disk: MailDiskViews::default(),
            indexer: indexer_in(State::NotInstalled),
            storage: StorageReport {
                data_dir: "/x/bite".to_string(),
                total_bytes: 4096,
                index_bytes: 2048,
                bin_bytes: 1024,
                batches_bytes: 512,
                batches_pending: 1,
                batches_quarantined: 2,
                scratch_removed_count: 1,
                scratch_removed_bytes: 700,
                scratch_in_progress: 0,
                scratch_pending_install_count: 0,
                scratch_pending_install_bytes: 0,
                tmpdir_bite_entries: 3,
                tmpdir_swept_count: 2,
                tmpdir_swept_bytes: 900,
            },
            dev_target: Some(DevTarget {
                root: "/ws".to_string(),
                target_bytes: 3 * 1024 * 1024 * 1024,
            }),
            clients: vec![
                ClientStatus {
                    key: "claude".to_string(),
                    display: "Claude Code".to_string(),
                    detected: true,
                    installed: true,
                },
                ClientStatus {
                    key: "codex".to_string(),
                    display: "Codex CLI".to_string(),
                    detected: true,
                    installed: false,
                },
            ],
            problems: 1,
        }
    }

    #[test]
    fn json_report_has_every_section() {
        let v = serde_json::to_value(sample_report()).unwrap();
        for key in [
            "os",
            "toolchain",
            "helper",
            "apps",
            "crawler_mail",
            "crawl_block",
            "mail_disk",
            "indexer",
            "storage",
            "clients",
            "problems",
        ] {
            assert!(v.get(key).is_some(), "missing top-level key {key}");
        }
        // the indexer is the object `bite daemon status` prints
        assert_eq!(v["indexer"]["state"], "not_installed");
        assert_eq!(v["indexer"]["installed"], false);
        // helper shape: path + capabilities when up
        assert_eq!(v["helper"]["path"], "/x/bite/bin/bite-helper");
        assert_eq!(v["helper"]["capabilities"][0], "calendar");
        // app rows carry the raw state next to the verdict
        assert_eq!(v["apps"][1]["state"], "denied");
        assert_eq!(v["apps"][1]["ok"], false);
        // storage sizes are raw bytes (scripts do their own units)
        assert_eq!(v["storage"]["total_bytes"], 4096);
        assert_eq!(v["storage"]["batches_quarantined"], 2);
        // clients expose the tri-state the human icons encode
        assert_eq!(v["clients"][0]["installed"], true);
        assert_eq!(v["clients"][1]["detected"], true);
        assert_eq!(v["clients"][1]["installed"], false);
        // problems mirrors the exit-code contract (0 clean / 2 problems)
        assert_eq!(v["problems"], 1);
    }

    #[test]
    fn json_report_helper_down_has_no_apps() {
        let mut r = sample_report();
        r.helper = HelperStatus {
            ok: false,
            path: None,
            capabilities: Vec::new(),
            error: Some("no Swift toolchain found".to_string()),
        };
        r.apps.clear();
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["helper"]["ok"], false);
        assert_eq!(v["helper"]["error"], "no Swift toolchain found");
        // empty apps = not probed (helper down), not "all granted"
        assert_eq!(v["apps"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn json_report_installed_copy_has_no_dev_target() {
        let mut r = sample_report();
        r.dev_target = None;
        let v = serde_json::to_value(&r).unwrap();
        assert!(v.get("dev_target").is_some(), "key must exist");
        assert_eq!(v["dev_target"], serde_json::Value::Null);
        let text = render_human(&r);
        assert!(!text.contains("cargo target"), "got: {text}");
    }

    /// docs/permissions.md must carry the full `--json` skeleton, and the
    /// skeleton must match what serde actually emits — key-for-key at every
    /// nesting level, in both directions: a report field added or renamed
    /// without a doc update reds CI, and a documented key the report no
    /// longer emits reds CI too. Scalar values in the doc are illustrative;
    /// only the key sets are pinned.
    #[test]
    fn json_shape_is_documented_and_in_sync() {
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/permissions.md"),
        )
        .expect("read docs/permissions.md");
        let section = doc
            .split("\n## ")
            .find(|s| s.starts_with("`bite doctor --json` shape"))
            .expect("docs/permissions.md must keep a `## `bite doctor --json` shape` section");
        let fenced = section
            .split("```")
            .nth(1)
            .expect("the shape section must open with a fenced ```json skeleton");
        let fenced = fenced.strip_prefix("json").unwrap_or(fenced).trim();
        let documented = serde_json::from_str::<serde_json::Value>(fenced)
            .expect("the documented skeleton must be valid JSON");
        // Every optional object filled in, so its keys are compared too.
        let mut report = sample_report();
        report.crawl_block = Some(CrawlBlock {
            reason: "needs_permission".to_string(),
            probe: Some("mail_automation:-1743".to_string()),
            age_ms: Some(120_000),
        });
        report.mail_disk = MailDiskViews {
            terminal: Some("ready"),
            indexer: Some("no_access"),
        };
        let live = serde_json::to_value(report).unwrap();

        fn assert_same_keys(path: &str, doc: &serde_json::Value, live: &serde_json::Value) {
            let (Some(doc_obj), Some(live_obj)) = (doc.as_object(), live.as_object()) else {
                assert!(
                    doc.as_object().is_none(),
                    "{path}: documented as an object but serialization emits {live:?} \
                     — update docs/permissions.md"
                );
                return;
            };
            let mut doc_keys: Vec<&String> = doc_obj.keys().collect();
            let mut live_keys: Vec<&String> = live_obj.keys().collect();
            doc_keys.sort();
            live_keys.sort();
            assert_eq!(
                doc_keys, live_keys,
                "docs/permissions.md `--json` skeleton and the serialized report disagree \
                 at `{path}` — documented {doc_keys:?} vs emitted {live_keys:?} (update \
                 both sides together)"
            );
            for (key, doc_val) in doc_obj {
                let live_val = &live_obj[key];
                let child = format!("{path}.{key}");
                match (doc_val, live_val) {
                    (serde_json::Value::Array(d), serde_json::Value::Array(l)) => {
                        if let (Some(first), Some(live_first)) = (d.first(), l.first()) {
                            assert_same_keys(&child, first, live_first);
                        }
                    }
                    _ => assert_same_keys(&child, doc_val, live_val),
                }
            }
        }

        assert_same_keys("report", &documented, &live);
    }

    #[test]
    fn dev_target_matches_only_real_workspace_checkouts() {
        // …/ws/target/debug/bite — a real dev checkout: detected + sized.
        let ws = tempfile::tempdir().unwrap();
        let profile_dir = ws.path().join("target").join("debug");
        std::fs::create_dir_all(&profile_dir).unwrap();
        std::fs::write(ws.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(profile_dir.join("bite"), b"bin").unwrap();
        let dt = detect_dev_target_at(&profile_dir.join("bite")).expect("checkout detected");
        assert_eq!(dt.root, ws.path().display().to_string());
        assert_eq!(dt.target_bytes, 3); // the one file we wrote

        // no Cargo.toml at the root → installed-copy layout, stays quiet
        std::fs::remove_file(ws.path().join("Cargo.toml")).unwrap();
        assert!(detect_dev_target_at(&profile_dir.join("bite")).is_none());

        // exe in a plain bin dir (e.g. ~/.local/bin) → never matches
        let bin = tempfile::tempdir().unwrap();
        assert!(detect_dev_target_at(&bin.path().join("bite")).is_none());
    }

    #[test]
    fn human_render_keeps_the_classic_shape() {
        let text = render_human(&sample_report());
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(lines[0], "bite doctor");
        // verdict line is the last content line (before the trailing "")
        let last = lines[lines.len() - 2];
        assert!(last.contains("1 issue(s) found"), "got: {last}");
        // per-app note and fix-free helper failure text
        assert!(text.contains("denied in System Settings"));
        assert!(!text.contains("→ run: bite install-helper --force"));
        // storage detail keeps the human units
        assert!(text.contains("data dir /x/bite — 4.0 KB (index.lance 2.0 KB"));
        // client tri-state renders with the setup hint for detected-only
        assert!(text.contains("→ run `bite setup` to register the MCP server"));
        // every line ends with a newline
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn human_render_helper_fix_hint_always_prints() {
        // the old behavior printed the fix only with --fix, leaving a plain
        // `bite doctor` with a red ✗ and no next step — the hint is now
        // unconditional (the helper being down blocks everything)
        let mut r = sample_report();
        r.helper.ok = false;
        r.helper.path = None;
        r.helper.capabilities = Vec::new();
        r.helper.error = Some("boom".to_string());
        let text = render_human(&r);
        assert!(text.contains("→ run: bite install-helper --force"));
    }

    #[test]
    fn toolchain_missing_renders_warning_not_failure() {
        // the toolchain is informational by design (never counted) — the
        // icon must match that contract: yellow ○ + note, not a red ✗
        let mut r = sample_report();
        r.toolchain = None;
        r.problems = 0;
        let text = render_human(&r);
        let line = text
            .lines()
            .find(|l| l.contains("Xcode Command Line Tools"))
            .expect("toolchain line present");
        assert!(line.contains(YELLOW) && line.contains('○'), "got: {line}");
        assert!(!line.contains(RED) && !line.contains('✗'), "got: {line}");
        assert!(text.contains("compile the helper from source"));
        assert!(text.contains("all checks passed"), "warnings never count");
    }

    #[test]
    fn crawler_denied_is_a_problem_other_states_are_not() {
        // denied = the one state that needs fixing (exit 2, matching the ✗)
        assert!(crawler_state_is_problem("denied"));
        // healthy system / nothing to index / probe couldn't run: no count
        assert!(!crawler_state_is_problem("authorized"));
        assert!(!crawler_state_is_problem("no_accounts"));
        assert!(!crawler_state_is_problem("failed"));
    }

    #[test]
    fn crawler_denied_adds_one_problem_everything_else_adds_none() {
        // the COUNTING is pinned separately from the predicate, so a
        // production call site that stops consulting it fails here
        let status = |state: &str| {
            Some(CrawlerMailStatus {
                state: state.to_string(),
                detail: None,
            })
        };
        assert_eq!(problems_with_crawler(3, &status("denied"), false), 4);
        assert_eq!(problems_with_crawler(3, &status("authorized"), false), 3);
        assert_eq!(problems_with_crawler(3, &status("no_accounts"), false), 3);
        assert_eq!(problems_with_crawler(3, &status("failed"), false), 3);
        // no probe at all (bite-crawl not installed) → no count either
        assert_eq!(problems_with_crawler(3, &None, false), 3);
        // a registered indexer's crawls do not run as this terminal
        assert_eq!(problems_with_crawler(3, &status("denied"), true), 3);
    }

    /// int-wnwg1w#ac4: `bite doctor` lists the indexer with its state and
    /// names `bite daemon install` when it is not installed. Not installed
    /// is a warning in the yellow an unregistered agent CLI gets, and it
    /// is not counted.
    #[test]
    fn an_indexer_that_is_not_installed_is_a_warning_naming_the_command() {
        let mut r = sample_report();
        r.problems = 0;
        let text = render_human(&r);
        assert!(
            text.contains(&format!("{YELLOW}○{RESET} indexer")),
            "got: {text}"
        );
        assert!(text.contains("run `bite daemon install`"), "got: {text}");
        assert!(text.contains("all checks passed"), "got: {text}");
        assert_eq!(
            problems_with_indexer(3, &indexer_in(State::NotInstalled)),
            3
        );
    }

    #[test]
    fn a_daemon_by_hand_under_no_login_item_is_named() {
        let mut r = sample_report();
        r.problems = 0;
        r.indexer = AgentStatus {
            installed: false,
            alive: true,
            pid: Some(4242),
            version: Some("0.6.0".to_string()),
            ..indexer_in(State::NotInstalled)
        };
        let text = render_human(&r);
        assert!(
            text.contains("a daemon someone runs by hand is alive (pid 4242)"),
            "got: {text}"
        );
        assert!(!text.contains("run `bite daemon install`"), "got: {text}");
        assert_eq!(problems_with_indexer(0, &r.indexer), 0);
    }

    /// int-wnwg1w#ac4: registered with no daemon is a problem, and the fix
    /// says where to look.
    #[test]
    fn an_installed_indexer_without_a_daemon_is_a_problem() {
        let mut r = sample_report();
        r.indexer = indexer_in(State::NotRunning);
        r.problems = problems_with_indexer(1, &r.indexer);
        assert_eq!(r.problems, 2);
        let text = render_human(&r);
        assert!(
            text.contains(&format!(
                "{RED}✗{RESET} indexer (dev.ktesio.bite.indexer, not running)"
            )),
            "got: {text}"
        );
        assert!(
            text.contains(&format!(
                "`launchctl print gui/{}/{}` says why",
                uid(),
                crate::login_item::LABEL
            )),
            "got: {text}"
        );
        assert!(text.contains("2 issue(s) found"), "got: {text}");
    }

    /// int-6e1r07 (dec-tezz3e): a daemon run by hand under a registered
    /// agent is counted and named, with what to do.
    #[test]
    fn a_daemon_by_hand_under_a_registered_agent_is_a_problem() {
        let mut r = sample_report();
        r.indexer = AgentStatus {
            by_hand: true,
            ..indexer_in(State::Running)
        };
        r.problems = problems_with_indexer(1, &r.indexer);
        assert_eq!(r.problems, 2);
        let text = render_human(&r);
        assert!(
            text.contains(&format!(
                "{RED}✗{RESET} indexer (dev.ktesio.bite.indexer, pid 4242, run by hand, not by launchd)"
            )),
            "got: {text}"
        );
        assert!(text.contains("`bite daemon uninstall`"), "got: {text}");
        assert!(text.contains("2 issue(s) found"), "got: {text}");
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["indexer"]["by_hand"], true);
    }

    #[test]
    fn a_running_or_starting_indexer_is_clean() {
        for state in [State::Running, State::Starting] {
            let indexer = indexer_in(state);
            assert_eq!(problems_with_indexer(3, &indexer), 3, "{state:?}");
        }
        let mut r = sample_report();
        r.problems = 0;
        r.indexer = indexer_in(State::Running);
        let text = render_human(&r);
        assert!(
            text.contains(&format!(
                "{GREEN}✓{RESET} indexer (dev.ktesio.bite.indexer, pid 4242, bite 0.6.0)"
            )),
            "got: {text}"
        );
        r.indexer = indexer_in(State::Starting);
        let text = render_human(&r);
        assert!(
            text.contains(&format!(
                "{GREEN}✓{RESET} indexer (dev.ktesio.bite.indexer, starting)"
            )),
            "got: {text}"
        );
    }

    #[test]
    fn an_unavailable_indexer_is_not_counted() {
        let mut r = sample_report();
        r.problems = 0;
        r.indexer = indexer_in(State::Unavailable);
        assert_eq!(problems_with_indexer(3, &r.indexer), 3);
        let text = render_human(&r);
        let line = text
            .lines()
            .find(|l| l.contains("indexer: needs launchd"))
            .expect("the indexer line");
        assert!(line.contains(DIM), "got: {line}");
        assert!(
            !line.contains('✗') && !line.contains('○') && !line.contains('✓'),
            "got: {line}"
        );
    }

    #[test]
    fn fix_panes_dedupe_automation_and_skip_app_missing() {
        let app = |name: &str, state: &str, ok: bool| AppStatus {
            app: name.to_string(),
            state: state.to_string(),
            ok,
            note: None,
        };
        // nothing denied → nothing opens
        assert!(fix_panes(&[app("calendar", "authorized", true)], &[]).is_empty());
        // three automation-gated apps denied → ONE Privacy_Automation open,
        // not three identical windows
        assert_eq!(
            fix_panes(
                &[
                    app("mail", "denied", false),
                    app("notes", "denied", false),
                    app("messages", "denied", false),
                ],
                &[]
            ),
            vec!["Privacy_Automation"]
        );
        // distinct surfaces stay in first-seen order
        assert_eq!(
            fix_panes(
                &[
                    app("reminders", "denied", false),
                    app("mail", "denied", false),
                    app("contacts", "denied", false),
                    app("calendar", "denied", false),
                ],
                &[]
            ),
            vec![
                "Privacy_Reminders",
                "Privacy_Automation",
                "Privacy_Contacts",
                "Privacy_Calendars"
            ]
        );
        // a missing app has no Settings checkbox to grant — no pane opens
        assert!(fix_panes(&[app("calendar", "app_missing", false)], &[]).is_empty());
        // …but it doesn't suppress the panes of genuinely denied siblings
        assert_eq!(
            fix_panes(
                &[
                    app("calendar", "app_missing", false),
                    app("contacts", "denied", false),
                ],
                &[]
            ),
            vec!["Privacy_Contacts"]
        );
        // probe errors (state "error") still get the generic automation pane
        assert_eq!(
            fix_panes(&[app("messages", "error", false)], &[]),
            vec!["Privacy_Automation"]
        );
    }

    #[test]
    fn human_render_clean_report_passes() {
        let mut r = sample_report();
        r.problems = 0;
        let text = render_human(&r);
        assert!(text.contains("all checks passed"));
        assert!(!text.contains("issue(s) found"));
    }

    /// The crawl state as `read_crawl_state_from` gives it.
    fn seen(state: &str, reason: Option<&str>, probe: Option<&str>) -> crate::daemon::Seen {
        crate::daemon::Seen {
            state: state.to_string(),
            bulk: false,
            terminal: true,
            last_completed_ms: None,
            backfill_edge_ms: None,
            backfill_complete: false,
            backfill_gaps: Vec::new(),
            backfill_skip: None,
            updated_at_ms: Some(1_000),
            failures: 0,
            reason: reason.map(str::to_string),
            probe: probe.map(str::to_string),
        }
    }

    fn block(reason: &str) -> CrawlBlock {
        CrawlBlock {
            reason: reason.to_string(),
            probe: Some("mail_automation:-1743".to_string()),
            age_ms: Some(60_000),
        }
    }

    /// int-s3zjz1#ac5: a crawl state `blocked` with no crawler alive is a
    /// block, in tokens, and counts as one problem; anything else is none.
    #[test]
    fn a_blocked_crawl_with_no_crawler_alive_is_a_problem() {
        let blocked = seen(
            "blocked",
            Some("needs_permission"),
            Some("mail_automation:-1743"),
        );
        assert_eq!(
            crawl_block_from(&blocked, false, 61_000),
            Some(block("needs_permission"))
        );
        // A crawler that is alive is the indexer's re-probe: it writes its
        // own word, and nothing waits for a person yet.
        assert_eq!(crawl_block_from(&blocked, true, 61_000), None);
        // A reason that was not a token reads `unknown`.
        assert_eq!(
            crawl_block_from(&seen("blocked", None, None), false, 500),
            Some(CrawlBlock {
                reason: "unknown".to_string(),
                probe: None,
                age_ms: Some(0),
            })
        );
        for state in ["done", "failed", "waiting_mail", "never_run", "unknown"] {
            assert_eq!(
                crawl_block_from(&seen(state, None, None), false, 61_000),
                None,
                "{state}"
            );
        }
        assert_eq!(
            problems_with_crawl_block(3, &Some(block("needs_permission"))),
            4
        );
        assert_eq!(
            problems_with_crawl_block(3, &Some(block("mail_not_running"))),
            4
        );
        assert_eq!(problems_with_crawl_block(3, &None), 3);
    }

    /// int-s3zjz1#ac5 (dec-83tkc1): only a block for Mail automation is
    /// fixed by asking, and only as the indexer; Mail not running is the
    /// person's to open.
    #[test]
    fn the_fix_for_a_block_asks_as_the_indexer_or_says_to_install_it() {
        let registered = indexer_in(State::Running);
        let absent = indexer_in(State::NotInstalled);
        let no_launchd = indexer_in(State::Unavailable);
        let needs = asks_from(Some(&block("needs_permission")), vec![]);
        assert_eq!(block_fix(&needs, &registered), BlockFix::AskAsIndexer);
        assert_eq!(
            block_fix(&needs, &indexer_in(State::NotRunning)),
            BlockFix::AskAsIndexer,
            "registered is enough: launchd runs the probe, not the daemon"
        );
        assert_eq!(block_fix(&needs, &absent), BlockFix::InstallFirst);
        assert_eq!(block_fix(&needs, &no_launchd), BlockFix::PaneOnly);
        let only = |reason: &str| asks_from(Some(&block(reason)), vec![]);
        assert_eq!(
            block_fix(&only("mail_not_running"), &registered),
            BlockFix::Nothing
        );
        assert_eq!(block_fix(&only("unknown"), &registered), BlockFix::Nothing);
        assert_eq!(
            block_fix(&asks_from(None, vec![]), &registered),
            BlockFix::Nothing
        );
    }

    /// A mirror whose last run needed a permission is asked for through
    /// the same probe, whether or not the crawl is blocked, and is no
    /// reason on its own to ask for Mail.
    #[test]
    fn a_mirror_that_needs_a_permission_is_asked_for_as_the_indexer() {
        let registered = indexer_in(State::Running);
        let calendar = asks_from(None, vec!["calendar"]);
        assert!(!calendar.mail);
        assert_eq!(block_fix(&calendar, &registered), BlockFix::AskAsIndexer);
        assert_eq!(
            block_fix(&calendar, &indexer_in(State::NotInstalled)),
            BlockFix::InstallFirst
        );
        assert_eq!(
            block_fix(&calendar, &indexer_in(State::Unavailable)),
            BlockFix::PaneOnly
        );
        // Mail not running asks for nothing, the mirror still for itself.
        let both = asks_from(Some(&block("mail_not_running")), vec!["contacts"]);
        assert!(!both.mail);
        assert_eq!(block_fix(&both, &registered), BlockFix::AskAsIndexer);
        // The dialogs to expect, named.
        assert_eq!(calendar.dialogs(), "Calendar");
        assert_eq!(
            asks_from(Some(&block("needs_permission")), vec!["calendar"]).dialogs(),
            "Mail and Calendar"
        );
        assert_eq!(
            asks_from(None, vec!["calendar", "reminders", "contacts"]).dialogs(),
            "Calendar, Reminders and Contacts"
        );
        assert_eq!(
            asks_from(Some(&block("needs_permission")), vec![]).dialogs(),
            "Mail"
        );
        // What to answer: Mail alone also asks for any mirror not yet
        // decided; mirrors known to need it are named.
        assert_eq!(
            asks_from(Some(&block("needs_permission")), vec![]).to_answer(),
            "the dialog for Mail, and those for any of Calendar, Reminders, Contacts and \
             Notes (with Notes open) not yet decided; the indexer picks them up on its own"
        );
        assert_eq!(
            calendar.to_answer(),
            "the dialog for Calendar; the indexer picks it up on its own"
        );
        assert_eq!(
            asks_from(
                Some(&block("needs_permission")),
                vec!["calendar", "contacts"]
            )
            .to_answer(),
            "the dialogs for Mail, Calendar and Contacts; the indexer picks them up on its own"
        );
    }

    /// The mirrors `--fix` asks for are the ones whose entry in the crawl
    /// state's `mirrors` record names `needs_permission`, read as a token.
    #[test]
    fn the_mirrors_to_ask_for_are_read_from_the_mirrors_record() {
        let entry =
            |reason: Value| json!({ "synced": false, "reason": reason, "at_ms": 1, "rows": null });
        let state = json!({
            "state": "done",
            "mirrors": {
                "job_id": "crawl-1",
                "calendar": entry(json!("needs_permission")),
                "reminders": entry(json!("timeout")),
                "contacts": entry(json!("needs_permission")),
            },
        });
        assert_eq!(
            mirrors_needing_permission(Some(&state), &[]),
            vec!["calendar", "contacts"]
        );
        let synced = json!({ "mirrors": {
            "calendar": { "synced": true, "reason": null, "at_ms": 1, "rows": 3 },
            "reminders": entry(json!("pending")),
            "contacts": entry(json!("NEEDS_PERMISSION")),
        }});
        assert!(mirrors_needing_permission(Some(&synced), &[]).is_empty());
        // Only the mirrors, never another key of the record.
        let other = json!({ "mirrors": {
            "mail": entry(json!("needs_permission")),
            "job_id": "needs_permission",
            "reminders": { "reason": 5 },
        }});
        assert!(mirrors_needing_permission(Some(&other), &[]).is_empty());
        assert!(mirrors_needing_permission(Some(&json!({ "state": "done" })), &[]).is_empty());
        assert!(mirrors_needing_permission(Some(&json!({ "mirrors": [1] })), &[]).is_empty());
        assert!(mirrors_needing_permission(None, &[]).is_empty());
    }

    /// The Automation pane opens once, whether the apps or the block asked
    /// for it.
    #[test]
    fn the_automation_pane_opens_once_for_the_apps_and_the_block() {
        let app = |name: &str, ok: bool| AppStatus {
            app: name.to_string(),
            state: if ok { "authorized" } else { "denied" }.to_string(),
            ok,
            note: None,
        };
        let mail = asks_from(Some(&block("needs_permission")), vec![]);
        assert_eq!(
            panes_to_open(&[app("mail", false)], &mail, false, &[]),
            vec!["Privacy_Automation"]
        );
        assert_eq!(
            panes_to_open(&[app("reminders", false)], &mail, false, &[]),
            vec!["Privacy_Reminders", "Privacy_Automation"]
        );
        assert_eq!(
            panes_to_open(&[app("mail", true)], &mail, false, &[]),
            vec!["Privacy_Automation"]
        );
        assert!(panes_to_open(&[app("mail", true)], &Asks::default(), false, &[]).is_empty());
        assert!(panes_to_open(
            &[app("mail", true)],
            &asks_from(Some(&block("mail_not_running")), vec![]),
            false,
            &[]
        )
        .is_empty());
    }

    /// A mirror's pane opens for the mirror, once with the apps' panes,
    /// and the Automation pane only for a Mail block.
    #[test]
    fn a_mirrors_pane_opens_once_and_automation_only_for_mail() {
        let app = |name: &str, ok: bool| AppStatus {
            app: name.to_string(),
            state: if ok { "authorized" } else { "denied" }.to_string(),
            ok,
            note: None,
        };
        assert_eq!(
            panes_to_open(
                &[app("calendar", true)],
                &asks_from(None, vec!["calendar"]),
                false,
                &[]
            ),
            vec!["Privacy_Calendars"]
        );
        assert_eq!(
            panes_to_open(
                &[app("calendar", false), app("contacts", false)],
                &asks_from(None, vec!["calendar", "reminders"]),
                false,
                &[]
            ),
            vec!["Privacy_Calendars", "Privacy_Contacts", "Privacy_Reminders"]
        );
        assert_eq!(
            panes_to_open(
                &[app("mail", false)],
                &asks_from(Some(&block("needs_permission")), vec!["contacts"]),
                false,
                &[]
            ),
            vec!["Privacy_Automation", "Privacy_Contacts"]
        );
    }

    /// Notes joins the mirrors `--fix` asks for through the probe, and its
    /// pane is the Automation pane, opened once with Mail's.
    #[test]
    fn a_notes_mirror_that_needs_permission_is_asked_for_through_the_automation_pane() {
        let entry =
            |reason: Value| json!({ "synced": false, "reason": reason, "at_ms": 1, "rows": null });
        let state = json!({ "mirrors": {
            "calendar": entry(json!("needs_permission")),
            "notes": entry(json!("needs_permission")),
            "messages": entry(json!("needs_permission")),
        }});
        assert_eq!(
            mirrors_needing_permission(Some(&state), &[]),
            vec!["calendar", "notes"],
            "Messages is never asked: nothing can ask for Full Disk Access"
        );
        let notes = asks_from(None, vec!["notes"]);
        assert_eq!(
            block_fix(&notes, &indexer_in(State::Running)),
            BlockFix::AskAsIndexer
        );
        // Notes asks only while it is open: a closed Notes answers -600.
        assert_eq!(notes.dialogs(), "Notes (with Notes open)");
        assert_eq!(
            notes.to_answer(),
            "the dialog for Notes (with Notes open); the indexer picks it up on its own"
        );
        assert_eq!(
            asks_from(Some(&block("needs_permission")), vec!["calendar", "notes"]).to_answer(),
            "the dialogs for Mail, Calendar and Notes (with Notes open); the indexer picks \
             them up on its own"
        );
        assert_eq!(
            panes_to_open(&[], &notes, false, &[]),
            vec!["Privacy_Automation"]
        );
        assert_eq!(
            panes_to_open(
                &[],
                &asks_from(Some(&block("needs_permission")), vec!["notes"]),
                false,
                &[]
            ),
            vec!["Privacy_Automation"],
            "one Automation pane for Mail and Notes"
        );
        // Notes closed is no permission: nothing to ask.
        let closed = json!({ "mirrors": { "notes": entry(json!("app_not_running")) } });
        assert!(mirrors_needing_permission(Some(&closed), &[]).is_empty());
    }

    /// A mirror whose last run was `full_disk_access` opens the Full Disk
    /// Access pane, once, and asks nothing: it is no reason to run the
    /// probe, which has no dialog for it.
    #[test]
    fn full_disk_access_opens_its_pane_and_asks_nothing() {
        let entry =
            |reason: Value| json!({ "synced": false, "reason": reason, "at_ms": 1, "rows": null });
        let messages = json!({ "mirrors": {
            "calendar": { "synced": true, "reason": null, "at_ms": 1, "rows": 3 },
            "messages": entry(json!("full_disk_access")),
        }});
        assert!(needs_full_disk_access(Some(&messages), &[]));
        assert!(mirrors_needing_permission(Some(&messages), &[]).is_empty());
        let asks = asks_from(None, mirrors_needing_permission(Some(&messages), &[]));
        assert!(!asks.any());
        assert_eq!(
            block_fix(&asks, &indexer_in(State::Running)),
            BlockFix::Nothing,
            "no probe for Full Disk Access alone"
        );
        assert_eq!(
            panes_to_open(&[], &asks, true, &[]),
            vec!["Privacy_AllFiles"]
        );
        // Beside the apps' and a mirror's panes, once.
        let app = |name: &str| AppStatus {
            app: name.to_string(),
            state: "denied".to_string(),
            ok: false,
            note: None,
        };
        assert_eq!(
            panes_to_open(&[app("mail")], &asks_from(None, vec!["notes"]), true, &[]),
            vec!["Privacy_Automation", "Privacy_AllFiles"]
        );
        // Any other word, or no record, opens nothing for it.
        for state in [
            json!({ "mirrors": { "messages": entry(json!("read_failed")) } }),
            json!({ "mirrors": { "messages": entry(json!("FULL_DISK_ACCESS")) } }),
            json!({ "mirrors": { "job_id": "full_disk_access" } }),
            json!({ "state": "done" }),
        ] {
            assert!(!needs_full_disk_access(Some(&state), &[]), "{state}");
        }
        assert!(!needs_full_disk_access(None, &[]));
        // What --fix says names no path and says it cannot be asked for.
        assert!(FULL_DISK_ACCESS_NOTE.contains("nothing can ask for"));
        assert!(FULL_DISK_ACCESS_NOTE.contains("`bite daemon status` names under `program`"));
        assert!(FULL_DISK_ACCESS_NOTE.contains("not to `bite-crawl`"));
        assert!(!FULL_DISK_ACCESS_NOTE.contains('/'));
    }

    /// int-qb8863#ac4: `--fix` leaves out what the person left out of the
    /// index: no ask (so no probe dialog for it), no app pane and no Full
    /// Disk Access pane for an excluded source, whatever the last pass
    /// wrote for it; the sources still read are untouched.
    #[test]
    fn fix_leaves_out_the_sources_left_out_of_the_index() {
        let entry =
            |reason: &str| json!({ "synced": false, "reason": reason, "at_ms": 1, "rows": null });
        let state = json!({ "mirrors": {
            "calendar": entry("needs_permission"),
            "notes": entry("needs_permission"),
            "messages": entry("full_disk_access"),
        }});
        let excluded =
            |list: &[&str]| -> Vec<String> { list.iter().map(|s| s.to_string()).collect() };
        let notes_messages = excluded(&["notes", "messages"]);

        // Nothing left out: Calendar and Notes are asked, Messages' pane opens.
        assert_eq!(
            mirrors_needing_permission(Some(&state), &[]),
            vec!["calendar", "notes"]
        );
        assert!(needs_full_disk_access(Some(&state), &[]));

        // Notes and Messages left out: only Calendar is asked, and no Full
        // Disk Access pane.
        let mirrors = mirrors_needing_permission(Some(&state), &notes_messages);
        assert_eq!(mirrors, vec!["calendar"]);
        assert!(!needs_full_disk_access(Some(&state), &notes_messages));
        let asks = asks_from(None, mirrors);
        assert_eq!(asks.dialogs(), "Calendar");

        // Every asked source left out: nothing to ask, so no probe runs.
        let all = excluded(&["calendar", "reminders", "contacts", "notes", "messages"]);
        let asks = asks_from(None, mirrors_needing_permission(Some(&state), &all));
        assert!(!asks.any());
        assert_eq!(
            block_fix(&asks, &indexer_in(State::Running)),
            BlockFix::Nothing,
            "no probe for a source left out"
        );

        // No pane for a denied app that is left out; the others still open.
        let app = |name: &str| AppStatus {
            app: name.to_string(),
            state: "denied".to_string(),
            ok: false,
            note: None,
        };
        assert_eq!(
            fix_panes(&[app("contacts"), app("notes")], &[]),
            vec!["Privacy_Contacts", "Privacy_Automation"]
        );
        assert_eq!(
            fix_panes(
                &[app("contacts"), app("notes")],
                &excluded(&["contacts", "notes"])
            ),
            Vec::<&str>::new()
        );
        assert_eq!(
            fix_panes(&[app("mail"), app("notes")], &excluded(&["notes"])),
            vec!["Privacy_Automation"],
            "Mail cannot be left out, and still needs the Automation pane"
        );
        assert_eq!(
            panes_to_open(
                &[app("messages"), app("reminders")],
                &asks_from(None, Vec::new()),
                needs_full_disk_access(Some(&state), &notes_messages),
                &notes_messages,
            ),
            vec!["Privacy_Reminders"]
        );
    }

    /// int-s3zjz1#ac5: the report names the block's reason and its fix.
    #[test]
    fn a_blocked_crawl_is_named_with_its_fix() {
        let mut r = sample_report();
        r.crawl_block = Some(block("needs_permission"));
        let text = render_human(&r);
        assert!(
            text.contains(&format!(
                "{RED}✗{RESET} crawl blocked: the indexer may not control Mail (probe mail_automation:-1743)"
            )),
            "{text}"
        );
        assert!(text.contains("run `bite doctor --fix`"), "{text}");

        r.crawl_block = Some(CrawlBlock {
            probe: Some("mail_automation:-600".to_string()),
            ..block("mail_not_running")
        });
        let text = render_human(&r);
        assert!(
            text.contains("crawl blocked: Mail is not running (probe mail_automation:-600)"),
            "{text}"
        );
        assert!(text.contains("open Mail; bite never opens it"), "{text}");
        assert!(!text.contains("bite doctor --fix`: it opens"), "{text}");

        r.crawl_block = Some(CrawlBlock {
            probe: None,
            ..block("unknown")
        });
        let text = render_human(&r);
        assert!(text.contains("crawl blocked (unknown)"), "{text}");
        assert!(text.contains("`bite index status` says more"), "{text}");

        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(
            v["crawl_block"],
            serde_json::json!({ "reason": "unknown", "probe": null, "age_ms": 60_000 })
        );
        r.crawl_block = None;
        let text = render_human(&r);
        assert!(!text.contains("crawl blocked"), "{text}");
        assert_eq!(
            serde_json::to_value(&r).unwrap()["crawl_block"],
            serde_json::Value::Null
        );
    }

    /// The crawler's own Mail check speaks for the terminal, and says so.
    #[test]
    fn a_denied_crawler_probe_says_whose_access_it_checked() {
        let text = render_human(&sample_report());
        assert!(
            text.contains("this checks the terminal doctor runs in, not the indexer"),
            "{text}"
        );
        assert!(!text.contains("from your terminal"), "{text}");
    }

    // ── Mail's own database on disk (int-bc6pqk#ac3) ──

    fn views(terminal: Option<&'static str>, indexer: Option<&'static str>) -> MailDiskViews {
        MailDiskViews { terminal, indexer }
    }

    /// int-bc6pqk#ac3: `bite doctor` exits 0 whatever Mail's database says:
    /// the counting adds nothing for any token, in either view, or none.
    #[test]
    fn mail_disk_adds_no_problem_in_any_state() {
        let tokens = [
            None,
            Some("ready"),
            Some("no_access"),
            Some("not_found"),
            Some("unknown_schema"),
        ];
        for terminal in tokens {
            for indexer in tokens {
                assert_eq!(
                    problems_with_mail_disk(0, &views(terminal, indexer)),
                    0,
                    "{terminal:?} / {indexer:?}"
                );
                assert_eq!(problems_with_mail_disk(2, &views(terminal, indexer)), 2);
            }
        }
    }

    /// int-bc6pqk#ac3: the JSON report carries both views as tokens or null.
    #[test]
    fn the_json_report_carries_both_mail_disk_views() {
        let mut r = sample_report();
        r.mail_disk = views(Some("no_access"), Some("ready"));
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(
            v["mail_disk"],
            json!({ "terminal": "no_access", "indexer": "ready" })
        );
        r.mail_disk = MailDiskViews::default();
        assert_eq!(
            serde_json::to_value(&r).unwrap()["mail_disk"],
            json!({ "terminal": null, "indexer": null })
        );
    }

    /// int-bc6pqk#ac3: the human line is ✓ for `ready` and ○ for the rest,
    /// never ✗; it says whose view it is, names Full Disk Access and `bite
    /// doctor --fix` for `no_access`, the `--mail-disk` command for
    /// `unknown_schema`, and a folder not found; two views that differ are
    /// two lines. Nothing at all with no view.
    #[test]
    fn the_mail_disk_line_says_whose_view_and_what_to_do() {
        assert_eq!(mail_disk_lines(&MailDiskViews::default()), None);
        for token in MAIL_DISK_TOKENS {
            let text = mail_disk_lines(&views(Some(token), Some(token))).expect("a line");
            assert!(
                !text.contains('✗') && !text.contains(RED),
                "{token}: {text}"
            );
            assert!(
                text.contains("mail disk reads (this terminal and the indexer)"),
                "{token}: {text}"
            );
            let first = text.lines().next().unwrap();
            if token == "ready" {
                assert!(first.contains('✓'), "{text}");
                assert_eq!(text.lines().count(), 1, "{text}");
            } else {
                assert!(first.contains('○') && first.contains(YELLOW), "{text}");
            }
        }
        let text = mail_disk_lines(&views(Some("no_access"), Some("no_access"))).unwrap();
        assert!(text.contains("Full Disk Access"), "{text}");
        assert!(text.contains("`bite doctor --fix`"), "{text}");
        let text = mail_disk_lines(&views(None, Some("unknown_schema"))).unwrap();
        assert!(text.contains("mail disk reads (the indexer)"), "{text}");
        assert!(text.contains("`bite doctor --mail-disk`"), "{text}");
        let text = mail_disk_lines(&views(Some("not_found"), None)).unwrap();
        assert!(text.contains("mail disk reads (this terminal)"), "{text}");
        assert!(text.contains("Mail's folder was not found"), "{text}");

        // The views differ: one line each, the terminal's saying it checks
        // the terminal, not the indexer.
        let text = mail_disk_lines(&views(Some("no_access"), Some("ready"))).unwrap();
        assert!(
            text.contains("○\u{1b}[0m mail disk reads (this terminal)"),
            "{text}"
        );
        assert!(
            text.contains("✓\u{1b}[0m mail disk reads (the indexer)"),
            "{text}"
        );
        assert!(
            text.contains("checks the terminal doctor runs in, not the indexer"),
            "{text}"
        );
        assert!(text.contains("Full Disk Access") && text.contains("`bite doctor --fix`"));

        // In the report, after the crawl's lines, and still all checks passed.
        let mut r = sample_report();
        r.problems = 0;
        r.mail_disk = views(Some("unknown_schema"), Some("no_access"));
        let text = render_human(&r);
        assert!(text.contains("mail disk reads (this terminal)"), "{text}");
        assert!(text.contains("mail disk reads (the indexer)"), "{text}");
        assert!(text.contains("all checks passed"), "{text}");
    }

    const MAIL_DISK_TOKENS: [&str; 4] = crate::index::MAIL_DISK_STATES;

    /// int-bc6pqk#ac3: `--fix` opens the Full Disk Access pane for Mail's
    /// database only when the indexer's own view is `no_access`, once
    /// beside Messages', and asks nothing for it.
    #[test]
    fn fix_opens_full_disk_access_only_for_the_indexers_no_access() {
        assert!(mail_disk_needs_full_disk_access(&views(
            None,
            Some("no_access")
        )));
        assert!(mail_disk_needs_full_disk_access(&views(
            Some("ready"),
            Some("no_access")
        )));
        for indexer in [
            None,
            Some("ready"),
            Some("not_found"),
            Some("unknown_schema"),
        ] {
            assert!(
                !mail_disk_needs_full_disk_access(&views(Some("no_access"), indexer)),
                "{indexer:?}: the terminal's view is the terminal's"
            );
        }
        let asks = asks_from(None, Vec::new());
        assert_eq!(
            panes_to_open(&[], &asks, true, &[]),
            [FULL_DISK_ACCESS_PANE],
            "once, whether Messages, Mail's database or both need it"
        );
        assert!(!asks.any(), "nothing to ask launchd for");
    }

    /// A probe report as the worker prints it with `--schema`.
    fn schema_report() -> Value {
        json!({
            "count_ms": 3,
            "layout": "envelope-v1",
            "open_ms": 12,
            "state": "ready",
            "tables": [
                { "name": "addresses", "columns": ["ROWID", "address", "comment"], "rows": 912 },
                { "name": "messages", "columns": ["ROWID", "subject", "date_received"], "rows": null },
                { "name": "empty_one", "columns": [], "rows": 0 },
            ],
        })
    }

    fn bytes(v: &Value) -> Vec<u8> {
        v.to_string().into_bytes()
    }

    /// int-bc6pqk#ac3: the probe's report is passed on only in its own
    /// shape, rebuilt from what was checked; the plain probe has no tables.
    #[test]
    fn a_probe_report_in_its_shape_is_passed_on() {
        let report = schema_report();
        let mut expected = report.clone();
        expected["skipped_names"] = json!(0);
        assert_eq!(
            mail_disk_report(&bytes(&report), true),
            Some(expected.clone()),
            "a worker that sends no skipped_names skipped none"
        );
        let mut sent = report.clone();
        sent["skipped_names"] = json!(0);
        assert_eq!(mail_disk_report(&bytes(&sent), true), Some(expected));
        let printed = mail_disk_report(&bytes(&report), true).unwrap().to_string();
        assert!(
            printed.starts_with("{\"count_ms\":3,\"layout\":\"envelope-v1\",\"open_ms\":12,\"skipped_names\":0,\"state\":\"ready\",\"tables\":[{\"columns\":"),
            "keys sorted: {printed}"
        );
        for token in MAIL_DISK_TOKENS {
            let plain = json!({ "count_ms": 0, "layout": null, "open_ms": 1, "state": token });
            assert_eq!(mail_disk_report(&bytes(&plain), false), Some(plain.clone()));
            let mut with = plain.clone();
            with["tables"] = json!([]);
            let mut shown = with.clone();
            shown["skipped_names"] = json!(0);
            assert_eq!(
                mail_disk_report(&bytes(&with), true),
                Some(shown),
                "{token}"
            );
        }
        // a probe stopped at a limit says which, in either mode
        for stop in MAIL_DISK_STOPS {
            let plain = json!({ "count_ms": 0, "layout": null, "open_ms": 5000,
                                "state": "unknown_schema", "stopped": stop });
            assert_eq!(mail_disk_report(&bytes(&plain), false), Some(plain.clone()));
            let mut with = plain.clone();
            with["tables"] = json!([]);
            with["skipped_names"] = json!(0);
            assert_eq!(mail_disk_report(&bytes(&with), true), Some(with.clone()));
            assert!(
                mail_disk_report(&bytes(&with), true)
                    .unwrap()
                    .to_string()
                    .contains(&format!(
                        "\"state\":\"unknown_schema\",\"stopped\":\"{stop}\",\"tables\""
                    )),
                "keys sorted"
            );
        }
    }

    /// int-bc6pqk#ac2: a table or column name that may not print as it
    /// reads (a quote, a backslash, a control character, a tab or a doubled
    /// space, non-ASCII, empty, over 128 bytes) does not refuse the report:
    /// it is shown as `<unprintable name>` and counted in `skipped_names`,
    /// added to what the worker skipped itself. Printable names, a single
    /// space or a slash in them included, are shown as they are.
    #[test]
    fn an_unprintable_name_is_replaced_and_counted_not_refused() {
        for name in [
            "my table",
            "a/b",
            "x-y.z:1",
            "ROWID",
            "a".repeat(128).as_str(),
            "~!@#$%^&*()+=[]{}|;,<>?",
        ] {
            assert!(is_schema_name(name), "{name}");
        }
        for name in [
            "",
            " lead",
            "trail ",
            "two  spaces",
            "tab\there",
            "new\nline",
            "nul\0name",
            "say \"hi\"",
            "it's",
            "back`tick",
            "back\\slash",
            "caf\u{e9}",
            "\u{7f}",
            "a".repeat(129).as_str(),
        ] {
            assert!(!is_schema_name(name), "{name:?}");
        }

        let mut report = schema_report();
        report["skipped_names"] = json!(2);
        report["tables"][0]["name"] = json!("Dinner on \"Friday\"");
        report["tables"][1]["columns"][1] = json!("caf\u{e9}");
        report["tables"][1]["columns"][2] = json!("tab\there");
        report["tables"][2]["name"] = json!("my table");
        let shown = mail_disk_report(&bytes(&report), true).expect("a report, not a refusal");
        assert_eq!(
            shown["skipped_names"], 5,
            "2 from the worker and 3 here: {shown}"
        );
        assert_eq!(shown["tables"][0]["name"], UNPRINTABLE_NAME);
        assert_eq!(
            shown["tables"][1]["columns"],
            json!(["ROWID", UNPRINTABLE_NAME, UNPRINTABLE_NAME])
        );
        assert_eq!(shown["tables"][2]["name"], "my table");
        assert_eq!(shown["tables"][0]["rows"], 912, "the shape kept");
        let text = shown.to_string();
        for leak in ["Dinner", "Friday", "caf", "\\t", "there"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }

    /// int-bc6pqk#ac3: anything off the shape refuses the whole report: a
    /// field that could hold a value, a name with a space or a slash, an
    /// unknown state, a count that is not a count, and the wrong set of
    /// keys for the mode.
    #[test]
    fn a_probe_report_off_its_shape_is_refused() {
        let refused = |what: &str, edit: &dyn Fn(&mut Value), schema: bool| {
            let mut report = schema_report();
            if !schema {
                report.as_object_mut().unwrap().remove("tables");
            }
            edit(&mut report);
            assert_eq!(
                mail_disk_report(&bytes(&report), schema),
                None,
                "{what}: {report}"
            );
        };
        refused(
            "a value-looking field",
            &|r| r["subject"] = json!("Dinner on Friday"),
            true,
        );
        refused(
            "a value in a table entry",
            &|r| r["tables"][0]["sample"] = json!("someone@example.com"),
            true,
        );
        refused(
            "a column that is not a string",
            &|r| r["tables"][1]["columns"][1] = json!(7),
            true,
        );
        refused(
            "a table name that is not a string",
            &|r| r["tables"][0]["name"] = json!(["messages"]),
            true,
        );
        refused(
            "skipped_names that is not a count",
            &|r| r["skipped_names"] = json!("2"),
            true,
        );
        refused(
            "negative skipped_names",
            &|r| r["skipped_names"] = json!(-1),
            true,
        );
        refused(
            "skipped_names without --schema",
            &|r| r["skipped_names"] = json!(0),
            false,
        );
        refused(
            "an unknown stop",
            &|r| r["stopped"] = json!("Users/x"),
            false,
        );
        refused(
            "a stop that is not a word",
            &|r| r["stopped"] = json!(1),
            true,
        );
        refused("a null stop", &|r| r["stopped"] = Value::Null, true);
        refused("an unknown state", &|r| r["state"] = json!("denied"), true);
        refused("an unknown state", &|r| r["state"] = json!("READY"), false);
        refused(
            "a state that is not a string",
            &|r| r["state"] = json!(1),
            false,
        );
        refused(
            "a layout that names a path",
            &|r| r["layout"] = json!("/Users/x"),
            false,
        );
        refused(
            "rows as text",
            &|r| r["tables"][0]["rows"] = json!("912"),
            true,
        );
        refused(
            "negative rows",
            &|r| r["tables"][0]["rows"] = json!(-1),
            true,
        );
        refused("fractional ms", &|r| r["open_ms"] = json!(1.5), false);
        refused(
            "a missing key",
            &|r| {
                r.as_object_mut().unwrap().remove("count_ms");
            },
            false,
        );
        refused(
            "tables without --schema",
            &|r| r["tables"] = json!([]),
            false,
        );
        refused(
            "no tables with --schema",
            &|r| {
                r.as_object_mut().unwrap().remove("tables");
            },
            true,
        );
        refused("tables not a list", &|r| r["tables"] = json!({}), true);
        assert_eq!(mail_disk_report(b"not json", false), None);
        assert_eq!(mail_disk_report(b"[\"ready\"]", false), None);
        assert_eq!(mail_disk_report(b"", false), None);
    }
}
