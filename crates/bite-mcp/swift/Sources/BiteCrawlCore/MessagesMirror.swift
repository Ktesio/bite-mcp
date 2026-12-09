// The Messages mirror (dec-bmva90): every message in
// `<HOME>/Library/Messages/chat.db`, one record each, read through the
// system libsqlite3 in this process, opened read-only (never created, never
// written, no checkpoint of its own). HOME is the one the process has, so a
// test points it at a fixture database and the real store is never
// touched. Only a chat.db whose own stat or read-only open(2) is refused
// (EPERM or EACCES, which is what macOS answers without Full Disk Access)
// is `full_disk_access` (macOS has no way to ask for it, so nothing here
// asks; `bite doctor --fix` opens the Settings pane); a missing one is
// `read_failed`, as is every SQLite error, CANTOPEN included (a WAL
// database with no -wal or -shm beside it says CANTOPEN to a read-only
// open). After a synced pass, the next one reads only messages after the
// mirror's ROWID `cursor` or dated after its `watermark_ms` minus five
// minutes (dec-agt5y6, and the cursor of dec-3cp7eh).
//
// A message deleted, unsent or edited in Messages after it was indexed is
// not re-read: a delta read never removes a row, so it stays in the index
// until `bite index forget --app messages` or a full rebuild from an empty
// index (`bite index wipe`, then `bite index rebuild --full`).

import Foundation
import SQLite3

/// One message as a source read it, its text already plain.
public struct MessageItem: Equatable {
    public let guid: String
    public let chatIdentifier: String?
    public let chatDisplayName: String?
    /// The sender's handle (a phone number or an address); nil for a
    /// message sent from this Mac's accounts or one with no handle.
    public let sender: String?
    public let isFromMe: Bool
    public let service: String?
    public let text: String
    /// The message's date in Unix milliseconds; nil when chat.db has none.
    public let dateMs: Int64?

    public init(guid: String, chatIdentifier: String?, chatDisplayName: String?, sender: String?,
                isFromMe: Bool, service: String?, text: String, dateMs: Int64?) {
        self.guid = guid; self.chatIdentifier = chatIdentifier; self.chatDisplayName = chatDisplayName
        self.sender = sender; self.isFromMe = isFromMe; self.service = service
        self.text = text; self.dateMs = dateMs
    }
}

/// Where the Messages mirror reads from: the real chat.db, or a stand-in in
/// a test.
public protocol MessagesSource {
    /// The messages, handed over a page at a time in ROWID order, so a long
    /// history never sits in memory whole: every one with no `afterRowID`
    /// and no `afterMs`, else those with a ROWID above `afterRowID` or a
    /// date after `afterMs` (Unix ms), whichever is given. `lastRowID` is
    /// the highest ROWID the page read, rows left out included: once the
    /// page is staged, every row up to it has been. A throw from `body`
    /// stops the read and is rethrown; a read that did not get through
    /// throws `MessagesReadError`.
    func forEachPage(afterMs: Int64?, afterRowID: Int64?,
                     _ body: (_ page: [MessageItem], _ lastRowID: Int64) throws -> Void) throws
}

extension MessagesSource {
    /// Every page's messages in one list.
    public func messages(afterMs: Int64?, afterRowID: Int64? = nil) throws -> [MessageItem] {
        var all: [MessageItem] = []
        try forEachPage(afterMs: afterMs, afterRowID: afterRowID) { page, _ in all.append(contentsOf: page) }
        return all
    }
}

/// What a Messages pass reads.
public enum MessagesDelta {
    /// The cutoff and the cursor a pass reads after. A full crawl reads
    /// everything, and so does a pass with no cursor (the first, or one
    /// after a state with none): the cursor it leaves then covers every
    /// row below it. Otherwise the rows after the cursor and the rows
    /// dated after the watermark less the overlap (a watermark ahead of
    /// the clock counts as none, `NotesDelta.cutoff`).
    public static func plan(watermarkMs: Int64?, cursor: Int64?, full: Bool,
                            nowMs: Int64 = Mirrors.nowMs()) -> (afterMs: Int64?, afterRowID: Int64?) {
        guard !full, let cursor else { return (nil, nil) }
        return (NotesDelta.cutoff(watermarkMs: watermarkMs, nowMs: nowMs), cursor)
    }
}

/// Why a read of chat.db stopped.
public enum MessagesReadError: Error, Equatable {
    /// There is no chat.db where HOME says it is.
    case missing
    /// chat.db exists but its own stat or read-only open was refused
    /// (EPERM or EACCES): the indexer has no Full Disk Access.
    case fullDiskAccess
    /// Any SQLite error, with its result code, or a file-level error that
    /// is not a refusal.
    case sqlite(Int32)
}

/// Apple's dates in chat.db, against Unix milliseconds.
public enum AppleDate {
    /// 2001-01-01T00:00:00Z in Unix seconds.
    public static let epochOffsetSeconds: Int64 = 978_307_200
    /// Below this a stored date is seconds (macOS before High Sierra);
    /// at or above it, nanoseconds.
    public static let secondsBelow: Int64 = 100_000_000_000

    /// A stored date (nanoseconds, or seconds when small) as Unix ms.
    public static func unixMs(fromApple value: Int64) -> Int64 {
        if value > -secondsBelow && value < secondsBelow {
            return (value + epochOffsetSeconds) * 1000
        }
        return floorDiv(value, 1_000_000) + epochOffsetSeconds * 1000
    }

    /// Unix ms as Apple nanoseconds since 2001, clamped to Int64.
    public static func appleNanoseconds(fromUnixMs ms: Int64) -> Int64 {
        let (shifted, o1) = ms.subtractingReportingOverflow(epochOffsetSeconds * 1000)
        if o1 { return ms < 0 ? .min : .max }
        let (ns, o2) = shifted.multipliedReportingOverflow(by: 1_000_000)
        if o2 { return shifted < 0 ? .min : .max }
        return ns
    }

    /// Unix ms as Apple seconds since 2001, rounded down.
    public static func appleSeconds(fromUnixMs ms: Int64) -> Int64 {
        let (shifted, o) = ms.subtractingReportingOverflow(epochOffsetSeconds * 1000)
        if o { return ms < 0 ? .min : .max }
        return floorDiv(shifted, 1000)
    }

    private static func floorDiv(_ a: Int64, _ b: Int64) -> Int64 {
        let q = a / b
        return (a % b != 0 && (a < 0) != (b < 0)) ? q - 1 : q
    }
}

/// The text of a message whose `text` column is NULL, recovered from its
/// `attributedBody` (an NSAttributedString in Apple's typedstream format).
public enum AttributedBody {
    private static let marker = Array("NSString".utf8)

    /// The string after the first `NSString` class marker: a `+` (0x2B)
    /// type byte within a few bytes, then the length (one byte; 0x81 and
    /// a 16-bit little-endian length; 0x82 and a 32-bit one), then that
    /// many bytes of UTF-8. Best effort: nil when the blob does not have
    /// that shape or the text is empty.
    public static func text(from blob: Data) -> String? {
        let bytes = [UInt8](blob)
        guard let start = find(marker, in: bytes) else { return nil }
        var i = start + marker.count
        // the type byte follows a short preamble (01 94 84 01 2B as written today)
        let window = min(bytes.count, i + 16)
        guard let plus = bytes[i..<window].firstIndex(of: 0x2B) else { return nil }
        i = plus + 1
        guard i < bytes.count else { return nil }
        let length: Int
        switch bytes[i] {
        case 0x81:
            guard i + 2 < bytes.count else { return nil }
            length = Int(bytes[i + 1]) | Int(bytes[i + 2]) << 8
            i += 3
        case 0x82:
            guard i + 4 < bytes.count else { return nil }
            length = Int(bytes[i + 1]) | Int(bytes[i + 2]) << 8 | Int(bytes[i + 3]) << 16 | Int(bytes[i + 4]) << 24
            i += 5
        case let b where b < 0x80:
            length = Int(b)
            i += 1
        default:
            return nil
        }
        guard length > 0, length <= bytes.count - i else { return nil }
        guard let text = String(bytes: bytes[i..<(i + length)], encoding: .utf8), !text.isEmpty else { return nil }
        return text
    }

    private static func find(_ needle: [UInt8], in hay: [UInt8]) -> Int? {
        guard hay.count >= needle.count else { return nil }
        var i = 0
        while i <= hay.count - needle.count {
            if hay[i] == needle[0] && Array(hay[i..<(i + needle.count)]) == needle { return i }
            i += 1
        }
        return nil
    }
}

/// The real Messages store: `<HOME>/Library/Messages/chat.db`, read-only.
public final class ChatDatabase: MessagesSource {
    /// Rows a page holds.
    public static let pageSize = 2000

    /// The database this reader opens.
    public let path: String
    /// Called once for every row SQLite hands back, before it is turned into
    /// a message: the row's ROWID and its date in Unix ms (nil for none). A test counts
    /// reads with it.
    public var onRowRead: ((_ rowID: Int64, _ dateMs: Int64?) -> Void)?
    /// Rows read in the last read: handed over or skipped.
    public private(set) var rowsRead = 0
    /// Rows the last read skipped: no guid, or no text in `text` or in
    /// `attributedBody` (an attachment alone, a blob of another shape).
    public private(set) var skipped = 0

    /// chat.db under the HOME the process has (falling back to the user's
    /// home directory), so a test sets HOME over a fixture database.
    public init(onRowRead: ((_ rowID: Int64, _ dateMs: Int64?) -> Void)? = nil) {
        self.path = ChatDatabase.path(environment: ProcessInfo.processInfo.environment)
        self.onRowRead = onRowRead
    }

    /// `<HOME>/Library/Messages/chat.db`.
    public static func path(environment: [String: String]) -> String {
        let home = environment["HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory()
        return URL(fileURLWithPath: home, isDirectory: true)
            .appendingPathComponent("Library/Messages/chat.db").path
    }


    /// Whether chat.db can be opened and read now, by the rule the mirror
    /// reads it: its schema read through a read-only open. Asks nothing:
    /// Full Disk Access has no dialog.
    public func isReadable() -> Bool {
        do {
            let db = try connect()
            sqlite3_close_v2(db)
            return true
        } catch {
            return false
        }
    }

    /// Rows come in ROWID order, a page at a time; each page starts after
    /// the last ROWID of the one before. Tapbacks and other reactions
    /// (`associated_message_type` 2000 to 3007, `Liked "…"` and the like)
    /// are not messages, nor is a row of another `item_type` (a rename, a
    /// member who joined) with no text: neither is handed back.
    private static let selectColumns = """
        SELECT m.ROWID, m.guid, m.text, m.attributedBody, m.is_from_me, m.service, m.date,
               h.id, c.chat_identifier, c.display_name
        FROM message m
        LEFT JOIN chat c ON c.ROWID = (SELECT cmj.chat_id FROM chat_message_join cmj
                                       WHERE cmj.message_id = m.ROWID ORDER BY cmj.chat_id LIMIT 1)
        LEFT JOIN handle h ON h.ROWID = m.handle_id
        WHERE m.ROWID > ?1
          AND IFNULL(m.associated_message_type, 0) NOT BETWEEN 2000 AND 3007
          AND (IFNULL(m.item_type, 0) = 0 OR IFNULL(m.text, '') <> '')
        """
    /// Dated after the cutoff, in both units a date may be stored in; a
    /// NULL date reads as 0, so it is never after a cutoff (only the
    /// cursor reaches it). Pages go by ROWID, not by date, so a store that
    /// mixes seconds and nanoseconds is read in its raw ROWID order and
    /// the units matter only here.
    private static let datedAfter = """
        ((IFNULL(m.date, 0) >= 100000000000 AND IFNULL(m.date, 0) > ?3)
         OR (IFNULL(m.date, 0) < 100000000000 AND IFNULL(m.date, 0) > ?4))
        """
    private static let order = " ORDER BY m.ROWID LIMIT ?2"

    /// Rows a page of this reader holds (`pageSize` unless a test sets it).
    public var rowsPerPage = ChatDatabase.pageSize

    public func forEachPage(afterMs: Int64?, afterRowID: Int64?,
                            _ body: (_ page: [MessageItem], _ lastRowID: Int64) throws -> Void) throws {
        rowsRead = 0
        skipped = 0
        let db = try connect()
        defer { sqlite3_close_v2(db) }

        var afterMs = afterMs
        var afterRowID = afterRowID
        // A cursor past the store's last ROWID: chat.db was replaced (a
        // restore, a new Mac) and its ROWIDs began again, so neither the
        // cursor nor the dates say what is new. Everything is read.
        if let cursor = afterRowID, cursor > (try Self.maxRowID(db)) {
            afterRowID = nil
            afterMs = nil
        }

        var sql = Self.selectColumns
        var lastRowID = Int64.min
        switch (afterRowID, afterMs) {
        case (nil, nil):
            break
        case (let cursor?, nil):
            // the keyset starts at the cursor
            lastRowID = cursor
        case (nil, _?):
            sql += " AND " + Self.datedAfter
        case (_?, _?):
            sql += " AND (m.ROWID > ?5 OR " + Self.datedAfter + ")"
        }
        sql += Self.order

        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let prepared = sqlite3_prepare_v2(db, sql, -1, &stmt, nil)
        guard prepared == SQLITE_OK else { throw MessagesReadError.sqlite(prepared) }

        while true {
            sqlite3_reset(stmt)
            sqlite3_clear_bindings(stmt)
            sqlite3_bind_int64(stmt, 1, lastRowID)
            sqlite3_bind_int64(stmt, 2, Int64(rowsPerPage))
            if let afterMs {
                sqlite3_bind_int64(stmt, 3, AppleDate.appleNanoseconds(fromUnixMs: afterMs))
                sqlite3_bind_int64(stmt, 4, AppleDate.appleSeconds(fromUnixMs: afterMs))
                if let afterRowID { sqlite3_bind_int64(stmt, 5, afterRowID) }
            }
            var page: [MessageItem] = []
            var rowsInPage = 0
            while true {
                let rc = sqlite3_step(stmt)
                if rc == SQLITE_DONE { break }
                guard rc == SQLITE_ROW else { throw MessagesReadError.sqlite(rc) }
                rowsInPage += 1
                rowsRead += 1
                let rowID = sqlite3_column_int64(stmt, 0)
                lastRowID = rowID
                let dateMs = sqlite3_column_type(stmt, 6) == SQLITE_NULL
                    ? nil : AppleDate.unixMs(fromApple: sqlite3_column_int64(stmt, 6))
                onRowRead?(rowID, dateMs)
                guard let item = Self.item(stmt, dateMs: dateMs) else {
                    skipped += 1
                    continue
                }
                page.append(item)
            }
            if rowsInPage > 0 { try body(page, lastRowID) }
            if rowsInPage < rowsPerPage { break }
        }
    }

    /// The highest ROWID in `message`, 0 for none.
    private static func maxRowID(_ db: OpaquePointer) throws -> Int64 {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let prepared = sqlite3_prepare_v2(db, "SELECT IFNULL(max(ROWID), 0) FROM message", -1, &stmt, nil)
        guard prepared == SQLITE_OK else { throw MessagesReadError.sqlite(prepared) }
        let rc = sqlite3_step(stmt)
        guard rc == SQLITE_ROW else { throw MessagesReadError.sqlite(rc) }
        return sqlite3_column_int64(stmt, 0)
    }

    /// The message in the current row, or nil when it has no guid or no
    /// text to recover.
    private static func item(_ stmt: OpaquePointer?, dateMs: Int64?) -> MessageItem? {
        guard let guid = text(stmt, 1), !guid.isEmpty else { return nil }
        var body = text(stmt, 2)
        if body == nil || body?.isEmpty == true, let blob = blob(stmt, 3) {
            body = AttributedBody.text(from: blob)
        }
        // U+FFFC stands where an attachment was: a message of only that has
        // no words to index
        let cleaned = (body ?? "")
            .replacingOccurrences(of: "\u{FFFC}", with: "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return nil }
        return MessageItem(
            guid: guid,
            chatIdentifier: text(stmt, 8),
            chatDisplayName: text(stmt, 9),
            sender: text(stmt, 7),
            isFromMe: sqlite3_column_int64(stmt, 4) != 0,
            service: text(stmt, 5),
            text: cleaned,
            dateMs: dateMs)
    }

    private static func text(_ stmt: OpaquePointer?, _ column: Int32) -> String? {
        guard sqlite3_column_type(stmt, column) != SQLITE_NULL,
              let ptr = sqlite3_column_text(stmt, column) else { return nil }
        let count = Int(sqlite3_column_bytes(stmt, column))
        return String(decoding: UnsafeBufferPointer(start: ptr, count: count), as: UTF8.self)
    }

    private static func blob(_ stmt: OpaquePointer?, _ column: Int32) -> Data? {
        guard sqlite3_column_type(stmt, column) == SQLITE_BLOB,
              let ptr = sqlite3_column_blob(stmt, column) else { return nil }
        let count = Int(sqlite3_column_bytes(stmt, column))
        return count > 0 ? Data(bytes: ptr, count: count) : nil
    }

    /// The file-level check, before SQLite sees the path: a chat.db that is
    /// not there is `missing`; one whose stat or read-only open(2) is
    /// refused (EPERM or EACCES, as without Full Disk Access, or a folder
    /// closed to this process) is `fullDiskAccess`. This is the only place
    /// that answer is given: no SQLite error is ever read as a permission.
    private func checkFile() throws {
        func failure(_ err: Int32) -> MessagesReadError {
            if err == EPERM || err == EACCES { return .fullDiskAccess }
            if err == ENOENT || err == ENOTDIR { return .missing }
            return .sqlite(SQLITE_CANTOPEN)
        }
        var info = stat()
        if stat(path, &info) != 0 { throw failure(errno) }
        let fd = Darwin.open(path, O_RDONLY | O_CLOEXEC)
        if fd < 0 { throw failure(errno) }
        Darwin.close(fd)
    }

    /// The database, opened read-only, with its schema read: that read is
    /// where a WAL database with no -wal or -shm beside it says CANTOPEN.
    /// A file that passed `checkFile` and still says CANTOPEN is tried once
    /// more after 200 ms (a -wal or -shm being swapped), then it is
    /// `sqlite(CANTOPEN)`, a read that failed, never a permission.
    private func connect() throws -> OpaquePointer {
        try checkFile()
        var attempt = 0
        while true {
            attempt += 1
            var db: OpaquePointer?
            var rc = sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil)
            if rc == SQLITE_OK, let handle = db {
                sqlite3_busy_timeout(handle, 5000)
                rc = Self.readSchema(handle)
                if rc == SQLITE_OK { return handle }
            }
            sqlite3_close_v2(db)
            if rc & 0xFF == SQLITE_CANTOPEN && attempt == 1 {
                usleep(200_000)
                continue
            }
            throw MessagesReadError.sqlite(rc)
        }
    }

    /// Read the schema: SQLITE_OK, or the code the read stopped with.
    private static func readSchema(_ db: OpaquePointer) -> Int32 {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let prepared = sqlite3_prepare_v2(db, "SELECT count(*) FROM sqlite_master", -1, &stmt, nil)
        guard prepared == SQLITE_OK else { return prepared }
        let rc = sqlite3_step(stmt)
        return rc == SQLITE_ROW ? SQLITE_OK : rc
    }
}

extension Mirrors {
    /// The most characters one message's content keeps.
    public static let messageMaxCharacters = 20_000

    /// Records a batch of the Messages mirror holds.
    static let messagesBatchSize = 500

    /// Messages mirror: one record per message in chat.db, or, once it has
    /// a cursor, only those after it or dated since the mirror's watermark
    /// (less the overlap). A full crawl (`--full`, `bite index rebuild
    /// --full`) reads every message. Returns false only when a batch write
    /// failed: no Full Disk Access, a missing database, a timeout or a read
    /// that stopped is the mirror's reason, and the crawl goes on.
    @discardableResult
    public static func messages(staging: URL, jobID: String, seq: SeqCounter,
                                progress: @escaping (String, Int, Int) -> Void,
                                source: MessagesSource = ChatDatabase(),
                                full: Bool = false,
                                watermarkMs: Int64? = MirrorLog.shared.watermark(for: .messages),
                                cursor: Int64? = MirrorLog.shared.messagesCursor(),
                                deadline: TimeInterval = messagesDeadlineSeconds) -> Bool {
        let plan = MessagesDelta.plan(watermarkMs: watermarkMs, cursor: cursor, full: full)
        return run(.messages, deadline: deadline, progress: progress, stoppable: { mirrorRun in
            messagesOutcome(staging: staging, jobID: jobID, seq: seq, source: source,
                            afterMs: plan.afterMs, afterRowID: plan.afterRowID, run: mirrorRun)
        })
    }

    /// A batch that could not be written stops the read.
    private struct StagingFailed: Error {}
    /// The run was stopped: its deadline passed.
    private struct RunStopped: Error {}

    /// The Messages mirror's run, without the deadline and the record
    /// around it. Each page's batches go through `mirrorRun`, and the
    /// cursor moves to the page's last ROWID once all of them are staged.
    static func messagesOutcome(staging: URL, jobID: String, seq: SeqCounter,
                                source: MessagesSource, afterMs: Int64?, afterRowID: Int64?,
                                run mirrorRun: MirrorRun = MirrorRun()) -> MirrorOutcome {
        var staged = 0
        let outcome: MirrorOutcome
        do {
            try source.forEachPage(afterMs: afterMs, afterRowID: afterRowID) { page, lastRowID in
                if mirrorRun.isStopped { throw RunStopped() }
                var start = 0
                while start < page.count {
                    let end = min(start + messagesBatchSize, page.count)
                    let records = page[start..<end].map(messageRecord)
                    switch mirrorRun.write(records, staging: staging, jobID: jobID, seq: seq) {
                    case .some(true): staged += records.count
                    case .some(false): throw StagingFailed()
                    case .none: throw RunStopped()
                    }
                    start = end
                }
                mirrorRun.advance(cursor: lastRowID)
            }
            outcome = .synced(rows: staged)
        } catch is StagingFailed {
            outcome = .writeFailed
        } catch is RunStopped {
            outcome = .timedOut
        } catch MessagesReadError.fullDiskAccess {
            outcome = .fullDiskAccess
        } catch {
            outcome = .readFailed
        }
        if let db = source as? ChatDatabase, db.skipped > 0 {
            FileHandle.standardError.write(Data("[worker] messages: \(db.skipped) without text skipped\n".utf8))
        }
        return outcome
    }

    /// One message as the record the index holds.
    static func messageRecord(_ item: MessageItem) -> CrawlRecord {
        let chatName = item.chatDisplayName.flatMap { $0.isEmpty ? nil : $0 }
        let chatID = item.chatIdentifier.flatMap { $0.isEmpty ? nil : $0 }
        let props = "{\"is_from_me\":\(item.isFromMe),\"service\":\(item.service.map(jsonString) ?? "null")}"
        return CrawlRecord(
            app: "messages",
            id: item.guid,
            account: nil,
            container: chatID,
            title: chatName ?? chatID,
            content: String(item.text.prefix(messageMaxCharacters)),
            participants: item.isFromMe ? "me" : item.sender.flatMap { $0.isEmpty ? nil : $0 },
            start_ms: item.dateMs,
            end_ms: nil,
            updated_ms: item.dateMs,
            read: nil, flagged: nil, junk: nil, completed: nil,
            priority: nil,
            props: props
        )
    }
}
