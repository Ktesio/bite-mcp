//! Mail's metadata reads ask the helper's disk methods first (int-gjwx9v):
//! `mail_accounts`, `mail_mailboxes_list` and `mail_messages_search` are
//! answered from Mail's own database when the helper can, and otherwise the
//! call continues on the existing path (index, live gate, Apple Events) with
//! `disk_fallback` naming why. One module, so the MCP server and the CLI
//! behave the same.

use std::time::Duration;

use bite_bridge::BridgeError;
use serde_json::{json, Value};

/// A disk call is bounded: a helper that does not answer in this long is a
/// fallback, not a wait.
pub const DISK_TIMEOUT: Duration = Duration::from_secs(10);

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
        _ => None,
    }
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
    let reply = match call(method, args.clone()) {
        Ok(reply) => reply,
        Err(_) => return Some(Outcome::Fallback(HELPER_ERROR.into())),
    };
    Some(classify(reply))
}

/// A reply as an outcome: served when it says `source: disk`, a fallback
/// when it names a token, and `helper_error` for anything else (an older
/// helper, a malformed reply).
pub fn classify(reply: Value) -> Outcome {
    if reply.get("source").and_then(Value::as_str) == Some("disk") {
        return Outcome::Served(reply);
    }
    match reply.get("fallback").and_then(Value::as_str) {
        Some(token) if crate::index::is_reason_token(token) => Outcome::Fallback(token.into()),
        _ => Outcome::Fallback(HELPER_ERROR.into()),
    }
}

/// The final reply of a tool that fell back: `disk_fallback` is added to a
/// JSON object (other values are returned as they are). `mail_accounts` and
/// `mail_mailboxes_list` answered by Apple Events get `source:
/// "apple_events"`; a reply with a `source` of its own keeps it, and a
/// deferred reply (nothing answered yet) gets none.
pub fn annotate(tool: &str, mut value: Value, token: &str) -> Value {
    let Some(object) = value.as_object_mut() else {
        return value;
    };
    object.insert("disk_fallback".into(), json!(token));
    let plain_list = matches!(tool, "mail_accounts" | "mail_mailboxes_list");
    if plain_list && !object.contains_key("source") && !object.contains_key("deferred") {
        object.insert("source".into(), json!("apple_events"));
    }
    value
}

/// Annotate the structured content and the text of an MCP tool result.
pub fn annotate_tool_result(tool: &str, mut result: Value, token: &str) -> Value {
    let Some(content) = result.get("structuredContent").cloned() else {
        return result;
    };
    if !content.is_object() {
        return result;
    }
    let annotated = annotate(tool, content, token);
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

/// `ask` through the helper handle both entry points hold, bounded by
/// `DISK_TIMEOUT`.
pub fn ask_handle(
    handle: &crate::helper::BridgeHandle,
    tool: &str,
    args: &Value,
) -> Option<Outcome> {
    let config = bite_core::config::Config::cached();
    let args = with_default_account(tool, args.clone(), config.default_mail_account.as_deref());
    ask(tool, &args, &|method, params| {
        handle.get()?.call_timeout(method, &params, DISK_TIMEOUT)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(method_for("mail_message_get"), None);
        assert_eq!(method_for("mail_send"), None);
        for tool in [
            "mail_accounts",
            "mail_mailboxes_list",
            "mail_messages_search",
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
        assert_eq!(
            classify(json!({"fallback": "/Users/x/secret"})),
            Outcome::Fallback(HELPER_ERROR.into())
        );
    }

    #[test]
    fn a_bridge_error_or_timeout_is_a_fallback_and_other_tools_are_not_asked() {
        let failing = |_: &str, _: Value| Err(BridgeError::new("timeout", "slow"));
        assert_eq!(
            ask("mail_accounts", &json!({}), &failing),
            Some(Outcome::Fallback(HELPER_ERROR.into()))
        );
        assert_eq!(ask("mail_message_get", &json!({}), &failing), None);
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
        let v = annotate("mail_accounts", json!({"accounts": []}), "no_access");
        assert_eq!(v["disk_fallback"], "no_access");
        assert_eq!(v["source"], "apple_events");
        let v = annotate("mail_mailboxes_list", json!({"mailboxes": []}), "x");
        assert_eq!(v["source"], "apple_events");
        // an existing source stays
        let v = annotate("mail_messages_search", json!({"source": "index"}), "x");
        assert_eq!(v["source"], "index");
        let v = annotate("mail_accounts", json!({"source": "live"}), "x");
        assert_eq!(v["source"], "live");
        // the search never gains a source it had not
        let v = annotate("mail_messages_search", json!({"messages": []}), "x");
        assert!(v.get("source").is_none());
        // deferred: nothing answered, so no source
        let v = annotate("mail_accounts", json!({"deferred": true}), "x");
        assert!(v.get("source").is_none());
        assert_eq!(v["disk_fallback"], "x");
        // non-objects are returned as they are
        assert_eq!(annotate("mail_accounts", json!([1]), "x"), json!([1]));
        assert_eq!(annotate("mail_accounts", json!("s"), "x"), json!("s"));
        assert_eq!(annotate("mail_accounts", Value::Null, "x"), Value::Null);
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
