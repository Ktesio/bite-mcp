import XCTest
import SQLite3
import BiteCrawlCore
@testable import bite_helper

/// int-gjwx9v: the helper's `mail.disk_accounts`, `mail.disk_mailboxes` and
/// `mail.disk_messages_search`, and int-p4r0ks's `mail.disk_message_get`, called through the dispatcher the way the
/// control plane calls them, over fixture databases in a temporary HOME.
final class MailDiskRPCTests: XCTestCase {
    private var home: URL!
    private var dispatcher: Dispatcher!
    private var appleEventUses = 0
    private let savedReader = MailDiskHook.reader

    override func setUpWithError() throws {
        home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildiskrpc-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        dispatcher = Dispatcher()
        MailBridge.register(dispatcher)
        appleEventUses = 0
        // the stand-in app layer: any Apple Event or launch fails loudly (ac3)
        AppleEventSeam.onUse = { [unowned self] bundle in
            self.appleEventUses += 1
            throw BridgeError.internalError("Apple Events used for \(bundle)")
        }
        let path = home.path
        MailDiskHook.reader = {
            MailDiskReader(source: MailDiskReadSource(home: path, mailRunning: { false }))
        }
    }

    override func tearDownWithError() throws {
        AppleEventSeam.onUse = nil
        MailDiskHook.reader = savedReader
        if let paths = FileManager.default.enumerator(atPath: home.path) {
            for case let rel as String in paths {
                _ = try? FileManager.default.setAttributes([.posixPermissions: 0o700],
                                                           ofItemAtPath: home.appendingPathComponent(rel).path)
            }
        }
        try? FileManager.default.removeItem(at: home)
    }

    // ── helpers ──

    /// The `result` of one call; fails the test when the reply is an error.
    private func call(_ method: String, _ params: [String: Any] = [:],
                      file: StaticString = #filePath, line: UInt = #line) -> [String: Any] {
        let reply = dispatcher.respond(Incoming(id: 1, method: method, params: params))
        XCTAssertNil(reply["error"], "\(reply)", file: file, line: line)
        XCTAssertTrue(JSONSerialization.isValidJSONObject(reply), file: file, line: line)
        return (reply["result"] as? [String: Any]) ?? [:]
    }

    private let methods = ["mail.disk_accounts", "mail.disk_mailboxes", "mail.disk_messages_search"]

    private func expectFallback(_ token: String, _ results: [[String: Any]],
                                file: StaticString = #filePath, line: UInt = #line) {
        for r in results {
            XCTAssertEqual(r as NSDictionary, ["fallback": token] as NSDictionary, file: file, line: line)
        }
    }

    private func allThree(_ search: [String: Any] = [:]) -> [[String: Any]] {
        [call("mail.disk_accounts"), call("mail.disk_mailboxes"), call("mail.disk_messages_search", search)]
    }

    /// JSON type names of a value: what the golden shapes are written in.
    private func kind(_ v: Any) -> String {
        if v is String { return "String" }
        if let n = v as? NSNumber {
            return CFGetTypeID(n) == CFBooleanGetTypeID() ? "Bool" : "Int"
        }
        if v is [String] { return "[String]" }
        if v is [Any] { return "[Any]" }
        return "\(type(of: v))"
    }

    /// `value` against `golden`: no key beyond `required` + `optional`, every
    /// required key present, every present key of the golden type.
    private func assertShape(_ value: [String: Any], required: [String: String], optional: [String: String] = [:],
                             file: StaticString = #filePath, line: UInt = #line) {
        let golden = required.merging(optional) { a, _ in a }
        XCTAssertEqual(Set(value.keys).subtracting(golden.keys), [], "extra keys", file: file, line: line)
        XCTAssertEqual(Set(required.keys).subtracting(value.keys), [], "missing keys", file: file, line: line)
        for (k, v) in value { if let want = golden[k] { XCTAssertEqual(kind(v), want, k, file: file, line: line) } }
    }

    // ── ac1: success shape, same as the Apple Events handlers ──

    // int-gjwx9v#ac1
    func testShapesMatchTheAppleEventsHandlers() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)

        // mail.accounts: {"accounts": [{name, email}]}
        let accounts = call("mail.disk_accounts")
        assertShape(accounts, required: ["accounts": "[Any]", "source": "String"])
        XCTAssertEqual(accounts["source"] as? String, "disk")
        let accountRows = try XCTUnwrap(accounts["accounts"] as? [[String: Any]])
        XCTAssertEqual(accountRows.count, 2)
        for row in accountRows { assertShape(row, required: ["name": "String", "email": "String"]) }
        XCTAssertEqual(accountRows.first?["name"] as? String, "Personal")

        // mail.mailboxes: {"mailboxes": [{name, account, unread}]}
        let boxes = call("mail.disk_mailboxes")
        assertShape(boxes, required: ["mailboxes": "[Any]", "source": "String"])
        XCTAssertEqual(boxes["source"] as? String, "disk")
        let boxRows = try XCTUnwrap(boxes["mailboxes"] as? [[String: Any]])
        XCTAssertFalse(boxRows.isEmpty)
        for row in boxRows { assertShape(row, required: ["name": "String", "account": "String", "unread": "Int"]) }
        let work = call("mail.disk_mailboxes", ["account": "work"])
        XCTAssertEqual((work["mailboxes"] as? [[String: Any]])?.count, 5)

        // mail.messages_search: {messages, scanned, truncated, order, count?}; `to` only when there is one
        let search = call("mail.disk_messages_search")
        assertShape(search, required: ["messages": "[Any]", "scanned": "Int", "truncated": "Bool", "order": "String",
                                       "source": "String"], optional: ["count": "Int"])
        XCTAssertEqual(search["source"] as? String, "disk")
        XCTAssertEqual(search["order"] as? String, "newest_first")
        XCTAssertEqual(search["count"] as? Int, 12, "no mailbox: every mailbox of every account (asm-pc2kwm)")
        XCTAssertEqual(search["scanned"] as? Int, 12)
        XCTAssertEqual(search["truncated"] as? Bool, false)
        let rows = try XCTUnwrap(search["messages"] as? [[String: Any]])
        XCTAssertEqual(rows.map { $0["id"] as? String }, ["10", "3", "5", "2", "6", "1", "9", "8", "7", "14", "12", "13"])
        for row in rows {
            // `account` is additive: the Apple Events rows have none
            assertShape(row, required: ["id": "String", "mailbox": "String", "subject": "String", "from": "String",
                                        "date": "String", "read": "Bool", "flagged": "Bool", "account": "String"],
                        optional: ["to": "[String]"])
        }
        XCTAssertEqual(rows.map { $0["account"] as? String }.prefix(5), ["Work", "Work", "Work", "Work", "Personal"])
        XCTAssertNotNil(rows[1]["to"], "message 3 has a recipient")
        XCTAssertNil(rows[0]["to"], "message 10 has none, and the key is left out as the Apple Events path leaves it")
        let sent = D.format(Date(timeIntervalSince1970: TimeInterval(MailDiskFixture.t0 + 300)))
        XCTAssertEqual(rows[1]["date"] as? String, sent, "date is D.format's")
        XCTAssertEqual(rows[1]["subject"] as? String, "Re: quarterly REPORT")
        XCTAssertEqual(rows[1]["from"] as? String, "Alice Smith <alice@example.com>")
        // a named mailbox: that name in every account, and in the account given
        let inboxes = call("mail.disk_messages_search", ["mailbox": "INBOX"])
        XCTAssertEqual((inboxes["messages"] as? [[String: Any]])?.map { $0["id"] as? String },
                       ["10", "3", "2", "6", "1", "9", "8", "7"])
        let personal = call("mail.disk_messages_search", ["mailbox": "INBOX", "account": "Personal"])
        XCTAssertEqual((personal["messages"] as? [[String: Any]])?.map { $0["id"] as? String }, ["6"])
    }

    // int-gjwx9v#ac1
    func testSearchFiltersLimitCountAndTruncation() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let page = call("mail.disk_messages_search", ["limit": 2])
        XCTAssertEqual((page["messages"] as? [Any])?.count, 2)
        XCTAssertEqual(page["scanned"] as? Int, 2)
        XCTAssertEqual(page["count"] as? Int, 12)
        XCTAssertEqual(page["truncated"] as? Bool, true, "more rows exist than the limit")
        let skip = call("mail.disk_messages_search", ["limit": 6, "skip_count": true])
        XCTAssertNil(skip["count"], "count is left out with skip_count")
        XCTAssertEqual(skip["truncated"] as? Bool, true, "no count: a full page may have more")
        let few = call("mail.disk_messages_search", ["limit": 20, "skip_count": true])
        XCTAssertEqual(few["truncated"] as? Bool, false)
        let unread = call("mail.disk_messages_search", ["unread": true, "flagged": true, "subject": "quarterly"])
        XCTAssertEqual((unread["messages"] as? [[String: Any]])?.map { $0["id"] as? String }, ["3"])
        let sent = call("mail.disk_messages_search", ["mailbox": "Sent Mail", "account": "Work"])
        XCTAssertEqual((sent["messages"] as? [[String: Any]])?.map { $0["id"] as? String }, ["5"])
        let ranged = call("mail.disk_messages_search", ["since": "2023-11-14T22:15:00Z", "until": "2023-11-14T22:19:00Z"])
        XCTAssertNil(ranged["fallback"])
        // max_scan is accepted and ignored; an unknown key is ignored
        let ignored = call("mail.disk_messages_search", ["max_scan": 5, "no_such_param": 1])
        XCTAssertEqual(ignored["count"] as? Int, 12)
        XCTAssertEqual(ignored["source"] as? String, "disk")
    }

    // ── ac3: nothing reaches Apple Events or launches Mail ──

    // int-gjwx9v#ac3
    func testNothingTouchesAppleEventsWithMailNotRunning() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let results = allThree()
        for r in results { XCTAssertEqual(r["source"] as? String, "disk") }
        // and on every fallback path too
        try FileManager.default.removeItem(at: MailDiskFixture.accountsURL(home))
        _ = allThree()
        _ = call("mail.disk_messages_search", ["body": "x"])
        _ = call("mail.disk_messages_search", ["since": "not a date"])
        XCTAssertEqual(appleEventUses, 0, "no Apple Event, no launch")
        // the stand-in is live: the one door to an app fails loudly and is counted
        XCTAssertThrowsError(try sbApp(bundleID: MAIL_BUNDLE, name: "Mail"))
        XCTAssertEqual(appleEventUses, 1)
    }

    // ── ac2: every way the disk cannot answer is a fallback, not an error ──

    // int-gjwx9v#ac2
    func testNoAccessIsAFallback() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        if geteuid() == 0 { throw XCTSkip("root reads anything") }
        chmod(MailDiskFixture.dbURL(home).path, 0)
        expectFallback("no_access", allThree())
    }

    // int-gjwx9v#ac2
    func testNotFoundIsAFallback() {
        expectFallback("not_found", allThree())
    }

    // int-gjwx9v#ac2
    func testUnknownSchemaIsAFallback() throws {
        try FileManager.default.createDirectory(at: MailDiskFixture.dataDir(home), withIntermediateDirectories: true)
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        MailDiskFixture.exec(db, "CREATE TABLE other (a INTEGER, b TEXT); INSERT INTO other VALUES (1, 'x')")
        sqlite3_close_v2(db)
        expectFallback("unknown_schema", allThree())
    }

    // int-gjwx9v#ac2
    func testAnUnopenableDatabaseIsAFallback() throws {
        try FileManager.default.createDirectory(at: MailDiskFixture.dataDir(home), withIntermediateDirectories: true)
        try Data(repeating: 0x41, count: 4096).write(to: MailDiskFixture.dbURL(home))
        expectFallback("open_failed", allThree())
    }

    // int-gjwx9v#ac2
    func testAQueryErrorIsAFallback() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        // `recipients.position` is not part of the recognized layout, so the
        // database is recognized and the page's recipient lookup then fails
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        MailDiskFixture.exec(db, "ALTER TABLE recipients DROP COLUMN position")
        sqlite3_close_v2(db)
        expectFallback("query_error", [call("mail.disk_messages_search")])
        XCTAssertNotNil(call("mail.disk_accounts")["accounts"], "the reads that do not touch recipients still answer")
    }

    // int-gjwx9v#ac2
    func testMissingAccountNamesAreAFallback() throws {
        try MailDiskFixture.makeFixture(home)
        // asm-pc2kwm: an unfiltered search leaves out the mailboxes of accounts with no name, and
        // with no name at all that is every mailbox: the names are unavailable, nothing is invented
        expectFallback("account_names_unavailable", [call("mail.disk_accounts"), call("mail.disk_mailboxes"),
                                                     call("mail.disk_messages_search", ["account": "Work"]),
                                                     call("mail.disk_messages_search")])
        // one account named: the search answers with its mailboxes and skips the other's
        try MailDiskFixture.makeAccounts(home, rows: [(MailDiskFixture.uuidB, "Personal", "me@example.org")])
        let search = call("mail.disk_messages_search")
        XCTAssertEqual(search["source"] as? String, "disk")
        XCTAssertEqual((search["messages"] as? [[String: Any]])?.map { $0["id"] as? String }, ["6"])
    }

    // int-gjwx9v#ac2
    func testABodyFilterAndUnsupportedParamsAreFallbacks() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        expectFallback("body_filter", [call("mail.disk_messages_search", ["body": "invoice"]),
                                       call("mail.disk_messages_search", ["body": "invoice", "from": 5])])
        XCTAssertEqual(call("mail.disk_messages_search", ["body": ""])["source"] as? String, "disk", "an empty body filters nothing")
        for bad: [String: Any] in [["from": 5], ["unread": "yes"], ["limit": "ten"], ["since": "not a date"],
                                  ["mailbox": ["INBOX"]], ["body": 7]] {
            expectFallback("unsupported", [call("mail.disk_messages_search", bad)])
        }
        expectFallback("unsupported", [call("mail.disk_mailboxes", ["account": 3])])
    }

    // int-gjwx9v#ac2
    func testAFallbackNamesNoPathAccountOrAddress() throws {
        try MailDiskFixture.makeFixture(home)
        for r in allThree(["account": "Work", "from": "alice@example.com"]) {
            let text = String(data: try JSONSerialization.data(withJSONObject: r), encoding: .utf8) ?? ""
            XCTAssertFalse(text.contains(home.path))
            XCTAssertFalse(text.contains("Work"))
            XCTAssertFalse(text.contains("@"))
            XCTAssertEqual(Set(r.keys), ["fallback"])
        }
        let tokens = Set(["no_access", "not_found", "unknown_schema", "open_failed", "query_error",
                          "account_names_unavailable"])
        XCTAssertEqual(tokens, Set(MailDiskReadError.allCases.map(\.token)), "tokens are the reader's, unprefixed")
    }

    // int-gjwx9v#ac3: the seam only sees sbApp, so also pin the source: no other route
    // to Mail (Scripting Bridge, AppleScript, a launch, a child process) in the disk code.
    func testTheDiskCodeNamesNoRouteToMailButTheDatabase() throws {
        let sources = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources")
        let bridge = try String(contentsOf: sources.appendingPathComponent("BiteHelper/MailBridge.swift"), encoding: .utf8)
        let start = try XCTUnwrap(bridge.range(of: "enum MailDiskHook"))
        let end = try XCTUnwrap(bridge.range(of: "enum MailBridge {"))
        let rpc = String(bridge[start.lowerBound..<end.lowerBound])
        let reader = try String(contentsOf: sources.appendingPathComponent("BiteCrawlCore/MailDiskRead.swift"), encoding: .utf8)
        let emlx = try String(contentsOf: sources.appendingPathComponent("BiteCrawlCore/MailEmlx.swift"), encoding: .utf8)
        let locate = try String(contentsOf: sources.appendingPathComponent("BiteCrawlCore/MailEmlxLocate.swift"), encoding: .utf8)
        // int-20h904#ac1: the crawl's disk pass is held to the same rule
        let crawl = try String(contentsOf: sources.appendingPathComponent("BiteCrawlCore/MailDiskCrawl.swift"), encoding: .utf8)
        for (name, whole) in [("MailDiskRPC", rpc), ("MailDiskRead", reader), ("MailEmlx", emlx),
                              ("MailEmlxLocate", locate), ("MailDiskCrawl", crawl)] {
            // comments may name what the code must not use
            let text = whole.split(separator: "\n", omittingEmptySubsequences: false)
                .filter { !$0.trimmingCharacters(in: .whitespaces).hasPrefix("//") }
                .joined(separator: "\n")
            for token in ["SBApplication", "sbApp(", "mailApp()", "NSAppleScript", "NSWorkspace",
                          "Process(", "osascript", "launchApplication", "NSRunningApplication"] {
                XCTAssertFalse(text.contains(token), "\(name) must not use \(token)")
            }
        }
    }

    // int-gjwx9v#ac1: with the count skipped a page capped by the reader's own limit is "maybe more".
    func testASkippedCountPageCappedByTheReaderIsTruncated() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let db = try XCTUnwrap(MailDiskFixture.openRW(MailDiskFixture.dbURL(home)))
        MailDiskFixture.exec(db, """
            INSERT INTO messages (sender, subject, date_sent, date_received, mailbox, read, flagged, deleted)
            SELECT m.sender, m.subject, m.date_sent - c.n, m.date_received - c.n, m.mailbox, m.read, m.flagged, 0
            FROM (SELECT * FROM messages WHERE mailbox = (SELECT ROWID FROM mailboxes WHERE url LIKE '%/INBOX' LIMIT 1) LIMIT 1) m,
                 (WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 1100) SELECT n FROM c) c
            """)
        sqlite3_close_v2(db)
        let page = call("mail.disk_messages_search", ["limit": 5000, "skip_count": true])
        XCTAssertEqual((page["messages"] as? [Any])?.count, MailDiskReader.maxLimit)
        XCTAssertEqual(page["truncated"] as? Bool, true)
        XCTAssertNil(page["count"])
    }

    // ── int-p4r0ks: mail.disk_message_get ──

    private static let store = "C0FFEE00-1111-4222-8333-444455556666"

    /// Where Mail keeps row `rowid` of account A's INBOX (fewer than 1000: no digit folders).
    private func messageDir(_ box: String = "INBOX.mbox") -> URL {
        home.appendingPathComponent("Library/Mail/V10/\(MailDiskFixture.uuidA)/\(box)/\(Self.store)/Data/Messages",
                                    isDirectory: true)
    }

    private static let message = [
        "Subject: Quarterly Report", "From: Alice Smith <alice@example.com>", "To: bob@example.com, carol@example.com",
        "Date: Tue, 14 Nov 2023 22:15:00 +0000", "Received: from mx by me; Tue, 14 Nov 2023 22:15:01 +0000",
        "MIME-Version: 1.0", "Content-Type: multipart/mixed; boundary=\"b1\"", "", "--b1",
        "Content-Type: text/plain; charset=utf-8", "", "Numbers inside.", "--b1",
        "Content-Type: application/pdf; name=\"q.pdf\"", "Content-Disposition: attachment; filename=\"q.pdf\"",
        "Content-Transfer-Encoding: base64", "", "aGVsbG8=", "--b1--", "",
    ].joined(separator: "\r\n")

    /// Every file here is row 1's, so it carries the Message-ID the fixture
    /// stores for row 1: a file is served only when it proves to be the row's message.
    private static func emlx(_ message: String = message) -> Data {
        let message = "Message-ID: \(MailDiskFixture.messageID(1))\r\n" + message
        let plist = "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>\n"
        return Data("\(message.utf8.count)\n\(message)\(plist)".utf8)
    }

    @discardableResult
    private func put(_ name: String, _ data: Data = emlx(), box: String = "INBOX.mbox") throws -> URL {
        let dir = messageDir(box)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent(name)
        try data.write(to: url)
        return url
    }

    private func get(_ params: [String: Any]) -> [String: Any] { call("mail.disk_message_get", params) }

    // int-p4r0ks#ac1: the real-shape proof. tests/mail_disk_tools.rs only pins the fake
    // helper's fixtures and the Rust plumbing; drift in MailBridge.swift is caught here.
    func testMessageGetHasTheAppleEventsShapePlusSizeAndSource() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        try put("1.emlx")
        let reply = get(["id": "1"])
        XCTAssertEqual(Set(reply.keys), ["message", "source"])
        XCTAssertEqual(reply["source"] as? String, "disk")
        let m = try XCTUnwrap(reply["message"] as? [String: Any])
        assertShape(m, required: ["id": "String", "mailbox": "String", "subject": "String", "from": "String",
                                  "date": "String", "read": "Bool", "flagged": "Bool", "content": "String"],
                    optional: ["to": "[String]", "date_received": "String", "attachments": "[Any]",
                               "body_truncated": "Bool", "partial": "Bool"])
        XCTAssertEqual(m["id"] as? String, "1")
        XCTAssertEqual(m["mailbox"] as? String, "INBOX")
        XCTAssertEqual(m["subject"] as? String, "Quarterly Report")
        XCTAssertEqual(m["from"] as? String, "Alice Smith <alice@example.com>")
        XCTAssertEqual(m["to"] as? [String], ["bob@example.com", "carol@example.com"])
        XCTAssertEqual(m["content"] as? String, "Numbers inside.")
        XCTAssertEqual(m["read"] as? Bool, false)
        XCTAssertEqual(m["date"] as? String, D.format(Date(timeIntervalSince1970: TimeInterval(MailDiskFixture.t0 + 100))))
        XCTAssertNil(m["body_truncated"], "only added when true")
        XCTAssertNil(m["partial"], "only added for a partial file")
        let atts = try XCTUnwrap(m["attachments"] as? [[String: Any]])
        XCTAssertEqual(atts.count, 1)
        assertShape(atts[0], required: ["name": "String", "index": "Int", "size": "Int"])
        XCTAssertEqual(atts[0]["name"] as? String, "q.pdf")
        XCTAssertEqual(atts[0]["index"] as? Int, 0)
        XCTAssertEqual(atts[0]["size"] as? Int, 5)
        // the same file with mailbox and account given and matching
        let again = get(["id": "1", "mailbox": "inbox", "account": "Work"])
        XCTAssertEqual(again["source"] as? String, "disk")
        XCTAssertEqual(appleEventUses, 0)
    }

    // int-p4r0ks#ac1
    func testAMessageWithNoRecipientsOrAttachmentsLeavesThoseKeysOut() throws {
        try MailDiskFixture.makeFixture(home)
        try put("1.emlx", Self.emlx("Subject: Plain\r\nFrom: a@example.com\r\n\r\nhi\r\n"))
        let m = try XCTUnwrap(get(["id": "1"])["message"] as? [String: Any])
        XCTAssertNil(m["to"])
        XCTAssertNil(m["attachments"])
        XCTAssertEqual(m["date"] as? String, "", "no Date header: empty, as the key stays present")
        XCTAssertEqual(m["content"] as? String, "hi")
    }

    // int-p4r0ks#ac2
    func testEveryFileFailureIsAFallbackReplyNeverAThrow() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        // not downloaded: no file at all, and a message the database does not have
        expectFallback("missing", [get(["id": "1"]), get(["id": "987654"])])
        // partial, without the text: no body, or its text part emptied out
        let partial = try put("1.partial.emlx", Self.emlx("Subject: s\r\nFrom: a@example.com\r\n\r\n"))
        expectFallback("partial", [get(["id": "1"])])
        try put("1.partial.emlx", Self.emlx(Self.message.replacingOccurrences(
            of: "Content-Type: text/plain; charset=utf-8\r\n\r\nNumbers inside.",
            with: "Content-Type: text/plain; charset=utf-8\r\nX-Apple-Content-Length: 15\r\n")))
        expectFallback("partial", [get(["id": "1"])])
        try FileManager.default.removeItem(at: partial)
        // unreadable
        let file = try put("1.emlx")
        XCTAssertEqual(chmod(file.path, 0), 0)
        expectFallback("unreadable", [get(["id": "1"])])
        XCTAssertEqual(chmod(file.path, 0o600), 0)
        // malformed: a hostile file the parser refuses
        try Data("not a length line\nSubject: x\n".utf8).write(to: file)
        expectFallback("malformed", [get(["id": "1"])])
        // truncated: a declared length past the end
        try Data("99999\nSubject: x\n\nbody".utf8).write(to: file)
        expectFallback("truncated", [get(["id": "1"])])
        // too large: never read
        try Data().write(to: file)
        let handle = try FileHandle(forWritingTo: file)
        try handle.truncate(atOffset: UInt64(MailEmlxLocate.maxFileBytes + 1))
        try handle.close()
        expectFallback("too_large", [get(["id": "1"])])
        XCTAssertEqual(appleEventUses, 0)
    }

    // asm-r7d5kp: a partial file that holds the text is served from disk with partial: true;
    // an attachment Mail emptied out is listed at its index with a size from its header
    func testAPartialFileWithItsTextIsServedAndSaysPartial() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let emptied = Self.message.replacingOccurrences(
            of: "Content-Transfer-Encoding: base64\r\n\r\naGVsbG8=",
            with: "Content-Transfer-Encoding: base64\r\nX-Apple-Content-Length: 4000\r\n")
        XCTAssertNotEqual(emptied, Self.message)
        try put("1.partial.emlx", Self.emlx(emptied))
        let reply = get(["id": "1"])
        XCTAssertEqual(reply["source"] as? String, "disk")
        let m = try XCTUnwrap(reply["message"] as? [String: Any])
        XCTAssertEqual(m["partial"] as? Bool, true)
        XCTAssertEqual(m["content"] as? String, "Numbers inside.")
        XCTAssertEqual(m["subject"] as? String, "Quarterly Report")
        let atts = try XCTUnwrap(m["attachments"] as? [[String: Any]])
        XCTAssertEqual(atts.map { $0["name"] as? String }, ["q.pdf"])
        XCTAssertEqual(atts.map { $0["index"] as? Int }, [0])
        XCTAssertEqual(atts.map { $0["size"] as? Int }, [3000])
        // the full file, once there, is read instead and says nothing of partial
        try put("1.emlx")
        try FileManager.default.removeItem(at: messageDir().appendingPathComponent("1.partial.emlx"))
        let full = try XCTUnwrap(get(["id": "1"])["message"] as? [String: Any])
        XCTAssertNil(full["partial"])
        XCTAssertEqual(appleEventUses, 0)
    }

    // int-p4r0ks#ac2
    func testAnIdThatIsNotARowIdOrAMismatchedMailboxIsUnsupported() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        try put("1.emlx")
        for id in ["abc", "", "1x", "-1", "+1", " 1", "1.0", "99999999999999999999"] {
            expectFallback("unsupported", [get(["id": id])])
        }
        for bad: [String: Any] in [[:], ["id": 1], ["id": "1", "mailbox": 5], ["id": "1", "account": ["Work"]]] {
            expectFallback("unsupported", [get(bad)])
        }
        // the row is in INBOX of Work: another mailbox or account is never answered with it
        expectFallback("unsupported", [get(["id": "1", "mailbox": "Archive"]),
                                       get(["id": "1", "account": "Nowhere"]),
                                       get(["id": "1", "account": "Personal"]),
                                       get(["id": "1", "account": "Personal", "mailbox": "INBOX"])])
        XCTAssertEqual(get(["id": "1", "mailbox": "INBOX", "account": "Work"])["source"] as? String, "disk")
    }

    // ── Gmail: label mailboxes ──

    private func makeGmail() throws {
        try MailDiskFixture.makeFixture(home)
        MailDiskFixture.addGmail(home)
        try MailDiskFixture.makeAccounts(home, rows: MailDiskFixture.gmailAccounts)
    }

    // A Gmail INBOX search: the messages labelled into INBOX (kept in All Mail) come back under
    // INBOX with their account, and the count counts them.
    func testASearchOfAGmailInboxIncludesItsLabelledMessages() throws {
        try makeGmail()
        let r = call("mail.disk_messages_search", ["mailbox": "INBOX", "account": "Gmail"])
        XCTAssertEqual(r["source"] as? String, "disk")
        XCTAssertEqual(r["count"] as? Int, 3)
        let rows = try XCTUnwrap(r["messages"] as? [[String: Any]])
        XCTAssertEqual(rows.map { $0["id"] as? String }, ["31", "35", "30"])
        XCTAssertEqual(rows.map { $0["mailbox"] as? String }, ["INBOX", "INBOX", "INBOX"])
        XCTAssertEqual(rows.map { $0["account"] as? String }, ["Gmail", "Gmail", "Gmail"])
        // with no mailbox: once each, under All Mail
        let all = call("mail.disk_messages_search", ["account": "Gmail"])
        XCTAssertEqual((all["messages"] as? [[String: Any]])?.map { $0["mailbox"] as? String },
                       ["All Mail", "All Mail", "All Mail", "INBOX", "All Mail"])
        XCTAssertEqual(appleEventUses, 0)
    }

    // A get that names a mailbox the message is labelled into is answered from disk, under that
    // mailbox; one it is in neither physically nor by label still is not.
    func testAGetNamingALabelMailboxIsAnswered() throws {
        try makeGmail()
        try MailDiskFixture.putEmlx(home, mailboxURL: MailDiskFixture.gmailAllMail, rowid: 30, body: "labelled words")
        try MailDiskFixture.putEmlx(home, mailboxURL: MailDiskFixture.gmailAllMail, rowid: 31, body: "two labels")
        try MailDiskFixture.putEmlx(home, mailboxURL: MailDiskFixture.gmailAllMail, rowid: 33, body: "archived")
        for params: [String: Any] in [["id": "30", "mailbox": "INBOX"], ["id": "30", "mailbox": "inbox", "account": "Gmail"]] {
            let reply = get(params)
            XCTAssertEqual(reply["source"] as? String, "disk", "\(params)")
            let m = try XCTUnwrap(reply["message"] as? [String: Any])
            XCTAssertEqual(m["mailbox"] as? String, "INBOX", "reported as the mailbox asked for")
            XCTAssertEqual(m["content"] as? String, "labelled words")
        }
        XCTAssertEqual((get(["id": "31", "mailbox": "Work"])["message"] as? [String: Any])?["mailbox"] as? String, "Work")
        XCTAssertEqual((get(["id": "30", "mailbox": "All Mail"])["message"] as? [String: Any])?["mailbox"] as? String,
                       "All Mail", "its own mailbox still answers")
        XCTAssertEqual((get(["id": "30"])["message"] as? [String: Any])?["mailbox"] as? String, "All Mail")
        expectFallback("unsupported", [get(["id": "30", "mailbox": "Work"]),
                                       get(["id": "30", "mailbox": "INBOX", "account": "Work"]),
                                       get(["id": "33", "mailbox": "INBOX"])])
        XCTAssertEqual(appleEventUses, 0)
    }

    // The page was read but the count ran out of the budget: the page comes back with no `count`
    // and `truncated: true`, not a `query_error` fallback.
    func testACountPastTheBudgetIsThePageWithoutACount() throws {
        try MailDiskFixture.makeFixture(home)
        try MailDiskFixture.makeAccounts(home)
        let db = try XCTUnwrap(MailDiskFixture.openRW(MailDiskFixture.dbURL(home)))
        // 3,000 older copies of row 1 in Work's INBOX: the count reads them all, the page does not
        MailDiskFixture.exec(db, """
            WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3000)
            INSERT INTO messages (sender, subject, date_sent, date_received, mailbox, read, flagged, deleted)
            SELECT 1, 1, 1000 + n, 1000 + n, 1, 1, 0, 0 FROM c
            """)
        sqlite3_close_v2(db)
        final class Tick {
            var n: UInt64 = 0
            func next() -> UInt64 { n += 1; return n * 1_000_000 }
        }
        let path = home.path
        func reader(_ tick: Tick, _ ms: Int) -> () -> MailDiskReader {
            { MailDiskReader(source: MailDiskReadSource(home: path, mailRunning: { false }, deadlineMs: ms,
                                                        clock: { tick.next() })) }
        }
        let params: [String: Any] = ["mailbox": "INBOX", "subject": "quarterly", "limit": 1]
        let measure = Tick()
        MailDiskHook.reader = reader(measure, 1_000_000)
        var pageOnly = params
        pageOnly["skip_count"] = true
        XCTAssertEqual((call("mail.disk_messages_search", pageOnly)["messages"] as? [[String: Any]])?.count, 1)
        MailDiskHook.reader = reader(Tick(), Int(measure.n) + 2)
        let r = call("mail.disk_messages_search", params)
        XCTAssertEqual(r["source"] as? String, "disk")
        XCTAssertEqual((r["messages"] as? [[String: Any]])?.map { $0["id"] as? String }, ["3"])
        XCTAssertNil(r["count"])
        XCTAssertEqual(r["truncated"] as? Bool, true, "more may match: said, not hidden")
    }

    // int-p4r0ks#ac2
    func testNoDatabaseAndNoAccountNamesAreTheReadersTokens() throws {
        expectFallback("not_found", [get(["id": "1"])])
        try MailDiskFixture.makeFixture(home)
        try put("1.emlx")
        expectFallback("account_names_unavailable", [get(["id": "1", "account": "Work"])])
        XCTAssertEqual(get(["id": "1"])["source"] as? String, "disk", "no account given: no names needed")
    }

    // int-p4r0ks#ac1: what the parser lists, in order, for an inline image, a nested
    // multipart/alternative and a text/plain attachment. `index` is this order; whether it
    // equals Apple Events' `mailAttachments` order is unverified on a real Mac.
    func testAttachmentIndexIsTheParsersOrderForInlineNestedAndTextAttachments() throws {
        try MailDiskFixture.makeFixture(home)
        let message = [
            "Subject: Mixed", "From: a@example.com", "MIME-Version: 1.0",
            "Content-Type: multipart/mixed; boundary=\"m\"", "", "--m",
            "Content-Type: multipart/related; boundary=\"r\"", "", "--r",
            "Content-Type: multipart/alternative; boundary=\"a\"", "", "--a",
            "Content-Type: text/plain; charset=utf-8", "", "plain body", "--a",
            "Content-Type: text/html; charset=utf-8", "", "<p>html body</p>", "--a--", "--r",
            "Content-Type: image/png; name=\"logo.png\"", "Content-ID: <logo>",
            "Content-Disposition: inline; filename=\"logo.png\"", "Content-Transfer-Encoding: base64", "",
            "aGVsbG8=", "--r--", "--m",
            "Content-Type: text/plain; name=\"notes.txt\"", "Content-Disposition: attachment; filename=\"notes.txt\"",
            "", "attached text", "--m",
            "Content-Type: application/pdf; name=\"q.pdf\"", "Content-Disposition: attachment; filename=\"q.pdf\"",
            "Content-Transfer-Encoding: base64", "", "aGVsbG8gd29ybGQ=", "--m--", "",
        ].joined(separator: "\r\n")
        try put("1.emlx", Self.emlx(message))
        let m = try XCTUnwrap(get(["id": "1"])["message"] as? [String: Any])
        XCTAssertEqual(m["content"] as? String, "plain body")
        let atts = try XCTUnwrap(m["attachments"] as? [[String: Any]])
        XCTAssertEqual(atts.map { $0["name"] as? String }, ["logo.png", "notes.txt", "q.pdf"])
        XCTAssertEqual(atts.map { $0["index"] as? Int }, [0, 1, 2])
        XCTAssertEqual(atts.map { $0["size"] as? Int }, [5, 13, 11])
    }
}
