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
        /// nil is a NULL handle_id
        var handle: Int64?
        /// nil is a NULL date
        var date: Int64?
        var fromMe: Bool
        var service: String
        var chat: Int64?
        /// more chats the message also sits in
        var alsoIn: [Int64] = []
        var associatedType: Int64 = 0
        var itemType: Int64 = 0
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

    /// A chat.db with the columns of Apple's schema the reader uses, in WAL
    /// mode as the real one is (its -wal and -shm stay beside it after
    /// this writer closes, as macOS's SQLite keeps them).
    private func makeFixture(_ rows: [Row]) throws {
        try FileManager.default.createDirectory(at: messagesDir, withIntermediateDirectories: true)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(db) }
        exec(db, "PRAGMA journal_mode=WAL")
        exec(db, """
            CREATE TABLE handle (ROWID INTEGER PRIMARY KEY AUTOINCREMENT UNIQUE, id TEXT NOT NULL, service TEXT);
            CREATE TABLE chat (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, guid TEXT UNIQUE NOT NULL,
                               chat_identifier TEXT, service_name TEXT, display_name TEXT);
            CREATE TABLE message (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, guid TEXT UNIQUE NOT NULL, text TEXT,
                                  handle_id INTEGER DEFAULT 0, service TEXT, date INTEGER, is_from_me INTEGER DEFAULT 0,
                                  attributedBody BLOB, associated_message_type INTEGER DEFAULT 0,
                                  item_type INTEGER DEFAULT 0);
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
            INSERT INTO message (ROWID, guid, text, attributedBody, handle_id, date, is_from_me, service,
                                 associated_message_type, item_type)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
            if let handle = row.handle { sqlite3_bind_int64(stmt, 5, handle) } else { sqlite3_bind_null(stmt, 5) }
            if let date = row.date { sqlite3_bind_int64(stmt, 6, date) } else { sqlite3_bind_null(stmt, 6) }
            sqlite3_bind_int64(stmt, 7, row.fromMe ? 1 : 0)
            sqlite3_bind_text(stmt, 8, row.service, -1, transient)
            sqlite3_bind_int64(stmt, 9, row.associatedType)
            sqlite3_bind_int64(stmt, 10, row.itemType)
            XCTAssertEqual(sqlite3_step(stmt), SQLITE_DONE)
            // the higher chat first: the reader must pick the lowest itself
            for chat in ([row.chat].compactMap { $0 } + row.alsoIn).sorted(by: >) {
                exec(db, "INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (\(chat), \(row.rowID), \(row.date ?? 0))")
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
        // ROWID order, whatever the dates
        XCTAssertEqual(records.compactMap { $0["id"] as? String }, ["G-1", "G-2", "G-3", "G-5"])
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
        XCTAssertEqual(entry["cursor"] as? Int64, 6, "the highest ROWID read, skipped rows included")
    }

    /// M8 (dec-kkhr7f): a message in two chats takes the lowest chat id; a
    /// message received in a group with no handle (0 or NULL) has no
    /// sender and is still staged; a NULL date is staged with no date.
    func testChatsHandlesAndDatesAtTheirEdges() throws {
        try makeFixture([
            Row(rowID: 1, guid: "two-chats", text: "in both", body: nil, handle: 1,
                date: Self.ns(Self.t0), fromMe: false, service: "iMessage", chat: 2, alsoIn: [1]),
            Row(rowID: 2, guid: "no-handle-0", text: "from someone", body: nil, handle: 0,
                date: Self.ns(Self.t0), fromMe: false, service: "iMessage", chat: 1),
            Row(rowID: 3, guid: "no-handle-null", text: "from someone else", body: nil, handle: nil,
                date: Self.ns(Self.t0), fromMe: false, service: "iMessage", chat: 1),
            Row(rowID: 4, guid: "no-date", text: "undated", body: nil, handle: 1,
                date: nil, fromMe: false, service: "iMessage", chat: 1),
        ])
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        let byID = Dictionary(uniqueKeysWithValues: try staged().map { ($0["id"] as? String ?? "", $0) })
        XCTAssertEqual(Set(byID.keys), ["two-chats", "no-handle-0", "no-handle-null", "no-date"])

        XCTAssertEqual(byID["two-chats"]?["container"] as? String, "chat100", "the lowest chat id")
        XCTAssertEqual(byID["two-chats"]?["title"] as? String, "Family")
        for id in ["no-handle-0", "no-handle-null"] {
            let record = try XCTUnwrap(byID[id])
            XCTAssertNil(record["participants"] as? String, id)
            XCTAssertEqual(record["container"] as? String, "chat100", id)
            XCTAssertTrue((record["props"] as? String ?? "").contains("\"is_from_me\":false"), id)
        }
        let undated = try XCTUnwrap(byID["no-date"])
        XCTAssertNil(undated["start_ms"] as? Int64, "a NULL date is no date, not 2001-01-01")
        XCTAssertNil(undated["updated_ms"] as? Int64)
        XCTAssertEqual(try entry(.messages)["rows"] as? Int, 4)

        // with a cutoff, a NULL date reads as 0: never after it
        let dated = try ChatDatabase().messages(afterMs: Self.t0 - Self.day).map(\.guid)
        XCTAssertEqual(Set(dated), ["two-chats", "no-handle-0", "no-handle-null"])
    }

    /// M7: tapbacks and other reactions (`associated_message_type` 2000 to
    /// 3007) are not messages, nor a row of another item_type with no text.
    func testReactionsAndEventsAreNotMessages() throws {
        try makeFixture([
            Row(rowID: 1, guid: "real", text: "Dinner at 7?", body: nil, handle: 1,
                date: Self.ns(Self.t0), fromMe: false, service: "iMessage", chat: 1),
            Row(rowID: 2, guid: "liked", text: "Liked \u{201C}Dinner at 7?\u{201D}", body: nil, handle: 1,
                date: Self.ns(Self.t0 + 1), fromMe: false, service: "iMessage", chat: 1, associatedType: 2000),
            Row(rowID: 3, guid: "laughed", text: "Laughed at \u{201C}Dinner at 7?\u{201D}", body: nil, handle: 1,
                date: Self.ns(Self.t0 + 2), fromMe: true, service: "iMessage", chat: 1, associatedType: 2003),
            Row(rowID: 4, guid: "unliked", text: "Removed a like", body: nil, handle: 1,
                date: Self.ns(Self.t0 + 3), fromMe: false, service: "iMessage", chat: 1, associatedType: 3001),
            Row(rowID: 5, guid: "sticker", text: "\u{FFFC}", body: nil, handle: 1,
                date: Self.ns(Self.t0 + 4), fromMe: false, service: "iMessage", chat: 1, associatedType: 3007),
            Row(rowID: 6, guid: "joined", text: nil, body: Self.attributedBody("someone joined"), handle: 1,
                date: Self.ns(Self.t0 + 5), fromMe: false, service: "iMessage", chat: 1, itemType: 1),
            Row(rowID: 7, guid: "reply", text: "Yes!", body: nil, handle: 1,
                date: Self.ns(Self.t0 + 6), fromMe: false, service: "iMessage", chat: 1, associatedType: 0),
        ])
        let reads = Reads()
        let db = try reader(counting: reads)
        let got = try db.messages(afterMs: nil).map(\.guid)
        XCTAssertEqual(got, ["real", "reply"])
        XCTAssertEqual(reads.rowIDs, [1, 7], "left out by the query, not read and dropped")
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

    /// M1: a file that opens at the file level but is not a database, or
    /// one without Apple's tables, is a read that failed: the SQLite error
    /// is never read as a permission.
    func testAnotherSqliteErrorIsReadFailed() throws {
        try FileManager.default.createDirectory(at: messagesDir, withIntermediateDirectories: true)
        try Data(String(repeating: "not a database at all, just garbage bytes. ", count: 40).utf8).write(to: dbURL)
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertThrowsError(try ChatDatabase().messages(afterMs: nil)) { error in
            XCTAssertEqual(error as? MessagesReadError, .sqlite(SQLITE_NOTADB))
        }
        XCTAssertFalse(ChatDatabase().isReadable())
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

    private func listing() throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: messagesDir.path).sorted()
    }

    private func mtime() throws -> Date {
        try XCTUnwrap(try FileManager.default.attributesOfItem(atPath: dbURL.path)[.modificationDate] as? Date)
    }

    /// dec-bmva90, M2: the reader opens the WAL chat.db read-only: the main
    /// file's bytes and modification time are the same after a run, and no
    /// file appears beside it (the -wal and -shm macOS keeps are the only
    /// ones there, before and after).
    func testTheReaderNeverWritesTheDatabase() throws {
        try makeFixture(fixtureRows())
        let before = try Data(contentsOf: dbURL)
        let stamp = try mtime()
        let files = try listing()
        XCTAssertEqual(files, ["chat.db", "chat.db-shm", "chat.db-wal"], "a WAL fixture, as the real store")

        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertEqual(try entry(.messages)["rows"] as? Int, 4)
        XCTAssertTrue(ChatDatabase().isReadable())
        _ = try ChatDatabase().messages(afterMs: Self.t0 - 2 * Self.day - 1)

        XCTAssertEqual(try Data(contentsOf: dbURL), before)
        XCTAssertEqual(try mtime(), stamp)
        XCTAssertEqual(try listing(), files, "no -journal or other file")
    }

    /// M2: with Messages' own connection open (a writer holding the -wal
    /// and -shm, rows still only in the -wal), the reader sees every row,
    /// writes nothing and checkpoints nothing into the main file.
    func testTheReaderWorksBesideAnOpenWriter() throws {
        try makeFixture(fixtureRows())
        var writer: OpaquePointer?
        XCTAssertEqual(sqlite3_open_v2(dbURL.path, &writer, SQLITE_OPEN_READWRITE, nil), SQLITE_OK)
        defer { sqlite3_close_v2(writer) }
        exec(writer, "PRAGMA wal_autocheckpoint=0")
        try insert([Row(rowID: 7, guid: "G-7", text: "only in the wal", body: nil, handle: 1,
                        date: Self.ns(Self.t0), fromMe: false, service: "iMessage", chat: 1)], into: writer)
        let before = try Data(contentsOf: dbURL)
        let stamp = try mtime()
        let files = try listing()
        XCTAssertEqual(files, ["chat.db", "chat.db-shm", "chat.db-wal"])

        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertEqual(try staged().compactMap { $0["id"] as? String }, ["G-1", "G-2", "G-3", "G-5", "G-7"])
        XCTAssertTrue(ChatDatabase().isReadable())

        XCTAssertEqual(try Data(contentsOf: dbURL), before, "nothing checkpointed into the main file")
        XCTAssertEqual(try mtime(), stamp)
        XCTAssertEqual(try listing(), files)
    }

    /// M2, M1, seen by experiment with macOS's SQLite (3.54): a WAL
    /// database with no -wal or -shm beside it opens read-only, then its
    /// first read says CANTOPEN (errno ENOENT: the -shm a read-only
    /// connection may not create). That is `read_failed`, retried once, and
    /// never `full_disk_access`; no file is created.
    func testAWalDatabaseWithNoWalOrShmIsReadFailedNotFullDiskAccess() throws {
        try makeFixture(fixtureRows())
        try FileManager.default.removeItem(at: messagesDir.appendingPathComponent("chat.db-wal"))
        try FileManager.default.removeItem(at: messagesDir.appendingPathComponent("chat.db-shm"))
        XCTAssertEqual(try listing(), ["chat.db"])
        let before = try Data(contentsOf: dbURL)

        XCTAssertThrowsError(try ChatDatabase().messages(afterMs: nil)) { error in
            XCTAssertEqual(error as? MessagesReadError, .sqlite(SQLITE_CANTOPEN))
        }
        XCTAssertFalse(ChatDatabase().isReadable())
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "read_failed")
        XCTAssertEqual(try listing(), ["chat.db"], "nothing created")
        XCTAssertEqual(try Data(contentsOf: dbURL), before)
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
        var lastRowIDs: [Int64] = []
        try ChatDatabase().forEachPage(afterMs: nil, afterRowID: nil) { page, lastRowID in
            pages.append(page.count)
            guids += page.map(\.guid)
            lastRowIDs.append(lastRowID)
        }
        XCTAssertEqual(pages, [ChatDatabase.pageSize, 7])
        XCTAssertEqual(guids, rows.map { $0.guid! })
        XCTAssertEqual(lastRowIDs, [Int64(ChatDatabase.pageSize), Int64(count)])
    }

    // ── the ROWID cursor (M3, M4) ──

    /// M3: a message that arrives late (iCloud backfill, a new Mac, an
    /// offline iPhone) carries an old date and a new ROWID: the second pass
    /// reads it through the cursor, though its date is long before the
    /// watermark.
    func testALateArrivingMessageIsReadThroughTheCursor() throws {
        try makeFixture(fixtureRows())
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 6)

        try append([
            Row(rowID: 7, guid: "G-late", text: "sent a month ago", body: nil, handle: 1,
                date: Self.ns(Self.t0 - 30 * Self.day), fromMe: false, service: "iMessage", chat: 1),
        ])
        MirrorLog.shared.reset()
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: Self.t0 + Self.day)
        try FileManager.default.removeItem(at: staging)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        let reads = Reads()
        XCTAssertTrue(runMessages(try reader(counting: reads)))
        XCTAssertEqual(reads.rowIDs, [7])
        XCTAssertEqual(try staged().compactMap { $0["id"] as? String }, ["G-late"])
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 7)
        XCTAssertEqual(try entry(.messages)["watermark_ms"] as? Int64, Self.t0 + Self.day)
    }

    /// The source in a wrapper that says when its read has ended, even one
    /// that outlived the mirror's deadline.
    final class Finished: MessagesSource {
        let inner: ChatDatabase
        let done = DispatchSemaphore(value: 0)
        init(_ inner: ChatDatabase) { self.inner = inner }
        func forEachPage(afterMs: Int64?, afterRowID: Int64?,
                         _ body: ([MessageItem], Int64) throws -> Void) throws {
            defer { done.signal() }
            try inner.forEachPage(afterMs: afterMs, afterRowID: afterRowID, body)
        }
    }

    /// M4: a first pass that times out after two pages records the cursor
    /// of the last page it staged, stages nothing after the timeout (the
    /// batch counter does not move again), and the next pass reads only the
    /// rows after the cursor.
    func testATimedOutPassResumesAfterItsCursor() throws {
        let rows = (1...8).map { i in
            Row(rowID: Int64(i), guid: "R-\(i)", text: "message \(i)", body: nil, handle: 1,
                date: Self.ns(Self.t0 - Self.day + Int64(i) * 1000), fromMe: false, service: "iMessage", chat: 1)
        }
        try makeFixture(rows)
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)

        // the read stalls on the first row of the third page, past the deadline
        let gate = DispatchSemaphore(value: 0)
        let db = try reader()
        db.rowsPerPage = 3
        db.onRowRead = { rowID, _ in if rowID == 7 { gate.wait() } }
        let source = Finished(db)
        let seq = SeqCounter()
        XCTAssertTrue(Mirrors.messages(staging: staging, jobID: "crawl-1", seq: seq, progress: progress,
                                       source: source, deadline: 0.5))
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "timeout")
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 6, "advanced by a timed-out pass")
        XCTAssertTrue(try entry(.messages)["watermark_ms"] is NSNull, "the watermark is not")
        let seqAtTimeout = seq.value
        XCTAssertEqual(try staged().compactMap { $0["id"] as? String }, (1...6).map { "R-\($0)" })

        // the stalled read goes on and ends; it stages nothing more
        gate.signal()
        XCTAssertEqual(source.done.wait(timeout: .now() + 5), .success)
        XCTAssertEqual(seq.value, seqAtTimeout, "the counter did not move after the timeout")
        XCTAssertEqual(try staged().count, 6, "no batch after the mirror returned timeout")
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 6)

        // the next pass resumes after the cursor
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: Self.t0 + Self.day)
        let reads = Reads()
        let next = try reader(counting: reads)
        next.rowsPerPage = 3
        XCTAssertTrue(runMessages(next))
        XCTAssertEqual(reads.rowIDs, [7, 8])
        XCTAssertEqual(try entry(.messages)["synced"] as? Bool, true)
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 8)
        XCTAssertEqual(Mirrors.messagesDeadlineSeconds, 1800)
    }

    /// What a pass reads: everything when full, when there is no cursor, or
    /// (for the dates) when the watermark is ahead of the clock (N2).
    func testWhatAPassReads() {
        let now: Int64 = 10_000_000
        let o = NotesDelta.overlapMs
        let table: [(watermark: Int64?, cursor: Int64?, full: Bool, afterMs: Int64?, afterRowID: Int64?)] = [
            (nil, nil, false, nil, nil),
            (now - 1000, nil, false, nil, nil),
            (now - 1000, 42, false, now - 1000 - o, 42),
            (nil, 42, false, nil, 42),
            (now + 1, 42, false, nil, 42),
            (now - 1000, 42, true, nil, nil),
            (nil, 42, true, nil, nil),
        ]
        for row in table {
            let plan = MessagesDelta.plan(watermarkMs: row.watermark, cursor: row.cursor, full: row.full, nowMs: now)
            XCTAssertEqual(plan.afterMs, row.afterMs, "\(row)")
            XCTAssertEqual(plan.afterRowID, row.afterRowID, "\(row)")
        }
    }

    /// N1: a full crawl reads every message whatever the watermark and the
    /// cursor the log holds.
    func testAFullCrawlReadsEveryMessage() throws {
        try makeFixture(fixtureRows())
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runMessages(try reader()))
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: Self.t0 + Self.day)
        XCTAssertEqual(MirrorLog.shared.messagesCursor(), 6)

        let incremental = Reads()
        XCTAssertTrue(runMessages(try reader(counting: incremental)))
        XCTAssertEqual(incremental.rowIDs, [])

        let full = Reads()
        XCTAssertTrue(Mirrors.messages(staging: staging, jobID: "crawl-2", seq: SeqCounter(), progress: progress,
                                       source: try reader(counting: full), full: true))
        XCTAssertEqual(full.rowIDs, [1, 2, 3, 4, 5, 6])
        XCTAssertEqual(try entry(.messages)["rows"] as? Int, 4)
    }

    /// A cursor past the store's last ROWID (chat.db replaced, its ROWIDs
    /// begun again) reads everything.
    func testACursorPastTheLastRowReadsEverything() throws {
        try makeFixture(fixtureRows())
        let reads = Reads()
        let got = try reader(counting: reads).messages(afterMs: Self.t0, afterRowID: 1_000)
        XCTAssertEqual(reads.rowIDs, [1, 2, 3, 4, 5, 6])
        XCTAssertEqual(got.count, 4)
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

    /// The Messages entry has the five keys of every mirror entry, and
    /// `cursor` (M3): null until a page was staged, then carried.
    func testTheMessagesEntryHasTheShapeOfEveryEntry() throws {
        let keys: Set<String> = ["synced", "reason", "at_ms", "rows", "watermark_ms"]
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        progress("running", 0, 0)
        XCTAssertEqual(Set(try entry(.messages).keys), keys.union(["cursor"]))
        XCTAssertTrue(try entry(.messages)["cursor"] is NSNull)
        XCTAssertEqual(Set(try entry(.notes).keys), keys, "only Messages has a cursor")
        XCTAssertEqual(try entry(.messages)["reason"] as? String, "pending")
        try makeFixture(fixtureRows())
        XCTAssertTrue(runMessages(try reader()))
        let synced = try entry(.messages)
        XCTAssertEqual(Set(synced.keys), keys.union(["cursor"]))
        XCTAssertTrue(synced["reason"] is NSNull)
        XCTAssertNotNil(synced["at_ms"] as? Int64)
        let refused = MirrorLog.entry(atMs: 9, outcome: .fullDiskAccess)
        XCTAssertEqual(Set(refused.keys), keys)
        XCTAssertEqual(refused["reason"] as? String, "full_disk_access")
        // carried across a pending and a pass that did not sync
        MirrorLog.shared.reset()
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: Self.t0 + 1)
        progress("running", 0, 0)
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 6)
        MirrorLog.shared.set(.messages, atMs: Self.t0 + 2, outcome: .fullDiskAccess)
        progress("running", 0, 0)
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 6)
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
                       "SQLITE_OPEN_READWRITE", "SQLITE_OPEN_CREATE", "INSERT ", "UPDATE ", "DELETE ", "PRAGMA",
                       "sqlite3_open(", "sqlite3_open16", "sqlite3_exec", "ATTACH", "VACUUM", "sqlite3_wal_checkpoint",
                       "REPLACE ", "CREATE ", "DROP ", "O_RDWR", "O_WRONLY", "O_CREAT", "O_TRUNC"] {
            XCTAssertFalse(code.contains(banned), banned)
        }
        // no pragma of any case, and no write statement whatever its case
        let writes = try NSRegularExpression(
            pattern: "(?i)\\b(pragma|attach|vacuum|insert|update|delete|replace|create|drop|alter)\\s",
            options: [])
        let sqlStrings = code.components(separatedBy: "\"\"\"").enumerated()
            .filter { $0.offset % 2 == 1 }.map(\.element).joined(separator: "\n")
        XCTAssertEqual(writes.numberOfMatches(in: sqlStrings, range: NSRange(sqlStrings.startIndex..., in: sqlStrings)), 0,
                       sqlStrings)
        // the file-level open is read-only, and is the only one
        XCTAssertEqual(code.components(separatedBy: "Darwin.open(").count - 1, 1)
        XCTAssertTrue(code.contains("Darwin.open(path, O_RDONLY | O_CLOEXEC)"))
        let asking = try NSRegularExpression(pattern: "request\\w*Access\\w*|[A-Za-z_]*(Ask|[Pp]rompt)[A-Za-z_]*\\s*\\(")
        XCTAssertEqual(asking.numberOfMatches(in: code, range: NSRange(code.startIndex..., in: code)), 0)
        XCTAssertEqual(code.components(separatedBy: "sqlite3_open_v2(").count - 1, 1, "one open")
        XCTAssertTrue(code.contains("sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil)"))
        XCTAssertTrue(code.contains("sqlite3_busy_timeout("))
    }
}
