// Why the crawl cannot reach Mail, in one word from one vocabulary.
//
// The worker writes the word into crawl-state.json (`reason`), the mirrors
// use the same word for a refused framework, and the Rust status and daemon
// read it as a token: a daemon reading a word out of a free sentence is what
// this vocabulary exists to avoid (dec-39q2g1, dec-erw75h).

import Foundation

/// Why access to an app failed. The raw values are the words written to
/// crawl-state.json and read by the Rust side; changing one is a protocol
/// change.
public enum AccessReason: String, CaseIterable {
    /// The automation (or framework) permission is refused or was never
    /// asked: a person has to grant it.
    case needsPermission = "needs_permission"
    /// Mail is closed. bite never opens it; the indexer re-probes until a
    /// person does.
    case mailNotRunning = "mail_not_running"
    /// Mail is open and allowed but did not answer: worth a bounded wait.
    case mailUnresponsive = "mail_unresponsive"

    /// The reason for a probe's error code (an OSStatus or Apple Event
    /// error number), or nil when the probe got no answer at all.
    /// -1743 errAEEventNotPermitted and -1744
    /// errAEEventWouldRequireUserConsent (not asked yet) both need a person;
    /// -600 procNotFound is a closed app; anything else, a timeout (-1712)
    /// or no answer included, is a Mail that may still come back.
    public static func forProbe(code: Int?) -> AccessReason {
        switch code {
        case -1743, -1744: return .needsPermission
        case -600: return .mailNotRunning
        default: return .mailUnresponsive
        }
    }

    /// True when waiting cannot help: a person has to grant access or open
    /// Mail, so the crawl stops after this one attempt instead of retrying
    /// for a day.
    public var blocks: Bool { self != .mailUnresponsive }

    /// The `window` sentence a person reads in the crawl state.
    public var sentence: String {
        switch self {
        case .needsPermission: return "Mail has not allowed bite to control it: run `bite doctor --fix`"
        case .mailNotRunning: return "Mail is not running: open Mail, and the indexer carries on"
        case .mailUnresponsive: return "Mail is not answering"
        }
    }
}

/// One access check and its answer: which probe ran and the code it got.
public struct AccessProbe: Equatable {
    /// The automation permission check (AEDeterminePermissionToAutomateTarget),
    /// and the closed-app answer it would give, -600, when Mail is not
    /// running and so is not asked at all.
    public static let mailAutomation = "mail_automation"
    /// The account listing script, the crawl's first Apple Event.
    public static let mailAccounts = "mail_accounts"
    /// The Notes automation permission check, the Notes mirror's own;
    /// -600 when Notes is not running and so is not asked at all.
    public static let notesAutomation = "notes_automation"

    public let name: String
    /// 0 is access granted; nil is no answer (a deadline passed).
    public let code: Int?

    public init(name: String, code: Int?) {
        self.name = name
        self.code = code
    }

    /// Why access failed, or nil when it was granted.
    public var reason: AccessReason? {
        code == 0 ? nil : AccessReason.forProbe(code: code)
    }

    /// The `probe` token written to crawl-state.json.
    public var token: String { AccessProbe.token(name: name, code: code) }

    /// `<name>:<code>`, with `none` for a probe that got no answer. The Rust
    /// side reads it as `[a-z_]{1,32}:(-?[0-9]{1,6}|none)`, so a name or code
    /// outside that shape is cut to fit rather than written as is.
    public static func token(name: String, code: Int?) -> String {
        let cleanName = String(name.lowercased().filter { $0 == "_" || ("a"..."z").contains($0) }.prefix(32))
        let codeText: String
        if let code, (-999_999...999_999).contains(code) {
            codeText = String(code)
        } else {
            codeText = "none"
        }
        return "\(cleanName.isEmpty ? "probe" : cleanName):\(codeText)"
    }

    /// Whether `text` has the shape `token(name:code:)` writes:
    /// `[a-z_]{1,32}:(-?[0-9]{1,6}|none)`.
    public static func isToken(_ text: String) -> Bool {
        let parts = text.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 2, (1...32).contains(parts[0].count),
              parts[0].allSatisfy({ $0 == "_" || ("a"..."z").contains($0) }) else { return false }
        if parts[1] == "none" { return true }
        let digits = parts[1].hasPrefix("-") ? parts[1].dropFirst() : parts[1]
        return (1...6).contains(digits.count) && digits.allSatisfy { ("0"..."9").contains($0) }
    }
}
