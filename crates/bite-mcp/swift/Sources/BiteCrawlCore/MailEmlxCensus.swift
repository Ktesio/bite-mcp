import Foundation
import Darwin
import SQLite3

// `bite-crawl --mail-disk-probe --emlx-census [--emlx-count N]`: where Mail
// keeps its message files on this Mac, said in classes and counts only. Built
// after the first real-Mac run found none of the newest messages' files at
// the assumed path (asm-kmhj1p): this walks the folders and says what is
// there. No folder, account, mailbox or file name, no path, no message value
// is ever printed; every name is replaced by its class, and a number is
// printed only when it is a count or one of a message's id numbers (ROWID,
// remote_id, message_id, global_message_id, the range of file numbers).

public struct MailEmlxCensusReport: Equatable {
    public let state: String
    /// One entry per sampled message: how far its mailbox folders resolve and
    /// the shapes of every file named by one of its id numbers.
    public let messages: [[String: String]]
    /// shape of a folder -> [folders seen, folders whose files were counted, file class -> files]
    public let shapes: [String: [String: Int]]
    public let fileNumberMin: Int64?
    public let fileNumberMax: Int64?
    public let sampleRowIDs: [Int64]
    public let folders: Int
    public let stopped: String?
    public let elapsedMs: Int

    public func json() -> String {
        let obj: [String: Any] = [
            "state": state,
            "messages": messages,
            "shapes": shapes,
            "file_number_min": fileNumberMin.map { $0 as Any } ?? NSNull(),
            "file_number_max": fileNumberMax.map { $0 as Any } ?? NSNull(),
            "sample_row_ids": sampleRowIDs,
            "folders": folders,
            "stopped": stopped ?? NSNull(),
            "elapsed_ms": elapsedMs,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys, .withoutEscapingSlashes]),
              let text = String(data: data, encoding: .utf8) else {
            return "{\"state\":\"\(state)\"}"
        }
        return text
    }
}

extension MailEmlxLocate {
    /// Folder names that are Mail's own words, never a person's.
    static let publicNames: Set<String> = ["Data", "Messages", "Attachments", "MailData", "Bodies", "Headers", "Metadata"]

    /// Extensions of Mail's own files; any other may be part of a person's name.
    static let publicExtensions: Set<String> = ["emlx", "emlxpart", "plist", "db", "storedata"]

    static func allDigits(_ s: String) -> Bool {
        !s.isEmpty && s.utf8.allSatisfy { $0 >= 0x30 && $0 <= 0x39 }
    }

    /// A folder's class: its own word when it is Mail's, else `digit`, `mbox`,
    /// `uuid` (`guid` below a mailbox), `name`.
    static func folderClass(_ name: String, inMailbox: Bool) -> String {
        if publicNames.contains(name) { return name }
        if allDigits(name) { return "digit" }
        if name.hasSuffix(".mbox") { return "mbox" }
        if isUUID(name) { return inMailbox ? "guid" : "uuid" }
        return "name"
    }

    /// A file's class: `ROWID.emlx`, `ROWID.partial.emlx`, `ROWID`, the
    /// extension (`*.ext`, up to 10 letters or digits), or `name`.
    static func fileClass(_ name: String) -> String {
        if name.hasSuffix(".partial.emlx"), allDigits(String(name.dropLast(".partial.emlx".count))) { return "ROWID.partial.emlx" }
        if name.hasSuffix(".emlx"), allDigits(String(name.dropLast(".emlx".count))) { return "ROWID.emlx" }
        if allDigits(name) { return "ROWID" }
        if let dot = name.lastIndex(of: "."), dot != name.startIndex {
            let ext = name[name.index(after: dot)...]
            if (1...10).contains(ext.utf8.count), ext.utf8.allSatisfy({
                ($0 >= 0x30 && $0 <= 0x39) || ($0 >= 0x41 && $0 <= 0x5A) || ($0 >= 0x61 && $0 <= 0x7A)
            }), publicExtensions.contains(ext.lowercased()) { return "*." + ext.lowercased() }
        }
        return "name"
    }

    /// The leading digits of a file name, when there are any.
    static func leadingNumber(_ name: String) -> Int64? {
        let digits = name.prefix { $0.isASCII && $0.isNumber }
        return digits.isEmpty ? nil : Int64(digits)
    }
}

extension MailDiskReader {
    public static let censusMaxFolders = 60_000
    public static let censusMaxEntriesPerFolder = 20_000
    public static let censusSampleFolders = 40
    public static let censusMs = 120_000

    /// Walks the resolved `V<n>` folder (never through a link, never into
    /// `Attachments`) and reports what it found, for the `count` newest
    /// messages that are not deleted.
    public func emlxCensus(count: Int = MailEmlxLocate.probeDefaultCount) -> MailEmlxCensusReport {
        let clock = source.clock
        let start = clock()
        func elapsed() -> Int {
            let now = clock()
            return now > start ? Int((now - start) / 1_000_000) : 0
        }
        func failed(_ token: String) -> MailEmlxCensusReport {
            MailEmlxCensusReport(state: token, messages: [], shapes: [:], fileNumberMin: nil, fileNumberMax: nil,
                                 sampleRowIDs: [], folders: 0, stopped: nil, elapsedMs: elapsed())
        }
        let n = min(max(count, 1), MailEmlxLocate.probeMaxCount)
        let rows: [EmlxRow]
        do {
            rows = try withEnvelope { db, _ in
                try emlxRows(db, Self.emlxSelect + "WHERE m.deleted = 0 ORDER BY m.ROWID DESC LIMIT ?1", [Int64(n)])
            }
        } catch {
            return failed((error as? MailDiskReadError)?.token ?? MailDiskReadError.queryError.token)
        }
        let root: String
        switch mailRoot() {
        case .failure(let error): return failed(error.token)
        case .success(let r): root = r
        }

        // how far each message's mailbox folders resolve, and what the url looks like
        var perMessage: [[String: String]] = []
        for row in rows {
            var entry: [String: String] = ["row_id": String(row.rowid)]
            if let url = row.url {
                entry["url_scheme"] = url.range(of: "://").map { String(url[..<$0.lowerBound]) } ?? "none"
                if let parts = try? MailEmlxLocate.mailboxFolders(url: url) {
                    var path = root
                    var resolved = 0
                    for name in parts {
                        path += "/" + name
                        var info = stat()
                        guard lstat(path, &info) == 0, info.st_mode & S_IFMT == S_IFDIR else { break }
                        resolved += 1
                    }
                    entry["mailbox_components"] = String(parts.count)
                    entry["mailbox_components_found"] = String(resolved)
                    entry["account_folder_class"] = MailEmlxLocate.isUUID(parts[0]) ? "uuid" : "name"
                } else {
                    entry["mailbox_components"] = "unparsed"
                }
            } else {
                entry["url_scheme"] = "no_mailbox_row"
            }
            perMessage.append(entry)
        }

        // the id columns a file might be named by: ROWID, and the row's own
        // remote_id (an IMAP uid), message_id and global_message_id when the table has them
        var candidates: [Int64: [(index: Int, column: String)]] = [:]
        func addCandidate(_ number: Int64, _ index: Int, _ column: String) {
            guard number > 0 else { return }
            candidates[number, default: []].append((index, column))
        }
        for (i, row) in rows.enumerated() { addCandidate(row.rowid, i, "rowid") }
        let extra: [[Int64]]? = try? withEnvelope { db, _ in
            var out: [[Int64]] = []
            for row in rows {
                var stmt: OpaquePointer?
                defer { sqlite3_finalize(stmt) }
                guard sqlite3_prepare_v2(db, "SELECT remote_id, message_id, global_message_id FROM messages WHERE ROWID = ?1",
                                         -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
                sqlite3_bind_int64(stmt, 1, row.rowid)
                guard sqlite3_step(stmt) == SQLITE_ROW else { out.append([0, 0, 0]); continue }
                out.append((0..<3).map { sqlite3_column_int64(stmt, Int32($0)) })
            }
            return out
        }
        if let extra {
            for (i, values) in extra.enumerated() {
                perMessage[i]["remote_id"] = String(values[0])
                perMessage[i]["message_id"] = String(values[1])
                perMessage[i]["global_message_id"] = String(values[2])
                addCandidate(values[0], i, "remote_id")
                addCandidate(values[1], i, "message_id")
                addCandidate(values[2], i, "global_message_id")
            }
        } else {
            for i in 0..<perMessage.count { perMessage[i]["id_columns"] = "unreadable" }
        }
        var queue: [(path: String, classes: [String], inMailbox: Bool)] = [(root, [], false)]
        var head = 0
        var shapes: [String: [String: Int]] = [:]
        var sampled: [String: Int] = [:]
        var hits: [Int: [String]] = [:]
        var minNumber: Int64?
        var maxNumber: Int64?
        var folders = 0
        var stopped: String?
        while head < queue.count {
            if folders >= Self.censusMaxFolders { stopped = "folder_cap"; break }
            if elapsed() >= Self.censusMs { stopped = "deadline"; break }
            let (dir, classes, inMailbox) = queue[head]
            head += 1
            guard let entries = MailEmlxLocate.list(dir, cap: Self.censusMaxEntriesPerFolder) else { continue }
            folders += 1
            let shape = classes.isEmpty ? "(root)" : classes.joined(separator: "/")
            shapes[shape, default: [:]]["folders", default: 0] += 1
            let count = sampled[shape, default: 0]
            let countFiles = count < Self.censusSampleFolders
            if countFiles {
                sampled[shape] = count + 1
                shapes[shape]!["counted", default: 0] += 1
            }
            for item in entries {
                switch item.kind {
                case .link:
                    shapes[shape]!["links", default: 0] += 1
                case .dir:
                    guard item.name != "Attachments", MailEmlxLocate.safe(item.name) else { continue }
                    let cls = MailEmlxLocate.folderClass(item.name, inMailbox: inMailbox)
                    queue.append((dir + "/" + item.name, classes + [cls], inMailbox || cls == "mbox"))
                case .other:
                    let cls = MailEmlxLocate.fileClass(item.name)
                    if countFiles { shapes[shape]!["file " + cls, default: 0] += 1 }
                    if cls == "ROWID.emlx" || cls == "ROWID.partial.emlx", let number = MailEmlxLocate.leadingNumber(item.name) {
                        if minNumber == nil || number < minNumber! { minNumber = number }
                        if maxNumber == nil || number > maxNumber! { maxNumber = number }
                        for (which, column) in candidates[number] ?? [] where hits[which, default: []].count < 8 {
                            let folders = MailEmlxLocate.digitFolders(rowid: number).joined(separator: "/")
                            let inRightFolders = dir.hasSuffix("/Data/" + (folders.isEmpty ? "" : folders + "/") + "Messages")
                            hits[which, default: []].append("\(column) \(shape)/\(cls) digit_folders_match_number=\(inRightFolders)")
                        }
                    }
                }
            }
        }
        for (i, _) in rows.enumerated() {
            let found = hits[i] ?? []
            perMessage[i]["files_named_by_an_id"] = String(found.count)
            if !found.isEmpty { perMessage[i]["file_shapes"] = found.joined(separator: " | ") }
        }
        return MailEmlxCensusReport(state: MailDiskState.ready.rawValue, messages: perMessage, shapes: shapes,
                                    fileNumberMin: minNumber, fileNumberMax: maxNumber,
                                    sampleRowIDs: rows.map { $0.rowid }, folders: folders, stopped: stopped,
                                    elapsedMs: elapsed())
    }
}
