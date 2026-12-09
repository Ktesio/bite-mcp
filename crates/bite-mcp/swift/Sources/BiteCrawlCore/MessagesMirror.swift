// The Messages mirror (dec-bmva90): every message in
// `<HOME>/Library/Messages/chat.db`, one record each, read through the
// system libsqlite3 in this process, opened read-only (never created, never
// written, no checkpoint of its own). HOME is the one the process has, so a
// test points it at a fixture database and the real store is never
// touched. A database that exists but cannot be opened or read for want of
// permission is `full_disk_access` (macOS has no way to ask for it, so
// nothing here asks; `bite doctor --fix` opens the Settings pane), a
// missing one is `read_failed`, as is any other error of the read. After a
// synced pass, the next one reads only messages dated after the mirror's
// `watermark_ms` minus five minutes (dec-agt5y6).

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
    /// The message's date in Unix milliseconds.
    public let dateMs: Int64

    public init(guid: String, chatIdentifier: String?, chatDisplayName: String?, sender: String?,
                isFromMe: Bool, service: String?, text: String, dateMs: Int64) {
        self.guid = guid; self.chatIdentifier = chatIdentifier; self.chatDisplayName = chatDisplayName
        self.sender = sender; self.isFromMe = isFromMe; self.service = service
        self.text = text; self.dateMs = dateMs
    }
}

/// Where the Messages mirror reads from: the real chat.db, or a stand-in in
/// a test.
public protocol MessagesSource {
    /// Every message, or, with a cutoff, only those dated after it (Unix
    /// ms). Throws `MessagesReadError` when the read did not get through.
    func messages(afterMs: Int64?) throws -> [MessageItem]
    /// The same messages, handed over a page at a time in date order, so a
    /// long history never sits in memory whole. A throw from `body` stops
    /// the read and is rethrown.
    func forEachPage(afterMs: Int64?, _ body: ([MessageItem]) throws -> Void) throws
}

extension MessagesSource {
    /// A source with no pages of its own hands its whole list over as one.
    public func forEachPage(afterMs: Int64?, _ body: ([MessageItem]) throws -> Void) throws {
        try body(try messages(afterMs: afterMs))
    }
}

/// Why a read of chat.db stopped.
public enum MessagesReadError: Error, Equatable {
    /// There is no chat.db where HOME says it is.
    case missing
    /// chat.db exists but cannot be opened or read for want of permission:
    /// the indexer has no Full Disk Access.
    case fullDiskAccess
    /// Any other SQLite error, with its result code.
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
    /// a message: the row's ROWID and its date in Unix ms. A test counts
    /// reads with it.
    public var onRowRead: ((_ rowID: Int64, _ dateMs: Int64) -> Void)?
    /// Rows read in the last read: handed over or skipped.
    public private(set) var rowsRead = 0
    /// Rows the last read skipped: no guid, or no text in `text` or in
    /// `attributedBody` (an attachment alone, a blob of another shape).
    public private(set) var skipped = 0

    /// chat.db under the HOME the process has (falling back to the user's
    /// home directory), so a test sets HOME over a fixture database.
    public init(onRowRead: ((_ rowID: Int64, _ dateMs: Int64) -> Void)? = nil) {
        self.path = ChatDatabase.path(environment: ProcessInfo.processInfo.environment)
        self.onRowRead = onRowRead
    }

    /// `<HOME>/Library/Messages/chat.db`.
    public static func path(environment: [String: String]) -> String {
        let home = environment["HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory()
        return URL(fileURLWithPath: home, isDirectory: true)
            .appendingPathComponent("Library/Messages/chat.db").path
    }

    /// Whether chat.db can be opened and read now. Asks nothing: Full Disk
    /// Access has no dialog.
    public func isReadable() -> Bool {
        do {
            let db = try open()
            defer { sqlite3_close_v2(db) }
            var stmt: OpaquePointer?
            defer { sqlite3_finalize(stmt) }
            guard sqlite3_prepare_v2(db, "SELECT count(*) FROM sqlite_master", -1, &stmt, nil) == SQLITE_OK else { return false }
            return sqlite3_step(stmt) == SQLITE_ROW
        } catch {
            return false
        }
    }

    public func messages(afterMs: Int64?) throws -> [MessageItem] {
        var all: [MessageItem] = []
        try forEachPage(afterMs: afterMs) { all.append(contentsOf: $0) }
        return all
    }

    /// Rows come in (date, ROWID) order, a page at a time; each page starts
    /// after the last row of the one before.
    private static let selectColumns = """
        SELECT m.ROWID, m.guid, m.text, m.attributedBody, m.is_from_me, m.service, m.date,
               h.id, c.chat_identifier, c.display_name
        FROM message m
        LEFT JOIN chat c ON c.ROWID = (SELECT cmj.chat_id FROM chat_message_join cmj
                                       WHERE cmj.message_id = m.ROWID ORDER BY cmj.chat_id LIMIT 1)
        LEFT JOIN handle h ON h.ROWID = m.handle_id
        WHERE (m.date > ?1 OR (m.date = ?1 AND m.ROWID > ?2))
        """
    /// The cutoff in both units a date may be stored in.
    private static let afterCutoff = """
         AND ((m.date >= 100000000000 AND m.date > ?4) OR (m.date < 100000000000 AND m.date > ?5))
        """
    private static let order = " ORDER BY m.date, m.ROWID LIMIT ?3"

    public func forEachPage(afterMs: Int64?, _ body: ([MessageItem]) throws -> Void) throws {
        rowsRead = 0
        skipped = 0
        let db = try open()
        defer { sqlite3_close_v2(db) }
        let sql = Self.selectColumns + (afterMs == nil ? "" : Self.afterCutoff) + Self.order
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let prepared = sqlite3_prepare_v2(db, sql, -1, &stmt, nil)
        guard prepared == SQLITE_OK else { throw Self.error(prepared, db) }

        var lastDate = Int64.min
        var lastRowID = Int64.min
        while true {
            sqlite3_reset(stmt)
            sqlite3_clear_bindings(stmt)
            sqlite3_bind_int64(stmt, 1, lastDate)
            sqlite3_bind_int64(stmt, 2, lastRowID)
            sqlite3_bind_int64(stmt, 3, Int64(Self.pageSize))
            if let afterMs {
                sqlite3_bind_int64(stmt, 4, AppleDate.appleNanoseconds(fromUnixMs: afterMs))
                sqlite3_bind_int64(stmt, 5, AppleDate.appleSeconds(fromUnixMs: afterMs))
            }
            var page: [MessageItem] = []
            var rowsInPage = 0
            while true {
                let rc = sqlite3_step(stmt)
                if rc == SQLITE_DONE { break }
                guard rc == SQLITE_ROW else { throw Self.error(rc, db) }
                rowsInPage += 1
                rowsRead += 1
                let rowID = sqlite3_column_int64(stmt, 0)
                let rawDate = sqlite3_column_int64(stmt, 6)
                lastDate = rawDate
                lastRowID = rowID
                let dateMs = AppleDate.unixMs(fromApple: rawDate)
                onRowRead?(rowID, dateMs)
                guard let item = Self.item(stmt, dateMs: dateMs) else {
                    skipped += 1
                    continue
                }
                page.append(item)
            }
            if !page.isEmpty { try body(page) }
            if rowsInPage < Self.pageSize { break }
        }
    }

    /// The message in the current row, or nil when it has no guid or no
    /// text to recover.
    private static func item(_ stmt: OpaquePointer?, dateMs: Int64) -> MessageItem? {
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

    /// The database, opened read-only. A file that is not there is
    /// `missing`; one that is there (or whose folder cannot even be looked
    /// into) but cannot be opened for want of permission is
    /// `fullDiskAccess`.
    private func open() throws -> OpaquePointer {
        var info = stat()
        if stat(path, &info) != 0 {
            let err = errno
            if err == EPERM || err == EACCES { throw MessagesReadError.fullDiskAccess }
            if err == ENOENT || err == ENOTDIR { throw MessagesReadError.missing }
            throw MessagesReadError.sqlite(SQLITE_CANTOPEN)
        }
        var db: OpaquePointer?
        let rc = sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil)
        guard rc == SQLITE_OK, let handle = db else {
            let failure = Self.error(rc, db)
            sqlite3_close_v2(db)
            throw failure
        }
        sqlite3_busy_timeout(handle, 5000)
        return handle
    }

    /// The error for result code `rc` on `db`: a refusal for want of
    /// permission is `fullDiskAccess`, anything else `sqlite`.
    private static func error(_ rc: Int32, _ db: OpaquePointer?) -> MessagesReadError {
        let primary = rc & 0xFF
        let systemErrno = db.map { sqlite3_system_errno($0) } ?? 0
        if primary == SQLITE_CANTOPEN || primary == SQLITE_PERM || primary == SQLITE_AUTH
            || systemErrno == EPERM || systemErrno == EACCES {
            return .fullDiskAccess
        }
        return .sqlite(rc)
    }
}

extension Mirrors {
    /// The most characters one message's content keeps.
    public static let messageMaxCharacters = 20_000

    /// Records a batch of the Messages mirror holds.
    static let messagesBatchSize = 500

    /// Messages mirror: one record per message in chat.db, or only those
    /// dated since the mirror's watermark (less the overlap) once it has
    /// synced. Returns false only when a batch write failed: no Full Disk
    /// Access, a missing database, a timeout or a read that stopped is the
    /// mirror's reason, and the crawl goes on.
    @discardableResult
    public static func messages(staging: URL, jobID: String, seq: SeqCounter,
                                progress: @escaping (String, Int, Int) -> Void,
                                source: MessagesSource = ChatDatabase(),
                                watermarkMs: Int64? = MirrorLog.shared.watermark(for: .messages)) -> Bool {
        run(.messages, progress: progress) {
            messagesOutcome(staging: staging, jobID: jobID, seq: seq, source: source, watermarkMs: watermarkMs)
        }
    }

    /// A batch that could not be written stops the read.
    private struct StagingFailed: Error {}

    /// The Messages mirror's run, without the deadline and the record
    /// around it.
    static func messagesOutcome(staging: URL, jobID: String, seq: SeqCounter,
                                source: MessagesSource, watermarkMs: Int64?) -> MirrorOutcome {
        var staged = 0
        let outcome: MirrorOutcome
        do {
            // the same rule as Notes (dec-agt5y6): the watermark less the overlap
            try source.forEachPage(afterMs: NotesDelta.cutoff(watermarkMs: watermarkMs)) { page in
                var start = 0
                while start < page.count {
                    let end = min(start + messagesBatchSize, page.count)
                    let records = page[start..<end].map(messageRecord)
                    guard write(records, staging: staging, jobID: jobID, seq: seq) else { throw StagingFailed() }
                    staged += records.count
                    start = end
                }
            }
            outcome = .synced(rows: staged)
        } catch is StagingFailed {
            outcome = .writeFailed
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
