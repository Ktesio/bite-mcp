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

    private static let uuidA = MailDiskFixture.uuidA
    private static let uuidB = MailDiskFixture.uuidB
    private static let t0 = MailDiskFixture.t0

    // ── fixtures (shared with the helper RPC tests) ──

    private static func dataDir(_ home: URL) -> URL { MailDiskFixture.dataDir(home) }
    private static func dbURL(_ home: URL) -> URL { MailDiskFixture.dbURL(home) }
    private static func accountsURL(_ home: URL) -> URL { MailDiskFixture.accountsURL(home) }
    private static func exec(_ db: OpaquePointer?, _ sql: String, file: StaticString = #filePath, line: UInt = #line) {
        MailDiskFixture.exec(db, sql, file: file, line: line)
    }
    private static let schema = MailDiskFixture.schema
    private func openRW(_ url: URL) -> OpaquePointer? { MailDiskFixture.openRW(url) }

    @discardableResult
    private func makeFixture(journal: String = "DELETE") throws -> URL {
        try MailDiskFixture.makeFixture(home, journal: journal)
    }

    @discardableResult
    private func makeAccounts(rows: [(String, String, String)]? = nil, table: String = "ZACCOUNT") throws -> URL {
        try MailDiskFixture.makeAccounts(home, rows: rows, table: table)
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

    // int-gjwx9v#ac4 asm-pc2kwm
    func testSearchDefaultsToEveryMailboxNewestFirstWithExactCount() throws {
        try makeFixture(); try makeAccounts()
        let r = try reader().search(MailDiskSearchQuery())
        XCTAssertEqual(r.messages.map(\.id), ["10", "3", "5", "2", "6", "1", "9", "8", "7", "14", "12", "13"],
                       "every mailbox of every account; deleted row 4 and the orphan's row 11 left out")
        XCTAssertEqual(r.count, 12)
    }

    // int-gjwx9v#ac4
    func testAMessageHasTheKeysOfTheAppleEventsPath() throws {
        try makeFixture(); try makeAccounts()
        let r = try reader().search(MailDiskSearchQuery())
        let one = try XCTUnwrap(r.messages.first { $0.id == "1" })
        XCTAssertEqual(one, MailDiskMessage(
            id: "1", mailbox: "INBOX", subject: "Quarterly Report", from: "Alice Smith <alice@example.com>",
            date: Date(timeIntervalSince1970: TimeInterval(Self.t0 + 100)), read: false, flagged: false,
            to: ["bob@example.com", "carol@example.com"], account: "Work"))
        let two = try XCTUnwrap(r.messages.first { $0.id == "2" })
        XCTAssertEqual(two.from, "bob@example.com", "no display name: the address")
        XCTAssertEqual(two.read, true)
        XCTAssertEqual(two.flagged, true)
        let personal = try reader().search(MailDiskSearchQuery(account: "personal"))
        XCTAssertEqual(try XCTUnwrap(personal.messages.first).to, [], "no recipients: none")
    }

    // int-gjwx9v#ac4
    func testMailboxFilterMatchesTheLastDecodedComponentWithoutCase() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "sent mail")), ["5"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "inbox")), ["10", "3", "2", "6", "1", "9", "8", "7"],
                       "every mailbox of that name, in every account and at any depth")
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Archive")), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "[Gmail]")), [], "a parent component is not the name")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(mailbox: "Missing")).count, 0)
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(mailbox: "Sent Mail")).messages.first?.mailbox, "Sent Mail")
    }

    // int-gjwx9v#ac4
    func testAccountFilter() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "WORK")), ["10", "3", "5", "2", "1", "9", "8", "7", "14", "12", "13"],
                       "every mailbox of that account")
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "personal")), ["6"], "a named account scopes to it")
        // the account asked for may be the one that does not resolve (the orphan's INBOX)
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery(account: "other")) }, .accountNamesUnavailable)
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(account: "work")).count, 11)
    }

    // int-gjwx9v#ac4
    func testFromFilterMatchesNameOrAddressWithoutCase() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "alice@")), ["10", "3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "ALICE SMITH")), ["10", "3", "1"], "the display name counts")
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "bob")), ["2", "14", "13"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "nobody")), [])
    }

    // int-gjwx9v#ac4
    func testToFilterIsOnToRecipientsOnly() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(to: "BOB")), ["3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(to: "carol")), ["1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Sent Mail", to: "alice")), ["5"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Sent Mail", to: "carol")), [], "a Cc is not a To")
        XCTAssertEqual(try ids(MailDiskSearchQuery(to: "dave")), [])
    }

    // int-gjwx9v#ac4
    func testSubjectFilterIsASubstringWithoutCase() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "quarterly report")), ["3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "reasons")), ["9"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "zzz")), [])
    }

    // int-gjwx9v#ac4
    func testLikeCharactersInAFilterAreLiteral() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "100%")), ["2"], "% is not a wildcard (1000 reasons stays out)")
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "a_c")), ["7"], "_ is not a wildcard (abc thing stays out)")
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "%")), ["2"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "_")), [])
        XCTAssertEqual(MailDiskReader.likePattern("a\\b%c_d"), "%a\\\\b\\%c\\_d%")
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "\\")), [])
    }

    // int-gjwx9v#ac4
    func testAFilterValueIsNeverSQL() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "'; DROP TABLE messages; --")), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX'; DROP TABLE messages; --")), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery()).count, 12, "the table is still there")
    }

    // int-gjwx9v#ac4
    func testUnreadAndFlaggedFilters() throws {
        try makeFixture(); try makeAccounts()
        XCTAssertEqual(try ids(MailDiskSearchQuery(unread: true)), ["10", "3", "6", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(unread: false)), ["5", "2", "9", "8", "7", "14", "12", "13"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(flagged: true)), ["3", "2"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(flagged: false)), ["10", "5", "6", "1", "9", "8", "7", "14", "12", "13"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(from: "alice", unread: true, flagged: true)), ["3"])
    }

    // int-gjwx9v#ac4
    func testDateRangeIsOnDateSentAndInclusive() throws {
        try makeFixture(); try makeAccounts()
        let t = Self.t0
        func d(_ s: Int64) -> Date { Date(timeIntervalSince1970: TimeInterval(t + s)) }
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: d(150))), ["10", "3", "5", "2", "6"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(until: d(100))), ["1", "9", "8", "7", "14", "12"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: d(60), until: d(150))), ["6", "1", "9", "8"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: d(1000))), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(until: d(0))), [])
    }

    // int-gjwx9v#ac4
    func testLimitSkipAndTheTotal() throws {
        try makeFixture(); try makeAccounts()
        let page = try reader().search(MailDiskSearchQuery(limit: 2))
        XCTAssertEqual(page.messages.map(\.id), ["10", "3"])
        XCTAssertEqual(page.count, 12, "the total is the whole match, not the page")
        let next = try reader().search(MailDiskSearchQuery(limit: 2, skip: 2))
        XCTAssertEqual(next.messages.map(\.id), ["5", "2"])
        XCTAssertEqual(next.count, 12)
        let cheap = try reader().search(MailDiskSearchQuery(limit: 2, skip: 2, skipCount: true))
        XCTAssertEqual(cheap.messages.map(\.id), ["5", "2"])
        XCTAssertNil(cheap.count, "skipCount leaves the total out")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(limit: 0)).messages, [])
        XCTAssertEqual(try reader().search(MailDiskSearchQuery()).messages.count, 12, "the default limit is 20")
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
        // asm-pc2kwm: with no name at all every mailbox is an unknown account's, and none is invented
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery()) }, .accountNamesUnavailable)
        // a database with a row for one account only: what resolves is listed, the rest skipped
        try makeAccounts(rows: [(Self.uuidA, "Work", "work@example.com")])
        XCTAssertEqual(try ids(MailDiskSearchQuery()), ["10", "3", "5", "2", "1", "9", "8", "7", "14", "12", "13"],
                       "an unfiltered search leaves out the mailboxes of accounts with no name (6, 11) and does not fail")
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX")), ["10", "3", "2", "1", "9", "8", "7"])
        XCTAssertEqual(try reader().accounts(), [MailDiskAccount(name: "Work", email: "work@example.com")])
        XCTAssertEqual(try reader().mailboxes(account: "Work").count, 5)
        XCTAssertEqual(failure { try reader().mailboxes(account: "Personal") }, .accountNamesUnavailable)
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery(account: "Personal")) }, .accountNamesUnavailable)
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "Work")).count, 11)
        try FileManager.default.removeItem(at: Self.accountsURL(home))
        // a database of another shape
        try makeAccounts(table: "ZOTHER")
        XCTAssertEqual(failure { try reader().accounts() }, .accountNamesUnavailable)
    }

    // ── asm-zqdg8p: a child account's name and address from its parent row ──

    private static let parentA = "DDDDDDDD-0000-4000-8000-00000000000D"
    private static let parentB = "EEEEEEEE-0000-4000-8000-00000000000E"
    private static let appleAccount = "com.apple.account.AppleAccount"
    private static let google = "com.apple.account.Google"
    private static let imap = "com.apple.account.IMAP"

    /// The two shapes measured on a real Mac: an IMAP row with an empty
    /// description and username under an Apple Account (uuidA, "iCloud"),
    /// and one with NULLs under a Google account (uuidB, "Google"), both
    /// parents holding a description and a username.
    private func makeRealShapes(childAParent: Int? = 10) throws {
        try MailDiskFixture.makeParentedAccounts(home, rows: [
            .init(pk: 10, parent: nil, id: Self.parentA, name: "iCloud", email: "me@icloud.example", type: Self.appleAccount),
            .init(pk: 11, parent: childAParent, id: Self.uuidA, name: "", email: "", type: Self.imap),
            .init(pk: 20, parent: nil, id: Self.parentB, name: "Google", email: "me@gmail.example", type: Self.google),
            .init(pk: 21, parent: 20, id: Self.uuidB, name: nil, email: nil, type: Self.imap),
        ])
    }

    // asm-zqdg8p
    func testChildAccountsOfAnAppleAccountAndAGoogleAccountAreListed() throws {
        try makeFixture(); try makeRealShapes()
        XCTAssertEqual(try reader().accounts(), [
            MailDiskAccount(name: "Google", email: "me@gmail.example"),
            MailDiskAccount(name: "iCloud", email: "me@icloud.example"),
        ], "the parents' own rows have no mailbox and are not listed")
        XCTAssertEqual(try reader().mailboxes(account: "icloud").count, 5)
        XCTAssertEqual(try reader().mailboxes(account: "Google").map(\.name), ["INBOX"])
        XCTAssertEqual(try reader().mailboxes().count, 6, "only the orphan (no row at all) is left out")
    }

    // asm-zqdg8p
    func testAChildAccountIsSearchedByItsParentsName() throws {
        try makeFixture(); try makeRealShapes()
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "iCloud")), ["10", "3", "5", "2", "1", "9", "8", "7", "14", "12", "13"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "google")), ["6"])
        let all = try reader().search(MailDiskSearchQuery())
        XCTAssertEqual(all.count, 12)
        XCTAssertEqual(all.messages.first { $0.id == "6" }?.account, "Google")
        XCTAssertEqual(all.messages.first { $0.id == "1" }?.account, "iCloud")
    }

    // asm-zqdg8p
    func testAGetByAccountResolvesAChildThroughItsParent() throws {
        try makeFixture(); try makeRealShapes()
        XCTAssertEqual(try reader().accountName(id: Self.uuidA), "iCloud")
        XCTAssertEqual(try reader().accountName(id: Self.uuidB.lowercased()), "Google")
    }

    // asm-zqdg8p
    func testAChildTakesFromItsParentOnlyWhatItsOwnRowLacks() throws {
        try makeFixture()
        try MailDiskFixture.makeParentedAccounts(home, rows: [
            .init(pk: 10, parent: nil, id: Self.parentA, name: "Parent", email: "parent@example.com"),
            .init(pk: 11, parent: 10, id: Self.uuidA, name: "Work", email: nil),
            .init(pk: 20, parent: nil, id: Self.parentB, name: "Personal", email: "parent@example.org"),
            .init(pk: 21, parent: 20, id: Self.uuidB, name: "", email: "me@example.org"),
        ])
        XCTAssertEqual(try reader().accounts(), [
            MailDiskAccount(name: "Personal", email: "me@example.org"),
            MailDiskAccount(name: "Work", email: "parent@example.com"),
        ])
    }

    // asm-zqdg8p
    func testWithNoDescriptionAnywhereTheUsernameNamesTheAccount() throws {
        try makeFixture()
        try MailDiskFixture.makeParentedAccounts(home, rows: [
            .init(pk: 10, parent: nil, id: Self.parentA, name: "", email: "parent@example.com"),
            .init(pk: 11, parent: 10, id: Self.uuidA, name: nil, email: "work@example.com"),
            .init(pk: 20, parent: nil, id: Self.parentB, name: nil, email: "me@example.org"),
            .init(pk: 21, parent: 20, id: Self.uuidB, name: "", email: ""),
        ])
        XCTAssertEqual(try reader().accounts(), [
            MailDiskAccount(name: "me@example.org", email: "me@example.org"),
            MailDiskAccount(name: "work@example.com", email: "work@example.com"),
        ], "the row's own username first, then the parent's")
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "me@example.org")), ["6"])
    }

    // asm-zqdg8p
    func testWithoutAParentColumnARowStandsAlone() throws {
        try makeFixture()
        try makeAccounts(rows: [(Self.uuidA, "", "work@example.com"), (Self.uuidB, "", "")])
        XCTAssertEqual(try reader().accounts(), [MailDiskAccount(name: "work@example.com", email: "work@example.com")],
                       "a username names the account; a row with neither is unresolved")
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery(account: "Personal")) }, .accountNamesUnavailable)
        XCTAssertNil(try reader().accountName(id: Self.uuidB))
    }

    // asm-zqdg8p
    func testAChildWhoseParentHasNoNameEitherStaysUnresolved() throws {
        try makeFixture()
        try MailDiskFixture.makeParentedAccounts(home, rows: [
            .init(pk: 10, parent: nil, id: Self.parentA, name: "", email: nil),
            .init(pk: 11, parent: 10, id: Self.uuidA, name: nil, email: ""),
            .init(pk: 20, parent: nil, id: Self.parentB, name: "Google", email: "me@gmail.example", type: Self.google),
            .init(pk: 21, parent: 20, id: Self.uuidB, name: nil, email: nil, type: Self.imap),
        ])
        XCTAssertEqual(try reader().accounts(), [MailDiskAccount(name: "Google", email: "me@gmail.example")])
        XCTAssertEqual(failure { try reader().mailboxes(account: "iCloud") }, .accountNamesUnavailable)
        XCTAssertNil(try reader().accountName(id: Self.uuidA))
        XCTAssertEqual(try ids(MailDiskSearchQuery()), ["6"], "the unresolved account's mailboxes are left out, nothing invented")
    }

    // asm-zqdg8p
    func testAnAccountNamingItselfAsParentGainsNothing() throws {
        try makeFixture(); try makeRealShapes(childAParent: 11)
        XCTAssertEqual(try reader().accounts(), [MailDiskAccount(name: "Google", email: "me@gmail.example")])
        XCTAssertNil(try reader().accountName(id: Self.uuidA))
        XCTAssertEqual(failure { try reader().search(MailDiskSearchQuery(account: "iCloud")) }, .accountNamesUnavailable)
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
        /// How many times it was read.
        var readings: Int { lock.lock(); defer { lock.unlock() }; return Int(n) }
    }

    // int-gjwx9v#ac4
    func testAQueryPastTheBudgetIsAQueryErrorNotAHang() throws {
        let home = try Self.bigHome()
        let tick = Tick()
        let r = reader(home: home, deadlineMs: 400, clock: { tick.next() })
        // scans the whole of INBOX (5,000 rows) for a text that is nowhere
        XCTAssertEqual(failure { try r.search(MailDiskSearchQuery(mailbox: "INBOX", from: "zzz", subject: "zzz")) }, .queryError)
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
        try MailDiskFixture.makeAccounts(home)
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
            ("mailbox", MailDiskSearchQuery(mailbox: "INBOX")),
            ("unread", MailDiskSearchQuery(mailbox: "INBOX", unread: true)),
            ("date range", MailDiskSearchQuery(mailbox: "INBOX",
                                               since: Date(timeIntervalSince1970: TimeInterval(t + 60 * 40_000)),
                                               until: Date(timeIntervalSince1970: TimeInterval(t + 60 * 40_600)))),
            ("flagged", MailDiskSearchQuery(mailbox: "INBOX", flagged: true)),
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

    // asm-pc2kwm: with no mailbox the search covers every mailbox. The page is read per mailbox,
    // each one's newest rows through its own (mailbox, date_sent) index range with no sort, and
    // merged; the count walks the index ranges of all of them. Neither scans the messages table.
    func testAnAllMailboxSearchUsesTheIndexAndNeverScansTheMessagesTable() throws {
        let home = try Self.bigHome()
        try reader(home: home).withEnvelope { db, budget in
            let reader = reader(home: home)
            for (label, q) in [("all", MailDiskSearchQuery()), ("all unread", MailDiskSearchQuery(unread: true))] {
                let ids = try reader.targetMailboxes(db, budget, q)
                XCTAssertEqual(ids, Array(1...20), label)
                for id in ids {
                    let page = reader.build(q, mailboxIds: [id], withJoins: true)
                    let p = try plan(db, reader.pageSQL(page), page.binds + [.int(20), .int(0)])
                    XCTAssertEqual(p.lines.filter { $0.hasPrefix("SCAN m") || $0.hasPrefix("SCAN messages") }, [],
                                   "\(label) page \(id): \(p.lines)")
                    XCTAssertEqual(p.fullScanSteps, 0, "\(label) page \(id)")
                    XCTAssertFalse(p.lines.contains { $0.contains("TEMP B-TREE") }, "\(label) page \(id) sorts: \(p.lines)")
                    XCTAssertEqual(p.rows, 20, "\(label) page \(id)")
                    XCTAssertLessThan(p.vmSteps, 5_000, "\(label) page \(id): bounded by the page: \(p.vmSteps)")
                }
                let counted = reader.build(q, mailboxIds: ids, withJoins: false)
                let c = try plan(db, "SELECT COUNT(*) FROM \(counted.from) WHERE \(counted.whereSQL)", counted.binds)
                XCTAssertEqual(c.lines.filter { $0.hasPrefix("SCAN m") || $0.hasPrefix("SCAN messages") }, [], "\(label) count: \(c.lines)")
                XCTAssertEqual(c.fullScanSteps, 0, "\(label) count: a full-scan step was taken")
                XCTAssertTrue(c.lines.contains { $0.contains("m USING") && $0.contains("INDEX") }, "\(label) count: \(c.lines)")
            }
            // the merged page is the newest of every mailbox, in order
            let all = try reader.runSearch(db, budget, MailDiskSearchQuery(limit: 5, skip: 2, skipCount: true))
            XCTAssertEqual(all.messages.map(\.id), ["99998", "99997", "99996", "99995", "99994"])
        }
    }

    // int-gjwx9v#ac4
    func testASearchOver100kRowsIsRightAndFast() throws {
        let home = try Self.bigHome()
        let r = reader(home: home)
        let start = Date()
        let inbox = try r.search(MailDiskSearchQuery(mailbox: "INBOX"))
        XCTAssertEqual(inbox.count, 5000)
        XCTAssertEqual(inbox.messages.count, 20)
        XCTAssertEqual(inbox.messages.first?.id, "100000", "newest INBOX row: i % 20 == 0 gives mailbox 1")
        let unread = try r.search(MailDiskSearchQuery(mailbox: "INBOX", unread: true))
        XCTAssertEqual(unread.count, 714, "i % 140 == 0, i <= 100000")
        let ranged = try r.search(MailDiskSearchQuery(mailbox: "INBOX",
                                                      since: Date(timeIntervalSince1970: TimeInterval(1_600_000_000 + 60 * 99_000))))
        XCTAssertEqual(ranged.count, 51, "i in 99000...100000 with i % 20 == 0")
        let all = try r.search(MailDiskSearchQuery())
        XCTAssertEqual(all.count, 100_000, "every mailbox")
        XCTAssertEqual(all.messages.map(\.id).prefix(3), ["100000", "99999", "99998"])
        XCTAssertLessThan(Date().timeIntervalSince(start), 2.0)
    }

    // ── follow-up fixes ──

    // int-gjwx9v#ac4
    func testTheSubjectComesBackWithItsPrefixAndIsMatchedWithIt() throws {
        try makeFixture(); try makeAccounts()
        let r = try reader().search(MailDiskSearchQuery(subject: "re: quarterly"))
        XCTAssertEqual(r.messages.map(\.subject), ["Re: quarterly REPORT"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "RE: QUARTERLY REPORT")), ["3"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(subject: "quarterly report")), ["3", "1"], "the bare subject still matches")
    }

    // asm-pc2kwm
    func testNoMailboxIsEveryMailboxOfEveryAccountAndANameIsThatNameInEveryAccount() throws {
        try makeFixture(); try makeAccounts()
        // with no mailbox, every mailbox of every account (the second account's INBOX, a
        // nested folder and Sent Mail included), never an orphan's
        let found = try ids(MailDiskSearchQuery())
        XCTAssertEqual(found, ["10", "3", "5", "2", "6", "1", "9", "8", "7", "14", "12", "13"])
        XCTAssertFalse(found.contains("11"), "an orphan's mailbox is left out")
        // a named mailbox: that name in every account
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX")), ["10", "3", "2", "6", "1", "9", "8", "7"])
        // and an account: that account's only
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", account: "Personal")), ["6"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", account: "Work")), ["10", "3", "2", "1", "9", "8", "7"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(account: "Personal")), ["6"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "Sent Mail", account: "Personal")), [])
    }

    // ── Gmail: label mailboxes (the `labels` table) ──

    private func makeGmail() throws {
        try makeFixture()
        MailDiskFixture.addGmail(home)
        try makeAccounts(rows: MailDiskFixture.gmailAccounts)
    }

    // A Gmail INBOX keeps its messages in All Mail: a search of INBOX includes the ones labelled
    // into it, newest first, each once (31 is labelled into INBOX and Lists/INBOX), reported under
    // the mailbox asked for and with its account; a deleted one (34) stays out.
    func testANamedMailboxIncludesTheMessagesLabelledIntoIt() throws {
        try makeGmail()
        let r = try reader().search(MailDiskSearchQuery(mailbox: "INBOX"))
        XCTAssertEqual(r.messages.map(\.id), ["31", "35", "30", "10", "3", "2", "6", "1", "9", "8", "7"])
        XCTAssertEqual(r.count, 11, "the count counts each message once")
        let gmail = r.messages.prefix(3)
        XCTAssertEqual(gmail.map(\.mailbox), ["INBOX", "INBOX", "INBOX"], "reported as the mailbox asked for")
        XCTAssertEqual(gmail.map(\.account), ["Gmail", "Gmail", "Gmail"])
        XCTAssertEqual(r.messages.first { $0.id == "6" }?.account, "Personal")
        XCTAssertEqual(r.messages.first { $0.id == "30" }?.to, ["bob@example.com"])

        let only = try reader().search(MailDiskSearchQuery(mailbox: "INBOX", account: "gmail"))
        XCTAssertEqual(only.messages.map(\.id), ["31", "35", "30"])
        XCTAssertEqual(only.count, 3)
        let work = try reader().search(MailDiskSearchQuery(mailbox: "Work"))
        XCTAssertEqual(work.messages.map(\.id), ["32", "31"])
        XCTAssertEqual(work.messages.map(\.mailbox), ["Work", "Work"])
        XCTAssertEqual(work.count, 2)
        // the filters apply to labelled rows too
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", account: "Gmail", unread: true)), ["30"])
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(mailbox: "INBOX", account: "Gmail", flagged: true)).count, 1)
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", from: "dave")), ["31", "6"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", to: "bob")), ["30", "3", "1"])
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", subject: "quarterly")), ["30", "3", "1"])
        XCTAssertEqual(try reader().search(MailDiskSearchQuery(mailbox: "INBOX", subject: "quarterly")).count, 3)
        let t = Self.t0
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", since: Date(timeIntervalSince1970: TimeInterval(t + 602)))),
                       ["31", "35"])
    }

    // Paging over physical and labelled rows: the page is the merge, the count the whole match.
    func testALabelledSearchPagesAndCountsEachMessageOnce() throws {
        try makeGmail()
        let first = try reader().search(MailDiskSearchQuery(mailbox: "INBOX", limit: 2))
        XCTAssertEqual(first.messages.map(\.id), ["31", "35"])
        XCTAssertEqual(first.count, 11)
        let second = try reader().search(MailDiskSearchQuery(mailbox: "INBOX", limit: 2, skip: 2))
        XCTAssertEqual(second.messages.map(\.id), ["30", "10"])
        let cheap = try reader().search(MailDiskSearchQuery(mailbox: "INBOX", limit: 3, skip: 1, skipCount: true))
        XCTAssertEqual(cheap.messages.map(\.id), ["35", "30", "10"])
        XCTAssertNil(cheap.count)
        // one Gmail INBOX, no physical row besides 35: still merged (two statements)
        let one = try reader().search(MailDiskSearchQuery(mailbox: "INBOX", account: "Gmail", limit: 1, skip: 1))
        XCTAssertEqual(one.messages.map(\.id), ["35"])
    }

    // With no mailbox every message is listed once, under its own mailbox: All Mail holds them.
    func testAnEveryMailboxSearchListsALabelledMessageOnceUnderItsOwnMailbox() throws {
        try makeGmail()
        let r = try reader().search(MailDiskSearchQuery(account: "Gmail"))
        XCTAssertEqual(r.messages.map(\.id), ["33", "32", "31", "35", "30"])
        XCTAssertEqual(r.messages.map(\.mailbox), ["All Mail", "All Mail", "All Mail", "INBOX", "All Mail"])
        XCTAssertEqual(r.count, 5)
        let all = try reader().search(MailDiskSearchQuery())
        XCTAssertEqual(all.count, 17, "the 12 of the small fixture and Gmail's 5")
        XCTAssertEqual(Set(all.messages.map(\.id)).count, all.messages.count, "each message once")
        XCTAssertEqual(all.messages.first { $0.id == "31" }?.mailbox, "All Mail")
    }

    // Without a `labels` table (another provider, an older layout) nothing is labelled.
    func testWithoutALabelsTableNothingIsLabelled() throws {
        try makeGmail()
        let db = openRW(Self.dbURL(home))
        Self.exec(db, "DROP TABLE labels")
        sqlite3_close_v2(db)
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", account: "Gmail")), ["35"])
        XCTAssertEqual(try reader().labelMailboxes(rowid: 31).count, 0)
    }

    // The label mailboxes of a message, for a get that names one.
    func testTheLabelMailboxesOfAMessage() throws {
        try makeGmail()
        let labels = try reader().labelMailboxes(rowid: 31)
        XCTAssertEqual(labels.map(\.name), ["INBOX", "Work", "INBOX"])
        XCTAssertEqual(Set(labels.map(\.accountID)), [MailDiskFixture.uuidG])
        XCTAssertEqual(try reader().labelMailboxes(rowid: 33).count, 0)
        XCTAssertEqual(try reader().labelMailboxes(rowid: 1).count, 0)
    }

    // Every row carries its mailbox's account name, so a follow-up can name it.
    func testEveryRowCarriesItsAccount() throws {
        try makeFixture(); try makeAccounts()
        let r = try reader().search(MailDiskSearchQuery(mailbox: "INBOX"))
        XCTAssertEqual(r.messages.map(\.account), ["Work", "Work", "Work", "Personal", "Work", "Work", "Work", "Work"])
    }

    // The page was read, then the count ran out of the budget: the page comes back without a
    // count, marked so a caller says more may match, instead of the whole search failing.
    func testACountPastTheBudgetLeavesThePageWithoutACount() throws {
        let home = try Self.bigHome()
        // "Subject 1…" matches the newest INBOX row at once, while the count reads all of INBOX
        let q = MailDiskSearchQuery(mailbox: "INBOX", subject: "subject 1", limit: 1)
        var pageOnly = q
        pageOnly.skipCount = true
        let measure = Tick()
        let page = try reader(home: home, deadlineMs: 1_000_000, clock: { measure.next() }).search(pageOnly)
        XCTAssertEqual(page.messages.map(\.id), ["100000"])
        // the same reads up to the page take the same clock readings; a few more and the count stops
        let budget = measure.readings + 3
        let tick = Tick()
        let r = try reader(home: home, deadlineMs: budget, clock: { tick.next() }).search(q)
        XCTAssertEqual(r.messages.map(\.id), ["100000"], "the page is kept")
        XCTAssertNil(r.count)
        XCTAssertTrue(r.countStopped)
        // with time enough the count is there
        let full = try reader(home: home).search(q)
        XCTAssertEqual(full.messages.map(\.id), ["100000"])
        XCTAssertFalse(full.countStopped)
        XCTAssertNotNil(full.count)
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
        let url = try makeFixture(journal: "WAL"); try makeAccounts()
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
        XCTAssertEqual(counts.0, 12, "a row committed during the call is not in its count")
        XCTAssertEqual(try r.search(MailDiskSearchQuery()).count, 13)
    }

    // int-gjwx9v#ac4
    func testDatesRoundTowardTheInsideAndNeverTrap() throws {
        try makeFixture(); try makeAccounts()
        let t = Double(Self.t0)
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", account: "Work", since: Date(timeIntervalSince1970: t + 100.5))),
                       ["10", "3", "2"], "since is ceiled")
        XCTAssertEqual(try ids(MailDiskSearchQuery(mailbox: "INBOX", account: "Work", until: Date(timeIntervalSince1970: t + 100.9))),
                       ["1", "9", "8", "7"], "until is floored")
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: Date(timeIntervalSince1970: .infinity))), [])
        XCTAssertEqual(try ids(MailDiskSearchQuery(until: Date(timeIntervalSince1970: .infinity))).count, 11, "every dated row")
        XCTAssertEqual(try ids(MailDiskSearchQuery(since: Date(timeIntervalSince1970: -.infinity))).count, 11)
        _ = try ids(MailDiskSearchQuery(since: Date(timeIntervalSince1970: .nan), until: Date(timeIntervalSince1970: .nan)))
        XCTAssertEqual(MailDiskReader.seconds(Date(timeIntervalSince1970: 1e300), up: true), 1_000_000_000_000)
    }

    // int-gjwx9v#ac4
    func testAMessageWithNoDateHasNoneAndPassesNoRange() throws {
        try makeFixture(); try makeAccounts()
        let all = try reader().search(MailDiskSearchQuery(mailbox: "Intl"))
        XCTAssertEqual(all.messages.map(\.id), ["14", "12", "13"])
        XCTAssertNil(all.messages.first { $0.id == "13" }?.date)
        let old = Date(timeIntervalSince1970: -1e9)
        XCTAssertFalse(try reader().search(MailDiskSearchQuery(mailbox: "Intl", since: old)).messages.map(\.id).contains("13"))
        XCTAssertFalse(try reader().search(MailDiskSearchQuery(mailbox: "Intl", until: Date())).messages.map(\.id).contains("13"))
    }

    // int-gjwx9v#ac4
    func testNonAsciiFiltersIgnoreCaseAndFromMatchesTheDisplayForm() throws {
        try makeFixture(); try makeAccounts()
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
        try makeFixture(); try makeAccounts()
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
        XCTAssertEqual(r.count, 12, "only what is committed")
        XCTAssertEqual(try reader().accounts().count, 2)
        // and the writer is not held up by the reader
        Self.exec(writer, "COMMIT")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery()).count, 13)
        XCTAssertFalse(try listing().contains { $0.hasSuffix("-journal") })
    }

    // int-gjwx9v#ac5
    func testAWalDatabaseWithALiveWriterIsReadAndNoFileAppears() throws {
        let url = try makeFixture(journal: "WAL"); try makeAccounts()
        let writer = openRW(url)
        defer { sqlite3_close_v2(writer) }
        Self.exec(writer, "BEGIN IMMEDIATE")
        Self.exec(writer, "INSERT INTO messages (ROWID, subject, sender, date_sent, mailbox, read, flagged, deleted) VALUES (100, 1, 1, \(Self.t0 + 900), 1, 0, 0, 0)")
        let names = try listing()
        XCTAssertTrue(names.contains { $0.hasSuffix("-wal") }, "precondition: the writer's own files")
        let r = try reader().search(MailDiskSearchQuery())
        XCTAssertEqual(r.count, 12)
        XCTAssertEqual(try listing(), names, "no file created or removed by the read")
        Self.exec(writer, "COMMIT")
        XCTAssertEqual(try reader().search(MailDiskSearchQuery()).count, 13)
    }

    // int-gjwx9v#ac5
    func testAClosedWalDatabaseIsReadImmutableOnlyWhileMailIsClosed() throws {
        let url = try makeFixture(journal: "WAL"); try makeAccounts()
        let checkpoint = openRW(url)
        Self.exec(checkpoint, "PRAGMA wal_checkpoint(TRUNCATE)")
        sqlite3_close_v2(checkpoint)
        for side in ["-wal", "-shm"] {
            try? FileManager.default.removeItem(at: Self.dataDir(home).appendingPathComponent("Envelope Index" + side))
        }
        let names = try listing()
        XCTAssertEqual(names, ["Envelope Index"], "precondition: Mail closed, no -wal or -shm")
        let before = try Data(contentsOf: Self.dbURL(home))
        XCTAssertEqual(try reader(mailRunning: false).search(MailDiskSearchQuery()).count, 12)
        XCTAssertEqual(try listing(), names, "the immutable open creates nothing")
        XCTAssertEqual(try Data(contentsOf: Self.dbURL(home)), before)
        XCTAssertEqual(failure { try reader(mailRunning: true).search(MailDiskSearchQuery()) }, .openFailed,
                       "never immutable while Mail runs")
        XCTAssertEqual(try listing(), names)
    }
}
