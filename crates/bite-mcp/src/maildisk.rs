//! Mail's reads ask the helper's disk methods first (int-gjwx9v, int-p4r0ks):
//! `mail_accounts`, `mail_mailboxes_list`, `mail_messages_search` and
//! `mail_message_get` are answered from Mail's own database when the helper can, and otherwise the
//! call continues on the existing path (index, live gate, Apple Events) with
//! `disk_fallback` naming why. One module, so the MCP server and the CLI
//! behave the same.

use std::time::Duration;

use bite_bridge::BridgeError;
use serde_json::{json, Value};

/// A disk call is bounded: a helper that does not answer in this long is a
/// fallback, not a wait.
pub const DISK_TIMEOUT: Duration = Duration::from_secs(10);

/// The bound, or `BITE_MAIL_DISK_TIMEOUT_MS` (a positive number) when set:
/// a test cannot wait ten seconds for a helper that never answers.
pub fn disk_timeout() -> Duration {
    std::env::var("BITE_MAIL_DISK_TIMEOUT_MS")
        .ok()
        .and_then(|ms| ms.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(DISK_TIMEOUT)
}

/// The reasons the helper's disk methods give for not answering, a closed
/// set: anything else is not a reason this build knows.
pub const FALLBACK_TOKENS: [&str; 14] = [
    "no_access",
    "not_found",
    "unknown_schema",
    "open_failed",
    "query_error",
    "account_names_unavailable",
    "body_filter",
    "unsupported",
    // int-p4r0ks: a message's file (the locator's and the parser's tokens)
    "partial",
    "missing",
    "unreadable",
    "malformed",
    "too_large",
    "truncated",
];

/// The token for a bridge error, a timeout or a reply of no known shape.
pub const HELPER_ERROR: &str = "helper_error";

/// What the disk method said.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The reply to return as it is: it carries `"source": "disk"`.
    Served(Value),
    /// Continue on the existing path; the token goes in `disk_fallback`.
    Fallback(String),
}

/// The helper's disk method for a tool, or None for any other tool.
pub fn method_for(tool: &str) -> Option<&'static str> {
    match tool {
        "mail_accounts" => Some("mail.disk_accounts"),
        "mail_mailboxes_list" => Some("mail.disk_mailboxes"),
        "mail_messages_search" => Some("mail.disk_messages_search"),
        "mail_message_get" => Some("mail.disk_message_get"),
        _ => None,
    }
}

/// `BITE_MAIL_DISK=0` (or `off`, `false`, `no`) turns the disk path off for
/// the Mail tools: nothing asks the helper's disk methods, so the reply is
/// the one the tool gave before they existed (no `disk_fallback`). For
/// comparing the two paths side by side and for support.
pub fn disabled_by_env() -> bool {
    parse_switch(std::env::var("BITE_MAIL_DISK").ok().as_deref())
}

fn parse_switch(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

/// Ask the disk method of `tool`. `call` makes the bridge call (method,
/// params) with the disk timeout; an error from it is a fallback. None when
/// the tool has no disk method.
pub fn ask(
    tool: &str,
    args: &Value,
    call: &dyn Fn(&str, Value) -> Result<Value, BridgeError>,
) -> Option<Outcome> {
    let method = method_for(tool)?;
    if disabled_by_env() {
        return None;
    }
    let reply = match call(method, args.clone()) {
        Ok(reply) => reply,
        Err(_) => return Some(Outcome::Fallback(HELPER_ERROR.into())),
    };
    Some(classify(reply))
}

/// A reply as an outcome: served when it says `source: "disk"`, a fallback
/// when it names one of `FALLBACK_TOKENS`, and `helper_error` for anything
/// else (an older helper, an error object, another source, garbage).
pub fn classify(reply: Value) -> Outcome {
    if reply.get("source").and_then(Value::as_str) == Some("disk") {
        return Outcome::Served(reply);
    }
    match reply.get("fallback").and_then(Value::as_str) {
        Some(token) if FALLBACK_TOKENS.contains(&token) => Outcome::Fallback(token.into()),
        _ => Outcome::Fallback(HELPER_ERROR.into()),
    }
}

/// The final reply of a tool that fell back: `disk_fallback` is added to a
/// JSON object (other values are returned as they are). `mail_accounts`,
/// `mail_mailboxes_list` and `mail_message_get` answered by Apple Events get
/// `source: "apple_events"`; a reply with a `source` of its own keeps it, a deferred
/// reply (nothing answered yet) gets none, and an error (`is_error`) keeps
/// its payload as it is apart from `disk_fallback`.
pub fn annotate(tool: &str, mut value: Value, token: &str, is_error: bool) -> Value {
    let Some(object) = value.as_object_mut() else {
        return value;
    };
    object.insert("disk_fallback".into(), json!(token));
    let plain_list = matches!(
        tool,
        "mail_accounts" | "mail_mailboxes_list" | "mail_message_get"
    );
    if plain_list && !is_error && !object.contains_key("source") && !object.contains_key("deferred")
    {
        object.insert("source".into(), json!("apple_events"));
    }
    value
}

/// The message of an error from the existing path after a fallback: it says
/// why the disk was skipped, or the reason would be lost with the reply. A
/// rendered message keeps its `fix` last and untouched: that text is relayed
/// to the person as it is.
pub fn error_message(message: &str, token: &str) -> String {
    match message.split_once(" — fix: ") {
        Some((head, fix)) => format!("{head}; disk_fallback: {token} — fix: {fix}"),
        None => format!("{message}; disk_fallback: {token}"),
    }
}

/// Annotate the structured content and the text of an MCP tool result.
pub fn annotate_tool_result(tool: &str, mut result: Value, token: &str) -> Value {
    let Some(content) = result.get("structuredContent").cloned() else {
        return result;
    };
    if !content.is_object() {
        return result;
    }
    let is_error = result.get("isError").and_then(Value::as_bool) == Some(true)
        || content.get("error").is_some();
    let annotated = annotate(tool, content, token, is_error);
    result["content"] = json!([
        { "type": "text", "text": serde_json::to_string_pretty(&annotated).unwrap_or_default() }
    ]);
    result["structuredContent"] = annotated;
    result
}

/// The call the two entry points hand `ask`: one bridge call under the
/// disk timeout, with the configured default mail account for the tools
/// that take one, as the Apple Events path adds it.
pub fn with_default_account(tool: &str, mut args: Value, default: Option<&str>) -> Value {
    if tool == "mail_accounts" {
        return args;
    }
    if let (Some(account), Some(object)) = (default, args.as_object_mut()) {
        if !object.contains_key("account") {
            object.insert("account".into(), json!(account));
        }
    }
    args
}

/// Does this bridge error leave the cached helper no use for the fallback:
/// it died, or it is stuck in the call that timed out?
fn leaves_dead_bridge(code: &str) -> bool {
    code.starts_with("helper_exited") || code == "timeout"
}

/// `ask` through the helper handle both entry points hold, bounded by
/// `disk_timeout()`. A helper that died or hung in the disk call is
/// dropped from the handle, so the fallback runs on a fresh one.
pub fn ask_handle(
    handle: &crate::helper::BridgeHandle,
    tool: &str,
    args: &Value,
) -> Option<Outcome> {
    let config = bite_core::config::Config::cached();
    let args = with_default_account(tool, args.clone(), config.default_mail_account.as_deref());
    ask(tool, &args, &|method, params| {
        let bridge = handle.get()?;
        let reply = bridge.call_timeout(method, &params, disk_timeout());
        if let Err(e) = &reply {
            if leaves_dead_bridge(&e.code) {
                handle.reset_if_same(&bridge);
            }
        }
        reply
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_env_switch_reads_off_values_only() {
        for off in ["0", "off", "OFF", "false", "No", " 0 "] {
            assert!(parse_switch(Some(off)), "{off:?} turns the disk path off");
        }
        for on in ["", "1", "on", "true", "yes", "disk"] {
            assert!(!parse_switch(Some(on)), "{on:?} leaves it on");
        }
        assert!(!parse_switch(None));
    }

    /// Every fallback token the Swift sources can emit: the cases of the
    /// three error enums (their raw value, else the case name) and the
    /// literals handed to `fallback(...)` in MailBridge.swift.
    fn swift_tokens() -> std::collections::BTreeSet<String> {
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("swift/Sources");
        let read = |rel: &str| std::fs::read_to_string(base.join(rel)).expect(rel);
        let mut out = std::collections::BTreeSet::new();
        for (file, name) in [
            ("BiteCrawlCore/MailDiskRead.swift", "MailDiskReadError"),
            ("BiteCrawlCore/MailEmlx.swift", "MailEmlxError"),
            ("BiteCrawlCore/MailEmlxLocate.swift", "MailEmlxReadError"),
        ] {
            let text = read(file);
            let head = format!("enum {name}");
            let start = text
                .find(&head)
                .unwrap_or_else(|| panic!("{head} in {file}"));
            let mut cases = 0;
            for line in text[start..].lines().skip(1) {
                if line.starts_with('}') {
                    break;
                }
                let Some(rest) = line.trim().strip_prefix("case ") else {
                    continue;
                };
                let rest = rest.split("//").next().unwrap().trim();
                let token = match rest.split_once('=') {
                    Some((_, raw)) => raw.trim().trim_matches('"').to_string(),
                    None => rest.to_string(),
                };
                out.insert(token);
                cases += 1;
            }
            assert!(cases > 0, "no cases found in {name}");
        }
        for line in read("BiteHelper/MailBridge.swift").lines() {
            let line = line.trim();
            if line.starts_with("//") || line.starts_with("///") {
                continue;
            }
            if line.contains("func fallback(") {
                continue;
            }
            let Some(at) = line.find("fallback(") else {
                continue;
            };
            let code = line[at..].split("//").next().unwrap();
            let pieces: Vec<&str> = code.split('"').collect();
            for i in (1..pieces.len()).step_by(2) {
                // a literal that is a subscript key (`params["body"]`) is no token
                if !pieces[i - 1].ends_with('[') {
                    out.insert(pieces[i].to_string());
                }
            }
        }
        out
    }

    // int-p4r0ks#ac2: a token added on one side only fails here.
    #[test]
    fn the_swift_tokens_and_the_closed_set_are_the_same() {
        let swift = swift_tokens();
        let rust: std::collections::BTreeSet<String> =
            FALLBACK_TOKENS.iter().map(|t| t.to_string()).collect();
        assert!(!rust.contains(HELPER_ERROR), "helper_error is Rust-only");
        let unknown_to_rust: Vec<_> = swift.difference(&rust).collect();
        let unused_by_swift: Vec<_> = rust.difference(&swift).collect();
        assert!(
            unknown_to_rust.is_empty() && unused_by_swift.is_empty(),
            "Swift emits {unknown_to_rust:?} that FALLBACK_TOKENS lacks; FALLBACK_TOKENS has {unused_by_swift:?} no Swift code emits"
        );
    }

    #[test]
    fn methods_map_one_to_one() {
        assert_eq!(method_for("mail_accounts"), Some("mail.disk_accounts"));
        assert_eq!(
            method_for("mail_mailboxes_list"),
            Some("mail.disk_mailboxes")
        );
        assert_eq!(
            method_for("mail_messages_search"),
            Some("mail.disk_messages_search")
        );
        assert_eq!(
            method_for("mail_message_get"),
            Some("mail.disk_message_get")
        );
        assert_eq!(method_for("mail_send"), None);
        for tool in [
            "mail_accounts",
            "mail_mailboxes_list",
            "mail_messages_search",
            "mail_message_get",
        ] {
            assert!(bite_core::registry::INTERNAL_METHODS.contains(&method_for(tool).unwrap()));
        }
    }

    #[test]
    fn a_disk_reply_is_served_and_a_fallback_or_a_bad_reply_is_not() {
        let served = json!({"accounts": [], "source": "disk"});
        assert_eq!(classify(served.clone()), Outcome::Served(served));
        assert_eq!(
            classify(json!({"fallback": "no_access"})),
            Outcome::Fallback("no_access".into())
        );
        assert_eq!(
            classify(json!({"ok": true})),
            Outcome::Fallback(HELPER_ERROR.into())
        );
        for token in FALLBACK_TOKENS {
            assert_eq!(
                classify(json!({ "fallback": token })),
                Outcome::Fallback(token.into())
            );
        }
        let helper_error = Outcome::Fallback(HELPER_ERROR.into());
        for garbage in [
            json!({"fallback": "/Users/x/secret"}),
            json!({"fallback": "mystery"}),
            json!({"fallback": 5}),
            json!({"fallback": null}),
            json!({"fallback": ["no_access"]}),
            json!({"error": {"code": "x", "message": "y"}}),
            json!({"source": "apple"}),
            json!({"source": "apple_events", "accounts": []}),
            json!({"source": 7}),
            json!([1, 2]),
            json!("disk"),
            json!(7),
            Value::Null,
        ] {
            assert_eq!(classify(garbage.clone()), helper_error, "{garbage}");
        }
    }

    #[test]
    fn a_dead_or_stuck_helper_is_dropped_but_an_answer_is_not() {
        assert!(leaves_dead_bridge("helper_exited"));
        assert!(leaves_dead_bridge("helper_exited_unsent"));
        assert!(leaves_dead_bridge("timeout"));
        assert!(!leaves_dead_bridge("unknown_method"));
    }

    #[test]
    fn a_bridge_error_or_timeout_is_a_fallback_and_other_tools_are_not_asked() {
        let failing = |_: &str, _: Value| Err(BridgeError::new("timeout", "slow"));
        assert_eq!(
            ask("mail_accounts", &json!({}), &failing),
            Some(Outcome::Fallback(HELPER_ERROR.into()))
        );
        assert_eq!(ask("mail_send", &json!({}), &failing), None);
        let echo =
            |method: &str, params: Value| Ok(json!({"source": "disk", "m": method, "p": params}));
        match ask("mail_messages_search", &json!({"limit": 3}), &echo) {
            Some(Outcome::Served(v)) => {
                assert_eq!(v["m"], "mail.disk_messages_search");
                assert_eq!(v["p"]["limit"], 3);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn annotate_adds_the_token_to_objects_only_and_keeps_an_existing_source() {
        let v = annotate("mail_accounts", json!({"accounts": []}), "no_access", false);
        assert_eq!(v["disk_fallback"], "no_access");
        assert_eq!(v["source"], "apple_events");
        let v = annotate("mail_mailboxes_list", json!({"mailboxes": []}), "x", false);
        assert_eq!(v["source"], "apple_events");
        // an existing source stays
        let v = annotate(
            "mail_messages_search",
            json!({"source": "index"}),
            "x",
            false,
        );
        assert_eq!(v["source"], "index");
        let v = annotate("mail_accounts", json!({"source": "live"}), "x", false);
        assert_eq!(v["source"], "live");
        let v = annotate("mail_message_get", json!({"message": {}}), "partial", false);
        assert_eq!(v["source"], "apple_events");
        assert_eq!(v["disk_fallback"], "partial");
        // the search never gains a source it had not
        let v = annotate("mail_messages_search", json!({"messages": []}), "x", false);
        assert!(v.get("source").is_none());
        // deferred: nothing answered, so no source
        let v = annotate("mail_accounts", json!({"deferred": true}), "x", false);
        assert!(v.get("source").is_none());
        assert_eq!(v["disk_fallback"], "x");
        // an error keeps its payload apart from the token
        let v = annotate("mail_accounts", json!({"error": "boom"}), "x", true);
        assert!(v.get("source").is_none());
        assert_eq!(v["error"], "boom");
        assert_eq!(v["disk_fallback"], "x");
        // non-objects are returned as they are
        assert_eq!(
            annotate("mail_accounts", json!([1]), "x", false),
            json!([1])
        );
        assert_eq!(
            annotate("mail_accounts", json!("s"), "x", false),
            json!("s")
        );
        assert_eq!(
            annotate("mail_accounts", Value::Null, "x", false),
            Value::Null
        );
    }

    #[test]
    fn the_reason_goes_before_the_fix_of_a_rendered_error() {
        assert_eq!(
            error_message("Mail did not answer", "partial"),
            "Mail did not answer; disk_fallback: partial"
        );
        assert_eq!(
            error_message("refused (denied) — fix: allow it", "no_access"),
            "refused (denied); disk_fallback: no_access — fix: allow it"
        );
    }

    #[test]
    fn a_tool_result_is_annotated_in_both_its_forms() {
        let result = json!({
            "content": [ { "type": "text", "text": "{}" } ],
            "structuredContent": {"accounts": []},
            "isError": false
        });
        let r = annotate_tool_result("mail_accounts", result, "not_found");
        assert_eq!(r["structuredContent"]["disk_fallback"], "not_found");
        let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, r["structuredContent"]);
    }

    #[test]
    fn the_default_account_is_added_where_the_tool_takes_one() {
        let d = Some("work");
        assert_eq!(
            with_default_account("mail_mailboxes_list", json!({}), d)["account"],
            "work"
        );
        assert_eq!(
            with_default_account("mail_messages_search", json!({"account": "me"}), d)["account"],
            "me"
        );
        assert!(with_default_account("mail_accounts", json!({}), d)
            .get("account")
            .is_none());
    }
}
