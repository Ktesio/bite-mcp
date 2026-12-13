//! User config: `~/Library/Application Support/bite/config.toml` on macOS.

use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    /// Default calendar name for event creation when none passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_calendar: Option<String>,
    /// Default mail account for sends when none passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_mail_account: Option<String>,
    /// Per-request bridge timeout in seconds (env override: `BITE_TIMEOUT_SECS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// GitHub repo for prebuilt helper downloads (`owner/repo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_repo: Option<String>,
    /// Entity-index auto-refresh threshold in hours (default 24).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_refresh_hours: Option<u64>,
    /// Sources the indexer leaves out (dec-ksw310): a list of
    /// [`EXCLUDABLE_SOURCES`], set by `bite config set index-exclude`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_exclude: Option<Vec<String>>,
}

/// The sources `index_exclude` may name, in the order the crawl worker
/// runs its mirrors. Mail is not one: it is the index.
pub const EXCLUDABLE_SOURCES: [&str; 5] =
    ["calendar", "reminders", "contacts", "notes", "messages"];

/// Read the value of `bite config set index-exclude`: a comma list of
/// [`EXCLUDABLE_SOURCES`], each word trimmed and lower-cased, duplicates
/// dropped, in the order given. An empty value (or only commas and spaces)
/// is the empty list, which clears the setting. `mail` and any word that
/// names no source are refused, naming the words that are valid.
pub fn parse_exclusion(value: &str) -> Result<Vec<String>, String> {
    let mut sources: Vec<String> = Vec::new();
    for word in value.split(',') {
        let word = word.trim().to_lowercase();
        if word.is_empty() {
            continue;
        }
        if word == "mail" {
            return Err(format!(
                "Mail is the index and cannot be left out; index-exclude takes {}",
                EXCLUDABLE_SOURCES.join(", ")
            ));
        }
        if !EXCLUDABLE_SOURCES.contains(&word.as_str()) {
            return Err(format!(
                "index-exclude does not know {word:?}; it takes {}",
                EXCLUDABLE_SOURCES.join(", ")
            ));
        }
        if !sources.contains(&word) {
            sources.push(word);
        }
    }
    Ok(sources)
}

/// What the indexer leaves out (dec-ksw310), as [`excluded_sources`] reads
/// it from config.toml.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exclusion {
    /// The sources left out, from [`EXCLUDABLE_SOURCES`], once each, in the
    /// order the file lists them (all five, in that order, when
    /// `unreadable`).
    pub sources: Vec<String>,
    /// config.toml exists and cannot be read as TOML, so every excludable
    /// source is left out until it is fixed: privacy over completeness.
    pub unreadable: bool,
}

/// What the indexer leaves out, read fresh from config.toml at every call
/// (the one function `spawn_crawl`, `bite index status` and `bite doctor`
/// read it through; int-qb8863#ac3, int-qb8863#ac4). See [`exclusion_from`].
pub fn excluded_sources() -> Exclusion {
    match std::fs::read(config_path()) {
        Ok(bytes) => exclusion_from(Some(&String::from_utf8_lossy(&bytes))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => exclusion_from(None),
        // There and unreadable (a permission, a folder in its place): as
        // with a file that is not TOML, nothing is read that the person
        // may have left out.
        Err(_) => Exclusion::unreadable(),
    }
}

impl Exclusion {
    /// Every excludable source left out, because config.toml cannot be read.
    fn unreadable() -> Self {
        Exclusion {
            sources: EXCLUDABLE_SOURCES.iter().map(|s| s.to_string()).collect(),
            unreadable: true,
        }
    }
}

/// [`excluded_sources`] over the file's text, `None` when there is no file
/// (pure). `index_exclude` is read on its own from the raw TOML table, so
/// a bad value of another key, which makes [`Config::load`] fall back to
/// the defaults, never drops it; it may be an array of strings or one
/// string, and each string is a comma list (`"notes"`, `"notes,messages"`).
/// Words that name no excludable source (`mail` among them) are ignored, as
/// the crawl worker ignores them. Text that is not TOML at all leaves out
/// all five sources and says so (`unreadable`): an exclusion must fail
/// closed. No file leaves nothing out.
pub fn exclusion_from(text: Option<&str>) -> Exclusion {
    let Some(text) = text else {
        return Exclusion::default();
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return Exclusion::unreadable();
    };
    let words: Vec<&str> = match table.get("index_exclude") {
        Some(toml::Value::String(one)) => vec![one.as_str()],
        Some(toml::Value::Array(list)) => list.iter().filter_map(toml::Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut sources: Vec<String> = Vec::new();
    for word in words.iter().flat_map(|w| w.split(',')) {
        let word = word.trim().to_lowercase();
        if EXCLUDABLE_SOURCES.contains(&word.as_str()) && !sources.contains(&word) {
            sources.push(word);
        }
    }
    Exclusion {
        sources,
        unreadable: false,
    }
}

/// Whether `text` reads as the config, and why not (pure).
fn check_config(text: &str) -> Result<(), String> {
    toml::from_str::<Config>(text)
        .map(|_| ())
        .map_err(|e| format!("config.toml cannot be read: {e}"))
}

/// Process-lifetime config cache backing [`Config::cached`]. Every MCP tool
/// call used to re-read config.toml from disk; within one long-lived `bite
/// mcp` server the file cannot change meaningfully: the only writer is the
/// `bite config set` CLI verb, which runs in its own short-lived process.
static CACHED_CONFIG: OnceLock<Config> = OnceLock::new();

/// Testable core of [`Config::cached`]: fill `cell` from `load` at most
/// once, then serve the cached copy. Separated so tests can drive it with
/// their own cell and a counting loader instead of the real config file.
fn cached_in(cell: &OnceLock<Config>, load: fn() -> Config) -> Config {
    cell.get_or_init(load).clone()
}

pub fn data_dir() -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("bite")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn helper_install_path() -> PathBuf {
    data_dir().join("bin").join("bite-helper")
}

impl Config {
    /// Load from disk once per process, then serve the cached copy.
    ///
    /// The hot path (every MCP tool call, every CLI verb) used to re-read
    /// `config.toml` from disk; within a long-lived `bite mcp` process the
    /// file cannot change meaningfully — the only writer is the `bite
    /// config set` CLI verb, which is CLI-only and always runs in its own
    /// process that re-exits right after saving. Callers that need the
    /// freshest possible view (or that write the file) keep using
    /// [`Config::load`]; call sites that run per tool call use this.
    pub fn cached() -> Self {
        cached_in(&CACHED_CONFIG, Config::load)
    }

    pub fn load() -> Self {
        let mut cfg: Self = std::fs::read_to_string(config_path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default();
        // `BITE_TIMEOUT_SECS` env override: wins over the config file. Tests
        // use it to bound per-call budgets to something the suite can wait
        // for; it also serves as a one-off ops lever without editing the file.
        if let Some(secs) = std::env::var("BITE_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            cfg.timeout_secs = Some(secs);
        }
        cfg
    }

    /// [`Config::load`] for `bite config get`: a config.toml that is there
    /// and cannot be read as the config (not TOML, or a key of the wrong
    /// type) is an error that says why, where `load` falls back to the
    /// defaults. The status hint for an unreadable config.toml points here
    /// (int-qb8863#ac4). The error names no path.
    pub fn load_checked() -> Result<Self, String> {
        match std::fs::read(config_path()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::load()),
            Err(e) => Err(format!("config.toml cannot be read: {e}")),
            Ok(bytes) => {
                check_config(&String::from_utf8_lossy(&bytes))?;
                Ok(Self::load())
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = config_path();
        crate::fsops::write_private(
            &path,
            toml::to_string_pretty(self).unwrap_or_default().as_bytes(),
        )
    }

    pub fn timeout(&self) -> std::time::Duration {
        // generous ceiling: slow Apple Event queries on large mailboxes can
        // legitimately take a while when Mail is busy indexing
        std::time::Duration::from_secs(self.timeout_secs.unwrap_or(300))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let c = Config {
            default_calendar: Some("Home".into()),
            ..Default::default()
        };
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.default_calendar.as_deref(), Some("Home"));
    }

    /// int-qb8863#ac3: `bite config set index-exclude` takes a comma list of
    /// Calendar, Reminders, Contacts, Notes and Messages, trimmed,
    /// lower-cased and deduped; an empty value clears it; Mail and unknown
    /// words are refused naming the valid ones.
    #[test]
    fn an_exclusion_is_read_from_a_comma_list_and_refuses_mail_and_unknown_words() {
        let ok = |value: &str, want: &[&str]| {
            assert_eq!(
                parse_exclusion(value).unwrap_or_else(|e| panic!("{value:?}: {e}")),
                want.iter().map(|w| w.to_string()).collect::<Vec<_>>(),
                "{value:?}"
            );
        };
        ok("notes,messages", &["notes", "messages"]);
        ok(" Notes , MESSAGES ", &["notes", "messages"]);
        ok("messages,notes,messages", &["messages", "notes"]);
        ok(
            "calendar,reminders,contacts,notes,messages",
            &EXCLUDABLE_SOURCES,
        );
        ok("", &[]);
        ok("  ", &[]);
        ok(",,", &[]);
        ok("notes,", &["notes"]);
        for refused in ["mail", "notes,mail", " Mail "] {
            let e = parse_exclusion(refused).expect_err(refused);
            assert!(e.contains("Mail is the index"), "{refused:?}: {e}");
            assert!(
                e.contains("calendar, reminders, contacts, notes, messages"),
                "{e}"
            );
        }
        for refused in ["note", "notes,photos", "safari"] {
            let e = parse_exclusion(refused).expect_err(refused);
            assert!(
                e.contains("calendar, reminders, contacts, notes, messages"),
                "{refused:?}: {e}"
            );
        }
    }

    fn sources(text: &str) -> Vec<String> {
        let read = exclusion_from(Some(text));
        assert!(!read.unreadable, "{text:?}");
        read.sources
    }

    /// What a config file holds is read back, and what the indexer acts on
    /// is only the words that name a source, once each, in file order.
    #[test]
    fn an_exclusion_round_trips_and_the_indexer_reads_only_sources() {
        let c = Config {
            index_exclude: Some(vec!["notes".into(), "messages".into()]),
            ..Default::default()
        };
        let s = toml::to_string_pretty(&c).unwrap();
        assert!(s.contains("index_exclude"), "{s}");
        assert_eq!(sources(&s), vec!["notes", "messages"]);
        // Nothing set: the key is not written, and nothing is excluded.
        let none = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(!none.contains("index_exclude"), "{none}");
        assert!(sources(&none).is_empty());
        assert!(sources("").is_empty());
        // A hand-edited file: Mail, unknown words and repeats are ignored.
        assert_eq!(
            sources("index_exclude = [\"Mail\", \"Notes\", \"x\", \"notes\", \"contacts\"]"),
            vec!["notes", "contacts"]
        );
        // Not a string or a list of strings: nothing to read.
        assert!(sources("index_exclude = 3").is_empty());
        assert_eq!(
            sources("index_exclude = [1, \"notes\", true]"),
            vec!["notes"]
        );
    }

    /// int-qb8863#ac3: `index_exclude` is read on its own, so a bad value of
    /// another key, which makes `Config::load` fall back to the defaults,
    /// does not drop it (the exclusion would fail open).
    #[test]
    fn an_exclusion_survives_a_bad_value_of_another_key() {
        let text = "timeout_secs = \"soon\"\nindex_exclude = [\"notes\", \"messages\"]\n";
        assert!(
            toml::from_str::<Config>(text).is_err(),
            "Config::load would fall back to the defaults"
        );
        assert_eq!(sources(text), vec!["notes", "messages"]);
        assert_eq!(
            sources("unknown_key = { a = 1 }\nindex_exclude = [\"notes\"]"),
            vec!["notes"]
        );
    }

    /// int-qb8863#ac3: a string value is read as a one-item list, and as a
    /// comma list when it holds commas.
    #[test]
    fn an_exclusion_given_as_one_string_is_read() {
        assert_eq!(sources("index_exclude = \"notes\""), vec!["notes"]);
        assert_eq!(
            sources("index_exclude = \" Notes , messages \""),
            vec!["notes", "messages"]
        );
        assert!(sources("index_exclude = \"mail\"").is_empty());
        assert!(sources("index_exclude = \"\"").is_empty());
    }

    /// int-qb8863#ac4: a config.toml that is not TOML leaves all five
    /// sources out and says so (privacy over completeness); no file leaves
    /// nothing out.
    #[test]
    fn an_invalid_config_leaves_every_source_out_and_a_missing_one_none() {
        for text in [
            "index_exclude = [\"notes\"",
            "this is not toml",
            "index_exclude = [\"notes\"]\nindex_exclude = [\"messages\"]",
            "\u{0}",
        ] {
            assert_eq!(
                exclusion_from(Some(text)),
                Exclusion {
                    sources: EXCLUDABLE_SOURCES.iter().map(|s| s.to_string()).collect(),
                    unreadable: true,
                },
                "{text:?}"
            );
        }
        assert_eq!(exclusion_from(None), Exclusion::default());
    }

    /// int-qb8863#ac4: `bite config get` says why a config.toml cannot be
    /// read, where `Config::load` falls back to the defaults.
    #[test]
    fn a_config_that_cannot_be_read_is_an_error_for_config_get() {
        assert!(check_config("").is_ok());
        assert!(check_config("index_exclude = [\"notes\"]").is_ok());
        for bad in [
            "index_exclude = [\"notes\"",
            "index_exclude = \"notes\"",
            "timeout_secs = \"soon\"",
        ] {
            let e = check_config(bad).expect_err(bad);
            assert!(e.starts_with("config.toml cannot be read: "), "{e}");
        }
    }

    #[test]
    fn cached_initializes_exactly_once() {
        // own cell + counting loader: proves the cache semantics without
        // touching the developer's real config file. A regression of
        // `cached()` to a plain per-call load would run the loader twice.
        static CELL: OnceLock<Config> = OnceLock::new();
        static LOADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn counting_load() -> Config {
            LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Config {
                timeout_secs: Some(42),
                ..Default::default()
            }
        }
        let a = cached_in(&CELL, counting_load);
        let b = cached_in(&CELL, counting_load);
        assert_eq!(a.timeout_secs, Some(42));
        assert_eq!(b.timeout_secs, Some(42), "later calls get the cached value");
        assert_eq!(
            LOADS.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the loader must run exactly once"
        );
    }
}
