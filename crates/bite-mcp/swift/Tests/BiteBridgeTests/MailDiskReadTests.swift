import XCTest
import SQLite3
@testable import BiteCrawlCore

/// int-gjwx9v: Mail's metadata read from its own database, over fixture
/// Envelope Index and Accounts files in a temporary HOME (never the real
/// ~/Library/Mail). The tables and columns are the ones a read-only probe
/// measured on a macOS 27 Mac (layout `envelope-v1`).
final class MailDiskReadTests: XCTestCase {
    private var home: URL!

    override func setUpWithError() throws {
        home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildiskread-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        if let paths = FileManager.default.enumerator(atPath: home.path) {
            for case let rel as String in paths {
                _ = try? FileManager.default.setAttributes([.posixPermissions: 0o700],
                                                           ofItemAtPath: home.appendingPathComponent(rel).path)
            }
        }
        try? FileManager.default.removeItem(at: home)
    }

    private static let uuidA = "AAAAAAAA-0000-4000-8000-00000000000A"
    private static let uuidB = "BBBBBBBB-0000-4000-8000-00000000000B"
    private static let t0: Int64 = 1_700_000_000

    // ── fixtures ──

    private static func dataDir(_ home: URL) -> URL {
        home.appendingPathComponent("Library/Mail/V10/MailData", isDirectory: true)
    }
    private static func dbURL(_ home: URL) -> URL { dataDir(home).appendingPathComponent("Envelope Index") }
    private static func accountsURL(_ home: URL) -> URL {
        home.appendingPathComponent("Library/Accounts/Accounts4.sqlite")
    }

    private static func exec(_ db: OpaquePointer?, _ sql: String, file: StaticString = #filePath, line: UInt = #line) {
        var err: UnsafeMutablePointer<CChar>?
        let rc = sqlite3_exec(db, sql, nil, nil, &err)
        XCTAssertEqual(rc, SQLITE_OK, err.map { String(cString: $0) } ?? "", file: file, line: line)
        sqlite3_free(err)
    }

    /// The tables and columns of the real layout, as measured; the indexes
    /// are an assumption (Mail's own are not known): one on
    /// messages(mailbox, date_sent), one on messages(mailbox, read) and
    /// one on recipients(message).
    private static let schema = """
        CREATE TABLE messages (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, message_id INTEGER, global_message_id INTEGER,
            remote_id INTEGER, document_id TEXT, sender INTEGER, subject_prefix TEXT, subject INTEGER, summary INTEGER,
            date_sent INTEGER, date_received INTEGER, mailbox INTEGER, remote_mailbox INTEGER, flags INTEGER,
            read INTEGER, flagged INTEGER, deleted INTEGER, size INTEGER, conversation_id INTEGER,
            date_last_viewed INTEGER, list_id_hash INTEGER, unsubscribe_type INTEGER, searchable_message INTEGER,
            brand_indicator INTEGER, display_date INTEGER, flag_color INTEGER, is_urgent INTEGER, color TEXT,
            type INTEGER, fuzzy_ancestor INTEGER, automated_conversation INTEGER, root_status INTEGER);
        CREATE TABLE mailboxes (ROWID INTEGER PRIMARY KEY, url TEXT, total_count INTEGER, unread_count INTEGER,
            deleted_count INTEGER, unseen_count INTEGER, unread_count_adjusted_for_duplicates INTEGER,
            change_identifier TEXT, source INTEGER, alleged_change_identifier TEXT);
        CREATE TABLE subjects (ROWID INTEGER PRIMARY KEY, subject TEXT);
        CREATE TABLE addresses (ROWID INTEGER PRIMARY KEY, address TEXT, comment TEXT);
        CREATE TABLE recipients (ROWID INTEGER PRIMARY KEY, message INTEGER, address INTEGER, type INTEGER, position INTEGER);
        CREATE TABLE summaries (ROWID INTEGER PRIMARY KEY, summary TEXT);
        CREATE TABLE sender_addresses (address INTEGER, sender INTEGER);
        CREATE TABLE message_global_data (ROWID INTEGER PRIMARY KEY, message_id INTEGER, message_id_header TEXT);
        CREATE INDEX messages_mailbox_date_sent ON messages(mailbox, date_sent);
        CREATE INDEX messages_mailbox_read ON messages(mailbox, read);
        CREATE INDEX recipients_message ON recipients(message);
        """

    private func openRW(_ url: URL) -> OpaquePointer? {
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(url.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        return db
    }

    /// The small fixture with known rows (see the comments on each test).
    @discardableResult
    private func makeFixture(journal: String = "DELETE") throws -> URL {
        try FileManager.default.createDirectory(at: Self.dataDir(home), withIntermediateDirectories: true)
        let url = Self.dbURL(home)
        let db = openRW(url)
        defer { sqlite3_close_v2(db) }
        Self.exec(db, "PRAGMA journal_mode=\(journal)")
        Self.exec(db, Self.schema)
        let t = Self.t0
        Self.exec(db, """
            INSERT INTO mailboxes (ROWID, url, unread_count) VALUES
                (1, 'imap://\(Self.uuidA)/INBOX', 2),
                (2, 'imap://\(Self.uuidA)/%5BGmail%5D/Sent%20Mail', 0),
                (3, 'imap://\(Self.uuidB)/INBOX', 1),
                (4, 'imap://\(Self.uuidA)/Archive', 0),
                (5, 'imap://\(Self.uuidA)/Projects/INBOX', 0),
                (6, 'imap://olduser@host.example/INBOX', 0),
                (7, 'imap://\(Self.uuidA)/Intl', 0);
            INSERT INTO addresses (ROWID, address, comment) VALUES
                (1, 'alice@example.com', 'Alice Smith'), (2, 'bob@example.com', NULL),
                (3, 'carol@example.com', 'Carol'), (4, 'dave@example.com', 'Dave D'), (5, 'me@example.com', NULL),
                (6, 'jm@example.com', 'Jörg Müller'), (7, 'bob2@example.com', 'Bob');
            INSERT INTO subjects (ROWID, subject) VALUES
                (1, 'Quarterly Report'), (2, 'Lunch 100% off'), (3, 'quarterly REPORT'), (4, 'Deleted one'),
                (5, 'Sent thing'), (6, 'Personal note'), (7, 'a_c literal'), (8, 'abc thing'), (9, '1000 reasons'), (10, 'Nested'), (11, 'Orphan'), (12, 'Grüße von Müller'), (13, 'No date'),
                (14, hex(zeroblob(1500)));
            INSERT INTO messages (ROWID, subject, subject_prefix, sender, date_sent, date_received, mailbox, read, flagged, deleted) VALUES
                (1, 1, NULL, 1, \(t + 100), \(t + 101), 1, 0, 0, 0),
                (2, 2, NULL, 2, \(t + 200), \(t + 201), 1, 1, 1, 0),
                (3, 3, 'Re: ', 1, \(t + 300), \(t + 301), 1, 0, 1, 0),
                (4, 4, NULL, 1, \(t + 400), \(t + 401), 1, 0, 0, 1),
                (5, 5, NULL, 5, \(t + 250), \(t + 251), 2, 1, 0, 0),
                (6, 6, NULL, 4, \(t + 150), \(t + 151), 3, 0, 0, 0),
                (7, 7, NULL, 3, \(t + 50), \(t + 51), 1, 1, 0, 0),
                (8, 8, NULL, 3, \(t + 60), \(t + 61), 1, 1, 0, 0),
                (9, 9, NULL, 3, \(t + 70), \(t + 71), 1, 1, 0, 0),
                (10, 10, NULL, 1, \(t + 500), \(t + 501), 5, 0, 0, 0),
                (11, 11, NULL, 1, \(t + 510), \(t + 511), 6, 0, 0, 0),
                (12, 12, NULL, 6, \(t + 10), \(t + 11), 7, 1, 0, 0),
                (13, 13, NULL, 2, 0, 0, 7, 1, 0, 0),
                (14, 14, NULL, 7, \(t + 20), \(t + 21), 7, 1, 0, 0);
            INSERT INTO recipients (message, address, type, position) VALUES
                (1, 2, 0, 0), (1, 3, 0, 1), (2, 1, 0, 0), (3, 2, 0, 0), (5, 1, 0, 0), (5, 3, 1, 1);
            """)
        return url
    }

    @discardableResult
    private func makeAccounts(rows: [(String, String, String)]? = nil, table: String = "ZACCOUNT") throws -> URL {
        let url = Self.accountsURL(home)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let db = openRW(url)
        defer { sqlite3_close_v2(db) }
        Self.exec(db, """
            CREATE TABLE \(table) (Z_PK INTEGER PRIMARY KEY, ZACCOUNTDESCRIPTION TEXT, ZUSERNAME TEXT, ZIDENTIFIER TEXT);
            """)
        let list = rows ?? [(Self.uuidA, "Work", "work@example.com"), (Self.uuidB, "Personal", "me@example.org")]
        for (id, name, email) in list {
            Self.exec(db, "INSERT INTO \(table) (ZACCOUNTDESCRIPTION, ZUSERNAME, ZIDENTIFIER) VALUES ('\(name)', '\(email)', '\(id)')")
        }
        return url
    }

    private func reader(home: URL? = nil, mailRunning: Bool = false, deadlineMs: Int = MailDisk.deadlineMs,
                        clock: (() -> UInt64)? = nil) -> MailDiskReader {
        MailDiskReader(source: MailDiskReadSource(
            home: (home ?? self.home).path, mailRunning: { mailRunning }, deadlineMs: deadlineMs,
            clock: clock ?? { DispatchTime.now().uptimeNanoseconds }))
    }

    private func ids(_ q: MailDiskSearchQuery, file: StaticString = #filePath, line: UInt = #line) throws -> [String] {
        try reader().search(q).messages.map(\.id)
    }

    private func failure<T>(_ body: () throws -> T, file: StaticString = #filePath, line: UInt = #line) -> MailDiskReadError? {
        do { _ = try body(); XCTFail("expected a failure", file: file, line: line); return nil } catch {
            XCTAssertTrue(error is MailDiskReadError, "\(error)", file: file, line: line)
            return error as? MailDiskReadError
        }
    }

    // ── ac4: accounts, mailboxes ──

    // int-gjwx9v#ac4
    func testAccountsComeFromTheAccountsDatabase() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try reader().accounts(), [
            MailDiskAccount(name: "Personal", email: "me@example.org"),
            MailDiskAccount(name: "Work", email: "work@example.com"),
        ])
    }

    // int-gjwx9v#ac4
    func testMailboxesCarryNameAccountAndUnread() throws {
        try makeFixture(); try makeAccounts()
        let all = try reader().mailboxes()
        XCTAssertEqual(all, [
            MailDiskMailbox(name: "INBOX", account: "Work", unread: 2),
            MailDiskMailbox(name: "Sent Mail", account: "Work", unread: 0),
            MailDiskMailbox(name: "INBOX", account: "Personal", unread: 1),
            MailDiskMailbox(name: "Archive", account: "Work", unread: 0),
            MailDiskMailbox(name: "INBOX", account: "Work", unread: 0),
            MailDiskMailbox(name: "Intl", account: "Work", unread: 0),
        ], "the orphan mailbox (no Accounts row) is skipped")
        XCTAssertEqual(try reader().mailboxes(account: "work").count, 5, "account matches without case")
        XCTAssertEqual(try reader().mailboxes(account: "PERSONAL").map(\.name), ["INBOX"])
    }

    // ── ac4: search, every filter positive and negative ──

    // int-gjwx9v#ac4
    func testSearchDefaultsToInboxNewestFirstWithExactCount() throws {
        try makeFixture()
        let r = try reader().search(MailDiskSearchQuery())
        XCTAssertEqual(r.messages.map(\.id), ["3", "2", "1", "9", "8", "7"], "one INBOX (the first), deleted row 4 and the nested INBOX left out")
        XCTAssertEqual(r.count, 6)
    }

    // int-gjwx9v#ac4
    func testAMessageHasTheKeysOfTheAppleEventsPath() throws {
        try makeFixture()
        let r = try reader().search(MailDiskSearchQuery())
        let one = try XCTUnwrap(r.messages.first { $0.id == "1" })
        XCTAssertEqual(one, MailDiskMessage(
            id: "1", mailbox: "INBOX", subject: "Quarterly Report", from: "Alice Smith <alice@example.com>",
            date: Date(timeIntervalSince1970: TimeInterval(Self.t0 + 100)), read: false, flagged: false,
            to: ["bob@example.com", "carol@example.com"]))
        let two = try XCTUnwrap(r.messages.first { $0.id == "2" })
        XCTAssertEqual(two.from, "bob@example.com", "no display name: the address")
        XCTAssertEqual(two.read, true)
        XCTAssertEqual(two.flagged, true)
        try makeAccounts()
        let personal = try reader().search(MailDiskSearchQuery(account: "personal"))
        XCTAssertEqual(try XCTUnwrap(personal.messages.first).to, [], "no recipients: none")
    }

    // int-gjwx9v#ac4
    func testMailboxFilterMatchesTheLastDecodedComponentWithoutCase() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "sent mail")), ["5"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "inbox")).count, 6)
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Archive")), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "[Gmail]")), [], "a parent component is not the name")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(mailbox: "Missing")).count, 0)
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(mailbox: "Sent Mail")).messages.first?.mailbox, "Sent Mail")
    }

    // int-gjwx9v#ac4
    func testAccountFilter() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "WORK")), ["3", "2", "1", "9", "8", "7"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "personal")), ["6"], "a named account scopes to it")
        // the account asked for may be the one that does not resolve (the orphan's INBOX)
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery(account: "other")) }, .accountNamesUnavailable)
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(account: "work")).count, 6)
    }

    // int-gjwx9v#ac4
    func testFromFilterMatchesNameOrAddressWithoutCase() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "alice@")), ["3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "ALICE SMITH")), ["3", "1"], "the display name counts")
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "bob")), ["2"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "nobody")), [])
    }

    // int-gjwx9v#ac4
    func testToFilterIsOnToRecipientsOnly() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(to: "BOB")), ["3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(to: "carol")), ["1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Sent Mail", to: "alice")), ["5"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Sent Mail", to: "carol")), [], "a Cc is not a To")
        XCTAssertEqual(try ids(MailDiskSearchQuery(to: "dave")), [])
    }

    // int-gjwx9v#ac4
    func testSubjectFilterIsASubstringWithoutCase() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "quarterly report")), ["3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "reasons")), ["9"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "zzz")), [])
    }

    // int-gjwx9v#ac4
    func testLikeCharactersInAFilterAreLiteral() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "100%")), ["2"], "% is not a wildcard (1000 reasons stays out)")
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "a_c")), ["7"], "_ is not a wildcard (abc thing stays out)")
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "%")), ["2"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "_")), [])
        XCTAssertEqual(MailDiskReader.likePattern("a\\b%c_d"), "%a\\\\b\\%c\\_d%")
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "\\")), [])
    }

    // int-gjwx9v#ac4
    func testAFilterValueIsNeverSQL() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "'; DROP TABLE messages; --")), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX'; DROP TABLE messages; --")), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery()).count, 6, "the table is still there")
    }

    // int-gjwx9v#ac4
    func testUnreadAndFlaggedFilters() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(unread: true)), ["3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(unread: false)), ["2", "9", "8", "7"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(flagged: true)), ["3", "2"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(flagged: false)), ["1", "9", "8", "7"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "alice", unread: true, flagged: true)), ["3"])
    }

    // int-gjwx9v#ac4
    func testDateRangeIsOnDateSentAndInclusive() throws {
        try makeFixture()
        let t = Self.t0
        func d(_ s: Int64) -> Date { Date(timeIntervalSince1970: TimeInterval(t + s)) }
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: d(150))), ["3", "2"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(until: d(100))), ["1", "9", "8", "7"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: d(60), until: d(150))), ["1", "9", "8"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: d(1000))), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(until: d(0))), [])
    }

    // int-gjwx9v#ac4
    func testLimitSkipAndTheTotal() throws {
        try makeFixture()
        let page = try reader().search(MailDiskSearchQuery(limit: 2))
        XCTAssertEqual(page.messages.map(\.id), ["3", "2"])
        XCTAssertEqual(page.count, 6, "the total is the whole match, not the page")
        let next = try reader().search(MailDiskSearchQuery(limit: 2, skip: 2))
        XCTAssertEqual(next.messages.map(\.id), ["1", "9"])
        XCTAssertEqual(next.count, 6)
        let cheap = try reader().search(MailDiskSearchQuery(limit: 2, skip: 2, skipCount: true))
        XCTAssertEqual(cheap.messages.map(\.id), ["1", "9"])
        XCTAssertNil(cheap.count, "skipCount leaves the total out")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(limit: 0)).messages, [])
        XCTAssertEqual(try reader().search(MailDiskSearchQuery()).messages.count, 6, "the default limit is 20")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(limit: 3, skip: 100)).messages, [])
    }

    // ── typed failures ──

    // int-gjwx9v#ac4
    func testFailuresAreTyped() throws {
        // not found: no Mail folder
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery()) }, .notFound)
        // unknown schema: a column the reader needs is missing
        try makeFixture()
        let db = openRW(Self.dbURL(home))
        Self.exec(db, "ALTER TABLE messages RENAME COLUMN date_sent TO sent_at")
        sqlite3_close_v2(db)
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery()) }, .unknownSchema)
        XCTAssertEqual(MailDiskReadError.allCases.map(\.token),
                       ["no_access", "not_found", "unknown_schema", "open_failed", "query_error", "account_names_unavailable"])
    }

    // int-gjwx9v#ac4
    func testGarbageIsAnOpenFailure() throws {
        try FileManager.default.createDirectory(at: Self.dataDir(home), withIntermediateDirectories: true)
        try Data(repeating: 0x41, count: 4096).write(to: Self.dbURL(home))
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery()) }, .openFailed)
    }

    // int-gjwx9v#ac4
    func testARefusedDatabaseIsNoAccess() throws {
        try makeFixture()
        chmod(Self.dbURL(home).path, 0)
        defer { chmod(Self.dbURL(home).path, 0o600) }
        if geteuid() == 0 { throw XCTSkip("root reads anything") }
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery()) }, .noAccess)
    }

    // int-gjwx9v#ac4
    func testMissingAccountNamesAreATypedFailureAndNothingIsInvented() throws {
        try makeFixture()
        // no Accounts database at all
        XCTAssertEqual(failure { try reader().accounts() }, .accountNamesUnavailable)
        XCTAssertEqual(failure { try reader().mailboxes() }, .accountNamesUnavailable)
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery(account: "Work")) }, .accountNamesUnavailable)
        XCTAssertEqual(try ids(MailDiskSearchQuery()).count, 6, "an unfiltered search needs no names")
        // a database with a row for one account only: what resolves is listed, the rest skipped
        try makeAccounts(rows: [(Self.uuidA, "Work", "work@example.com")])
        XCTAssertEqual(try reader().accounts(), [MailDiskAccount(name: "Work", email: "work@example.com")])
        XCTAssertEqual(try reader().mailboxes(account: "Work").count, 5)
        XCTAssertEqual(failure { try reader().mailboxes(account: "Personal") }, .accountNamesUnavailable)
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery(account: "Personal")) }, .accountNamesUnavailable)
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "Work")).count, 6)
        try FileManager.default.removeItem(at: Self.accountsURL(home))
        // a database of another shape
        try makeAccounts(table: "ZOTHER")
        XCTAssertEqual(failure { try reader().accounts() }, .accountNamesUnavailable)
    }

    // int-gjwx9v#ac4
    func testErrorsHoldNoPathNameOrAddress() throws {
        try makeFixture()
        for error in MailDiskReadError.allCases {
            let text = "\(error) \(error.token) \(error.localizedDescription)"
            XCTAssertFalse(text.contains(home.path))
            XCTAssertFalse(text.contains("@"))
        }
    }

    /// A clock that moves one millisecond per reading.
    private final class Tick {
        private let lock = NSLock()
        private var n: UInt64 = 0
        func next() -> UInt64 { lock.lock(); defer { lock.unlock() }; n += 1; return n * 1_000_000 }
    }

    // int-gjwx9v#ac4
    func testAQueryPastTheBudgetIsAQueryErrorNotAHang() throws {
        let home = try Self.bigHome()
        let tick = Tick()
        let r = reader(home: home, deadlineMs: 400, clock: { tick.next() })
        // scans the whole of INBOX (5,000 rows) for a text that is nowhere
        XCTAssertEqual(failure { try r.search(MailDiskSearchQuery(from: "zzz", subject: "zzz")) }, .queryError)
    }

    // ── ac4: 100,000 messages, query plans ──

    private static var big: URL?

    /// A home with 100,000 messages in 20 mailboxes of one account (INBOX is
    /// mailbox 1, 5,000 rows), dates rising with the row, one in seven
    /// unread, one in fifty flagged; built once per run in a temp folder.
    /// The indexes are the assumed ones of `schema`.
    private static func bigHome() throws -> URL {
        if let big { return big }
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildiskread-big-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dataDir(home), withIntermediateDirectories: true)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL(home).path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(db) }
        exec(db, "PRAGMA journal_mode=DELETE")
        exec(db, "PRAGMA synchronous=OFF")
        exec(db, schema)
        exec(db, "BEGIN")
        var urls = ["INSERT INTO mailboxes (ROWID, url, unread_count) VALUES (1, 'imap://\(uuidA)/INBOX', 0)"]
        for i in 2...20 { urls.append("(\(i), 'imap://\(uuidA)/Box\(i)', 0)") }
        exec(db, urls.joined(separator: ",") + ";")
        exec(db, """
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
            INSERT INTO subjects (ROWID, subject) SELECT i, 'Subject ' || i FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
            INSERT INTO addresses (ROWID, address, comment) SELECT i, 'user' || i || '@example.com', 'User ' || i FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
            INSERT INTO messages (ROWID, subject, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                SELECT i, i, 1 + (i % 1000), 1600000000 + i * 60, 1600000000 + i * 60, 1 + (i % 20),
                       CASE WHEN i % 7 = 0 THEN 0 ELSE 1 END, CASE WHEN i % 50 = 0 THEN 1 ELSE 0 END, 0 FROM n;
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
            INSERT INTO recipients (message, address, type, position) SELECT i, 1 + ((i * 7) % 1000), 0, 0 FROM n;
            """)
        exec(db, "COMMIT")
        big = home
        return home
    }

    override class func tearDown() {
        if let big { try? FileManager.default.removeItem(at: big) }
        big = nil
        super.tearDown()
    }

    private struct Plan {
        var lines: [String] = []
        var fullScanSteps: Int32 = -1
        var vmSteps: Int32 = -1
        var rows = 0
    }

    /// The plan of `sql` and, after running it, the full-scan and VM steps it took.
    private func plan(_ db: OpaquePointer, _ sql: String, _ binds: [MailDiskReader.Bind]) throws -> Plan {
        var out = Plan()
        func bind(_ stmt: OpaquePointer?) {
            for (i, b) in binds.enumerated() {
                switch b {
                case .int(let v): sqlite3_bind_int64(stmt, Int32(i + 1), v)
                case .text(let s): sqlite3_bind_text(stmt, Int32(i + 1), s, -1, unsafeBitCast(-1, to: sqlite3_destructor_type.self))
                }
            }
        }
        var explain: OpaquePointer?
        XCTAssertEqual(sqlite3_prepare_v2(db, "EXPLAIN QUERY PLAN " + sql, -1, &explain, nil), SQLITE_OK)
        bind(explain)
        while sqlite3_step(explain) == SQLITE_ROW { out.lines.append(String(cString: sqlite3_column_text(explain, 3))) }
        sqlite3_finalize(explain)
        var stmt: OpaquePointer?
        XCTAssertEqual(sqlite3_prepare_v2(db, sql, -1, &stmt, nil), SQLITE_OK)
        bind(stmt)
        while sqlite3_step(stmt) == SQLITE_ROW { out.rows += 1 }
        out.fullScanSteps = sqlite3_stmt_status(stmt, SQLITE_STMTSTATUS_FULLSCAN_STEP, 0)
        out.vmSteps = sqlite3_stmt_status(stmt, SQLITE_STMTSTATUS_VM_STEP, 0)
        sqlite3_finalize(stmt)
        return out
    }

    // int-gjwx9v#ac4
    func testAnIndexedFilterNeverScansTheMessagesTable() throws {
        let home = try Self.bigHome()
        let t: Int64 = 1_600_000_000
        let cases: [(String, MailDiskSearchQuery)] = [
            ("mailbox", MailDiskSearchQuery()),
            ("unread", MailDiskSearchQuery(unread: true)),
            ("date range", MailDiskSearchQuery(since: Date(timeIntervalSince1970: TimeInterval(t + 60 * 40_000)),
                                               until: Date(timeIntervalSince1970: TimeInterval(t + 60 * 40_600)))),
            ("flagged", MailDiskSearchQuery(flagged: true)),
        ]
        try reader(home: home).withEnvelope { db, budget in
            let reader = reader(home: home)
            for (label, q) in cases {
                let ids = try reader.targetMailboxes(db, budget, q)
                XCTAssertEqual(ids, [1], label)
                let page = reader.build(q, mailboxIds: ids, withJoins: true)
                let counted = reader.build(q, mailboxIds: ids, withJoins: false)
                let pageSQL = reader.pageSQL(page)
                let countSQL = "SELECT COUNT(*) FROM \(counted.from) WHERE \(counted.whereSQL)"
                let p = try plan(db, pageSQL, page.binds + [.int(20), .int(0)])
                let c = try plan(db, countSQL, counted.binds)
                for (kind, one) in [("page", p), ("count", c)] {
                    let scanned = one.lines.filter { $0.hasPrefix("SCAN m") || $0.hasPrefix("SCAN messages") }
                    XCTAssertEqual(scanned, [], "\(label) \(kind): \(one.lines)")
                    XCTAssertEqual(one.fullScanSteps, 0, "\(label) \(kind): a full-scan step was taken")
                    XCTAssertFalse(one.lines.contains { $0.contains("TEMP B-TREE") }, "\(label) \(kind) sorts: \(one.lines)")
                    XCTAssertTrue(one.lines.contains { $0.contains("m USING") && $0.contains("INDEX") }, "\(label) \(kind): \(one.lines)")
                    // INBOX holds 5,000 of the 100,000 rows; a scan of the table is 100,000+
                    XCTAssertLessThan(one.vmSteps, 100_000, "\(label) \(kind) examined too much: \(one.vmSteps)")
                }
                XCTAssertLessThanOrEqual(p.rows, 20, label)
                XCTAssertLessThan(p.vmSteps, 5_000, "\(label) page: bounded by the page, not the mailbox: \(p.vmSteps)")
            }
        }
    }

    // int-gjwx9v#ac4
    func testASearchOver100kRowsIsRightAndFast() throws {
        let home = try Self.bigHome()
        let r = reader(home: home)
        let start = Date()
        let all = try r.search(MailDiskSearchQuery())
        XCTAssertEqual(all.count, 5000)
        XCTAssertEqual(all.messages.count, 20)
        XCTAssertEqual(all.messages.first?.id, "100000", "newest INBOX row: i % 20 == 0 gives mailbox 1")
        let unread = try r.search(MailDiskSearchQuery(unread: true))
        XCTAssertEqual(unread.count, 714, "i % 140 == 0, i <= 100000")
        let ranged = try r.search(MailDiskSearchQuery(since: Date(timeIntervalSince1970: TimeInterval(1_600_000_000 + 60 * 99_000))))
        XCTAssertEqual(ranged.count, 51, "i in 99000...100000 with i % 20 == 0")
        XCTAssertLessThan(Date().timeIntervalSince(start), 2.0)
    }

    // ── follow-up fixes ──

    // int-gjwx9v#ac4
    func testTheSubjectComesBackWithItsPrefixAndIsMatchedWithIt() throws {
        try makeFixture()
        let r = try reader().search(MailDiskSearchQuery(subject: "re: quarterly"))
        XCTAssertEqual(r.messages.map(\.subject), ["Re: quarterly REPORT"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "RE: QUARTERLY REPORT")), ["3"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "quarterly report")), ["3", "1"], "the bare subject still matches")
    }

    // int-gjwx9v#ac4
    func testTheDefaultMailboxIsOneTopLevelInboxNotAUnionOfAccounts() throws {
        try makeFixture(); try makeAccounts()
        // decision: one mailbox, the first match in account order (as findMailbox), not a union
        // of every account's INBOX: the same as the Apple Events path, and a sort-free plan.
        let found = try ids(MailDiskSearchQuery())
        XCTAssertFalse(found.contains("6"), "the second account's INBOX is not merged in")
        XCTAssertFalse(found.contains("10"), "a nested folder named INBOX is not the default")
        XCTAssertFalse(found.contains("11"), "nor an orphan's")
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", account: "Personal")), ["6"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "Work")), found)
    }

    // int-gjwx9v#ac4
    func testAnOrphanMailboxDoesNotFailAccountsMailboxesOrSearch() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try reader().accounts().map(\.name), ["Personal", "Work"])
        XCTAssertFalse(try reader().mailboxes().isEmpty)
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "Personal")), ["6"])
        XCTAssertEqual(try reader().mailboxes(account: "personal").count, 1)
    }

    // int-gjwx9v#ac4
    func testTheAccountsDatabaseIsNotFollowedThroughALinkOrOpenedImmutable() throws {
        try makeFixture()
        let real = home.appendingPathComponent("elsewhere/Accounts4.sqlite")
        try FileManager.default.createDirectory(at: real.deletingLastPathComponent(), withIntermediateDirectories: true)
        try makeAccounts()
        try FileManager.default.moveItem(at: Self.accountsURL(home), to: real)
        try FileManager.default.createSymbolicLink(at: Self.accountsURL(home), withDestinationURL: real)
        XCTAssertEqual(failure { try reader().accounts() }, .accountNamesUnavailable, "a symlinked file is refused")
        try FileManager.default.removeItem(at: Self.accountsURL(home))
        // a closed WAL database: the plain open cannot read it, and immutable is not allowed
        let accounts = Self.accountsURL(home)
        try FileManager.default.moveItem(at: real, to: accounts)
        let db = openRW(accounts)
        Self.exec(db, "PRAGMA journal_mode=WAL"); Self.exec(db, "PRAGMA wal_checkpoint(TRUNCATE)")
        sqlite3_close_v2(db)
        for side in ["-wal", "-shm"] { try? FileManager.default.removeItem(atPath: accounts.path + side) }
        XCTAssertEqual(failure { try reader().accounts() }, .accountNamesUnavailable)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: accounts.deletingLastPathComponent().path),
                       ["Accounts4.sqlite"], "nothing created")
    }

    // int-gjwx9v#ac4
    func testOnlyTheNeededAccountsAreLookedUp() throws {
        try makeFixture()
        var rows = [(Self.uuidA, "Work", "work@example.com"), (Self.uuidB, "Personal", "me@example.org")]
        for i in 0..<300 { rows.append(("00000000-0000-4000-8000-\(String(format: "%012d", i))", "Other \(i)", "o\(i)@example.net")) }
        try makeAccounts(rows: rows)
        XCTAssertEqual(try reader().accounts().map(\.name), ["Personal", "Work"])
    }

    // int-gjwx9v#ac4
    func testACallReadsOneSnapshotWhileMailWrites() throws {
        let url = try makeFixture(journal: "WAL")
        let writer = openRW(url)
        defer { sqlite3_close_v2(writer) }
        let r = reader()
        let counts = try r.withEnvelope { db, budget -> (Int, Int32) in
            let open = sqlite3_get_autocommit(db)
            _ = try r.mailboxRows(db)  // the snapshot is taken here
            Self.exec(writer, "INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES (100, 1, 1, \(Self.t0 + 900), 1, 0, 0, 0)")
            let page = try r.runSearch(db, budget, MailDiskSearchQuery())
            return (page.count ?? -1, open)
        }
        XCTAssertEqual(counts.1, 0, "a read transaction is open inside the call")
        XCTAssertEqual(counts.0, 6, "a row committed during the call is not in its count")
        XCTAssertEqual(try r.search(MailDiskSearchQuery()).count, 7)
    }

    // int-gjwx9v#ac4
    func testDatesRoundTowardTheInsideAndNeverTrap() throws {
        try makeFixture()
        let t = Double(Self.t0)
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: Date(timeIntervalSince1970: t + 100.5))), ["3", "2"], "since is ceiled")
        XCTAssertEqual(try ids(MailDiskSearchQuery(until: Date(timeIntervalSince1970: t + 100.9))), ["1", "9", "8", "7"], "until is floored")
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: Date(timeIntervalSince1970: .infinity))), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(until: Date(timeIntervalSince1970: .infinity))).count, 6)
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: Date(timeIntervalSince1970: -.infinity))).count, 6)
        _ = try ids(MailDiskSearchQuery(since: Date(timeIntervalSince1970: .nan), until: Date(timeIntervalSince1970: .nan)))
        XCTAssertEqual(MailDiskReader.seconds(Date(timeIntervalSince1970: 1e300), up: true), 1_000_000_000_000)
    }

    // int-gjwx9v#ac4
    func testAMessageWithNoDateHasNoneAndPassesNoRange() throws {
        try makeFixture()
        let all = try reader().search(MailDiskSearchQuery(mailbox: "Intl"))
        XCTAssertEqual(all.messages.map(\.id), ["14", "12", "13"])
        XCTAssertNil(all.messages.first { $0.id == "13" }?.date)
        let old = Date(timeIntervalSince1970: -1e9)
        XCTAssertFalse(try reader().search(MailDiskSearchQuery(mailbox: "Intl", since: old)).messages.map(\.id).contains("13"))
        XCTAssertFalse(try reader().search(MailDiskSearchQuery(mailbox: "Intl", until: Date())).messages.map(\.id).contains("13"))
    }

    // int-gjwx9v#ac4
    func testNonAsciiFiltersIgnoreCaseAndFromMatchesTheDisplayForm() throws {
        try makeFixture()
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", subject: "müller")), ["12"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", subject: "MÜLLER")), ["12"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", subject: "GRÜSSE")), [], "no transliteration")
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", from: "JÖRG MÜLLER <jm@")), ["12"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", from: "jörg müller")), ["12"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", from: "bob <bob2@")), ["14"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", from: "BOB <BOB2@")), ["14"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "bob <bob@")), [], "an address with no name has no angle form")
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Intl", to: "ÄÖ")), [])
    }

    // int-gjwx9v#ac4
    func testAHugeSubjectAndSenderAreCapped() throws {
        try makeFixture()
        let m = try XCTUnwrap(try reader().search(MailDiskSearchQuery(mailbox: "Intl")).messages.first { $0.id == "14" })
        XCTAssertEqual(m.subject.count, MailDiskReader.maxText)
        XCTAssertEqual(MailDiskReader.maxText, 2000)
        let db = openRW(Self.dbURL(home))
        Self.exec(db, "UPDATE addresses SET comment = hex(zeroblob(2500)) WHERE ROWID = 7")
        sqlite3_close_v2(db)
        let again = try XCTUnwrap(try reader().search(MailDiskSearchQuery(mailbox: "Intl")).messages.first { $0.id == "14" })
        XCTAssertEqual(again.from.count, 2000)
    }

    // ── ac5: nothing is written ──

    private func listing() throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: Self.dataDir(home).path).sorted()
    }

    private func mtime(_ url: URL) -> timespec {
        var info = stat()
        stat(url.path, &info)
        return info.st_mtimespec
    }

    // int-gjwx9v#ac5
    func testReadsLeaveTheBytesTheMtimeAndTheFolderUntouched() throws {
        let db = try makeFixture(); let accounts = try makeAccounts()
        let before = (try Data(contentsOf: db), try Data(contentsOf: accounts))
        let stamp = (mtime(db), mtime(accounts))
        let names = try listing()
        usleep(20_000)
        let r = reader()
        _ = try r.accounts(); _ = try r.mailboxes()
        _ = try r.search(MailDiskSearchQuery(subject: "report", unread: true))
        _ = try r.search(MailDiskSearchQuery(mailbox: "Sent Mail", to: "alice", skipCount: true))
        XCTAssertEqual(try Data(contentsOf: db), before.0)
        XCTAssertEqual(try Data(contentsOf: accounts), before.1)
        XCTAssertEqual(mtime(db).tv_sec, stamp.0.tv_sec); XCTAssertEqual(mtime(db).tv_nsec, stamp.0.tv_nsec)
        XCTAssertEqual(mtime(accounts).tv_sec, stamp.1.tv_sec); XCTAssertEqual(mtime(accounts).tv_nsec, stamp.1.tv_nsec)
        XCTAssertEqual(try listing(), names)
        XCTAssertFalse(try listing().contains { $0.hasSuffix("-wal") || $0.hasSuffix("-shm") || $0.hasSuffix("-journal") })
        let accountFolder = try FileManager.default.contentsOfDirectory(atPath: accounts.deletingLastPathComponent().path)
        XCTAssertEqual(accountFolder, ["Accounts4.sqlite"])
    }

    // int-gjwx9v#ac5
    func testAnOpenWriteTransactionDoesNotBlockAReadOrWaitForIt() throws {
        let url = try makeFixture(); try makeAccounts()
        let writer = openRW(url)
        defer { sqlite3_close_v2(writer) }
        Self.exec(writer, "BEGIN IMMEDIATE")
        Self.exec(writer, "INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES (100, 1, 1, \(Self.t0 + 900), 1, 0, 0, 0)")
        let started = Date()
        let r = try reader().search(MailDiskSearchQuery())
        XCTAssertLessThan(Date().timeIntervalSince(started), 1.0, "no wait on the writer's lock")
        XCTAssertEqual(r.count, 6, "only what is committed")
        XCTAssertEqual(try reader().accounts().count, 2)
        // and the writer is not held up by the reader
        Self.exec(writer, "COMMIT")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery()).count, 7)
        XCTAssertFalse(try listing().contains { $0.hasSuffix("-journal") })
    }

    // int-gjwx9v#ac5
    func testAWalDatabaseWithALiveWriterIsReadAndNoFileAppears() throws {
        let url = try makeFixture(journal: "WAL")
        let writer = openRW(url)
        defer { sqlite3_close_v2(writer) }
        Self.exec(writer, "BEGIN IMMEDIATE")
        Self.exec(writer, "INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES (100, 1, 1, \(Self.t0 + 900), 1, 0, 0, 0)")
        let names = try listing()
        XCTAssertTrue(names.contains { $0.hasSuffix("-wal") }, "precondition: the writer's own files")
        let r = try reader().search(MailDiskSearchQuery())
        XCTAssertEqual(r.count, 6)
        XCTAssertEqual(try listing(), names, "no file created or removed by the read")
        Self.exec(writer, "COMMIT")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery()).count, 7)
    }

    // int-gjwx9v#ac5
    func testAClosedWalDatabaseIsReadImmutableOnlyWhileMailIsClosed() throws {
        let url = try makeFixture(journal: "WAL")
        let checkpoint = openRW(url)
        Self.exec(checkpoint, "PRAGMA wal_checkpoint(TRUNCATE)")
        sqlite3_close_v2(checkpoint)
        for side in ["-wal", "-shm"] {
            try? FileManager.default.removeItem(at: Self.dataDir(home).appendingPathComponent("Envelope Index" + side))
        }
        let names = try listing()
        XCTAssertEqual(names, ["Envelope Index"], "precondition: Mail closed, no -wal or -shm")
        let before = try Data(contentsOf: Self.dbURL(home))
        XCTAssertEqual(try reader(mailRunning: false).search(MailDiskSearchQuery()).count, 6)
        XCTAssertEqual(try listing(), names, "the immutable open creates nothing")
        XCTAssertEqual(try Data(contentsOf: Self.dbURL(home)), before)
        XCTAssertEqual(failure { try reader(mailRunning: true).search(MailDiskSearchQuery()) }, .openFailed,
                       "never immutable while Mail runs")
        XCTAssertEqual(try listing(), names)
    }
}
