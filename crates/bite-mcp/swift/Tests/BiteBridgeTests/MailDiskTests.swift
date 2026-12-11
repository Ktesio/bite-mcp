import XCTest
import SQLite3
@testable import BiteCrawlCore

/// int-bc6pqk: Mail's database on disk, probed over fixture Envelope Index
/// files built in a temporary HOME (never the real Mail store), and the
/// `mail_disk` key the crawl worker keeps in a scratch crawl-state.json.
final class MailDiskTests: XCTestCase {
    private var scratch: URL!
    private var home: URL!
    private var savedHome: String?

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-maildisk-\(UUID().uuidString)", isDirectory: true)
        home = scratch.appendingPathComponent("home", isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = scratch.appendingPathComponent("crawl-state.json")
        MirrorLog.shared.reset()
        MailDiskLog.shared.reset()
        CrawlState.shared.setMailboxFiltered(false)
        // the probe finds Mail's folder through HOME only: this one
        savedHome = ProcessInfo.processInfo.environment["HOME"]
        setenv("HOME", home.path, 1)
    }

    override func tearDownWithError() throws {
        if let savedHome { setenv("HOME", savedHome, 1) } else { unsetenv("HOME") }
        MailCrawler.statePathOverride = nil
        MirrorLog.shared.reset()
        MailDiskLog.shared.reset()
        CrawlState.shared.setMailboxFiltered(false)
        // a chmod 000 left by a test would stop the removal
        if let paths = FileManager.default.enumerator(atPath: scratch.path) {
            for case let rel as String in paths {
                _ = try? FileManager.default.setAttributes([.posixPermissions: 0o700],
                                                           ofItemAtPath: scratch.appendingPathComponent(rel).path)
            }
        }
        for dir in [mailRoot, mailRoot.appendingPathComponent("V10"), dataDir()] {
            _ = try? FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: dir.path)
        }
        _ = try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: dbURL().path)
        try? FileManager.default.removeItem(at: scratch)
    }

    private var mailRoot: URL { home.appendingPathComponent("Library/Mail", isDirectory: true) }
    private func dataDir(_ version: String = "V10") -> URL {
        mailRoot.appendingPathComponent("\(version)/MailData", isDirectory: true)
    }
    private func dbURL(_ version: String = "V10") -> URL {
        dataDir(version).appendingPathComponent("Envelope Index")
    }

    // ── the fixture ──

    /// Values planted in every text column: none may reach any output.
    private static let canaries = [
        "CANARY-SUBJECT-7f3a", "canary-7f3a@example.invalid", "imap://canary-7f3a@example.invalid/INBOX",
        "CANARY-COMMENT-7f3a", "<canary-msgid-7f3a@example.invalid>", "CANARY-REMOTE-7f3a", "7f3a",
    ]
    /// The rows each fixture table holds.
    private static let counts = ["addresses": 2, "mailboxes": 2, "messages": 3, "recipients": 4, "subjects": 3]

    private func exec(_ db: OpaquePointer?, _ sql: String, file: StaticString = #filePath, line: UInt = #line) {
        var err: UnsafeMutablePointer<CChar>?
        let rc = sqlite3_exec(db, sql, nil, nil, &err)
        XCTAssertEqual(rc, SQLITE_OK, err.map { String(cString: $0) } ?? "", file: file, line: line)
        sqlite3_free(err)
    }

    /// An Envelope Index with the community-documented tables (plus one
    /// extra), canary text in every text column, in `journal` mode. `rename`
    /// renames one column of one table once the rows are in.
    @discardableResult
    private func makeFixture(version: String = "V10", journal: String = "DELETE",
                             rename: (table: String, from: String, to: String)? = nil) throws -> URL {
        try FileManager.default.createDirectory(at: dataDir(version), withIntermediateDirectories: true)
        let url = dbURL(version)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(url.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(db) }
        exec(db, "PRAGMA journal_mode=\(journal)")
        exec(db, """
            CREATE TABLE messages (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, message_id TEXT, remote_id TEXT,
                                   subject INTEGER, sender INTEGER, date_sent INTEGER, date_received INTEGER,
                                   mailbox INTEGER, read INTEGER, flagged INTEGER, deleted INTEGER);
            CREATE TABLE mailboxes (ROWID INTEGER PRIMARY KEY, url TEXT UNIQUE);
            CREATE TABLE subjects (ROWID INTEGER PRIMARY KEY, subject TEXT);
            CREATE TABLE addresses (ROWID INTEGER PRIMARY KEY, address TEXT, comment TEXT);
            CREATE TABLE recipients (ROWID INTEGER PRIMARY KEY, message INTEGER, address INTEGER,
                                     type INTEGER, position INTEGER);
            CREATE INDEX messages_mailbox ON messages(mailbox);
            """)
        exec(db, """
            INSERT INTO mailboxes (ROWID, url) VALUES (1, 'imap://canary-7f3a@example.invalid/INBOX'),
                                                      (2, 'imap://canary-7f3a@example.invalid/Sent');
            INSERT INTO subjects (ROWID, subject) VALUES (1, 'CANARY-SUBJECT-7f3a'), (2, 'CANARY-SUBJECT-7f3a 2'),
                                                           (3, 'CANARY-SUBJECT-7f3a 3');
            INSERT INTO addresses (ROWID, address, comment) VALUES (1, 'canary-7f3a@example.invalid', 'CANARY-COMMENT-7f3a'),
                                                                   (2, 'other-canary-7f3a@example.invalid', 'CANARY-COMMENT-7f3a');
            INSERT INTO messages (message_id, remote_id, subject, sender, date_sent, date_received, mailbox, read, flagged, deleted)
                VALUES ('<canary-msgid-7f3a@example.invalid>', 'CANARY-REMOTE-7f3a', 1, 1, 1733000000, 1733000001, 1, 0, 0, 0),
                       ('<canary-msgid-7f3a@example.invalid>', 'CANARY-REMOTE-7f3a', 2, 2, 1733000100, 1733000101, 1, 1, 1, 0),
                       ('<canary-msgid-7f3a@example.invalid>', 'CANARY-REMOTE-7f3a', 3, 1, 1733000200, 1733000201, 2, 1, 0, 0);
            INSERT INTO recipients (message, address, type, position) VALUES (1, 2, 0, 0), (2, 1, 0, 0), (3, 2, 0, 0), (3, 1, 1, 0);
            """)
        if let rename { exec(db, "ALTER TABLE \(rename.table) RENAME COLUMN \(rename.from) TO \(rename.to)") }
        return url
    }

    private func probe(schema: Bool, mailRunning: Bool = false) -> MailDiskReport {
        MailDisk.probe(home: home.path, schema: schema, mailRunning: { mailRunning })
    }

    private func object(_ json: String) throws -> [String: Any] {
        try XCTUnwrap(try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
    }

    private func listing(_ version: String = "V10") throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: dataDir(version).path).sorted()
    }

    private func mtime(_ url: URL) throws -> Date {
        try XCTUnwrap(try FileManager.default.attributesOfItem(atPath: url.path)[.modificationDate] as? Date)
    }

    /// Every output of the probe for the fixture: the JSON with and without
    /// the schema, checked for the canaries and for any path.
    private func assertNoValueOrPath(_ json: String, file: StaticString = #filePath, line: UInt = #line) {
        for canary in Self.canaries {
            XCTAssertFalse(json.contains(canary), "\(canary) in \(json)", file: file, line: line)
        }
        for leak in [scratch.path, home.path, "Library", "Envelope", "MailData", "V10", "/"] {
            XCTAssertFalse(json.contains(leak), "\(leak) in \(json)", file: file, line: line)
        }
    }

    // ── the recognizer (int-bc6pqk#ac1) ──

    private static let envelope: [String: [String]] = [
        "messages": ["ROWID", "subject", "sender", "date_received", "mailbox", "read"],
        "mailboxes": ["ROWID", "url"],
        "subjects": ["ROWID", "subject"],
        "addresses": ["ROWID", "address"],
    ]

    /// int-bc6pqk#ac1: a schema with every required table and column of
    /// `envelope-v1` is recognized as it.
    func testAMatchingSchemaIsRecognized() {
        XCTAssertEqual(MailDiskRecognizer.recognize(schema: Self.envelope), "envelope-v1")
        XCTAssertEqual(MailDiskLayout.known.map(\.name), ["envelope-v1"])
        XCTAssertEqual(MailDiskLayout.known.first?.required, Self.envelope)
    }

    /// int-bc6pqk#ac1: extra tables and extra columns never fail a match.
    func testExtraTablesAndColumnsStillMatch() {
        var schema = Self.envelope
        schema["messages"]! += ["date_sent", "flagged", "deleted", "remote_id", "message_id"]
        schema["addresses"]!.insert("comment", at: 0)
        schema["recipients"] = ["message", "address", "type", "position"]
        schema["new_table_of_a_later_release"] = ["x"]
        XCTAssertEqual(MailDiskRecognizer.recognize(schema: schema), "envelope-v1")
    }

    /// int-bc6pqk#ac1: one required column renamed or missing, or one in
    /// another case, matches no layout.
    func testARenamedOrMissingRequiredColumnIsUnknown() {
        var renamed = Self.envelope
        renamed["messages"] = ["ROWID", "subject", "sender", "date_received", "mailbox_id", "read"]
        XCTAssertNil(MailDiskRecognizer.recognize(schema: renamed))
        var missing = Self.envelope
        missing["mailboxes"] = ["ROWID"]
        XCTAssertNil(MailDiskRecognizer.recognize(schema: missing))
        var cased = Self.envelope
        cased["subjects"] = ["ROWID", "Subject"]
        XCTAssertNil(MailDiskRecognizer.recognize(schema: cased), "names are case-sensitive")
    }

    /// int-bc6pqk#ac1: a missing required table matches no layout.
    func testAMissingTableIsUnknown() {
        var schema = Self.envelope
        schema["subjects"] = nil
        XCTAssertNil(MailDiskRecognizer.recognize(schema: schema))
    }

    /// int-bc6pqk#ac1: an empty database matches no layout, not even one
    /// that requires nothing.
    func testAnEmptySchemaIsUnknown() {
        XCTAssertNil(MailDiskRecognizer.recognize(schema: [:]))
        XCTAssertNil(MailDiskRecognizer.recognize(schema: [:], layouts: [MailDiskLayout(name: "empty", required: [:])]))
    }

    /// int-bc6pqk#ac1: with two layouts in the list the first that matches
    /// is the answer, whichever comes later also matching.
    func testTheFirstMatchingLayoutWins() {
        let narrow = MailDiskLayout(name: "narrow", required: ["messages": ["ROWID"]])
        let wide = MailDiskLayout(name: "wide", required: Self.envelope)
        let other = MailDiskLayout(name: "other", required: ["message_global_data": ["ROWID"]])
        XCTAssertEqual(MailDiskRecognizer.recognize(schema: Self.envelope, layouts: [other, wide, narrow]), "wide")
        XCTAssertEqual(MailDiskRecognizer.recognize(schema: Self.envelope, layouts: [narrow, wide]), "narrow")
        XCTAssertNil(MailDiskRecognizer.recognize(schema: Self.envelope, layouts: [other]))
    }

    // ── the probe's output (int-bc6pqk#ac2) ──

    /// int-bc6pqk#ac2: over a fixture with canary values in every text
    /// column, the schema report names the tables (SQLite's own left out),
    /// their declared columns and their row counts, and holds no value and
    /// no path, in either journal mode.
    func testTheSchemaReportHoldsNamesAndCountsAndNoValue() throws {
        for journal in ["DELETE", "WAL"] {
            try? FileManager.default.removeItem(at: mailRoot)
            try makeFixture(journal: journal)
            let report = probe(schema: true)
            XCTAssertEqual(report.state, .ready, journal)
            XCTAssertEqual(report.layout, "envelope-v1")
            let tables = try XCTUnwrap(report.tables)
            XCTAssertEqual(tables.map(\.name), ["addresses", "mailboxes", "messages", "recipients", "subjects"])
            for table in tables { XCTAssertEqual(table.rows, Self.counts[table.name], table.name) }
            XCTAssertEqual(tables.first { $0.name == "addresses" }?.columns, ["ROWID", "address", "comment"])
            XCTAssertEqual(tables.first { $0.name == "messages" }?.columns,
                           ["ROWID", "message_id", "remote_id", "subject", "sender", "date_sent", "date_received",
                            "mailbox", "read", "flagged", "deleted"])

            let json = report.json()
            assertNoValueOrPath(json)
            let obj = try object(json)
            XCTAssertEqual(obj.keys.sorted(), ["count_ms", "layout", "open_ms", "state", "tables"])
            XCTAssertEqual(obj["state"] as? String, "ready")
            XCTAssertEqual(obj["layout"] as? String, "envelope-v1")
            let rows = try XCTUnwrap(obj["tables"] as? [[String: Any]])
            XCTAssertEqual(rows.map { $0.keys.sorted() }, Array(repeating: ["columns", "name", "rows"], count: 5))
            XCTAssertEqual(rows.first { $0["name"] as? String == "recipients" }?["rows"] as? Int, 4)
            XCTAssertTrue(json.hasPrefix("{\"count_ms\":"), "keys sorted: \(json)")
        }
    }

    /// int-bc6pqk#ac2: without the schema the report is the state, the
    /// layout and the timings only, and still holds no value or path.
    func testTheReportWithoutSchemaIsTheStateAndTimings() throws {
        try makeFixture()
        let report = probe(schema: false)
        XCTAssertEqual(report.state, .ready)
        XCTAssertNil(report.tables)
        XCTAssertEqual(report.countMs, 0)
        let json = report.json()
        assertNoValueOrPath(json)
        XCTAssertEqual(try object(json).keys.sorted(), ["count_ms", "layout", "open_ms", "state"])
    }

    /// int-bc6pqk#ac2: a database no layout recognizes is `unknown_schema`
    /// with a null layout, and its report still lists what is there, which
    /// is what a person sends to have a layout added, with no value.
    func testAnUnknownLayoutStillReportsItsShape() throws {
        try makeFixture(rename: (table: "mailboxes", from: "url", to: "url_string"))
        let report = probe(schema: true)
        XCTAssertEqual(report.state, .unknownSchema)
        XCTAssertNil(report.layout)
        XCTAssertEqual(report.tables?.first { $0.name == "mailboxes" }?.columns, ["ROWID", "url_string"])
        XCTAssertEqual(report.tables?.first { $0.name == "mailboxes" }?.rows, 2)
        let json = report.json()
        assertNoValueOrPath(json)
        XCTAssertTrue(json.contains("\"layout\":null"), json)
        XCTAssertEqual(probe(schema: false).json().contains("\"state\":\"unknown_schema\""), true)
    }

    /// A rowid the table has without declaring it counts as its `ROWID` for
    /// the recognizer, and is not listed as a column.
    func testAnUndeclaredRowIDCountsForTheRecognizer() throws {
        try FileManager.default.createDirectory(at: dataDir(), withIntermediateDirectories: true)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL().path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        exec(db, """
            CREATE TABLE messages (subject INTEGER, sender INTEGER, date_received INTEGER, mailbox INTEGER, read INTEGER);
            CREATE TABLE mailboxes (url TEXT);
            CREATE TABLE subjects (subject TEXT);
            CREATE TABLE addresses (address TEXT);
            """)
        sqlite3_close_v2(db)
        let report = probe(schema: true)
        XCTAssertEqual(report.state, .ready)
        XCTAssertEqual(report.tables?.first { $0.name == "mailboxes" }?.columns, ["url"])
        XCTAssertEqual(report.tables?.first { $0.name == "mailboxes" }?.rows, 0)
    }

    /// The JSON of a report that stopped early: the state, a null layout,
    /// and with the schema asked for an empty table list.
    func testAStoppedReportsJson() throws {
        let obj = try object(probe(schema: true).json())
        XCTAssertEqual(obj["state"] as? String, "not_found")
        XCTAssertTrue(obj["layout"] is NSNull)
        XCTAssertEqual((obj["tables"] as? [Any])?.count, 0)
        XCTAssertEqual(obj["count_ms"] as? Int, 0)
    }

    // ── read-only, and every state (int-bc6pqk#ac4) ──

    /// int-bc6pqk#ac4: over a rollback-journal fixture, probing and
    /// recognizing leave the file's bytes and modification time as they
    /// were, and no -journal, -wal or -shm appears beside it.
    func testTheProbeLeavesARollbackJournalDatabaseUntouched() throws {
        let url = try makeFixture(journal: "DELETE")
        XCTAssertEqual(try listing(), ["Envelope Index"])
        let before = try Data(contentsOf: url)
        let stamp = try mtime(url)

        XCTAssertEqual(probe(schema: true).state, .ready)
        XCTAssertEqual(probe(schema: false).state, .ready)
        XCTAssertEqual(MailDisk.probe(schema: true, mailRunning: { true }).state, .ready, "HOME is the fixture's")

        XCTAssertEqual(try Data(contentsOf: url), before)
        XCTAssertEqual(try mtime(url), stamp)
        XCTAssertEqual(try listing(), ["Envelope Index"], "no -journal, -wal or -shm")
    }

    /// int-bc6pqk#ac4: over a WAL fixture (its -wal and -shm kept beside it,
    /// as macOS's SQLite keeps them), the main file's bytes and time are the
    /// same afterwards and no other file appears.
    func testTheProbeLeavesAWalDatabaseUntouched() throws {
        let url = try makeFixture(journal: "WAL")
        let files = try listing()
        let before = try Data(contentsOf: url)
        let stamp = try mtime(url)

        XCTAssertEqual(probe(schema: true).state, .ready)
        XCTAssertEqual(probe(schema: false, mailRunning: true).state, .ready)

        XCTAssertEqual(try Data(contentsOf: url), before)
        XCTAssertEqual(try mtime(url), stamp)
        XCTAssertEqual(try listing(), files)
        XCTAssertFalse(files.contains("Envelope Index-journal"))
    }

    /// int-bc6pqk#ac4: a WAL database with no -wal or -shm beside it (Mail
    /// closed) cannot be read by a plain read-only connection; it is opened
    /// immutable only while Mail is not running, and is `unknown_schema`
    /// while it runs. Neither creates a file.
    func testAClosedWalDatabaseOpensImmutableOnlyWhileMailIsClosed() throws {
        let url = try makeFixture(journal: "WAL")
        for side in ["-wal", "-shm"] {
            try? FileManager.default.removeItem(at: dataDir().appendingPathComponent("Envelope Index" + side))
        }
        XCTAssertEqual(try listing(), ["Envelope Index"])
        let before = try Data(contentsOf: url)
        let stamp = try mtime(url)

        let closed = probe(schema: true, mailRunning: false)
        XCTAssertEqual(closed.state, .ready)
        XCTAssertEqual(closed.tables?.first { $0.name == "messages" }?.rows, 3)
        XCTAssertEqual(probe(schema: false, mailRunning: true).state, .unknownSchema, "never immutable while Mail runs")

        XCTAssertEqual(try Data(contentsOf: url), before)
        XCTAssertEqual(try mtime(url), stamp)
        XCTAssertEqual(try listing(), ["Envelope Index"], "nothing created")
    }

    /// int-bc6pqk#ac4: with a second connection holding an uncommitted write
    /// transaction (Mail mid-write), the probe still answers, counts the
    /// committed rows, and leaves the main file as it was, in both journal
    /// modes.
    func testTheProbeAnswersBesideAnOpenWriteTransaction() throws {
        for journal in ["DELETE", "WAL"] {
            try? FileManager.default.removeItem(at: mailRoot)
            let url = try makeFixture(journal: journal)
            var writer: OpaquePointer?
            XCTAssertEqual(sqlite3_open_v2(url.path, &writer, SQLITE_OPEN_READWRITE, nil), SQLITE_OK)
            exec(writer, "PRAGMA wal_autocheckpoint=0")
            exec(writer, "BEGIN IMMEDIATE")
            exec(writer, "INSERT INTO subjects (subject) VALUES ('CANARY-SUBJECT-7f3a uncommitted')")
            let before = try Data(contentsOf: url)
            let stamp = try mtime(url)
            let files = try listing()

            let report = probe(schema: true, mailRunning: true)
            XCTAssertEqual(report.state, .ready, journal)
            XCTAssertEqual(report.tables?.first { $0.name == "subjects" }?.rows, 3, journal)
            assertNoValueOrPath(report.json())

            XCTAssertEqual(try Data(contentsOf: url), before, journal)
            XCTAssertEqual(try mtime(url), stamp, journal)
            XCTAssertEqual(try listing(), files, journal)
            exec(writer, "ROLLBACK")
            sqlite3_close_v2(writer)
        }
    }

    /// int-bc6pqk#ac4: no `Library/Mail` under HOME is `not_found`, and so
    /// is a `Library/Mail` that is a file.
    func testAMissingMailFolderIsNotFound() throws {
        XCTAssertEqual(probe(schema: false).state, .notFound)
        XCTAssertEqual(probe(schema: true).tables, [])
        try FileManager.default.createDirectory(at: home.appendingPathComponent("Library"), withIntermediateDirectories: true)
        try Data("x".utf8).write(to: mailRoot)
        XCTAssertEqual(probe(schema: false).state, .notFound)
        XCTAssertFalse(FileManager.default.fileExists(atPath: dbURL().path), "nothing was created")
    }

    /// int-bc6pqk#ac4: a Mail folder with no `V*/MailData/Envelope Index`
    /// in it (empty, a `V10/MailData` with no database, a folder that only
    /// looks like a version) is `not_found`.
    func testAFolderWithNoDatabaseIsNotFound() throws {
        try FileManager.default.createDirectory(at: mailRoot, withIntermediateDirectories: true)
        XCTAssertEqual(probe(schema: false).state, .notFound)
        try FileManager.default.createDirectory(at: dataDir(), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: dataDir("Vx"), withIntermediateDirectories: true)
        try Data("x".utf8).write(to: dbURL("Vx"))
        XCTAssertEqual(probe(schema: false).state, .notFound)
        XCTAssertEqual(try listing(), [], "nothing was created")
    }

    /// int-bc6pqk#ac4: a database at mode 000, a Mail folder at mode 000 and
    /// a version folder at mode 000 (what macOS answers without Full Disk
    /// Access) are each `no_access`.
    func testAnUnreadableDatabaseOrFolderIsNoAccess() throws {
        if getuid() == 0 { throw XCTSkip("root reads a file at mode 000") }
        let url = try makeFixture()
        let fm = FileManager.default

        try fm.setAttributes([.posixPermissions: 0o000], ofItemAtPath: url.path)
        XCTAssertEqual(probe(schema: true).state, .noAccess)
        try fm.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)

        try fm.setAttributes([.posixPermissions: 0o000], ofItemAtPath: mailRoot.path)
        XCTAssertEqual(probe(schema: false).state, .noAccess)
        try fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: mailRoot.path)

        let v10 = mailRoot.appendingPathComponent("V10")
        try fm.setAttributes([.posixPermissions: 0o000], ofItemAtPath: v10.path)
        XCTAssertEqual(probe(schema: false).state, .noAccess)
        try fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: v10.path)

        XCTAssertEqual(probe(schema: false).state, .ready)
    }

    /// int-bc6pqk#ac4: a file of garbage bytes is `unknown_schema`, never
    /// `no_access` and never a crash, and it is left as it was.
    func testGarbageBytesAreUnknownSchema() throws {
        try FileManager.default.createDirectory(at: dataDir(), withIntermediateDirectories: true)
        let garbage = Data(String(repeating: "not a database at all, just garbage bytes. ", count: 40).utf8)
        try garbage.write(to: dbURL())
        let report = probe(schema: true)
        XCTAssertEqual(report.state, .unknownSchema)
        XCTAssertNil(report.layout)
        XCTAssertEqual(report.tables, [])
        XCTAssertEqual(try Data(contentsOf: dbURL()), garbage)
        XCTAssertEqual(try listing(), ["Envelope Index"])

        // and an empty database: no table, no layout
        try FileManager.default.removeItem(at: dbURL())
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL().path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        exec(db, "PRAGMA user_version=1")
        sqlite3_close_v2(db)
        XCTAssertEqual(probe(schema: true).state, .unknownSchema)
        XCTAssertEqual(probe(schema: true).tables, [])
    }

    /// int-bc6pqk#ac4: with V9 and V10 both present the highest version
    /// wins, by number (V10 over V9, not by spelling), whatever the older
    /// one holds.
    func testTheHighestVersionFolderWins() throws {
        try makeFixture(version: "V9", rename: (table: "messages", from: "read", to: "is_read"))
        try makeFixture(version: "V10")
        XCTAssertEqual(probe(schema: false).state, .ready)

        try FileManager.default.removeItem(at: mailRoot)
        try makeFixture(version: "V9")
        try FileManager.default.createDirectory(at: dataDir("V10"), withIntermediateDirectories: true)
        try Data("garbage".utf8).write(to: dbURL("V10"))
        XCTAssertEqual(probe(schema: false).state, .unknownSchema, "V10 is read, not the older V9")

        // a V10 with no database leaves the V9 one
        try FileManager.default.removeItem(at: dbURL("V10"))
        XCTAssertEqual(probe(schema: false).state, .ready)
        guard case .success(let found) = MailDisk.locate(home: home.path) else { return XCTFail("located") }
        XCTAssertTrue(found.folder.hasSuffix("/Library/Mail/V9"))
        XCTAssertTrue(found.database.hasSuffix("/V9/MailData/Envelope Index"))
    }

    /// HOME comes from the environment, and from nothing else while it is
    /// set; a version folder is `V` and digits.
    func testHomeAndVersionNames() {
        XCTAssertEqual(MailDisk.home(environment: ["HOME": "/tmp/h"]), "/tmp/h")
        XCTAssertEqual(MailDisk.home(), home.path)
        XCTAssertEqual(MailDisk.version(of: "V10"), 10)
        XCTAssertEqual(MailDisk.version(of: "V9"), 9)
        for name in ["V", "v10", "V10a", "MailData", "V-1", "V١٠"] { XCTAssertNil(MailDisk.version(of: name), name) }
        XCTAssertEqual(MailDisk.uriPath("/a b/Envelope Index?#%"), "/a%20b/Envelope%20Index%3F%23%25")
        XCTAssertNil(MailDisk.quoted("x", among: ["y"]))
        XCTAssertEqual(MailDisk.quoted("a\"b", among: ["a\"b"]), "\"a\"\"b\"")
    }

    // ── mail_disk in crawl-state.json ──

    private func state() throws -> [String: Any] {
        try object(String(decoding: try Data(contentsOf: MailCrawler.statePath()), as: UTF8.self))
    }

    private func seed(_ obj: [String: Any]) throws {
        try JSONSerialization.data(withJSONObject: obj).write(to: MailCrawler.statePath())
    }

    private func report(_ state: MailDiskState) -> MailDiskReport {
        MailDiskReport(state: state, layout: nil, tables: nil, openMs: 0, countMs: 0)
    }

    /// The crawl pass probes once at its start; its first write records the
    /// state, and every later write keeps it: a running heartbeat, the done,
    /// and a bulk job in a later process, which copies it untouched.
    func testTheCrawlRecordsMailDiskOnceAndEveryWriteKeepsIt() throws {
        var probes = 0
        MailDiskLog.shared.begin { probes += 1; return self.report(.noAccess) }
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "no_access")
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 10, found: 3, window: "1-2")
        XCTAssertEqual(try state()["mail_disk"] as? String, "no_access")
        MailCrawler.writeState(jobID: "crawl-1", state: "done", processed: 10, found: 3, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "no_access")
        XCTAssertEqual(probes, 1)

        // a later bulk process has begun no pass: it copies the file's
        MailDiskLog.shared.reset()
        MailCrawler.writeState(jobID: "bulk-1", state: "running", processed: 0, found: 0, window: nil)
        MailCrawler.writeState(jobID: "bulk-1", state: "done", processed: 5, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "no_access")

        // the next pass replaces it with what it saw
        MailDiskLog.shared.begin { self.report(.ready) }
        MailCrawler.writeState(jobID: "crawl-2", state: "running", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "ready")
    }

    /// A crawl filtered to one mailbox copies the file's state, even with a
    /// state of its own in hand.
    func testAFilteredCrawlCopiesTheFilesState() throws {
        try seed(["job_id": "crawl-0", "state": "done", "mail_disk": "unknown_schema"])
        MailDiskLog.shared.begin { self.report(.ready) }
        CrawlState.shared.setMailboxFiltered(true)
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "unknown_schema")
    }

    /// A probe that fails never fails the crawl: the pass writes running and
    /// done as ever, and the key keeps what the file held.
    func testAFailingProbeNeverFailsTheCrawl() throws {
        struct ProbeBroke: Error {}
        try seed(["job_id": "crawl-0", "state": "done", "failures": 0, "mail_disk": "ready"])
        MailDiskLog.shared.begin { throw ProbeBroke() }
        XCTAssertNil(MailDiskLog.shared.current())
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 0, found: 0, window: nil)
        MailCrawler.writeState(jobID: "crawl-1", state: "done", processed: 0, found: 0, window: nil)
        let obj = try state()
        XCTAssertEqual(obj["state"] as? String, "done")
        XCTAssertEqual(obj["failures"] as? Int, 0)
        XCTAssertEqual(obj["mail_disk"] as? String, "ready")

        // and a probe that finds nothing to read is a state, not a failure
        MailDiskLog.shared.begin { MailDisk.probe(home: self.home.path, schema: false, mailRunning: { false }) }
        MailCrawler.writeState(jobID: "crawl-2", state: "done", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "not_found")
        XCTAssertEqual(try state()["state"] as? String, "done")
    }

    /// A state file with no key, or a token outside the vocabulary, gives
    /// no key: nothing the worker did not see is asserted.
    func testNoKeyOrAnUnknownTokenIsNotCarried() throws {
        MailCrawler.writeState(jobID: "bulk-1", state: "running", processed: 0, found: 0, window: nil)
        XCTAssertNil(try state()["mail_disk"])
        try seed(["job_id": "crawl-0", "state": "done", "mail_disk": "maybe"])
        MailCrawler.writeState(jobID: "bulk-1", state: "running", processed: 0, found: 0, window: nil)
        XCTAssertNil(try state()["mail_disk"])
        XCTAssertEqual(MailDiskState.allCases.map(\.rawValue), ["ready", "no_access", "not_found", "unknown_schema"])
    }

    // ── tripwire (dec-bjyev8, dec-bmva90) ──

    /// The disk reader writes nothing and asks nothing: SQLite only ever
    /// opened read-only (the immutable URI only after Mail was seen closed),
    /// no write or pragma statement, no write-mode open(2), no child
    /// process, no Apple Event, no permission call.
    func testTheDiskReaderWritesNothingAndAsksNothing() throws {
        let path = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/BiteCrawlCore/MailDisk.swift")
        let text = try String(contentsOf: path, encoding: .utf8)
        // code only: a comment may say what the code never does
        let code = text.split(separator: "\n", omittingEmptySubsequences: false).map { line -> String in
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("//") { return "" }
            if let r = line.range(of: " // ") { return String(line[..<r.lowerBound]) }
            return String(line)
        }.joined(separator: "\n")
        for banned in ["askUserIfNeeded", "AskingUser", "askForAccess", "AEDeterminePermissionToAutomateTarget",
                       "requestAccess", "Process(", "NSTask", "posix_spawn", "popen", "system(", "execv",
                       "/usr/bin/sqlite3", "NSWorkspace", "openURL", "NSAppleScript", "NSAppleEventDescriptor",
                       "osascript", "SQLITE_OPEN_READWRITE", "SQLITE_OPEN_CREATE", "PRAGMA", "sqlite3_open(",
                       "sqlite3_open16", "sqlite3_exec", "sqlite3_wal_checkpoint", "sqlite3_db_config",
                       "O_RDWR", "O_WRONLY", "O_CREAT", "O_TRUNC", "write(to", "createFile", "removeItem"] {
            XCTAssertFalse(code.contains(banned), banned)
        }
        let writes = try NSRegularExpression(
            pattern: "(?i)\\b(pragma|attach|detach|vacuum|insert|update|delete|replace|create|drop|alter|reindex|analyze)\\s")
        XCTAssertEqual(writes.numberOfMatches(in: code, range: NSRange(code.startIndex..., in: code)), 0)
        XCTAssertEqual(code.components(separatedBy: "Darwin.open(").count - 1, 1)
        XCTAssertTrue(code.contains("Darwin.open(path, O_RDONLY | O_CLOEXEC)"))
        XCTAssertEqual(code.components(separatedBy: "sqlite3_open_v2(").count - 1, 2)
        XCTAssertTrue(code.contains("sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil)"))
        XCTAssertTrue(code.contains("sqlite3_open_v2(uri, &db, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, nil)"))
        XCTAssertTrue(code.contains("\"?mode=ro&immutable=1\""))
        XCTAssertTrue(code.contains("primary == SQLITE_CANTOPEN && !triedImmutable && !mailRunning()"))
        XCTAssertTrue(code.contains("sqlite3_busy_timeout("))
        // the folder comes from HOME before the user's home directory
        XCTAssertTrue(code.contains("environment[\"HOME\"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory()"))
        XCTAssertEqual(code.components(separatedBy: "NSHomeDirectory()").count - 1, 1)
    }
}
