//! int-gjwx9v: `mail_accounts`, `mail_mailboxes_list` and
//! `mail_messages_search` ask the helper's disk method first, through the
//! MCP server and the CLI, against the fake helper.

#[allow(dead_code)] // each test binary takes the part of this it needs
mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

const TOOLS: [&str; 3] = [
    "mail_accounts",
    "mail_mailboxes_list",
    "mail_messages_search",
];
const TOKENS: [&str; 14] = [
    "no_access",
    "not_found",
    "unknown_schema",
    "open_failed",
    "query_error",
    "account_names_unavailable",
    "body_filter",
    "unsupported",
    "partial",
    "missing",
    "unreadable",
    "malformed",
    "too_large",
    "truncated",
];

struct Mcp {
    child: Child,
    stdin: std::process::ChildStdin,
    reader: BufReader<std::process::ChildStdout>,
    next_id: i64,
    _home: tempfile::TempDir,
}

impl Mcp {
    fn start(env: &[(&str, &str)]) -> Self {
        let home = tempfile::Builder::new()
            .prefix("bite-mail-disk-")
            .tempdir()
            .expect("isolated data dir");
        Self::start_in(home, env)
    }

    fn start_in(home: tempfile::TempDir, env: &[(&str, &str)]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bite"));
        cmd.arg("mcp")
            .env("BITE_HELPER_BIN", common::fake_helper_path())
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = cmd.spawn().expect("spawn bite mcp");
        let stdin = child.stdin.take().unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            reader,
            next_id: 0,
            _home: home,
        }
    }

    /// The whole `tools/call` result.
    fn call(&mut self, tool: &str, args: Value) -> Value {
        let v = self.response(tool, args);
        assert!(v.get("error").is_none(), "{tool} was an error: {v}");
        v["result"].clone()
    }

    /// The whole JSON-RPC response of a `tools/call`.
    fn response(&mut self, tool: &str, args: Value) -> Value {
        self.next_id += 1;
        let line = json!({
            "jsonrpc": "2.0", "id": self.next_id, "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        });
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
        let mut buf = String::new();
        self.reader.read_line(&mut buf).expect("response line");
        serde_json::from_str(buf.trim()).expect("json response")
    }

    /// The structured content of a call that must not be an error.
    fn ok(&mut self, tool: &str, args: Value) -> Value {
        let result = self.call(tool, args);
        assert_eq!(result["isError"], json!(false), "{tool}: {result}");
        let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
            .expect("text is the same JSON");
        assert_eq!(text, result["structuredContent"], "{tool}");
        result["structuredContent"].clone()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `force_live` keeps the live gate (an index with no rows defers) out of
/// the way of the Apple Events leg.
fn args(tool: &str) -> Value {
    match tool {
        "mail_messages_search" => json!({ "mailbox": "INBOX", "force_live": true }),
        _ => json!({ "force_live": true }),
    }
}

/// The CLI against the fake, in its own data dir; returns the JSON printed.
fn cli(home: &Path, env: &[(&str, &str)], verb: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_bite"))
        .arg("--json")
        .args(verb)
        .env("BITE_HELPER_BIN", common::fake_helper_path())
        .env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("run bite");
    assert!(
        out.status.success(),
        "bite {verb:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("json output")
}

/// The keys and JSON types of a value, recursively.
fn shape(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), shape(v))).collect())
        }
        Value::Array(items) => json!(items.iter().map(shape).collect::<Vec<_>>()),
        Value::Null => json!("null"),
        Value::Bool(_) => json!("bool"),
        Value::Number(_) => json!("number"),
        Value::String(_) => json!("string"),
    }
}

fn without(mut v: Value, keys: &[&str]) -> Value {
    for key in keys {
        v.as_object_mut().unwrap().remove(*key);
    }
    v
}

fn calls_log() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.log");
    (dir, log)
}

// int-gjwx9v#ac1
#[test]
fn the_disk_reply_has_the_shape_of_the_apple_events_reply_plus_source() {
    let mut disk = Mcp::start(&[("BITE_FAKE_MAIL_DISK", "ready")]);
    // A disk that falls back, so the same fake's Apple Events reply is the live one.
    let mut live = Mcp::start(&[("BITE_FAKE_MAIL_DISK", "unsupported")]);
    for tool in TOOLS {
        let from_disk = disk.ok(tool, args(tool));
        assert_eq!(from_disk["source"], json!("disk"), "{tool}");
        assert!(from_disk.get("disk_fallback").is_none(), "{tool}");
        let from_live = live.ok(tool, args(tool));
        assert_eq!(from_live["disk_fallback"], json!("unsupported"), "{tool}");
        let live_shape = shape(&without(
            from_live,
            &["source", "disk_fallback", "index_hint"],
        ));
        let disk_shape = shape(&without(from_disk, &["source"]));
        assert_eq!(disk_shape, live_shape, "{tool}: keys and types differ");
    }
}

// int-gjwx9v#ac2
#[test]
fn every_fallback_token_leaves_the_search_on_the_existing_path() {
    for token in TOKENS {
        let mut mcp = Mcp::start(&[("BITE_FAKE_MAIL_DISK", token)]);
        let result = mcp.call("mail_messages_search", args("mail_messages_search"));
        assert_eq!(result["isError"], json!(false), "{token}: {result}");
        let value = &result["structuredContent"];
        assert_eq!(value["disk_fallback"], json!(token));
        // the existing path answered: the empty-index live degrade
        assert_eq!(value["source"], json!("live"), "{token}");
        assert!(value["messages"].is_array(), "{token}");
    }
}

// int-gjwx9v#ac2
#[test]
fn a_fallback_leaves_accounts_and_mailboxes_on_apple_events() {
    for token in TOKENS {
        let mut mcp = Mcp::start(&[("BITE_FAKE_MAIL_DISK", token)]);
        for tool in ["mail_accounts", "mail_mailboxes_list"] {
            let result = mcp.call(tool, args(tool));
            assert_eq!(result["isError"], json!(false), "{token} {tool}: {result}");
            let value = &result["structuredContent"];
            assert_eq!(value["disk_fallback"], json!(token), "{tool}");
            assert_eq!(value["source"], json!("apple_events"), "{tool}");
        }
    }
}

// int-gjwx9v#ac2
#[test]
fn a_helper_that_does_not_know_the_disk_methods_is_a_helper_error_fallback() {
    // No BITE_FAKE_MAIL_DISK: the fake answers the disk methods with an error.
    let mut mcp = Mcp::start(&[]);
    let result = mcp.call("mail_accounts", args("mail_accounts"));
    assert_eq!(result["isError"], json!(false), "{result}");
    assert_eq!(
        result["structuredContent"]["disk_fallback"],
        json!("helper_error")
    );
    assert_eq!(result["structuredContent"]["source"], json!("apple_events"));
}

// int-gjwx9v#ac3
#[test]
fn with_the_disk_ready_no_apple_event_is_sent_through_the_mcp_server() {
    let (_dir, log) = calls_log();
    let log_path = log.display().to_string();
    let mut mcp = Mcp::start(&[
        ("BITE_FAKE_MAIL_DISK", "ready"),
        ("BITE_FAKE_FAIL_APPLE_EVENTS", "1"),
        ("BITE_FAKE_CALLS_LOG", &log_path),
    ]);
    for tool in TOOLS {
        // no force_live: the disk answers before the live gate is asked
        let result = mcp.call(
            tool,
            if tool == "mail_messages_search" {
                json!({ "mailbox": "INBOX" })
            } else {
                json!({})
            },
        );
        assert_eq!(result["isError"], json!(false), "{tool}: {result}");
        assert_eq!(
            result["structuredContent"]["source"],
            json!("disk"),
            "{tool}"
        );
        assert!(result["structuredContent"].get("disk_fallback").is_none());
    }
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    let methods: Vec<&str> = calls.lines().collect();
    assert_eq!(
        methods,
        [
            "mail.disk_accounts",
            "mail.disk_mailboxes",
            "mail.disk_messages_search"
        ]
    );
    drop(mcp);
}

// int-gjwx9v#ac3
#[test]
fn with_the_disk_ready_no_apple_event_is_sent_through_the_cli() {
    let home = tempfile::tempdir().unwrap();
    let (_dir, log) = calls_log();
    let log_path = log.display().to_string();
    let env = [
        ("BITE_FAKE_MAIL_DISK", "ready"),
        ("BITE_FAKE_FAIL_APPLE_EVENTS", "1"),
        ("BITE_FAKE_CALLS_LOG", log_path.as_str()),
    ];
    for verb in [
        vec!["mail", "accounts"],
        vec!["mail", "mailboxes"],
        vec!["mail", "search"],
    ] {
        let value = cli(home.path(), &env, &verb);
        assert_eq!(value["source"], json!("disk"), "{verb:?}: {value}");
        assert!(value.get("disk_fallback").is_none(), "{verb:?}");
    }
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        [
            "mail.disk_accounts",
            "mail.disk_mailboxes",
            "mail.disk_messages_search"
        ]
    );
}

// int-gjwx9v#ac2
#[test]
fn the_cli_continues_on_the_existing_path_after_a_fallback() {
    let home = tempfile::tempdir().unwrap();
    let env = [("BITE_FAKE_MAIL_DISK", "no_access")];
    // the live gate still defers while no index exists: the existing path
    // answered, and the token rides on its reply
    let accounts = cli(home.path(), &env, &["mail", "accounts"]);
    assert_eq!(accounts["disk_fallback"], json!("no_access"));
    assert_eq!(accounts["deferred"], json!(true));
    assert!(accounts.get("source").is_none());
    let search = cli(home.path(), &env, &["mail", "search"]);
    assert_eq!(search["disk_fallback"], json!("no_access"));
}

/// What every way of not answering looks like to the caller: the tool still
/// answers on the existing path, with `helper_error`, and no error.
fn assert_helper_error_fallback(mcp: &mut Mcp, label: &str) {
    for tool in TOOLS {
        let result = mcp.call(tool, args(tool));
        assert_eq!(result["isError"], json!(false), "{label} {tool}: {result}");
        let value = &result["structuredContent"];
        assert_eq!(
            value["disk_fallback"],
            json!("helper_error"),
            "{label} {tool}"
        );
        assert_ne!(value["source"], json!("disk"), "{label} {tool}");
    }
    // The search without force_live takes the empty-index degrade branch.
    let result = mcp.call("mail_messages_search", json!({ "mailbox": "INBOX" }));
    assert_eq!(result["isError"], json!(false), "{label} degrade: {result}");
    assert_eq!(
        result["structuredContent"]["disk_fallback"],
        json!("helper_error"),
        "{label} degrade"
    );
}

// int-gjwx9v#ac2
#[test]
fn a_helper_that_dies_in_the_disk_call_is_replaced_for_the_fallback() {
    let mut mcp = Mcp::start(&[("BITE_FAKE_MAIL_DISK", "die")]);
    assert_helper_error_fallback(&mut mcp, "die");
}

// int-gjwx9v#ac2
#[test]
fn a_helper_that_never_answers_the_disk_call_is_a_fallback_after_the_bound() {
    let mut mcp = Mcp::start(&[
        ("BITE_FAKE_MAIL_DISK", "hang"),
        ("BITE_MAIL_DISK_TIMEOUT_MS", "300"),
    ]);
    assert_helper_error_fallback(&mut mcp, "hang");
}

// int-gjwx9v#ac2
#[test]
fn a_reply_that_is_neither_a_disk_answer_nor_a_known_token_is_a_helper_error() {
    for mode in [
        "garbage_array",
        "garbage_number",
        "garbage_error",
        "garbage_source",
        "garbage_token",
        "garbage_nonstring",
    ] {
        let mut mcp = Mcp::start(&[("BITE_FAKE_MAIL_DISK", mode)]);
        assert_helper_error_fallback(&mut mcp, mode);
    }
}

// int-gjwx9v#ac2
#[test]
fn the_live_gate_defers_with_the_token_and_no_source() {
    let mut mcp = Mcp::start(&[("BITE_FAKE_MAIL_DISK", "no_access")]);
    for (tool, params) in [
        ("mail_accounts", json!({})),
        ("mail_mailboxes_list", json!({})),
    ] {
        let result = mcp.call(tool, params);
        assert_eq!(result["isError"], json!(false), "{tool}: {result}");
        let value = &result["structuredContent"];
        assert_eq!(value["deferred"], json!(true), "{tool}");
        assert_eq!(value["disk_fallback"], json!("no_access"), "{tool}");
        assert!(value.get("source").is_none(), "{tool}: {value}");
    }
}

// int-gjwx9v#ac2
#[test]
fn a_live_search_that_times_out_is_not_ready_with_the_token() {
    let mut mcp = Mcp::start(&[
        ("BITE_FAKE_MAIL_DISK", "unsupported"),
        ("BITE_FAKE_MAIL_LIVE_SLEEP_MS", "4000"),
        ("BITE_TIMEOUT_SECS", "1"),
    ]);
    let result = mcp.call("mail_messages_search", json!({ "mailbox": "INBOX" }));
    assert_eq!(result["isError"], json!(false), "{result}");
    let value = &result["structuredContent"];
    assert_eq!(value["disk_fallback"], json!("unsupported"), "{value}");
    assert_eq!(value["source"], json!("not_ready"), "{value}");
}

// int-gjwx9v#ac2
#[cfg(target_os = "macos")]
#[test]
fn an_index_hit_keeps_its_source_and_gains_the_token() {
    let home = tempfile::Builder::new()
        .prefix("bite-mail-disk-")
        .tempdir()
        .expect("isolated data dir");
    let batches = home.path().join("Library/Application Support/bite/batches");
    std::fs::create_dir_all(&batches).unwrap();
    let at: u64 = 1_900_000_000_000;
    let row = json!({
        "app": "mail", "id": "m1", "account": "Fake", "container": "INBOX",
        "title": "Hello", "content": "hello there", "participants": "a@example.com",
        "start_ms": at, "updated_ms": at,
    });
    std::fs::write(batches.join("crawl-1-0.jsonl"), format!("{row}\n")).unwrap();
    // `index status` ingests what is staged.
    let status = cli(home.path(), &[], &["index", "status"]);
    assert_eq!(status["pending_batches"], json!(0), "{status}");
    let mut mcp = Mcp::start_in(home, &[("BITE_FAKE_MAIL_DISK", "no_access")]);
    let result = mcp.call("mail_messages_search", json!({ "mailbox": "INBOX" }));
    assert_eq!(result["isError"], json!(false), "{result}");
    let value = &result["structuredContent"];
    assert_eq!(value["source"], json!("index"), "{value}");
    assert_eq!(value["disk_fallback"], json!("no_access"));
}

// int-p4r0ks#ac1: this pins the fake helper's two fixtures and the MCP/CLI
// plumbing (source, disk_fallback, size as the only extra key). It cannot
// catch drift in MailBridge.swift; the real shape is proved in Swift, in
// MailDiskRPCTests.testMessageGetHasTheAppleEventsShapePlusSizeAndSource.
#[test]
fn the_fake_message_get_fixtures_and_the_plumbing_differ_only_by_source_and_size() {
    let args = json!({ "id": "1", "mailbox": "INBOX", "force_live": true });
    let mut disk = Mcp::start(&[("BITE_FAKE_MAIL_DISK", "ready")]);
    let mut live = Mcp::start(&[("BITE_FAKE_MAIL_DISK", "partial")]);
    let from_disk = disk.ok("mail_message_get", args.clone());
    assert_eq!(from_disk["source"], json!("disk"));
    assert!(from_disk.get("disk_fallback").is_none());
    let from_live = live.ok("mail_message_get", args);
    assert_eq!(from_live["disk_fallback"], json!("partial"));
    assert_eq!(from_live["source"], json!("apple_events"));
    // the one additive key: an attachment's size
    assert_eq!(from_disk["message"]["attachments"][0]["size"], json!(1234));
    let mut disk_message = from_disk;
    disk_message["message"]["attachments"][0]
        .as_object_mut()
        .unwrap()
        .remove("size");
    let live_shape = shape(&without(from_live, &["source", "disk_fallback"]));
    assert_eq!(
        shape(&without(disk_message, &["source"])),
        live_shape,
        "keys and types differ"
    );
}

// int-p4r0ks#ac2
#[test]
fn every_fallback_token_leaves_message_get_on_apple_events_through_mcp_and_cli() {
    let home = tempfile::tempdir().unwrap();
    for token in TOKENS {
        let mut mcp = Mcp::start(&[("BITE_FAKE_MAIL_DISK", token)]);
        let result = mcp.call(
            "mail_message_get",
            json!({ "id": "1", "mailbox": "INBOX", "force_live": true }),
        );
        assert_eq!(result["isError"], json!(false), "{token}: {result}");
        let value = &result["structuredContent"];
        assert_eq!(value["disk_fallback"], json!(token));
        assert_eq!(value["source"], json!("apple_events"), "{token}");
        assert_eq!(value["message"]["content"], json!("Hello body"), "{token}");

        let env = [("BITE_FAKE_MAIL_DISK", token)];
        // the live gate defers while no index exists; the token rides on it
        let deferred = cli(home.path(), &env, &["mail", "get", "1"]);
        assert_eq!(deferred["disk_fallback"], json!(token), "{token}");
        assert_eq!(deferred["deferred"], json!(true), "{token}");
        assert!(deferred.get("source").is_none(), "{token}");
    }
}

// int-p4r0ks#ac2
#[test]
fn a_helper_that_does_not_know_message_get_on_disk_is_a_helper_error_fallback() {
    let mut mcp = Mcp::start(&[]);
    let result = mcp.call("mail_message_get", json!({ "id": "1", "force_live": true }));
    assert_eq!(result["isError"], json!(false), "{result}");
    assert_eq!(
        result["structuredContent"]["disk_fallback"],
        json!("helper_error")
    );
}

// int-p4r0ks#ac1
#[test]
fn with_the_disk_ready_no_apple_event_is_sent_for_any_of_the_four_reads() {
    let (_dir, log) = calls_log();
    let log_path = log.display().to_string();
    let env = [
        ("BITE_FAKE_MAIL_DISK", "ready"),
        ("BITE_FAKE_FAIL_APPLE_EVENTS", "1"),
        ("BITE_FAKE_CALLS_LOG", log_path.as_str()),
    ];
    let mut mcp = Mcp::start(&env);
    let result = mcp.call("mail_message_get", json!({ "id": "1" }));
    assert_eq!(result["isError"], json!(false), "{result}");
    assert_eq!(result["structuredContent"]["source"], json!("disk"));
    assert!(result["structuredContent"].get("disk_fallback").is_none());
    drop(mcp);

    let home = tempfile::tempdir().unwrap();
    let value = cli(home.path(), &env, &["mail", "get", "1"]);
    assert_eq!(value["source"], json!("disk"), "{value}");
    assert_eq!(value["message"]["attachments"][0]["size"], json!(1234));
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        ["mail.disk_message_get", "mail.disk_message_get"]
    );
    // and the stand-in's Apple Events message_get does fail loudly
    let mut loud = Mcp::start(&[
        ("BITE_FAKE_MAIL_DISK", "unsupported"),
        ("BITE_FAKE_FAIL_APPLE_EVENTS", "1"),
    ]);
    let result = loud.response("mail_message_get", json!({ "id": "1", "force_live": true }));
    assert!(result.to_string().contains("apple_events_used"), "{result}");
}

#[test]
fn an_error_on_the_existing_path_still_says_why_the_disk_was_skipped_through_mcp() {
    let mut mcp = Mcp::start(&[
        ("BITE_FAKE_MAIL_DISK", "no_access"),
        ("BITE_FAKE_FAIL_APPLE_EVENTS", "1"),
    ]);
    for (tool, params) in [
        ("mail_accounts", args("mail_accounts")),
        ("mail_mailboxes_list", args("mail_mailboxes_list")),
        ("mail_messages_search", args("mail_messages_search")),
        // the search's other way to Apple Events: the empty-index degrade
        ("mail_messages_search", json!({ "mailbox": "INBOX" })),
        ("mail_message_get", json!({ "id": "1", "force_live": true })),
    ] {
        let response = mcp.response(tool, params);
        assert_eq!(response["error"]["code"], json!(-32000), "{response}");
        let message = response["error"]["message"].as_str().unwrap();
        assert!(message.contains("apple_events_used"), "{tool}: {message}");
        assert!(
            message.ends_with("; disk_fallback: no_access"),
            "{tool}: {message}"
        );
    }
}

/// The CLI has no working way past the live gate while the index is empty, so
/// one Mail row is staged and ingested first: then the reads go live.
#[cfg(target_os = "macos")]
#[test]
fn an_error_on_the_existing_path_still_says_why_the_disk_was_skipped_through_the_cli() {
    let home = tempfile::Builder::new()
        .prefix("bite-mail-disk-")
        .tempdir()
        .expect("isolated data dir");
    let batches = home.path().join("Library/Application Support/bite/batches");
    std::fs::create_dir_all(&batches).unwrap();
    let at: u64 = 1_900_000_000_000;
    let row = json!({
        "app": "mail", "id": "m1", "account": "Fake", "container": "INBOX",
        "title": "Hello", "content": "hello there", "participants": "a@example.com",
        "start_ms": at, "updated_ms": at,
    });
    std::fs::write(batches.join("crawl-1-0.jsonl"), format!("{row}\n")).unwrap();
    let status = cli(home.path(), &[], &["index", "status"]);
    assert_eq!(status["pending_batches"], json!(0), "{status}");
    for verb in [
        &["mail", "accounts"][..],
        &["mail", "mailboxes"],
        &["mail", "get", "1"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_bite"))
            .args(verb)
            .env("BITE_HELPER_BIN", common::fake_helper_path())
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("BITE_FAKE_MAIL_DISK", "no_access")
            .env("BITE_FAKE_FAIL_APPLE_EVENTS", "1")
            .stdin(Stdio::null())
            .output()
            .expect("run bite");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{verb:?}: {stderr}");
        // the reason ends the message; the rendered line puts the code after it
        assert!(
            stderr
                .trim_end()
                .ends_with("; disk_fallback: no_access (apple_events_used)"),
            "{verb:?}: {stderr}"
        );
    }
}
