import XCTest
import SQLite3
import BiteCrawlCore
@testable import bite_helper

/// int-x6p2nj#ac4: what a Mail search and a Mail get cost on a mailbox of
/// 100,000 messages, as COUNTS (never a wall time), for the release notes.
///
/// The disk path is measured: the helper's `mail.disk_messages_search` and
/// `mail.disk_message_get` run through the dispatcher over a generated
/// Envelope Index, with a `MailDiskStats` on the reader counting the SQL
/// statements run (every statement of the Mail and Accounts connections
/// after they are open, the schema recognition included; BEGIN/COMMIT not),
/// the work the engine did (SQLITE_STMTSTATUS_VM_STEP and
/// FULLSCAN_STEP summed over those statements; a VM step is one virtual machine
/// operation, about six per row of an index range, so `vm_steps` is the engine's
/// rows examined times a small constant, not a row count) and the message files read.
///
/// The Apple Events path is MODELLED, never run: its walk is one Apple Event
/// per property read of one message at a time (`MailBridge` `mail.messages_search`,
/// `mail.message_get`), a property of the algorithm, so `AppleEventsModel`
/// repeats that walk over the same generated mailbox and counts the events.
/// The helper is told to fail on any Apple Event, so the disk calls are also
/// proven to send none.
///
/// Each case prints one line, `MEASURE <case> statements=… vm_steps=…
/// full_scan_steps=… files_read=… apple_events_model=…`, which the release
/// notes quote.
final class MailDiskMeasureTests: XCTestCase {
    private var home: URL!
    private var dispatcher: Dispatcher!
    private var appleEventUses = 0
    private let stats = MailDiskStats()
    private let savedReader = MailDiskHook.reader

    private static let uuidA = MailDiskFixture.uuidA
    private static let base: Int64 = 1_600_000_000
    private static let messages = 100_000
    private static let inboxBox = "imap://\(MailDiskFixture.uuidA)/INBOX"

    private static var shared: URL?

    override class func tearDown() {
        if let shared { try? FileManager.default.removeItem(at: shared) }
        shared = nil
        if let gmailShared { try? FileManager.default.removeItem(at: gmailShared) }
        gmailShared = nil
        super.tearDown()
    }

    override func setUpWithError() throws {
        home = try Self.bigHome()
        dispatcher = Dispatcher()
        MailBridge.register(dispatcher)
        appleEventUses = 0
        AppleEventSeam.onUse = { [unowned self] bundle in
            self.appleEventUses += 1
            throw BridgeError.internalError("Apple Events used for \(bundle)")
        }
        let path = home.path, counter = stats
        MailDiskHook.reader = {
            MailDiskReader(source: MailDiskReadSource(home: path, mailRunning: { false }, stats: counter))
        }
        stats.reset()
    }

    override func tearDownWithError() throws {
        AppleEventSeam.onUse = nil
        MailDiskHook.reader = savedReader
    }

    // ── the fixture: 100,000 messages in 20 mailboxes of one account ──
    //
    // The generator of MailDiskReadTests' 100k fixture: INBOX is mailbox 1
    // (message i is in mailbox 1 + i % 20, so INBOX holds i = 20, 40 … 100000,
    // 5,000 rows), dates rise with i, one message in seven is unread (i % 7 == 0),
    // one in fifty flagged, one To recipient each. Only the messages a get
    // touches have an .emlx file.

    private static func bigHome() throws -> URL {
        if let shared { return shared }
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildiskmeasure-\(UUID().uuidString)", isDirectory: true)
        shared = home
        try FileManager.default.createDirectory(at: MailDiskFixture.dataDir(home), withIntermediateDirectories: true)
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        defer { sqlite3_close_v2(db) }
        let exec = { (sql: String) in MailDiskFixture.exec(db, sql) }
        exec("PRAGMA journal_mode=DELETE")
        exec("PRAGMA synchronous=OFF")
        exec(MailDiskFixture.schema)
        exec("BEGIN")
        var boxes = ["INSERT INTO mailboxes (ROWID, url, unread_count) VALUES (1, '\(inboxBox)', 0)"]
        for i in 2...20 { boxes.append("(\(i), 'imap://\(uuidA)/Box\(i)', 0)") }
        exec(boxes.joined(separator: ",") + ";")
        exec("""
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(messages))
            INSERT INTO subjects (ROWID, subject) SELECT i, 'Subject ' || i FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
            INSERT INTO addresses (ROWID, address, comment) SELECT i, 'user' || i || '@example.com', 'User ' || i FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(messages))
            INSERT INTO messages (ROWID, remote_id, subject, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                SELECT i, i, i, 1 + (i % 1000), \(base) + i * 60, \(base) + i * 60, 1 + (i % 20),
                       CASE WHEN i % 7 = 0 THEN 0 ELSE 1 END, CASE WHEN i % 50 = 0 THEN 1 ELSE 0 END, 0 FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(messages))
            INSERT INTO recipients (message, address, type, position) SELECT i, 1 + ((i * 7) % 1000), 0, 0 FROM n;
            """)
        exec("COMMIT")
        try MailDiskFixture.makeAccounts(home)
        return home
    }

    /// The row id of the message at `position` of INBOX, newest first (1 = the newest).
    private static func rowid(atPosition position: Int) -> Int64 { Int64(messages - 20 * (position - 1)) }

    // ── the Apple Events model ──

    /// The Apple Events the helper's Apple Events handlers send, counted by
    /// walking the same mailbox the same way. Rules, from SBHelper/MailBridge:
    /// one event per property read (`sbGet`, `sbStr`, `sbBool`, `sbDate`), one
    /// per element-array fetch (`sbElements`) and one per `.count`; `objectAt`
    /// and `sbAt` build a lazy reference and send nothing. The mailbox is
    /// newest-first, so pass 2 of the search (oldest-first mailboxes) never runs.
    enum AppleEventsModel {
        /// `findMailbox` for "INBOX" in a one-account store whose INBOX is its
        /// first mailbox: accounts + count, the account's name, its mailboxes
        /// + count, the first mailbox's name; then `sbElements(box, "messages")`.
        static let findInbox = (1 + 1) + 1 + (1 + 1) + 1 + 1
        /// `summary()`: id, subject, sender, dateSent, readStatus, flaggedStatus;
        /// then toRecipients: the array, its count, one `address` per recipient.
        static func summary(recipients: Int) -> Int { 6 + (1 + 1 + recipients) }

        struct Message { let date: Int64; let read: Bool; let flagged: Bool }
        static func inboxMessage(atPosition p: Int) -> Message {
            let i = MailDiskMeasureTests.rowid(atPosition: p)
            return Message(date: MailDiskMeasureTests.base + i * 60, read: i % 7 != 0, flagged: i % 50 == 0)
        }

        /// `mail.messages_search` pass 1 over INBOX: the walk of positions 1…maxScan
        /// that stops at `limit` matches, at the end of the mailbox or when a message
        /// is older than `since`. Per position: the `id` that proves it exists and the
        /// `dateSent`; `matches` reads `readStatus` only when the date test passed;
        /// a match is summarised. Returns the events and the messages found.
        static func search(limit: Int, maxScan: Int = 400, since: Int64? = nil, until: Int64? = nil,
                           unread: Bool? = nil) -> (events: Int, found: Int, scanned: Int) {
            var events = findInbox
            var found = 0, scanned = 0
            for position in 1...maxScan {
                if position > MailDiskMeasureTests.messages / 20 { break }       // off the end: a proxy answers no id
                let m = inboxMessage(atPosition: position)
                events += 1                                                       // id (message(at:))
                scanned += 1
                events += 1                                                       // dateSent
                if let since, m.date < since { break }                            // window closed
                if let until, m.date > until { continue }                         // not a match: no more reads
                if let unread {
                    events += 1                                                   // readStatus
                    if m.read == unread { continue }
                }
                events += summary(recipients: 1)
                found += 1
                if found >= limit { break }
            }
            return (events, found, scanned)
        }

        /// `mail.message_get` with the `mailbox` a search result carries:
        /// `findMailbox` (the same events), `messages.count`, then ids read from the
        /// newest down to the message at `position`; then its summary, `content`,
        /// `dateReceived` and `mailAttachments` (the array and its count; none here).
        static func get(atPosition position: Int) -> Int {
            findInbox + 1 + position + summary(recipients: 1) + 1 + 1 + (1 + 1)
        }
    }

    // ── measuring ──

    private struct Measured {
        let reply: [String: Any]
        let stats: MailDiskStats.Snapshot
    }

    private func run(_ method: String, _ params: [String: Any]) -> Measured {
        stats.reset()
        let reply = dispatcher.respond(Incoming(id: 1, method: method, params: params))
        XCTAssertNil(reply["error"], "\(reply)")
        return Measured(reply: (reply["result"] as? [String: Any]) ?? [:], stats: stats.snapshot)
    }

    private func print(_ name: String, _ m: MailDiskStats.Snapshot, appleEvents: Int) {
        Swift.print("MEASURE \(name) statements=\(m.statements) vm_steps=\(m.vmSteps) "
                    + "full_scan_steps=\(m.fullScanSteps) files_read=\(m.filesRead) apple_events_model=\(appleEvents)")
    }

    private func date(_ position: Int) -> String {
        D.format(Date(timeIntervalSince1970: TimeInterval(Self.base + Self.rowid(atPosition: position) * 60)))!
    }

    // Bounds shared by the searches. The page is 20 rows and the count walks
    // INBOX's index range (5,000 rows of 100,000): a search is bounded by its
    // mailbox, never by the table, and runs a handful of statements.
    private static let pageSize = 20
    private static let inboxRows = 5_000
    private static let searchStatementCap = 30
    private static let searchVMStepCap = 65_000   // 13 per INBOX row; a scan of the 100,000 messages is 600,000+
    /// schema recognition reads sqlite_master and the table_info of 8 tables; nothing of `messages`
    private static let searchFullScanCap = 500

    // int-x6p2nj#ac4: INBOX, what `bite mail search` asks for by default (`--mailbox INBOX`)
    func testASearchOfTheInbox() throws {
        let got = run("mail.disk_messages_search", ["limit": Self.pageSize, "mailbox": "INBOX"])
        let m = got.stats
        let found = try XCTUnwrap(got.reply["messages"] as? [[String: Any]])
        XCTAssertEqual(found.count, Self.pageSize)
        XCTAssertEqual(got.reply["count"] as? Int, Self.inboxRows, "the total count rides along")
        XCTAssertEqual(got.reply["source"] as? String, "disk")
        XCTAssertEqual(found.first?["id"] as? String, "100000")
        let model = AppleEventsModel.search(limit: Self.pageSize)
        XCTAssertEqual(model.found, Self.pageSize)
        print("search_inbox", m, appleEvents: model.events)
        XCTAssertGreaterThan(m.statements, 0, "the counter saw the reader")
        XCTAssertLessThanOrEqual(m.statements, Self.searchStatementCap)
        XCTAssertGreaterThan(m.vmSteps, Self.pageSize, "the count read the mailbox's index range")
        XCTAssertLessThanOrEqual(m.vmSteps, Self.searchVMStepCap, "bounded by INBOX, not by the 100,000")
        XCTAssertLessThanOrEqual(m.fullScanSteps, Self.searchFullScanCap, "no scan of the messages table")
        XCTAssertEqual(m.filesRead, 0)
        XCTAssertEqual(appleEventUses, 0)
        XCTAssertGreaterThan(model.events, 100, "the Apple Events walk pays per property of every message")
    }

    // int-x6p2nj#ac4
    func testASearchWithUnreadAndADateRange() throws {
        // the newest 1,000 minutes of INBOX's dates: positions 1…50, 7 of them unread
        let since = date(50), until = date(1)
        let got = run("mail.disk_messages_search", ["limit": Self.pageSize, "mailbox": "INBOX", "unread": true,
                                                    "since": since, "until": until])
        let m = got.stats
        let found = try XCTUnwrap(got.reply["messages"] as? [[String: Any]])
        let sinceSeconds = Self.base + Self.rowid(atPosition: 50) * 60
        let model = AppleEventsModel.search(limit: Self.pageSize, since: sinceSeconds,
                                            until: Self.base + Self.rowid(atPosition: 1) * 60, unread: true)
        XCTAssertEqual(found.count, model.found, "both paths find the same unread messages")
        XCTAssertEqual(got.reply["count"] as? Int, model.found)
        XCTAssertGreaterThan(found.count, 0)
        XCTAssertTrue(found.allSatisfy { ($0["read"] as? Bool) == false })
        print("search_filtered", m, appleEvents: model.events)
        XCTAssertLessThanOrEqual(m.statements, Self.searchStatementCap)
        XCTAssertLessThanOrEqual(m.vmSteps, Self.searchVMStepCap)
        XCTAssertLessThanOrEqual(m.fullScanSteps, Self.searchFullScanCap)
        XCTAssertEqual(appleEventUses, 0)
    }

    // int-x6p2nj#ac4
    func testASearchWithUnreadAndADateRangeFarBack() throws {
        // positions 3,000…3,030 of 5,000: past the 400 messages an Apple Events search scans
        let since = date(3_030), until = date(3_000)
        let got = run("mail.disk_messages_search", ["limit": Self.pageSize, "mailbox": "INBOX", "unread": true,
                                                    "since": since, "until": until])
        let m = got.stats
        let found = try XCTUnwrap(got.reply["messages"] as? [[String: Any]])
        let model = AppleEventsModel.search(limit: Self.pageSize,
                                            since: Self.base + Self.rowid(atPosition: 3_030) * 60,
                                            until: Self.base + Self.rowid(atPosition: 3_000) * 60, unread: true)
        XCTAssertGreaterThan(found.count, 0, "the disk path finds them")
        XCTAssertEqual(model.found, 0, "the Apple Events walk gives up at max_scan before the range")
        XCTAssertEqual(model.scanned, 400)
        print("search_filtered_far", m, appleEvents: model.events)
        XCTAssertLessThanOrEqual(m.statements, Self.searchStatementCap)
        XCTAssertLessThanOrEqual(m.vmSteps, Self.searchVMStepCap)
        XCTAssertLessThanOrEqual(m.fullScanSteps, Self.searchFullScanCap)
        XCTAssertEqual(appleEventUses, 0)
    }

    // Every mailbox: what an MCP search with no `mailbox` asks for (asm-pc2kwm). The page reads
    // each of the 20 mailboxes' newest 20 rows through its own index range (one statement each)
    // and merges them; the exact count walks the index ranges of all 20, so it reads the 100,000
    // messages there are, through the index: no step of a full table scan beyond the schema
    // recognition's. `skip_count` leaves that walk out.
    private static let allMailboxStatementCap = searchStatementCap + 20
    private static let allMailboxVMStepCap = 1_500_000
    private static let allMailboxPageVMStepCap = 100_000

    // asm-pc2kwm
    func testASearchOfEveryMailbox() throws {
        let got = run("mail.disk_messages_search", ["limit": Self.pageSize])
        let m = got.stats
        let found = try XCTUnwrap(got.reply["messages"] as? [[String: Any]])
        XCTAssertEqual(found.count, Self.pageSize)
        XCTAssertEqual(got.reply["count"] as? Int, Self.messages, "every mailbox")
        XCTAssertEqual(found.map { $0["id"] as? String }.prefix(3), ["100000", "99999", "99998"])
        XCTAssertEqual(got.reply["source"] as? String, "disk")
        // the Apple Events path searches one mailbox: it has no every-mailbox walk to model
        print("search_all_mailboxes", m, appleEvents: 0)
        XCTAssertLessThanOrEqual(m.statements, Self.allMailboxStatementCap)
        XCTAssertLessThanOrEqual(m.vmSteps, Self.allMailboxVMStepCap)
        XCTAssertLessThanOrEqual(m.fullScanSteps, Self.searchFullScanCap, "no scan of the messages table")
        XCTAssertEqual(m.filesRead, 0)
        XCTAssertEqual(appleEventUses, 0)

        // the page alone, without the exact count
        let page = run("mail.disk_messages_search", ["limit": Self.pageSize, "skip_count": true])
        XCTAssertEqual((page.reply["messages"] as? [[String: Any]])?.count, Self.pageSize)
        print("search_all_mailboxes_skip_count", page.stats, appleEvents: 0)
        XCTAssertLessThanOrEqual(page.stats.statements, Self.allMailboxStatementCap)
        XCTAssertLessThanOrEqual(page.stats.vmSteps, Self.allMailboxPageVMStepCap, "bounded by the page per mailbox")
        XCTAssertLessThanOrEqual(page.stats.fullScanSteps, Self.searchFullScanCap)
    }

    // ── Gmail: 100,000 messages in All Mail, INBOX and Work as labels ──
    //
    // Every message i is physically in All Mail (mailbox 1); INBOX (2) is the
    // label of i % 20 == 0 (5,000 messages) and Work (3) of i % 7 == 0 (14,285),
    // both with All Mail as their source, in Mail's `labels` table. A search of
    // INBOX reads INBOX's own index range (empty) and the labels of INBOX
    // through labels(mailbox_id), each message by its row id, sorted: bounded by
    // the label's 5,000, never by the 100,000.

    private static var gmailShared: URL?
    private static let gmailAllMail = "imap://\(MailDiskFixture.uuidA)/%5BGmail%5D/All%20Mail"

    private static func gmailHome() throws -> URL {
        if let gmailShared { return gmailShared }
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildiskmeasure-gmail-\(UUID().uuidString)", isDirectory: true)
        gmailShared = home
        try FileManager.default.createDirectory(at: MailDiskFixture.dataDir(home), withIntermediateDirectories: true)
        let db = MailDiskFixture.openRW(MailDiskFixture.dbURL(home))
        defer { sqlite3_close_v2(db) }
        let exec = { (sql: String) in MailDiskFixture.exec(db, sql) }
        exec("PRAGMA journal_mode=DELETE")
        exec("PRAGMA synchronous=OFF")
        exec(MailDiskFixture.schema)
        exec(MailDiskFixture.labelsSchema)
        exec("BEGIN")
        exec("""
            INSERT INTO mailboxes (ROWID, url, unread_count, source) VALUES
                (1, '\(gmailAllMail)', 0, NULL), (2, 'imap://\(uuidA)/INBOX', 0, 1), (3, 'imap://\(uuidA)/Work', 0, 1);
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(messages))
            INSERT INTO subjects (ROWID, subject) SELECT i, 'Subject ' || i FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
            INSERT INTO addresses (ROWID, address, comment) SELECT i, 'user' || i || '@example.com', 'User ' || i FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(messages))
            INSERT INTO messages (ROWID, remote_id, subject, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                SELECT i, i, i, 1 + (i % 1000), \(base) + i * 60, \(base) + i * 60, 1,
                       CASE WHEN i % 7 = 0 THEN 0 ELSE 1 END, CASE WHEN i % 50 = 0 THEN 1 ELSE 0 END, 0 FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < \(messages))
            INSERT INTO recipients (message, address, type, position) SELECT i, 1 + ((i * 7) % 1000), 0, 0 FROM n;
            WITH RECURSIVE n(i) AS (SELECT 20 UNION ALL SELECT i + 20 FROM n WHERE i + 20 <= \(messages))
            INSERT INTO labels (message_id, mailbox_id) SELECT i, 2 FROM n;
            WITH RECURSIVE n(i) AS (SELECT 7 UNION ALL SELECT i + 7 FROM n WHERE i + 7 <= \(messages))
            INSERT INTO labels (message_id, mailbox_id) SELECT i, 3 FROM n;
            """)
        exec("COMMIT")
        try MailDiskFixture.makeAccounts(home)
        return home
    }

    private func useGmail() throws {
        let path = try Self.gmailHome().path, counter = stats
        MailDiskHook.reader = {
            MailDiskReader(source: MailDiskReadSource(home: path, mailRunning: { false }, stats: counter))
        }
    }

    // The sort of the label's members: a few dozen VM steps per labelled row of INBOX, its count
    // a few more; a scan of the 100,000 messages is 600,000+.
    private static let labelVMStepCap = 400_000

    // asm-pc2kwm: a Gmail INBOX search (what `bite mail search` asks for by default)
    func testASearchOfAGmailInboxReadsItsLabels() throws {
        try useGmail()
        let got = run("mail.disk_messages_search", ["limit": Self.pageSize, "mailbox": "INBOX"])
        let m = got.stats
        let found = try XCTUnwrap(got.reply["messages"] as? [[String: Any]])
        XCTAssertEqual(found.count, Self.pageSize)
        XCTAssertEqual(got.reply["count"] as? Int, Self.inboxRows, "the 5,000 labelled into INBOX")
        XCTAssertEqual(found.map { $0["id"] as? String }.prefix(2), ["100000", "99980"])
        XCTAssertTrue(found.allSatisfy { ($0["mailbox"] as? String) == "INBOX" })
        print("search_gmail_inbox", m, appleEvents: 0)
        XCTAssertLessThanOrEqual(m.statements, Self.searchStatementCap)
        XCTAssertLessThanOrEqual(m.vmSteps, Self.labelVMStepCap, "bounded by the label, not by the 100,000")
        XCTAssertLessThanOrEqual(m.fullScanSteps, Self.searchFullScanCap, "no scan of messages or labels")
        XCTAssertEqual(appleEventUses, 0)

        let page = run("mail.disk_messages_search", ["limit": Self.pageSize, "mailbox": "INBOX", "skip_count": true])
        XCTAssertEqual((page.reply["messages"] as? [[String: Any]])?.count, Self.pageSize)
        print("search_gmail_inbox_skip_count", page.stats, appleEvents: 0)
        XCTAssertLessThanOrEqual(page.stats.vmSteps, Self.labelVMStepCap)
        XCTAssertLessThanOrEqual(page.stats.fullScanSteps, Self.searchFullScanCap)

        // unread in INBOX: i % 140 == 0
        let unread = run("mail.disk_messages_search", ["limit": Self.pageSize, "mailbox": "INBOX", "unread": true])
        XCTAssertEqual(unread.reply["count"] as? Int, 714)
        print("search_gmail_inbox_unread", unread.stats, appleEvents: 0)
        XCTAssertLessThanOrEqual(unread.stats.vmSteps, Self.labelVMStepCap)
        XCTAssertLessThanOrEqual(unread.stats.fullScanSteps, Self.searchFullScanCap)
    }

    // An every-mailbox search of the Gmail store: each message once, under All Mail.
    func testAnEveryMailboxSearchOfAGmailStoreListsEachMessageOnce() throws {
        try useGmail()
        let got = run("mail.disk_messages_search", ["limit": Self.pageSize])
        XCTAssertEqual(got.reply["count"] as? Int, Self.messages)
        let found = try XCTUnwrap(got.reply["messages"] as? [[String: Any]])
        XCTAssertEqual(found.map { $0["id"] as? String }.prefix(3), ["100000", "99999", "99998"])
        XCTAssertTrue(found.allSatisfy { ($0["mailbox"] as? String) == "All Mail" })
        print("search_gmail_all_mailboxes", got.stats, appleEvents: 0)
        XCTAssertLessThanOrEqual(got.stats.fullScanSteps, Self.searchFullScanCap)
    }

    // A get naming the label: one row by its key and its labels by theirs.
    func testAGetOfALabelledMessageNamingItsLabel() throws {
        try useGmail()
        let home = try Self.gmailHome()
        try MailDiskFixture.putEmlx(home, mailboxURL: Self.gmailAllMail, rowid: 100_000, body: "Body of 100000.",
                                    subject: "Subject 100000", from: "User 1 <user1@example.com>")
        let got = run("mail.disk_message_get", ["id": "100000", "mailbox": "INBOX"])
        let message = try XCTUnwrap(got.reply["message"] as? [String: Any])
        XCTAssertEqual(message["mailbox"] as? String, "INBOX")
        XCTAssertEqual(message["content"] as? String, "Body of 100000.")
        print("get_gmail_labelled", got.stats, appleEvents: 0)
        XCTAssertLessThanOrEqual(got.stats.vmSteps, 6_000, "its own row and its labels, not the mailbox")
        XCTAssertLessThanOrEqual(got.stats.fullScanSteps, 2 * Self.searchFullScanCap)
        XCTAssertEqual(appleEventUses, 0)
    }

    private func putEmlx(position: Int) throws {
        let rowid = Self.rowid(atPosition: position)
        try MailDiskFixture.putEmlx(home, mailboxURL: Self.inboxBox, rowid: rowid, body: "Body of \(rowid).",
                                    subject: "Subject \(rowid)", from: "User \(rowid % 1000) <user\(rowid % 1000)@example.com>")
    }

    private func measureGet(position: Int, name: String) throws {
        try putEmlx(position: position)
        let rowid = Self.rowid(atPosition: position)
        let got = run("mail.disk_message_get", ["id": String(rowid)])
        let m = got.stats
        let message = try XCTUnwrap(got.reply["message"] as? [String: Any])
        XCTAssertEqual(message["id"] as? String, String(rowid))
        XCTAssertEqual(message["content"] as? String, "Body of \(rowid).")
        XCTAssertEqual(got.reply["source"] as? String, "disk")
        print(name, m, appleEvents: AppleEventsModel.get(atPosition: position))
        // one row by its primary key, with the schema recognition: no more
        XCTAssertGreaterThan(m.statements, 0)
        XCTAssertLessThanOrEqual(m.statements, 25)
        XCTAssertLessThanOrEqual(m.vmSteps, 3_000, "a get reads its own row (and the schema), not the mailbox")
        XCTAssertLessThanOrEqual(m.fullScanSteps, Self.searchFullScanCap)
        XCTAssertEqual(m.filesRead, 1)
        XCTAssertEqual(appleEventUses, 0)
    }

    // int-x6p2nj#ac4
    func testAGetOfTheNewestMessage() throws { try measureGet(position: 1, name: "get_newest") }

    // int-x6p2nj#ac4
    func testAGetOfAMessageTwoHundredDown() throws { try measureGet(position: 200, name: "get_position_200") }
}
