import Foundation
import ScriptingBridge
import BiteCrawlCore

/// Apple Mail via dynamic ScriptingBridge.
///
/// Mail exposes no native framework; ScriptingBridge (Apple Events) is the
/// sanctioned path. Two consequences shape this module:
/// - Message enumeration costs one Apple Event per message, so searches walk
///   newest→oldest with a scan cap and report `truncated` honestly.
/// - Follow-up ops (get/reply/move/…) require the `mailbox` that a search
///   result carried, so the message is located in one mailbox instead of every
///   mailbox in every account.

let MAIL_BUNDLE = "com.apple.mail"

private func mailApp() throws -> SBApplication {
    try sbApp(bundleID: MAIL_BUNDLE, name: "Mail")
}

/// The reader the `mail.disk_*` methods use. A test points it at fixture
/// folders; the default reads the real home and asks whether Mail runs.
enum MailDiskHook {
    static var reader: () -> MailDiskReader = {
        MailDiskReader(source: MailDiskReadSource(home: MailDisk.home(), mailRunning: { MailDisk.isMailRunning() }))
    }
}

/// `mail.disk_accounts`, `mail.disk_mailboxes`, `mail.disk_messages_search`
/// (int-gjwx9v) and `mail.disk_message_get` (int-p4r0ks): the Apple Events handlers' JSON from Mail's own database,
/// plus `"source": "disk"`; or `{"fallback": "<reason>"}`, an ordinary
/// answer and never an error, when the disk cannot answer. Nothing here
/// touches `mailApp()`, ScriptingBridge or an AppleScript, so Mail is never
/// launched. A fallback names no path, account or address.
enum MailDiskRPC {
    static func fallback(_ reason: String) -> [String: Any] { ["fallback": reason] }

    /// A reader's failure as the reason token (the reader only throws its own type).
    static func reason(_ error: Error) -> String {
        (error as? MailDiskReadError)?.token ?? MailDiskReadError.queryError.token
    }

    private static func present(_ p: [String: Any], _ key: String) -> Bool {
        p[key] != nil && !(p[key] is NSNull)
    }

    /// True when `key` is given with a type the disk path cannot honour.
    private static func mistyped(_ p: [String: Any], strings: [String], bools: [String], ints: [String]) -> Bool {
        strings.contains { present(p, $0) && !(p[$0] is String) }
            || bools.contains { present(p, $0) && !(p[$0] is Bool) }
            || ints.contains { present(p, $0) && !(p[$0] is NSNumber) }
    }

    static func accounts(_ params: [String: Any]) -> [String: Any] {
        do {
            let rows = try MailDiskHook.reader().accounts()
            return ["accounts": rows.map { ["name": $0.name, "email": $0.email] as [String: Any] }, "source": "disk"]
        } catch { return fallback(reason(error)) }
    }

    static func mailboxes(_ params: [String: Any]) -> [String: Any] {
        if mistyped(params, strings: ["account"], bools: [], ints: []) { return fallback("unsupported") }
        do {
            let rows = try MailDiskHook.reader().mailboxes(account: J.optStr(params, "account"))
            return ["mailboxes": rows.map { ["name": $0.name, "account": $0.account, "unread": $0.unread] as [String: Any] },
                    "source": "disk"]
        } catch { return fallback(reason(error)) }
    }

    static func search(_ params: [String: Any]) -> [String: Any] {
        if present(params, "body"), !(params["body"] is String) || J.optStr(params, "body") != nil {
            return fallback(params["body"] is String ? "body_filter" : "unsupported")
        }
        if mistyped(params, strings: ["account", "from", "to", "subject", "mailbox", "since", "until"],
                    bools: ["unread", "flagged", "skip_count"], ints: ["limit"]) { return fallback("unsupported") }
        let since: Date?, until: Date?
        do { since = try D.optDate(params, "since"); until = try D.optDate(params, "until") } catch {
            return fallback("unsupported")  // the Apple Events path words the invalid_params error
        }
        let limit = max(1, J.optInt(params, "limit") ?? 20)
        let skipCount = J.optBool(params, "skip_count") ?? false
        let query = MailDiskSearchQuery(
            // no mailbox: every mailbox (asm-pc2kwm); the Apple Events path keeps INBOX
            mailbox: J.optStr(params, "mailbox"), account: J.optStr(params, "account"),
            from: J.optStr(params, "from"), to: J.optStr(params, "to"), subject: J.optStr(params, "subject"),
            unread: J.optBool(params, "unread"), flagged: J.optBool(params, "flagged"),
            since: since, until: until, limit: limit, skip: 0, skipCount: skipCount)
        do {
            let found = try MailDiskHook.reader().search(query)
            let messages: [[String: Any]] = found.messages.map { m in
                var d: [String: Any] = [
                    "id": m.id, "mailbox": m.mailbox, "subject": m.subject, "from": m.from,
                    "date": D.format(m.date) ?? "", "read": m.read, "flagged": m.flagged,
                ]
                if !m.to.isEmpty { d["to"] = m.to }
                // which account's mailbox: a follow-up passes it back with `mailbox`
                if !m.account.isEmpty { d["account"] = m.account }
                return d
            }
            // a count given up at the deadline: more may match (conservative)
            let truncated = found.countStopped
                || (found.count.map { $0 > messages.count } ?? (messages.count == min(limit, MailDiskReader.maxLimit)))
            var out: [String: Any] = [
                "messages": messages, "scanned": messages.count, "truncated": truncated,
                "order": "newest_first", "source": "disk",
            ]
            if let count = found.count { out["count"] = count }
            return out
        } catch { return fallback(reason(error)) }
    }
}

extension MailDiskRPC {
    /// The tokens of a failed read of a message's file: the locator's, the
    /// parser's or the database reader's, never a path.
    static func messageReason(_ error: Error) -> String {
        if let e = error as? MailEmlxReadError { return e.token }
        if let e = error as? MailEmlxError { return e.token }
        return reason(error)
    }

    /// `mail.disk_message_get`: the Apple Events `mail.message_get` shape from
    /// the message's `.emlx` file (one whose headers prove it is the row's
    /// message, `MailEmlxLocate.fetch`; no such file is the `missing`
    /// fallback), plus `size` on each attachment and
    /// `"source": "disk"`. A `.partial.emlx` is served when it holds the
    /// text (`MailEmlxLocate.message(_:partial:)`), with `partial: true` in
    /// the message; otherwise it is the `partial` fallback. `id` is the
    /// message row id; `mailbox` and `account`, when given, must name the row's own mailbox or a
    /// label mailbox it is labelled into (`MailDiskReader.labelMailboxes`), else `unsupported`
    /// (another mailbox's message is never returned for them).
    static func messageGet(_ params: [String: Any]) -> [String: Any] {
        guard let id = params["id"] as? String, !id.isEmpty,
              id.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }), let rowid = Int64(id),
              mistyped(params, strings: ["mailbox", "account"], bools: [], ints: []) == false
        else { return fallback("unsupported") }
        let reader = MailDiskHook.reader()
        do {
            let file = try reader.emlx(rowid: rowid)
            let wantedBox = J.optStr(params, "mailbox")
            let wantedAccount = J.optStr(params, "account")
            /// Does the mailbox (name, account id) answer the `mailbox` and
            /// `account` asked for?
            func answers(_ name: String, _ accountID: String) throws -> Bool {
                if let wantedBox, wantedBox.caseInsensitiveCompare(name) != .orderedSame { return false }
                if let wantedAccount {
                    guard let acct = try reader.accountName(id: accountID),
                          acct.caseInsensitiveCompare(wantedAccount) == .orderedSame else { return false }
                }
                return true
            }
            // its own mailbox, or one it is labelled into (Gmail's INBOX and
            // labels keep it in All Mail); reported as the mailbox asked for
            var mailbox = file.mailbox
            if try !answers(file.mailbox, file.accountID) {
                guard wantedBox != nil,
                      let label = try reader.labelMailboxes(rowid: rowid).first(where: { try answers($0.name, $0.accountID) })
                else { return fallback("unsupported") }
                mailbox = label.name
            }
            let parsed = try MailEmlxLocate.message(file.data, partial: file.partial)
            var d: [String: Any] = [
                "id": id, "mailbox": mailbox, "subject": parsed.subject, "from": parsed.from,
                "date": D.format(parsed.date) ?? "", "read": file.read, "flagged": file.flagged,
                "content": parsed.body,
            ]
            if !parsed.to.isEmpty { d["to"] = parsed.to }
            if let received = parsed.dateReceived ?? file.dateReceived { d["date_received"] = D.format(received) ?? "" }
            if parsed.bodyTruncated { d["body_truncated"] = true }
            if file.partial { d["partial"] = true }
            if !parsed.attachments.isEmpty {
                d["attachments"] = parsed.attachments.map {
                    ["name": $0.name, "index": $0.index, "size": $0.size] as [String: Any]
                }
            }
            return ["message": d, "source": "disk"]
        } catch { return fallback(messageReason(error)) }
    }
}

enum MailBridge {

    // MARK: lookup helpers

    static func accounts(_ app: SBApplication) throws -> SBElementArray {
        guard let accounts = sbElements(app, "accounts"), accounts.count > 0 else {
            throw BridgeError(code: "app_not_running", message: "Mail has no configured accounts", app: "Mail")
        }
        return accounts
    }

    /// Resolve a mailbox by name across accounts (or within one account).
    static func findMailbox(_ app: SBApplication, account: String?, name: String?) throws -> (SBObject, String) {
        let accounts = try accounts(app)
        var fallback: (SBObject, String)?
        for i in 1...accounts.count {
            guard let acct = sbAt(accounts, i) else { continue }
            let acctName = sbStr(acct, "name")
            if let account, acctName.caseInsensitiveCompare(account) != .orderedSame { continue }
            guard let boxes = sbElements(acct, "mailboxes") else { continue }
            for j in 1...boxes.count {
                guard let box = sbAt(boxes, j) else { continue }
                let boxName = sbStr(box, "name")
                if let name {
                    if boxName.caseInsensitiveCompare(name) == .orderedSame { return (box, boxName) }
                } else if fallback == nil {
                    fallback = (box, boxName)
                }
            }
        }
        if let name {
            throw BridgeError.notFound("No mailbox named '\(name)'" + (account.map { " in account '\($0)'" } ?? ""), app: "Mail")
        }
        guard let first = fallback else {
            throw BridgeError.notFound("No mailboxes found", app: "Mail")
        }
        return first
    }

    /// Every mailbox of that name (without case), in account order, in every
    /// account or in `account`. Throws `not_found` when none matches.
    static func findMailboxes(_ app: SBApplication, account: String?, name: String) throws -> [(SBObject, String)] {
        let accounts = try accounts(app)
        var out: [(SBObject, String)] = []
        for i in 1...accounts.count {
            guard let acct = sbAt(accounts, i) else { continue }
            if let account, sbStr(acct, "name").caseInsensitiveCompare(account) != .orderedSame { continue }
            guard let boxes = sbElements(acct, "mailboxes"), boxes.count > 0 else { continue }
            for j in 1...boxes.count {
                guard let box = sbAt(boxes, j) else { continue }
                let boxName = sbStr(box, "name")
                if boxName.caseInsensitiveCompare(name) == .orderedSame { out.append((box, boxName)) }
            }
        }
        if out.isEmpty {
            throw BridgeError.notFound("No mailbox named '\(name)'" + (account.map { " in account '\($0)'" } ?? ""), app: "Mail")
        }
        return out
    }

    /// Locate a message by id. `mailbox` scopes the scan (recommended): without
    /// `account` that mailbox name is tried in every account, so an id from a
    /// search over every account (whose rows carry `account`) is still found;
    /// without `mailbox` we scan the newest 100 messages of every mailbox, capped.
    static func findMessage(_ app: SBApplication, id: String, mailbox: String?, account: String?) throws -> SBObject {
        let cap = 1000
        var targets: [(SBObject, String)] = []
        if let mailbox {
            targets = try findMailboxes(app, account: account, name: mailbox)
        } else {
            let accounts = try accounts(app)
            for i in 1...accounts.count {
                guard let acct = sbAt(accounts, i), let boxes = sbElements(acct, "mailboxes") else { continue }
                for j in 1...boxes.count {
                    guard let box = sbAt(boxes, j) else { continue }
                    targets.append((box, sbStr(box, "name")))
                }
            }
        }
        let perBoxCap = mailbox == nil ? 100 : cap
        for (box, _) in targets {
            guard let messages = sbElements(box, "messages") else { continue }
            var k = messages.count
            var scanned = 0
            while k >= 1, scanned < perBoxCap {
                if let msg = sbAt(messages, k) {
                    scanned += 1
                    if String(describing: sbGet(msg, "id") ?? "") == id { return msg }
                }
                k -= 1
            }
        }
        throw BridgeError.notFound(
            "No message with id \(id). Tip: pass the `mailbox` from the search result to look only there.",
            app: "Mail"
        )
    }

    // MARK: shaping

    static func summary(_ msg: SBObject, mailboxName: String) -> [String: Any] {
        var d: [String: Any] = [
            "id": String(describing: sbGet(msg, "id") ?? ""),
            "mailbox": mailboxName,
            "subject": sbStr(msg, "subject"),
            "from": sbStr(msg, "sender"),
            "date": D.format(sbDate(msg, "dateSent")) ?? "",
            "read": sbBool(msg, "readStatus") ?? false,
            "flagged": sbBool(msg, "flaggedStatus") ?? false,
        ]
        // NOTE: no `content` read here — fetching bodies of un-cached IMAP
        // messages is the slowest Apple Event Mail answers; full content is
        // only read by mail_message_get.
        let to = recipients(msg, "toRecipients")
        if !to.isEmpty { d["to"] = to }
        return d
    }

    static func recipients(_ msg: SBObject, _ key: String) -> [String] {
        guard let arr = sbElements(msg, key), arr.count > 0 else { return [] }
        var out: [String] = []
        for i in 1...arr.count {
            guard let r = sbAt(arr, i), let addr = sbGet(r, "address") as? String, !addr.isEmpty else { continue }
            out.append(addr)
        }
        return out
    }

    /// First ~200 chars of plain text from message content.
    static func snippet(_ content: String) -> String? {
        let plain = htmlToText(content)
        let trimmed = plain.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if trimmed.count <= 200 { return trimmed }
        return String(trimmed.prefix(200)) + "…"
    }

    /// "On <date>, <sender> wrote:" block quote.
    static func quote(_ msg: SBObject) -> String {
        let date = D.format(sbDate(msg, "dateSent")) ?? ""
        let sender = sbStr(msg, "sender")
        let body = sbStr(msg, "content")
        let header = "\n\nOn \(date), \(sender) wrote:\n"
        let quoted = body.split(separator: "\n").map { "&gt; " + $0 }.joined(separator: "\n<br>\n")
        return header + quoted
    }

    // MARK: send

    static func send(_ app: SBApplication, _ req: Incoming, subject: String,
                     extraTo: [String] = [], cc: [String] = [], prependBody: String = "") throws -> [String: Any] {
        let to = extraTo + J.optStrArray(req.params, "to")
        let ccAll = cc + J.optStrArray(req.params, "cc")
        let bcc = J.optStrArray(req.params, "bcc")
        guard !to.isEmpty || !ccAll.isEmpty || !bcc.isEmpty else {
            throw BridgeError.invalidParams("no recipients: pass 'to' (or 'cc'/'bcc')")
        }
        let bodyIn = J.optStr(req.params, "body") ?? ""
        let asHtml = J.optBool(req.params, "html") ?? false
        let body = asHtml ? bodyIn : markdownToHtml(bodyIn)
        let content = prependBody + "\n" + body

        let props: [String: Any] = ["subject": subject, "content": content, "visible": false]
        let msg = try sbMake(app, className: "outgoing message", properties: props)

        if let sender = J.optStr(req.params, "account") { msg.setValue(sender, forKey: "sender") }

        func addRecipients(_ elementKey: String, _ className: String, _ addresses: [String]) throws {
            guard !addresses.isEmpty, let arr = sbElements(msg, elementKey) else { return }
            for a in addresses where !a.isEmpty {
                arr.add(try sbMake(app, className: className, properties: ["address": a]))
            }
        }
        try addRecipients("toRecipients", "to recipient", to)
        try addRecipients("ccRecipients", "cc recipient", ccAll)
        try addRecipients("bccRecipients", "bcc recipient", bcc)

        for path in J.optStrArray(req.params, "attachments") {
            guard FileManager.default.fileExists(atPath: path) else {
                throw BridgeError.notFound("attachment not found: \(path)", app: "Mail")
            }
            let att = try sbMake(app, className: "attachment", properties: ["fileName": path])
            if let arr = sbElements(msg, "mailAttachments") { arr.add(att) }
        }

        try sbSend(app, selectors: ["send:"], args: [msg])
        return ["sent": true, "subject": subject, "to": to.filter { !$0.isEmpty }]
    }

    // MARK: registration

    static func register(_ d: Dispatcher) {
        // Answer from Mail's database, never over Apple Events (int-gjwx9v).
        d.register("mail.disk_accounts") { MailDiskRPC.accounts($0.params) }
        d.register("mail.disk_mailboxes") { MailDiskRPC.mailboxes($0.params) }
        d.register("mail.disk_messages_search") { MailDiskRPC.search($0.params) }
        d.register("mail.disk_message_get") { MailDiskRPC.messageGet($0.params) }

        d.register("mail.accounts") { req in
            try withWatchdog(30) {
                let app = try mailApp()
                let accounts = try self.accounts(app)
                var out: [[String: Any]] = []
                for i in 1...accounts.count {
                    guard let acct = sbAt(accounts, i) else { continue }
                    let emails = (sbGet(acct, "emailAddresses") as? [Any])?.compactMap { $0 as? String } ?? []
                    out.append([
                        "name": sbStr(acct, "name"),
                        "email": emails.first ?? "",
                    ])
                }
                return ["accounts": out]
            }
        }

        d.register("mail.mailboxes") { req in
            try withWatchdog(60) {
                let app = try mailApp()
                let accountFilter = J.optStr(req.params, "account")
                let accounts = try self.accounts(app)
                var out: [[String: Any]] = []
                for i in 1...accounts.count {
                    guard let acct = sbAt(accounts, i) else { continue }
                    let acctName = sbStr(acct, "name")
                    if let accountFilter, acctName.caseInsensitiveCompare(accountFilter) != .orderedSame { continue }
                    guard let boxes = sbElements(acct, "mailboxes") else { continue }
                    for j in 1...boxes.count {
                        guard let box = sbAt(boxes, j) else { continue }
                        out.append([
                            "name": sbStr(box, "name"),
                            "account": acctName,
                            "unread": (sbGet(box, "unreadCount") as? NSNumber)?.intValue ?? 0,
                        ])
                    }
                }
                return ["mailboxes": out]
            }
        }

        d.register("mail.messages_search") { req in
            try withWatchdog(240) {
                let app = try mailApp()
                let mailboxName = J.optStr(req.params, "mailbox") ?? "INBOX"
                let (box, resolved) = try findMailbox(app, account: J.optStr(req.params, "account"), name: mailboxName)
                guard let messages = sbElements(box, "messages") else {
                    throw BridgeError.notFound("Cannot read messages of '\(resolved)'", app: "Mail")
                }

                let wantFrom = J.optStr(req.params, "from")?.lowercased()
                let wantTo = J.optStr(req.params, "to")?.lowercased()
                let wantSubject = J.optStr(req.params, "subject")?.lowercased()
                let wantBody = J.optStr(req.params, "body")?.lowercased()
                let unread = J.optBool(req.params, "unread")
                let flagged = J.optBool(req.params, "flagged")
                let since = try D.optDate(req.params, "since")
                let until = try D.optDate(req.params, "until")
                let limit = J.optInt(req.params, "limit") ?? 20
                // Floor maxScan at 1: it drives the `1...maxScan` and
                // `0..<maxScan` walk loops below, so any value <= 0 is a
                // Swift range trap that crash-loops the helper (respawn +
                // replay). The MCP boundary clamps client payloads, but
                // JSON booleans decode to NSNumber subclasses (optInt
                // reads `false` as 0) and the `bite mail search
                // --max-scan 0` CLI path bypasses that clamp entirely —
                // this guard holds for every caller.
                let maxScan = max(1, J.optInt(req.params, "max_scan") ?? 400)

                // Element accessor that does NOT touch `count` — counting a
                // large mailbox is the single slowest Apple Event Mail
                // answers (tens of seconds when Mail is busy), so the hot
                // path must avoid it. Out-of-range positions return a lazy
                // proxy whose property reads come back empty; we detect the
                // end of the mailbox that way.
                func message(at position: Int) -> SBObject? {
                    guard position >= 1 else { return nil }
                    let raw = messages.object(at: position - 1)
                    guard let msg = raw as? SBObject else { return nil }
                    // a real message answers its id; proxies past the end do not
                    return sbGet(msg, "id") != nil ? msg : nil
                }

                func matches(_ msg: SBObject, date: Date?) -> Bool {
                    let d = date ?? .distantPast
                    if let since, d < since { return false }
                    if let until, d > until { return false }
                    if let unread, (sbBool(msg, "readStatus") ?? true) == unread { return false }
                    if let flagged, (sbBool(msg, "flaggedStatus") ?? false) != flagged { return false }
                    if let wantFrom, !sbStr(msg, "sender").lowercased().contains(wantFrom) { return false }
                    if let wantSubject, !sbStr(msg, "subject").lowercased().contains(wantSubject) { return false }
                    if let wantTo, !recipients(msg, "toRecipients").joined(separator: " ").lowercased().contains(wantTo) { return false }
                    if let wantBody, !sbStr(msg, "content").lowercased().contains(wantBody) { return false }
                    return true
                }

                var out: [[String: Any]] = []
                var scanned = 0
                var exhausted = false      // walked off the end of the mailbox
                var windowClosed = false   // walked past `since` — older messages irrelevant

                // Pass 1: assume newest-first (index 1 = newest; true for
                // INBOX/inbox-like mailboxes) and walk forward. Verify the
                // assumption on the first two dated samples.
                var prevDate: Date?
                var ascending = false
                for position in 1...maxScan {
                    guard let msg = message(at: position) else { exhausted = true; break }
                    scanned += 1
                    let date = sbDate(msg, "dateSent")
                    if let d = date, let prev = prevDate, d > prev, position == 2 {
                        ascending = true  // oldest-first mailbox: wrong end
                        break
                    }
                    if let d = date { prevDate = d }
                    if let since, let d = date, d < since { windowClosed = true; break }
                    if matches(msg, date: date) {
                        out.append(summary(msg, mailboxName: resolved))
                        if out.count >= limit { break }
                    }
                }

                // Pass 2 (oldest-first mailboxes only): pay for `count` once
                // and walk down from the far end.
                var total: Int?
                if ascending {
                    out.removeAll(keepingCapacity: true)
                    total = messages.count
                    for offset in 0..<maxScan {
                        let position = (total ?? 0) - offset
                        guard position >= 1, let msg = message(at: position) else { continue }
                        scanned += 1
                        let date = sbDate(msg, "dateSent")
                        if let until, let d = date, d > until { continue }
                        if let since, let d = date, d < since { windowClosed = true; break }
                        if matches(msg, date: date) {
                            out.append(summary(msg, mailboxName: resolved))
                            if out.count >= limit { break }
                        }
                    }
                }

                let truncated = !exhausted && !windowClosed && out.count >= limit
                var result: [String: Any] = [
                    "messages": out,
                    "scanned": scanned,
                    "truncated": truncated,
                    "order": ascending ? "oldest_first" : "newest_first",
                ]
                if let total { result["count"] = total }
                return result
            }
        }

        d.register("mail.message_get") { req in
            try withWatchdog(30) {
                let app = try mailApp()
                let id = try J.reqStr(req.params, "id")
                let msg = try findMessage(app, id: id, mailbox: J.optStr(req.params, "mailbox"), account: J.optStr(req.params, "account"))
                var d = summary(msg, mailboxName: J.optStr(req.params, "mailbox") ?? "")
                d["content"] = sbStr(msg, "content")
                if let received = sbDate(msg, "dateReceived") { d["date_received"] = D.format(received) ?? "" }
                var attachments: [[String: Any]] = []
                if let atts = sbElements(msg, "mailAttachments"), atts.count > 0 {
                    for i in 1...atts.count {
                        guard let a = sbAt(atts, i) else { continue }
                        attachments.append(["name": sbStr(a, "name"), "index": i - 1])
                    }
                }
                if !attachments.isEmpty { d["attachments"] = attachments }
                return ["message": d]
            }
        }

        d.register("mail.send") { req in
            try withWatchdog(60) {
                try send(try mailApp(), req, subject: try J.reqStr(req.params, "subject"))
            }
        }

        d.register("mail.reply") { req in
            try withWatchdog(60) {
                let app = try mailApp()
                let id = try J.reqStr(req.params, "id")
                let original = try findMessage(app, id: id, mailbox: J.optStr(req.params, "mailbox"), account: J.optStr(req.params, "account"))
                var to = [sbStr(original, "sender")]
                var cc: [String] = []
                if J.optBool(req.params, "reply_all") == true {
                    cc = recipients(original, "ccRecipients")
                    to += recipients(original, "toRecipients").filter { $0.caseInsensitiveCompare(sbStr(original, "sender")) != .orderedSame }
                }
                let subject = sbStr(original, "subject")
                let subj = subject.lowercased().hasPrefix("re:") ? subject : "Re: " + subject
                return try send(app, req, subject: subj, extraTo: to, cc: cc, prependBody: quote(original))
            }
        }

        d.register("mail.forward") { req in
            try withWatchdog(60) {
                let app = try mailApp()
                let id = try J.reqStr(req.params, "id")
                let original = try findMessage(app, id: id, mailbox: J.optStr(req.params, "mailbox"), account: J.optStr(req.params, "account"))
                let subject = sbStr(original, "subject")
                let subj = subject.lowercased().hasPrefix("fwd:") ? subject : "Fwd: " + subject
                return try send(app, req, subject: subj, prependBody: quote(original))
            }
        }

        d.register("mail.move") { req in
            try withWatchdog(60) {
                let app = try mailApp()
                let id = try J.reqStr(req.params, "id")
                let account = J.optStr(req.params, "account")
                let msg = try findMessage(app, id: id, mailbox: J.optStr(req.params, "mailbox"), account: account)
                let targetName = try J.reqStr(req.params, "to_mailbox")
                guard J.optBool(req.params, "confirm") == true else {
                    return ["would_move": id, "to": targetName, "confirm_required": true]
                }
                let (target, resolved) = try findMailbox(app, account: account, name: targetName)
                try sbSend(app, selectors: ["move:to:", "transfer:to:"], args: [msg, target])
                return ["moved": true, "id": id, "mailbox": resolved]
            }
        }

        d.register("mail.mark") { req in
            try withWatchdog(30) {
                let app = try mailApp()
                let id = try J.reqStr(req.params, "id")
                let msg = try findMessage(app, id: id, mailbox: J.optStr(req.params, "mailbox"), account: J.optStr(req.params, "account"))
                if let read = J.optBool(req.params, "read") { msg.setValue(read, forKey: "readStatus") }
                if let flagged = J.optBool(req.params, "flagged") { msg.setValue(flagged, forKey: "flaggedStatus") }
                if let junk = J.optBool(req.params, "junk") { msg.setValue(junk, forKey: "junkMailStatus") }
                return ["marked": true, "id": id]
            }
        }

        d.register("mail.delete") { req in
            try withWatchdog(30) {
                let app = try mailApp()
                let id = try J.reqStr(req.params, "id")
                let msg = try findMessage(app, id: id, mailbox: J.optStr(req.params, "mailbox"), account: J.optStr(req.params, "account"))
                guard J.optBool(req.params, "confirm") == true else {
                    return ["would_delete": summary(msg, mailboxName: J.optStr(req.params, "mailbox") ?? ""), "confirm_required": true]
                }
                try sbSend(app, selectors: ["delete:"], args: [msg])
                return ["deleted": true, "id": id]
            }
        }

        d.register("mail.attachment_save") { req in
            try withWatchdog(60) {
                let app = try mailApp()
                let id = try J.reqStr(req.params, "id")
                let msg = try findMessage(app, id: id, mailbox: J.optStr(req.params, "mailbox"), account: J.optStr(req.params, "account"))
                guard let atts = sbElements(msg, "mailAttachments"), atts.count > 0 else {
                    throw BridgeError.notFound("Message has no attachments", app: "Mail")
                }
                let idx = (J.optInt(req.params, "index") ?? 0) + 1
                guard idx >= 1, idx <= atts.count, let att = sbAt(atts, idx) else {
                    throw BridgeError.invalidParams("attachment index out of range (0..\(atts.count - 1))")
                }
                let name = sbStr(att, "name")
                let dir = J.optStr(req.params, "dir") ?? NSTemporaryDirectory()
                let path = (dir as NSString).appendingPathComponent(name)
                do {
                    try sbSend(app, selectors: ["save:in:"], args: [att, path])
                } catch {
                    try sbSend(att, selectors: ["saveIn:", "save:"], args: [path])
                }
                return ["saved": true, "path": path]
            }
        }
    }
}
