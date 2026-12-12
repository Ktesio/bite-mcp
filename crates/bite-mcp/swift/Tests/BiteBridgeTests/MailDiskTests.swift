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
                                   subject INTEGER, subject_prefix TEXT, sender INTEGER, date_sent INTEGER, date_received INTEGER,
                                   mailbox INTEGER, read INTEGER, flagged INTEGER, deleted INTEGER);
            CREATE TABLE mailboxes (ROWID INTEGER PRIMARY KEY, url TEXT UNIQUE, unread_count INTEGER);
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
        "messages": ["ROWID", "subject", "subject_prefix", "sender", "date_sent", "date_received", "mailbox", "read", "flagged", "deleted", "remote_id"],
        "mailboxes": ["ROWID", "url", "unread_count"],
        "subjects": ["ROWID", "subject"],
        "addresses": ["ROWID", "address", "comment"],
        "recipients": ["message", "address", "type"],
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
        renamed["messages"] = ["ROWID", "subject", "subject_prefix", "sender", "date_sent", "date_received", "mailbox_id", "read", "flagged", "deleted"]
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
                           ["ROWID", "message_id", "remote_id", "subject", "subject_prefix", "sender", "date_sent", "date_received",
                            "mailbox", "read", "flagged", "deleted"])

            let json = report.json()
            assertNoValueOrPath(json)
            let obj = try object(json)
            XCTAssertEqual(obj.keys.sorted(), ["count_ms", "layout", "open_ms", "skipped_names", "state", "tables"])
            XCTAssertEqual(obj["skipped_names"] as? Int, 0)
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
        XCTAssertEqual(report.tables?.first { $0.name == "mailboxes" }?.columns, ["ROWID", "url_string", "unread_count"])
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
            CREATE TABLE messages (subject INTEGER, subject_prefix TEXT, sender INTEGER, date_sent INTEGER, date_received INTEGER,
                                   mailbox INTEGER, read INTEGER, flagged INTEGER, deleted INTEGER, remote_id INTEGER);
            CREATE TABLE mailboxes (url TEXT, unread_count INTEGER);
            CREATE TABLE subjects (subject TEXT);
            CREATE TABLE addresses (address TEXT, comment TEXT);
            CREATE TABLE recipients (message INTEGER, address INTEGER, type INTEGER);
            """)
        sqlite3_close_v2(db)
        let report = probe(schema: true)
        XCTAssertEqual(report.state, .ready)
        XCTAssertEqual(report.tables?.first { $0.name == "mailboxes" }?.columns, ["url", "unread_count"])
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
        XCTAssertNil(MailDisk.quoted(Array("x".utf8), among: [Array("y".utf8)]))
        XCTAssertEqual(MailDisk.quoted(Array("a\"b".utf8), among: [Array("a\"b".utf8)]), Array("\"a\"\"b\"".utf8))
        XCTAssertNil(MailDisk.quoted([0x61, 0, 0x62], among: [[0x61, 0, 0x62]]), "a name with a NUL is never quoted")
    }

    // ── bounded: deadline and table cap (int-bc6pqk#ac4) ──

    /// A database holding `count` tables `t0000`... (one column each) and
    /// nothing else.
    private func makeManyTables(_ count: Int) throws {
        try FileManager.default.createDirectory(at: dataDir(), withIntermediateDirectories: true)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL().path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(db) }
        exec(db, "BEGIN")
        for i in 0..<count { exec(db, String(format: "CREATE TABLE t%04d (x INTEGER)", i)) }
        exec(db, "COMMIT")
    }

    /// int-bc6pqk#ac4: a database with more tables than the cap is
    /// `unknown_schema`, stopped `too_many_tables`, with no layout, and with
    /// the schema the first 500 are listed; never a hang.
    func testMoreTablesThanTheCapIsUnknownSchemaWithANote() throws {
        try makeManyTables(MailDisk.tableCap + 20)
        let plain = probe(schema: false)
        XCTAssertEqual(plain.state, .unknownSchema)
        XCTAssertEqual(plain.stopped, .tooManyTables)
        XCTAssertNil(plain.layout)
        XCTAssertTrue(plain.json().contains("\"stopped\":\"too_many_tables\""), plain.json())

        // a layout that the first table alone would satisfy still is not
        // trusted past the cap
        let narrow = MailDiskLayout(name: "narrow", required: ["t0000": ["x"]])
        let report = MailDisk.probe(home: home.path, schema: true, layouts: [narrow], mailRunning: { false })
        XCTAssertEqual(report.state, .unknownSchema)
        XCTAssertNil(report.layout)
        XCTAssertEqual(report.stopped, .tooManyTables)
        XCTAssertEqual(report.tables?.count, MailDisk.tableCap)
        XCTAssertEqual(report.tables?.first, MailDiskTable(name: "t0000", columns: ["x"], rows: 0))

        // at the cap exactly, it is examined as ever
        try FileManager.default.removeItem(at: mailRoot)
        try makeManyTables(MailDisk.tableCap)
        let atCap = MailDisk.probe(home: home.path, schema: false, layouts: [narrow], mailRunning: { false })
        XCTAssertEqual(atCap.state, .ready)
        XCTAssertNil(atCap.stopped)
    }

    /// int-bc6pqk#ac4: a probe whose clock passes the deadline while it
    /// reads a database of many tables stops there: `unknown_schema`,
    /// stopped `deadline`, no layout, and it answers.
    func testAProbePastItsDeadlineIsUnknownSchema() throws {
        try makeManyTables(400)
        let narrow = MailDiskLayout(name: "narrow", required: ["t0000": ["x"]])
        // every look at the clock moves it one millisecond on
        let lock = NSLock()
        var ticks: UInt64 = 0
        let clock: () -> UInt64 = {
            lock.lock(); defer { lock.unlock() }
            ticks += 1_000_000
            return ticks
        }
        for schema in [false, true] {
            ticks = 0
            let report = MailDisk.probe(home: home.path, schema: schema, layouts: [narrow], mailRunning: { false },
                                        deadlineMs: 150, clock: clock)
            XCTAssertEqual(report.state, .unknownSchema, "schema \(schema)")
            XCTAssertEqual(report.stopped, .deadline, "schema \(schema)")
            XCTAssertNil(report.layout)
            XCTAssertTrue(report.json().contains("\"stopped\":\"deadline\""), report.json())
        }
        // the same database, with time to spare, is read whole
        let spare = MailDisk.probe(home: home.path, schema: false, layouts: [narrow], mailRunning: { false })
        XCTAssertEqual(spare.state, .ready)
        XCTAssertNil(spare.stopped)
    }

    /// int-bc6pqk#ac4: file checks that stall (a file system that does not
    /// answer) are given up at the deadline: the probe answers
    /// `unknown_schema`, stopped `deadline`, long before they would end. A
    /// deadline of nothing answers at once.
    func testStalledFileChecksAreGivenUpAtTheDeadline() throws {
        try makeFixture()
        let began = Date()
        let report = MailDisk.probe(home: home.path, schema: true, mailRunning: { false }, deadlineMs: 300,
                                    find: { _ in Thread.sleep(forTimeInterval: 3); return .failure(.notFound) })
        XCTAssertLessThan(Date().timeIntervalSince(began), 2)
        XCTAssertEqual(report.state, .unknownSchema)
        XCTAssertEqual(report.stopped, .deadline)
        XCTAssertEqual(report.tables, [])

        let none = MailDisk.probe(home: home.path, schema: false, mailRunning: { false }, deadlineMs: 0)
        XCTAssertEqual(none.state, .unknownSchema)
        XCTAssertEqual(none.stopped, .deadline)
        XCTAssertEqual(MailDisk.deadlineMs, 5000)
        XCTAssertEqual(MailDisk.tableCap, 500)
    }

    // ── symlinks (int-bc6pqk#ac4) ──

    /// A plain SQLite file outside Mail's folder with the whole layout.
    private func outsideDatabase() throws -> URL {
        let elsewhere = scratch.appendingPathComponent("elsewhere/MailData", isDirectory: true)
        try FileManager.default.createDirectory(at: elsewhere, withIntermediateDirectories: true)
        let saved = home!
        home = scratch.appendingPathComponent("other-home", isDirectory: true)
        defer { home = saved }
        try makeFixture()
        let url = elsewhere.appendingPathComponent("Envelope Index")
        try FileManager.default.moveItem(at: dbURL(), to: url)
        return url
    }

    /// int-bc6pqk#ac4: an `Envelope Index` that is a symlink to a database
    /// outside `<HOME>/Library/Mail`, or a `V10` that is a symlink to a
    /// folder outside it, is `not_found` and never read; a link that stays
    /// inside Mail's folder is followed.
    func testASymlinkOutOfMailsFolderIsRefused() throws {
        let outside = try outsideDatabase()
        try FileManager.default.createDirectory(at: dataDir(), withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: dbURL(), withDestinationURL: outside)
        XCTAssertEqual(probe(schema: true).state, .notFound)
        XCTAssertEqual(probe(schema: true).tables, [])
        guard case .failure(.notFound) = MailDisk.locate(home: home.path) else { return XCTFail("refused") }

        // the version folder itself a link out of Mail's folder
        try FileManager.default.removeItem(at: mailRoot.appendingPathComponent("V10"))
        try FileManager.default.createSymbolicLink(at: mailRoot.appendingPathComponent("V10"),
                                                   withDestinationURL: outside.deletingLastPathComponent()
                                                       .deletingLastPathComponent())
        XCTAssertEqual(probe(schema: false).state, .notFound)

        // a link from the database's name to a file beside it is followed
        try FileManager.default.removeItem(at: mailRoot.appendingPathComponent("V10"))
        try makeFixture()
        let real = dataDir().appendingPathComponent("Envelope Index.real")
        try FileManager.default.moveItem(at: dbURL(), to: real)
        try FileManager.default.createSymbolicLink(at: dbURL(), withDestinationURL: real)
        XCTAssertEqual(probe(schema: false).state, .ready)
        XCTAssertTrue(MailDisk.isInside("/a/b/c", "/a/b"))
        XCTAssertFalse(MailDisk.isInside("/a/bc", "/a/b"))
        XCTAssertFalse(MailDisk.isInside("/a/b", "/a/b"))
    }

    // ── names as bytes (int-bc6pqk#ac2) ──

    /// int-bc6pqk#ac2: two table names that differ only by Unicode
    /// normalization stay two, in the report and for the recognizer; a
    /// layout spelled with the other bytes does not match.
    func testNamesThatDifferOnlyByNormalizationStayTwo() throws {
        let composed = "caf\u{E9}", decomposed = "cafe\u{301}"
        XCTAssertEqual(composed, decomposed, "Swift sees one name")
        XCTAssertNotEqual(Array(composed.utf8), Array(decomposed.utf8))
        try FileManager.default.createDirectory(at: dataDir(), withIntermediateDirectories: true)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL().path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        exec(db, "CREATE TABLE \"\(composed)\" (x INTEGER); INSERT INTO \"\(composed)\" VALUES (1)")
        sqlite3_close_v2(db)

        let nfd = MailDiskLayout(name: "nfd", required: [decomposed: ["x"]])
        let nfc = MailDiskLayout(name: "nfc", required: [composed: ["x"]])
        XCTAssertEqual(MailDisk.probe(home: home.path, schema: false, layouts: [nfd], mailRunning: { false }).state,
                       .unknownSchema, "other bytes, another name")
        XCTAssertEqual(MailDisk.probe(home: home.path, schema: false, layouts: [nfc], mailRunning: { false }).layout,
                       "nfc")

        XCTAssertEqual(sqlite3_open_v2(dbURL().path, &db, SQLITE_OPEN_READWRITE, nil), SQLITE_OK)
        exec(db, "CREATE TABLE \"\(decomposed)\" (y INTEGER)")
        sqlite3_close_v2(db)
        let report = MailDisk.probe(home: home.path, schema: true, layouts: [nfc], mailRunning: { false })
        let tables = try XCTUnwrap(report.tables)
        XCTAssertEqual(tables.count, 2)
        XCTAssertEqual(Set(tables.map { Array($0.name.utf8) }), [Array(composed.utf8), Array(decomposed.utf8)])
        XCTAssertEqual(tables.first { Array($0.name.utf8) == Array(composed.utf8) }?.rows, 1)
        XCTAssertEqual(tables.first { Array($0.name.utf8) == Array(decomposed.utf8) }?.columns, ["y"])
        XCTAssertEqual(report.state, .ready)
        XCTAssertEqual(MailDiskRecognizer.recognize(raw: [Array(decomposed.utf8): [Array("x".utf8)]], layouts: [nfc]),
                       nil)
    }

    /// int-bc6pqk#ac2: a name holding a NUL is never kept, so never probed
    /// or printed; the reader counts it as skipped and keeps the rest as
    /// their bytes. (SQL cannot spell such a table, and this SQLite refuses
    /// a schema patched to hold one, so the reader is fed it directly.)
    func testANameHoldingANulIsSkippedAndCounted() throws {
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(":memory:", &db, SQLITE_OPEN_READWRITE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(db) }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let sql = "SELECT 'nul' || char(0) || 'name' UNION ALL SELECT 'kept' UNION ALL SELECT NULL "
            + "UNION ALL SELECT char(0) UNION ALL SELECT 'caf\u{E9}'"
        XCTAssertEqual(sqlite3_prepare_v2(db, sql, -1, &stmt, nil), SQLITE_OK)
        let read = try XCTUnwrap(MailDisk.names(stmt))
        XCTAssertEqual(read.skipped, 2)
        XCTAssertEqual(read.names, [Array("kept".utf8), Array("caf\u{E9}".utf8)])

        // the count reaches the report, with the schema only
        let report = MailDiskReport(state: .ready, layout: "envelope-v1", tables: [], openMs: 1, countMs: 0,
                                    skippedNames: 2)
        XCTAssertEqual(try object(report.json())["skipped_names"] as? Int, 2)
        let plain = MailDiskReport(state: .ready, layout: "envelope-v1", tables: nil, openMs: 1, countMs: 0,
                                   skippedNames: 2)
        XCTAssertNil(try object(plain.json())["skipped_names"], "only with the schema")
    }

    // ── an immutable read and Mail starting (int-bc6pqk#ac4) ──

    /// A WAL fixture whose -wal and -shm are gone, as Mail leaves it closed.
    private func closedWalFixture(rename: (table: String, from: String, to: String)? = nil) throws {
        try makeFixture(journal: "WAL", rename: rename)
        for side in ["-wal", "-shm"] {
            try? FileManager.default.removeItem(at: dataDir().appendingPathComponent("Envelope Index" + side))
        }
    }

    /// int-bc6pqk#ac4: Mail starting while the immutable read runs voids it:
    /// the probe reads again through the plain read-only open, and with no
    /// -shm that open cannot read, so the answer is `unknown_schema`, never
    /// a layout seen through the immutable read.
    func testAnImmutableReadIsDiscardedWhenMailStartedDuringIt() throws {
        try closedWalFixture()
        var looks = 0
        let report = MailDisk.probe(home: home.path, schema: true, mailRunning: { looks += 1; return looks > 1 })
        XCTAssertEqual(report.state, .unknownSchema)
        XCTAssertNil(report.layout)
        XCTAssertGreaterThanOrEqual(looks, 2, "Mail looked at again after the read")
        XCTAssertEqual(try listing(), ["Envelope Index"], "nothing created")

        // Mail closed throughout: the immutable read stands
        XCTAssertEqual(probe(schema: false, mailRunning: false).state, .ready)
    }

    /// int-bc6pqk#ac4: an immutable read that finds no known layout is tried
    /// once more through the plain open after Mail is looked at again; with
    /// Mail still closed that open cannot read, and the immutable read's
    /// shape stands, so the person still gets the tables to share.
    func testAnUnknownLayoutThroughTheImmutableReadIsCheckedAgain() throws {
        try closedWalFixture(rename: (table: "mailboxes", from: "url", to: "url_string"))
        var looks = 0
        let report = MailDisk.probe(home: home.path, schema: true, mailRunning: { looks += 1; return false })
        XCTAssertEqual(report.state, .unknownSchema)
        XCTAssertEqual(looks, 2, "once before the immutable open, once after its read")
        XCTAssertEqual(report.tables?.first { $0.name == "mailboxes" }?.columns, ["ROWID", "url_string", "unread_count"])
        XCTAssertEqual(try listing(), ["Envelope Index"], "nothing created")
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

    /// int-bc6pqk#ac3: the pass writes `mail_disk_at_ms`, when its probe
    /// answered, with the token; every later write and a bulk job keep the
    /// pair as it is; a file whose token has no stamp (an older worker) is
    /// copied without one; a stamp that is not a whole non-negative number,
    /// or one beside a token outside the four, is dropped.
    func testTheTokenCarriesItsStampAndTheStampIsKeptWithIt() throws {
        MailDiskLog.shared.begin(probe: { self.report(.ready) }, nowMs: { 1_790_000_000_123 })
        MailCrawler.writeState(jobID: "crawl-1", state: "running", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk_at_ms"] as? Int64, 1_790_000_000_123)
        MailCrawler.writeState(jobID: "crawl-1", state: "done", processed: 1, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "ready")
        XCTAssertEqual(try state()["mail_disk_at_ms"] as? Int64, 1_790_000_000_123)

        MailDiskLog.shared.reset()
        MailCrawler.writeState(jobID: "bulk-1", state: "done", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk_at_ms"] as? Int64, 1_790_000_000_123, "a bulk job keeps it")

        // a filtered crawl copies the file's pair, not its own
        MailDiskLog.shared.begin(probe: { self.report(.noAccess) }, nowMs: { 1_790_000_999_000 })
        CrawlState.shared.setMailboxFiltered(true)
        MailCrawler.writeState(jobID: "crawl-2", state: "running", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "ready")
        XCTAssertEqual(try state()["mail_disk_at_ms"] as? Int64, 1_790_000_000_123)
        CrawlState.shared.setMailboxFiltered(false)
        MailDiskLog.shared.reset()

        try seed(["job_id": "crawl-0", "state": "done", "mail_disk": "no_access"])
        MailCrawler.writeState(jobID: "bulk-2", state: "done", processed: 0, found: 0, window: nil)
        XCTAssertEqual(try state()["mail_disk"] as? String, "no_access")
        XCTAssertNil(try state()["mail_disk_at_ms"], "no stamp is made up")

        for bad: Any in ["1790000000123", -5, 1.5, true] {
            try seed(["job_id": "crawl-0", "state": "done", "mail_disk": "no_access", "mail_disk_at_ms": bad])
            MailCrawler.writeState(jobID: "bulk-3", state: "done", processed: 0, found: 0, window: nil)
            XCTAssertEqual(try state()["mail_disk"] as? String, "no_access", "\(bad)")
            XCTAssertNil(try state()["mail_disk_at_ms"], "\(bad)")
        }
        try seed(["job_id": "crawl-0", "state": "done", "mail_disk": "maybe", "mail_disk_at_ms": 5])
        MailCrawler.writeState(jobID: "bulk-4", state: "done", processed: 0, found: 0, window: nil)
        XCTAssertNil(try state()["mail_disk"])
        XCTAssertNil(try state()["mail_disk_at_ms"])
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
