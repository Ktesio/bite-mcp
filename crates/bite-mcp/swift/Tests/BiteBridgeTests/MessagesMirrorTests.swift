import XCTest
import SQLite3
@testable import BiteCrawlCore

/// int-zaz9hs: the Messages mirror, run by the real reader over a fixture
/// chat.db built in a temporary HOME (never the real Messages store), a
/// scratch staging folder and a scratch state file.
final class MessagesMirrorTests: XCTestCase {
    private var scratch: URL!
    private var staging: URL!
    private var home: URL!
    private var savedHome: String?

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-messages-\(UUID().uuidString)", isDirectory: true)
        staging = scratch.appendingPathComponent("batches", isDirectory: true)
        home = scratch.appendingPathComponent("home", isDirectory: true)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = scratch.appendingPathComponent("crawl-state.json")
        MirrorLog.shared.reset()
        // the reader finds chat.db through HOME only: this one
        savedHome = ProcessInfo.processInfo.environment["HOME"]
        setenv("HOME", home.path, 1)
    }

    override func tearDownWithError() throws {
        if let savedHome { setenv("HOME", savedHome, 1) } else { unsetenv("HOME") }
        MailCrawler.statePathOverride = nil
        MirrorLog.shared.reset()
        // a chmod 000 left by a test would stop the removal
        _ = try? FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: messagesDir.path)
        _ = try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: dbURL.path)
        try? FileManager.default.removeItem(at: scratch)
    }

    private var messagesDir: URL { home.appendingPathComponent("Library/Messages", isDirectory: true) }
    private var dbURL: URL { messagesDir.appendingPathComponent("chat.db") }

    // ── the fixture ──

    private static let day: Int64 = 86_400_000
    private static let t0: Int64 = 1_733_000_000_000

    /// Apple nanoseconds for a Unix ms.
    private static func ns(_ ms: Int64) -> Int64 { (ms - 978_307_200_000) * 1_000_000 }

    /// An attributedBody blob as Messages writes one: a typedstream
    /// NSAttributedString whose NSString holds `text`.
    static func attributedBody(_ text: String) -> Data {
        var bytes: [UInt8] = [0x04, 0x0B] + Array("streamtyped".utf8) + [0x81, 0xE8, 0x03, 0x84, 0x01, 0x40, 0x84, 0x84, 0x84, 0x12]
        bytes += Array("NSAttributedString".utf8) + [0x00, 0x84, 0x84, 0x08] + Array("NSObject".utf8)
        bytes += [0x00, 0x85, 0x92, 0x84, 0x84, 0x84, 0x08] + Array("NSString".utf8) + [0x01, 0x94, 0x84, 0x01, 0x2B]
        let utf8 = Array(text.utf8)
        if utf8.count < 0x80 {
            bytes.append(UInt8(utf8.count))
        } else {
            bytes += [0x81, UInt8(utf8.count & 0xFF), UInt8((utf8.count >> 8) & 0xFF)]
        }
        bytes += utf8
        bytes += [0x86, 0x84, 0x02, 0x69, 0x49, 0x01, 0x07, 0x92, 0x84, 0x84, 0x84, 0x0C]
        bytes += Array("NSDictionary".utf8) + [0x00, 0x86]
        return Data(bytes)
    }

    struct Row {
        var rowID: Int64
        var guid: String?
        var text: String?
        var body: Data?
        var handle: Int64
        var date: Int64
        var fromMe: Bool
        var service: String
        var chat: Int64?
    }

    /// The fixture's messages: two in a named group, one recovered from its
    /// attributedBody, one with no text at all (skipped), one dated in
    /// seconds as older macOS wrote it, and one attachment alone.
    private func fixtureRows() -> [Row] {
        [
            Row(rowID: 1, guid: "G-1", text: "Dinner at 7?", body: nil, handle: 1,
                date: Self.ns(Self.t0 - 3 * Self.day), fromMe: false, service: "iMessage", chat: 1),
            Row(rowID: 2, guid: "G-2", text: "On my way", body: nil, handle: 0,
                date: Self.ns(Self.t0 - 2 * Self.day), fromMe: true, service: "iMessage", chat: 1),
            Row(rowID: 3, guid: "G-3", text: nil, body: Self.attributedBody("Recovered hello"), handle: 2,
                date: Self.ns(Self.t0 - 1 * Self.day), fromMe: false, service: "SMS", chat: 2),
            Row(rowID: 4, guid: "G-4", text: nil, body: nil, handle: 2,
                date: Self.ns(Self.t0 - 1 * Self.day + 1_000), fromMe: false, service: "SMS", chat: 2),
            Row(rowID: 5, guid: "G-5", text: "old style", body: nil, handle: 1,
                date: (Self.t0 - 10 * Self.day - 978_307_200_000) / 1000, fromMe: false, service: "iMessage", chat: 1),
            Row(rowID: 6, guid: "G-6", text: "\u{FFFC}", body: nil, handle: 1,
                date: Self.ns(Self.t0 - 4 * Self.day), fromMe: false, service: "iMessage", chat: 1),
        ]
    }

    private func exec(_ db: OpaquePointer?, _ sql: String, file: StaticString = #filePath, line: UInt = #line) {
        var err: UnsafeMutablePointer<CChar>?
        let rc = sqlite3_exec(db, sql, nil, nil, &err)
        XCTAssertEqual(rc, SQLITE_OK, err.map { String(cString: $0) } ?? sql, file: file, line: line)
        sqlite3_free(err)
    }

    /// A chat.db with the columns of Apple's schema the reader uses.
    private func makeFixture(_ rows: [Row]) throws {
        try FileManager.default.createDirectory(at: messagesDir, withIntermediateDirectories: true)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(db) }
        exec(db, """
            CREATE TABLE handle (ROWID INTEGER PRIMARY KEY AUTOINCREMENT UNIQUE, id TEXT NOT NULL, service TEXT);
            CREATE TABLE chat (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, guid TEXT UNIQUE NOT NULL,
                               chat_identifier TEXT, service_name TEXT, display_name TEXT);
            CREATE TABLE message (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, guid TEXT UNIQUE NOT NULL, text TEXT,
                                  handle_id INTEGER DEFAULT 0, service TEXT, date INTEGER, is_from_me INTEGER DEFAULT 0,
                                  attributedBody BLOB);
            CREATE TABLE chat_message_join (chat_id INTEGER REFERENCES chat (ROWID) ON DELETE CASCADE,
                                            message_id INTEGER REFERENCES message (ROWID) ON DELETE CASCADE,
                                            message_date INTEGER DEFAULT 0, PRIMARY KEY (chat_id, message_id));
            CREATE INDEX message_idx_date ON message(date);
            INSERT INTO handle (ROWID, id, service) VALUES (1, '+15551234567', 'iMessage'), (2, 'friend@example.com', 'SMS');
            INSERT INTO chat (ROWID, guid, chat_identifier, service_name, display_name)
                VALUES (1, 'iMessage;+;chat100', 'chat100', 'iMessage', 'Family'),
                       (2, 'SMS;-;friend@example.com', 'friend@example.com', 'SMS', '');
            """)
        // one transaction: a long history is written at once
        exec(db, "BEGIN")
        try insert(rows, into: db)
        exec(db, "COMMIT")
    }

    private func insert(_ rows: [Row], into db: OpaquePointer?) throws {
        var stmt: OpaquePointer?
        XCTAssertEqual(sqlite3_prepare_v2(db, """
            INSERT INTO message (ROWID, guid, text, attributedBody, handle_id, date, is_from_me, service)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            """, -1, &stmt, nil), SQLITE_OK)
        defer { sqlite3_finalize(stmt) }
        let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
        for row in rows {
            sqlite3_reset(stmt)
            sqlite3_bind_int64(stmt, 1, row.rowID)
            if let guid = row.guid { sqlite3_bind_text(stmt, 2, guid, -1, transient) } else { sqlite3_bind_text(stmt, 2, "", -1, transient) }
            if let text = row.text { sqlite3_bind_text(stmt, 3, text, -1, transient) } else { sqlite3_bind_null(stmt, 3) }
            if let body = row.body {
                _ = body.withUnsafeBytes { sqlite3_bind_blob(stmt, 4, $0.baseAddress, Int32(body.count), transient) }
            } else {
                sqlite3_bind_null(stmt, 4)
            }
            sqlite3_bind_int64(stmt, 5, row.handle)
            sqlite3_bind_int64(stmt, 6, row.date)
            sqlite3_bind_int64(stmt, 7, row.fromMe ? 1 : 0)
            sqlite3_bind_text(stmt, 8, row.service, -1, transient)
            XCTAssertEqual(sqlite3_step(stmt), SQLITE_DONE)
            if let chat = row.chat {
                exec(db, "INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (\(chat), \(row.rowID), \(row.date))")
            }
        }
    }

    /// Add rows to the fixture after it was made.
    private func append(_ rows: [Row]) throws {
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL.path, &db, SQLITE_OPEN_READWRITE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(db) }
        try insert(rows, into: db)
    }

    // ── helpers ──

    private func progress(_ state: String, _ processed: Int, _ found: Int) {
        MailCrawler.writeState(jobID: "crawl-1", state: state, processed: processed, found: found, window: nil)
    }

    /// The mirror as the worker runs it: the watermark is the one the log
    /// holds (the default argument).
    private func runMessages(_ source: MessagesSource, staging: URL? = nil) -> Bool {
        Mirrors.messages(staging: staging ?? self.staging, jobID: "crawl-1", seq: SeqCounter(),
                         progress: progress, source: source)
    }

    private func staged() throws -> [[String: Any]] {
        let files = try FileManager.default.contentsOfDirectory(at: staging, includingPropertiesForKeys: nil)
            .filter { $0.pathExtension == "jsonl" }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
        return try files.flatMap { file -> [[String: Any]] in
            try String(contentsOf: file, encoding: .utf8).split(separator: "\n").map {
                try XCTUnwrap(try JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any])
            }
        }
    }

    private func entry(_ source: MirrorSource) throws -> [String: Any] {
        let data = try Data(contentsOf: MailCrawler.statePath())
        let state = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        let mirrors = try XCTUnwrap(state["mirrors"] as? [String: Any])
        return try XCTUnwrap(mirrors[source.rawValue] as? [String: Any])
    }

    /// The ROWIDs a reader was handed by SQLite, in order.
    final class Reads { var rowIDs: [Int64] = [] }

    /// The reader, its path checked to be the fixture's under the temporary
    /// HOME before anything reads through it.
    private func reader(counting reads: Reads? = nil) throws -> ChatDatabase {
        let db = ChatDatabase()
        XCTAssertEqual(db.path, dbURL.path)
        XCTAssertTrue(db.path.hasPrefix(scratch.path), "the reader must never reach the real store")
        if let reads { db.onRowRead = { rowID, _ in reads.rowIDs.append(rowID) } }
        return db
    }

    // ── staging (int-zaz9hs#ac2) ──

    /// int-zaz9hs#ac2: the real reader over a fixture chat.db in a
    /// temporary HOME stages one app-`messages` record per message, with the
    /// chat, the sender, the date and the text (one recovered from its
    /// attributedBody), and the real Messages store is never read.
    func testAFixtureChatDbStagesOneRecordPerMessage() throws {
        try makeFixture(fixtureRows())
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        let db = try reader()
        XCTAssertTrue(runMessages(db))

        let records = try staged()
        XCTAssertEqual(records.count, 4, "no text and attachment alone are skipped")
        XCTAssertEqual(db.rowsRead, 6)
        XCTAssertEqual(db.skipped, 2)
        XCTAssertEqual(Set(records.compactMap { $0["app"] as? String }), ["messages"])
        // date order: the seconds-dated one first
        XCTAssertEqual(records.compactMap { $0["id"] as? String }, ["G-5", "G-1", "G-2", "G-3"])
        let byID = Dictionary(uniqueKeysWithValues: records.map { ($0["id"] as? String ?? "", $0) })

        let first = try XCTUnwrap(byID["G-1"])
        XCTAssertEqual(first["container"] as? String, "chat100")
        XCTAssertEqual(first["title"] as? String, "Family")
        XCTAssertEqual(first["participants"] as? String, "+15551234567")
        XCTAssertEqual(first["content"] as? String, "Dinner at 7?")
        XCTAssertEqual(first["start_ms"] as? Int64, Self.t0 - 3 * Self.day)
        XCTAssertEqual(first["updated_ms"] as? Int64, Self.t0 - 3 * Self.day)
        let props = try XCTUnwrap(try JSONSerialization.jsonObject(
            with: Data(try XCTUnwrap(first["props"] as? String).utf8)) as? [String: Any])
        XCTAssertEqual(props["is_from_me"] as? Bool, false)
        XCTAssertEqual(props["service"] as? String, "iMessage")

        let mine = try XCTUnwrap(byID["G-2"])
        XCTAssertEqual(mine["participants"] as? String, "me")
        XCTAssertTrue((mine["props"] as? String ?? "").contains("\"is_from_me\":true"))

        let recovered = try XCTUnwrap(byID["G-3"])
        XCTAssertEqual(recovered["content"] as? String, "Recovered hello")
        XCTAssertEqual(recovered["container"] as? String, "friend@example.com")
        XCTAssertEqual(recovered["title"] as? String, "friend@example.com", "no display name: the identifier")
        XCTAssertEqual(recovered["participants"] as? String, "friend@example.com")

        let old = try XCTUnwrap(byID["G-5"])
        XCTAssertEqual(old["start_ms"] as? Int64, Self.t0 - 10 * Self.day, "a date in seconds converts too")

        let entry = try entry(.messages)
        XCTAssertEqual(entry["synced"] as? Bool, true)
        XCTAssertEqual(entry["rows"] as? Int, 4)
        XCTAssertEqual(entry["watermark_ms"] as? Int64, Self.t0)
    }

    /// The path comes from HOME, and from nothing else.
    func testThePathIsUnderHome() throws {
        XCTAssertEqual(ChatDatabase.path(environment: ["HOME": "/tmp/h"]), "/tmp/h/Library/Messages/chat.db")
        XCTAssertEqual(ChatDatabase().path, dbURL.path)
        XCTAssertTrue(ChatDatabase().path.hasPrefix(scratch.path))
    }

    func testTheAppleEpochConversion() {
        let table: [(apple: Int64, unixMs: Int64)] = [
            (0, 978_307_200_000),
            // seconds, as macOS before High Sierra stored them
            (1, 978_307_201_000),
            (754_692_800, 1_733_000_000_000),
            (99_999_999_999, (99_999_999_999 + 978_307_200) * 1000),
            // nanoseconds
            (754_692_800_000_000_000, 1_733_000_000_000),
            (754_692_800_123_456_789, 1_733_000_000_123),
            (100_000_000_000, 978_307_300_000),
        ]
        for (apple, ms) in table {
            XCTAssertEqual(AppleDate.unixMs(fromApple: apple), ms, "\(apple)")
        }
        XCTAssertEqual(AppleDate.appleNanoseconds(fromUnixMs: 1_733_000_000_000), 754_692_800_000_000_000)
        XCTAssertEqual(AppleDate.appleNanoseconds(fromUnixMs: 978_307_200_000), 0)
        XCTAssertEqual(AppleDate.appleSeconds(fromUnixMs: 1_733_000_000_999), 754_692_800)
        XCTAssertEqual(AppleDate.appleSeconds(fromUnixMs: 978_307_199_500), -1, "rounded down")
        XCTAssertEqual(AppleDate.appleNanoseconds(fromUnixMs: .max), .max, "clamped, not trapped")
        // round trip
        for ms: Int64 in [978_307_200_000, 1_600_000_000_000, 1_733_000_000_123] {
            XCTAssertEqual(AppleDate.unixMs(fromApple: AppleDate.appleNanoseconds(fromUnixMs: ms)), ms)
        }
    }

    func testTheAttributedBodyScan() {
        XCTAssertEqual(AttributedBody.text(from: Self.attributedBody("hi")), "hi")
        XCTAssertEqual(AttributedBody.text(from: Self.attributedBody("caf\u{E9} \u{1F600}")), "caf\u{E9} \u{1F600}")
        let long = String(repeating: "long words ", count: 40)
        XCTAssertEqual(AttributedBody.text(from: Self.attributedBody(long)), long, "a 16-bit length")
        XCTAssertNil(AttributedBody.text(from: Data()))
        XCTAssertNil(AttributedBody.text(from: Data("no marker here".utf8)))
        // a length running past the end
        var cut = [UInt8](Self.attributedBody("truncated text"))
        cut = Array(cut.prefix(cut.count - 30))
        XCTAssertNil(AttributedBody.text(from: Data(cut)))
    }

    // ── reasons (int-zaz9hs#ac3) ──

    /// int-zaz9hs#ac3: no chat.db where HOME says is `read_failed`, and the
    /// crawl goes on: the mirror before it keeps what it did.
    func testAMissingDatabaseIsReadFailed() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(Mirrors.run(.notes, deadline: 5, progress: progress, body: { .synced(rows: 2) }))
        XCTAssertFalse(FileManager.default.fileExists(atPath: dbURL.path))
        XCTAssertTrue(runMessages(try reader()), "a missing store does not fail the crawl")
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "read_failed")
        XCTAssertEqual(try entry(.messages)["synced"] as? Bool, false)
        XCTAssertEqual(try entry(.notes)["rows"] as? Int, 2)
        XCTAssertEqual(try staged().count, 0)
        XCTAssertThrowsError(try ChatDatabase().messages(afterMs: nil)) {
            XCTAssertEqual($0 as? MessagesReadError, .missing)
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: dbURL.path), "nothing was created")
    }

    /// int-zaz9hs#ac3: a chat.db that exists but cannot be opened (the file
    /// at mode 000, or its folder closed to this process, as without Full
    /// Disk Access) is `full_disk_access`, nothing is staged, and the crawl
    /// is not failed.
    func testAnUnreadableDatabaseIsFullDiskAccess() throws {
        if getuid() == 0 { throw XCTSkip("root reads a file at mode 000") }
        try makeFixture(fixtureRows())
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)

        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: dbURL.path)
        XCTAssertThrowsError(try ChatDatabase().messages(afterMs: nil)) {
            XCTAssertEqual($0 as? MessagesReadError, .fullDiskAccess)
        }
        XCTAssertFalse(ChatDatabase().isReadable())
        XCTAssertTrue(runMessages(try reader()), "no access is the mirror's reason, not a failed crawl")
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "full_disk_access")
        XCTAssertEqual(try staged().count, 0)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: dbURL.path)

        // the folder closed: the file cannot even be looked at
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: messagesDir.path)
        XCTAssertThrowsError(try ChatDatabase().messages(afterMs: nil)) {
            XCTAssertEqual($0 as? MessagesReadError, .fullDiskAccess)
        }
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: messagesDir.path)

        XCTAssertTrue(ChatDatabase().isReadable())
        let data = try Data(contentsOf: MailCrawler.statePath())
        let state = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(state["failures"] as? Int, 0)
    }

    /// A file that is not a database, or one without Apple's tables, is a
    /// read that failed.
    func testAnotherSqliteErrorIsReadFailed() throws {
        try FileManager.default.createDirectory(at: messagesDir, withIntermediateDirectories: true)
        try Data("not a database at all, just some bytes that are long enough".utf8).write(to: dbURL)
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "read_failed")

        try FileManager.default.removeItem(at: dbURL)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        exec(db, "CREATE TABLE other (x INTEGER)")
        sqlite3_close_v2(db)
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "read_failed")
    }

    func testABatchThatCannotBeWrittenFailsTheJob() throws {
        try makeFixture(fixtureRows())
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        let missing = scratch.appendingPathComponent("no-such-dir", isDirectory: true)
        XCTAssertFalse(runMessages(try reader(), staging: missing))
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "write_failed")
    }

    // ── read-only ──

    /// dec-bmva90: the reader opens chat.db read-only: its bytes and its
    /// modification time are the same after a run, and no -wal, -shm or
    /// -journal file appears beside it.
    func testTheReaderNeverWritesTheDatabase() throws {
        try makeFixture(fixtureRows())
        let before = try Data(contentsOf: dbURL)
        let mtime = try XCTUnwrap(try FileManager.default.attributesOfItem(atPath: dbURL.path)[.modificationDate] as? Date)
        let listing = try FileManager.default.contentsOfDirectory(atPath: messagesDir.path)
        XCTAssertEqual(listing, ["chat.db"])

        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertTrue(ChatDatabase().isReadable())
        _ = try ChatDatabase().messages(afterMs: Self.t0 - 2 * Self.day - 1)

        XCTAssertEqual(try Data(contentsOf: dbURL), before)
        XCTAssertEqual(try FileManager.default.attributesOfItem(atPath: dbURL.path)[.modificationDate] as? Date, mtime)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: messagesDir.path), ["chat.db"],
                       "no -wal, -shm or -journal")
    }

    /// The reader hands its rows over in pages, in date order, and every
    /// row of a history longer than a page comes through once.
    func testALongHistoryComesInPages() throws {
        let count = ChatDatabase.pageSize + 7
        let rows = (0..<count).map { i in
            Row(rowID: Int64(i + 1), guid: "P-\(i)", text: "message \(i)", body: nil, handle: 1,
                // threes share a date, so the page boundary splits a tie
                date: Self.ns(Self.t0 - Self.day + Int64(i / 3) * 1000), fromMe: false, service: "iMessage", chat: 1)
        }
        try makeFixture(rows)
        var pages: [Int] = []
        var guids: [String] = []
        try ChatDatabase().forEachPage(afterMs: nil) { page in
            pages.append(page.count)
            guids += page.map(\.guid)
        }
        XCTAssertEqual(pages, [ChatDatabase.pageSize, 7])
        XCTAssertEqual(guids, rows.map { $0.guid! })
    }

    // ── the watermark (int-zaz9hs#ac5, dec-agt5y6) ──

    /// int-zaz9hs#ac5: after a synced pass, the next one reads only messages
    /// dated after the watermark (less five minutes): the reader's row count
    /// sees none of the older fixture rows and exactly the newer one.
    func testALaterPassReadsOnlyMessagesAfterTheWatermark() throws {
        try makeFixture(fixtureRows())
        let pass1 = Self.t0
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: pass1)
        let firstReads = Reads()
        XCTAssertTrue(runMessages(try reader(counting: firstReads)))
        XCTAssertEqual(firstReads.rowIDs.count, 6, "the first pass reads everything")
        XCTAssertEqual(try entry(.messages)["watermark_ms"] as? Int64, pass1)

        // a message that arrived after the pass began
        try append([
            Row(rowID: 7, guid: "G-7", text: "new one", body: nil, handle: 1,
                date: Self.ns(pass1 + 60_000), fromMe: false, service: "iMessage", chat: 1),
        ])

        // a new worker process: the watermark comes from the state file
        MirrorLog.shared.reset()
        let pass2 = pass1 + Self.day
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: pass2)
        try FileManager.default.removeItem(at: staging)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        let reads = Reads()
        XCTAssertTrue(runMessages(try reader(counting: reads)))

        XCTAssertEqual(reads.rowIDs, [7], "no row dated before the watermark is read")
        XCTAssertEqual(try staged().compactMap { $0["id"] as? String }, ["G-7"])
        let entry = try entry(.messages)
        XCTAssertEqual(entry["rows"] as? Int, 1, "rows is what this pass staged")
        XCTAssertEqual(entry["watermark_ms"] as? Int64, pass2)
    }

    /// The overlap: a message dated within five minutes before the
    /// watermark is read again, one older is not, in both date units.
    func testTheCutoffIsTheWatermarkLessFiveMinutes() throws {
        let mark = Self.t0
        try makeFixture([
            Row(rowID: 1, guid: "in-ns", text: "a", body: nil, handle: 1,
                date: Self.ns(mark - NotesDelta.overlapMs + 1), fromMe: false, service: "iMessage", chat: 1),
            Row(rowID: 2, guid: "out-ns", text: "b", body: nil, handle: 1,
                date: Self.ns(mark - NotesDelta.overlapMs - 1), fromMe: false, service: "iMessage", chat: 1),
            Row(rowID: 3, guid: "in-s", text: "c", body: nil, handle: 1,
                date: (mark - NotesDelta.overlapMs + 1_000 - 978_307_200_000) / 1000, fromMe: false, service: "SMS", chat: 1),
            Row(rowID: 4, guid: "out-s", text: "d", body: nil, handle: 1,
                date: (mark - NotesDelta.overlapMs - 1_000 - 978_307_200_000) / 1000, fromMe: false, service: "SMS", chat: 1),
        ])
        let got = try ChatDatabase().messages(afterMs: NotesDelta.cutoff(watermarkMs: mark)).map(\.guid)
        XCTAssertEqual(Set(got), ["in-ns", "in-s"])
    }

    /// dec-agt5y6: a pass in which Messages did not sync keeps the older
    /// watermark, and the next pass reads from it.
    func testTheWatermarkSurvivesAPassThatDidNotSync() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        MirrorLog.shared.set(.messages, atMs: 1_500, outcome: .synced(rows: 3))
        progress("done", 0, 0)

        MirrorLog.shared.begin(jobID: "crawl-2", atMs: 2_000)
        progress("running", 0, 0)
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "pending")
        XCTAssertEqual(try entry(.messages)["watermark_ms"] as? Int64, 1_000)
        // no chat.db: read_failed, and the watermark stays
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "read_failed")
        XCTAssertEqual(try entry(.messages)["watermark_ms"] as? Int64, 1_000)
        MirrorLog.shared.set(.messages, atMs: 2_500, outcome: .fullDiskAccess)
        progress("running", 0, 0)
        XCTAssertEqual(try entry(.messages)["watermark_ms"] as? Int64, 1_000)

        // a new process reads it back
        MirrorLog.shared.reset()
        XCTAssertEqual(MirrorLog.shared.watermark(for: .messages), 1_000)
    }

    /// The Messages entry has the five keys of every mirror entry.
    func testTheMessagesEntryHasTheShapeOfEveryEntry() throws {
        let keys: Set<String> = ["synced", "reason", "at_ms", "rows", "watermark_ms"]
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        progress("running", 0, 0)
        XCTAssertEqual(Set(try entry(.messages).keys), keys)
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "pending")
        try makeFixture(fixtureRows())
        XCTAssertTrue(runMessages(try reader()))
        let synced = try entry(.messages)
        XCTAssertEqual(Set(synced.keys), keys)
        XCTAssertTrue(synced["reason"] is NSNull)
        XCTAssertNotNil(synced["at_ms"] as? Int64)
        let refused = MirrorLog.entry(atMs: 9, outcome: .fullDiskAccess)
        XCTAssertEqual(Set(refused.keys), keys)
        XCTAssertEqual(refused["reason"] as? String, "full_disk_access")
    }

    /// A long message is cut, and the record's content is the text alone.
    func testALongMessageIsCut() {
        let item = MessageItem(guid: "g", chatIdentifier: nil, chatDisplayName: nil, sender: nil, isFromMe: false,
                               service: nil, text: String(repeating: "x", count: 30_000), dateMs: 1)
        let record = Mirrors.messageRecord(item)
        XCTAssertEqual(record.content?.count, Mirrors.messageMaxCharacters)
        XCTAssertNil(record.participants)
        XCTAssertNil(record.title)
        XCTAssertEqual(record.props, "{\"is_from_me\":false,\"service\":null}")
    }

    // ── tripwires (dec-b3hffa, dec-bmva90) ──

    /// The Messages mirror has no ask path and starts no other program: no
    /// permission call of any kind, no child process, no sqlite3 binary, and
    /// SQLite is only ever opened read-only.
    func testTheMessagesMirrorAsksNothingAndRunsNoOtherProgram() throws {
        let path = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/BiteCrawlCore/MessagesMirror.swift")
        let text = try String(contentsOf: path, encoding: .utf8)
        // code only: a comment may say what the code never does
        let code = text.split(separator: "\n", omittingEmptySubsequences: false).map { line -> String in
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("//") { return "" }
            if let r = line.range(of: " // ") { return String(line[..<r.lowerBound]) }
            return String(line)
        }.joined(separator: "\n")
        for banned in ["askUserIfNeeded", "AskingUser", "askForAccess", "AEDeterminePermissionToAutomateTarget",
                       "determinePermission(", "requestAccess", "requestFullAccess", "Process(", "NSTask",
                       "posix_spawn", "popen", "system(", "execv", "/usr/bin/sqlite3", "NSWorkspace", "openURL",
                       "SQLITE_OPEN_READWRITE", "SQLITE_OPEN_CREATE", "INSERT ", "UPDATE ", "DELETE ", "PRAGMA"] {
            XCTAssertFalse(code.contains(banned), banned)
        }
        let asking = try NSRegularExpression(pattern: "request\\w*Access\\w*|[A-Za-z_]*(Ask|[Pp]rompt)[A-Za-z_]*\\s*\\(")
        XCTAssertEqual(asking.numberOfMatches(in: code, range: NSRange(code.startIndex..., in: code)), 0)
        XCTAssertEqual(code.components(separatedBy: "sqlite3_open_v2(").count - 1, 1, "one open")
        XCTAssertTrue(code.contains("sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil)"))
        XCTAssertTrue(code.contains("sqlite3_busy_timeout("))
    }
}
