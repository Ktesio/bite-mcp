// Finding and reading one message's `.emlx` file under Mail's folder
// (int-p4r0ks ac2, ac4): the message's row id gives its mailbox url, its
// candidate file numbers and what the row says of the message (date sent,
// sender address, stored Message-ID) from the Envelope Index, through
// `MailDiskReader`'s read-only connection; the folders come from the url and
// each number. The bytes go to `MailEmlx.parse`; nothing here builds a reply.
//
// Mail names a message's file sometimes by `messages.remote_id` (the IMAP
// uid) and sometimes by its row id, both within one mailbox (seen on a
// macOS 27 Mac). So both are candidates (`fileNumbers`), and a file found
// under either name may be another message's: it is served only when its
// own headers prove
// it is the row's message (`MailEmlxIdentity.matches`, asm-w472g6), checked
// in `fetch`, the one place `mail.disk_message_get` and the disk crawl's
// bodies both go through. The layout lives in one injectable value,
// `MailEmlxLayout`; the folders were measured on a real Mac:
//  - a mailbox `imap://<ACCOUNT>/<a>/<b>` is the folder `<ACCOUNT>/<a>.mbox/<b>.mbox`
//    under the resolved `V<n>`, each url component percent-decoded;
//  - inside it a store folder (a GUID) holds `Data/<d…>/Messages/<n>.emlx`,
//    the digit folders being floor(n / 1000) written least significant
//    digit first, none below 1000 (49371 is `Data/9/4/Messages`);
//  - a body not fully downloaded is `<n>.partial.emlx`; it is read like the
//    full file and served when it holds the message's text
//    (`MailEmlxLocate.message(_:partial:)`, the one rule for it).
// Only those paths are read, under the mailbox's store folders (GUID names
// first, so a store is not missed behind thousands of other entries): there
// is no search, so an attachment is never taken for the
// message's file, and a copy in another store folder is served only when it
// too proves to be the message. The probe option (`bite-crawl
// --mail-disk-probe --emlx`) reports whether a candidate exists, by shape,
// and reads no file's bytes.

import Foundation
import SQLite3

/// Why no `.emlx` bytes came back. `token` is the reason a caller reports when
/// it falls back to Apple Events: the locator's own (`partial`, `missing`,
/// `unreadable`, `malformed`, `too_large`), the parser's (`malformed`,
/// `too_large`, `truncated`, `unsupported`, through `init(_: MailEmlxError)`)
/// and the database reader's (`no_access`, `not_found`, `unknown_schema`,
/// `open_failed`, `query_error`, `account_names_unavailable`).
public enum MailEmlxReadError: String, Error, CaseIterable {
    /// The message's `<n>.partial.emlx` does not hold its text (no body, a
    /// text part emptied out), or the parser refuses a partial file and no
    /// other file is the message's: the body is not fully downloaded.
    case partial
    /// No file for the message: no such row, no mailbox for it, no mailbox
    /// folder, no candidate file under it (not downloaded yet), or none
    /// whose headers prove it is the row's message.
    case missing
    /// The file system refused a folder or the file (EPERM, EACCES), or the
    /// file stage did not answer within its deadline.
    case unreadable
    /// A hostile shape: a mailbox url or name that would leave its folder, a
    /// link on the path or as the file, a file that is not a regular file, or
    /// one that changed while it was read. From the parser: not an .emlx it reads.
    case malformed
    /// The file is larger than `MailEmlxLocate.maxFileBytes` (never read), or
    /// the parser's bounds were exceeded.
    case tooLarge = "too_large"
    case truncated
    case unsupported
    case noAccess = "no_access"
    case notFound = "not_found"
    case unknownSchema = "unknown_schema"
    case openFailed = "open_failed"
    case queryError = "query_error"
    case accountNamesUnavailable = "account_names_unavailable"

    public var token: String { rawValue }

    /// The reader's failure, same token.
    public init(_ error: MailDiskReadError) {
        self = MailEmlxReadError(rawValue: error.rawValue) ?? .openFailed
    }

    /// The parser's failure, same token.
    public init(_ error: MailEmlxError) {
        self = MailEmlxReadError(rawValue: error.rawValue) ?? .malformed
    }
}

/// Where Mail keeps a message's file: the one place the layout is assumed
/// (asm-kmhj1p). Every name it returns is checked again before it is walked.
public struct MailEmlxLayout {
    /// The folders, under the resolved `V<n>`, of the mailbox with this url;
    /// throws `MailEmlxReadError` when the url cannot be one.
    public var mailboxFolders: (String) throws -> [String]
    /// The folders, under a store folder of the mailbox, that hold the file.
    public var messageFolders: (Int64) -> [String]
    /// The file's name and the partial file's name.
    public var fileNames: (Int64) -> (full: String, partial: String)

    public init(mailboxFolders: @escaping (String) throws -> [String],
                messageFolders: @escaping (Int64) -> [String],
                fileNames: @escaping (Int64) -> (full: String, partial: String)) {
        self.mailboxFolders = mailboxFolders
        self.messageFolders = messageFolders
        self.fileNames = fileNames
    }

    public static let standard = MailEmlxLayout(
        mailboxFolders: { try MailEmlxLocate.mailboxFolders(url: $0) },
        messageFolders: { ["Data"] + MailEmlxLocate.digitFolders(rowid: $0) + ["Messages"] },
        fileNames: { ("\($0).emlx", "\($0).partial.emlx") })
}

/// A file found for a message (lstat said a regular file).
public struct MailEmlxLocation: Equatable {
    public enum Kind: String { case emlx, partial }
    public enum Via: String { case computed }

    /// Absolute, under the resolved `V<n>`. Never printed or returned to a client.
    public let path: String
    /// The names from the resolved `V<n>` to the file, the file's last.
    public let relative: [String]
    public let kind: Kind
    public let via: Via
    /// st_size by lstat.
    public let size: Int64
    /// The candidate number the file is named by.
    public let number: Int64
    let device: Int32
    let inode: UInt64
}

/// The files found at a message's computed paths, not yet read: every full
/// `.emlx` first, then every `.partial.emlx`, each group in candidate-number
/// then store-folder order. `failure` is the first candidate path that was
/// refused (a link, a refusal, a file that is not a regular file), kept for
/// when no file proves to be the message.
struct MailEmlxCandidates {
    let files: [MailEmlxLocation]
    let failure: MailEmlxReadError?
}

/// What a message's row says of it, for telling its file from another
/// message's (asm-w472g6): the candidate file numbers come from `rowid` and
/// `remoteID`, and a file is the message's only when `matches` says so.
public struct MailEmlxIdentity: Equatable {
    public let rowid: Int64
    /// `messages.remote_id`, 0 when NULL.
    public let remoteID: Int64
    /// `messages.date_sent` as unix seconds; nil when NULL or 0.
    public let dateSent: Int64?
    /// The sender's address (`messages.sender` -> `addresses.address`); nil when none.
    public let sender: String?
    /// The stored Message-ID header (`message_global_data.message_id_header`
    /// joined on `messages.global_message_id`); nil when the database has none.
    public let messageID: String?
    /// The subject, prefix and all ("Re: Invoice"); "" when the row has none.
    public let subject: String

    public init(rowid: Int64, remoteID: Int64, dateSent: Int64?, sender: String?, messageID: String?,
                subject: String = "") {
        self.rowid = rowid
        self.remoteID = remoteID
        self.dateSent = dateSent.flatMap { $0 > 0 ? $0 : nil }
        self.sender = sender
        self.messageID = messageID
        self.subject = subject
    }

    /// The numbers the file may be named by: remote_id (when > 0), then the
    /// row id, distinct.
    public var numbers: [Int64] { MailEmlxLocate.fileNumbers(rowid: rowid, remoteID: remoteID) }

    /// The most a file's Date may differ from `date_sent`, in seconds.
    public static let dateToleranceSec: Double = 1

    /// The id inside the first `<...>` (a header may add a comment after
    /// it), else the whole value, lowercased; nil when nothing is left.
    static func normalized(messageID raw: String?) -> String? {
        guard var s = raw?.trimmingCharacters(in: .whitespacesAndNewlines) else { return nil }
        if let open = s.firstIndex(of: "<"), let close = s[open...].firstIndex(of: ">") {
            s = String(s[s.index(after: open)..<close])
        }
        s = s.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return s.isEmpty ? nil : s
    }

    static func normalized(address raw: String?) -> String? {
        guard let s = raw?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(), !s.isEmpty else { return nil }
        return s
    }

    /// Runs of blanks as one space, lowercased, at most as long as the
    /// database side is read.
    static func normalized(subject raw: String?) -> String {
        let words = String((raw ?? "").prefix(MailDiskReader.maxText)).split(whereSeparator: { $0.isWhitespace })
        return words.joined(separator: " ").lowercased()
    }

    /// The file is this row's message. When the stored and the file's
    /// Message-ID are both non-empty they must be equal; a Message-ID is
    /// written by the sender, though, so a file whose date and From address
    /// both contradict the row is refused all the same. Without a
    /// Message-ID on one side, the date (within `dateToleranceSec` of
    /// `date_sent`), the From address and the subject must all agree.
    public func matches(_ file: MailEmlxHeaderIdentity) -> Bool {
        // nil when either side does not say
        var sameDate: Bool?
        if let sent = dateSent, let date = file.date {
            sameDate = abs(date.timeIntervalSince1970 - Double(sent)) <= Self.dateToleranceSec
        }
        var sameSender: Bool?
        if let want = Self.normalized(address: sender), let have = Self.normalized(address: file.fromAddress) {
            sameSender = want == have
        }
        if let stored = Self.normalized(messageID: messageID), let own = Self.normalized(messageID: file.messageID) {
            return stored == own && !(sameDate == false && sameSender == false)
        }
        return sameDate == true && sameSender == true
            && Self.normalized(subject: subject) == Self.normalized(subject: file.subject)
    }
}

/// One message's file, read, with what the row says of the message.
public struct MailEmlxFile: Equatable {
    /// The whole file, for `MailEmlxLocate.message(_:partial:)`.
    public let data: Data
    public let via: MailEmlxLocation.Via
    /// The file is the `.partial.emlx`: served only when it holds the text.
    public let partial: Bool
    /// The mailbox's name (the last decoded url component).
    public let mailbox: String
    /// The id of the account in the mailbox url (a UUID for an IMAP account);
    /// never returned to a client, only resolved to a name to compare.
    public let accountID: String
    public let read: Bool
    public let flagged: Bool
    /// messages.date_received read as unix seconds; nil when NULL or 0.
    public let dateReceived: Date?
}

public enum MailEmlxLocate {
    /// Bytes beyond the message a file may hold: the length line and the
    /// trailing property list.
    public static let slackBytes = 1024 * 1024
    /// The largest file read; a larger one is `too_large` before a byte is read.
    public static let maxFileBytes = MailEmlx.maxMessageBytes + slackBytes
    /// Store folders of one mailbox the computed path is tried under.
    public static let maxStoreFolders = 16
    /// Entries of a mailbox folder read while looking for its store folders
    /// (any kind; folders also count against `storeMaxFolders`).
    public static let storeScanMaxEntries = 100_000
    /// Folders of a mailbox folder looked at for its store folders.
    public static let storeMaxFolders = 10_000
    /// The whole file stage of one read (locate, search, read).
    public static let fileDeadlineMs = 3000
    /// Messages the probe looks at when none is asked, and at most.
    public static let probeDefaultCount = 5
    public static let probeMaxCount = 20

    /// The probe's message count from `bite-crawl`'s arguments: the integer
    /// after `--emlx-count`, clamped to 1...`probeMaxCount`; the default when
    /// the flag is absent or its value missing or not an integer (the probe
    /// prints its JSON and exits 0 whatever it is given). The value is only
    /// read, so a flag after `--emlx-count` is still seen as a flag.
    public static func probeCount(arguments: [String]) -> Int {
        guard let at = arguments.lastIndex(of: "--emlx-count") else { return probeDefaultCount }
        let next = arguments.index(after: at)
        guard next < arguments.endIndex, let n = Int(arguments[next]) else { return probeDefaultCount }
        return min(max(n, 1), probeMaxCount)
    }

    // ── the layout ──

    /// The numbers Mail may name a message's file by: `remoteID` when the
    /// row has one, then the row id, distinct and positive. Mail uses either
    /// within one mailbox, and a file named by one may be another message's
    /// (a row id can be another message's uid), so a candidate is served
    /// only once `MailEmlxIdentity.matches` proves it; an IMAP row with no
    /// uid tries its row id on the same terms.
    static func fileNumbers(rowid: Int64, remoteID: Int64) -> [Int64] {
        var out: [Int64] = []
        if remoteID > 0 { out.append(remoteID) }
        if rowid > 0, rowid != remoteID { out.append(rowid) }
        return out
    }

    /// floor(file number / 1000) as folders, least significant digit first; none
    /// below 1000.
    public static func digitFolders(rowid: Int64) -> [String] {
        var n = rowid / 1000
        var out: [String] = []
        while n > 0 {
            out.append(String(n % 10))
            n /= 10
        }
        return out
    }

    /// `<scheme>://<account>/<a>/<b>` as `[<account>, <a>.mbox, <b>.mbox]`,
    /// each component percent-decoded. A url with no `://`, no account or no
    /// path, or a component that is empty, undecodable, `.`, `..`, or holds
    /// `/` or NUL once decoded, is `malformed`.
    public static func mailboxFolders(url: String) throws -> [String] {
        guard let schemeEnd = url.range(of: "://") else { throw MailEmlxReadError.malformed }
        let rest = url[schemeEnd.upperBound...]
        guard let slash = rest.firstIndex(of: "/") else { throw MailEmlxReadError.malformed }
        let account = try decoded(rest[..<slash])
        let path = rest[rest.index(after: slash)...].split(separator: "/", omittingEmptySubsequences: false)
        guard !path.isEmpty else { throw MailEmlxReadError.malformed }
        return [account] + (try path.map { try decoded($0) + ".mbox" })
    }

    private static func decoded(_ component: Substring) throws -> String {
        guard let name = String(component).removingPercentEncoding, safe(name) else {
            throw MailEmlxReadError.malformed
        }
        return name
    }

    /// A name that stays in its folder: not empty, `.` or `..`, no `/`, no NUL.
    static func safe(_ name: String) -> Bool {
        !name.isEmpty && name != "." && name != ".." && !name.utf8.contains(UInt8(ascii: "/")) && !name.utf8.contains(0)
    }

    // ── locate ──

    private static func refused(_ err: Int32) -> Bool { err == EPERM || err == EACCES }

    /// `root` + `components`, every step a real directory (lstat, never a
    /// link): a link is `malformed`, a refusal `unreadable`, anything absent
    /// or not a directory `missing`.
    static func walk(_ root: String, _ components: [String]) -> Result<String, MailEmlxReadError> {
        // every name is checked before the first lstat, so a hostile one is
        // refused whether or not the folders before it exist
        guard components.allSatisfy(safe) else { return .failure(.malformed) }
        var path = root
        for name in components {
            path += "/" + name
            var info = stat()
            if lstat(path, &info) != 0 { return .failure(refused(errno) ? .unreadable : .missing) }
            switch info.st_mode & S_IFMT {
            case S_IFDIR: continue
            case S_IFLNK: return .failure(.malformed)
            default: return .failure(.missing)
            }
        }
        return .success(path)
    }

    enum Entry {
        case absent
        case regular(stat)
        case refusedAs(MailEmlxReadError)
    }

    /// The file `name` in `dir` by lstat: a regular file, absent, or refused
    /// (a link, a folder, a FIFO or any other kind is `malformed`).
    static func entry(_ dir: String, _ name: String) -> Entry {
        guard safe(name) else { return .refusedAs(.malformed) }
        var info = stat()
        if lstat(dir + "/" + name, &info) != 0 {
            let err = errno
            return refused(err) ? .refusedAs(.unreadable) : .absent
        }
        return info.st_mode & S_IFMT == S_IFREG ? .regular(info) : .refusedAs(.malformed)
    }

    /// A found file as a location, once its resolved path is inside `root`.
    private static func location(_ dir: String, _ rel: [String], _ name: String, _ info: stat,
                                 kind: MailEmlxLocation.Kind, via: MailEmlxLocation.Via, number: Int64,
                                 root: String) -> Result<MailEmlxLocation, MailEmlxReadError> {
        let path = dir + "/" + name
        guard let real = MailDisk.resolved(path) else { return .failure(refused(errno) ? .unreadable : .missing) }
        guard MailDisk.isInside(real, root) else { return .failure(.malformed) }
        return .success(MailEmlxLocation(path: path, relative: rel + [name], kind: kind, via: via,
                                         size: Int64(info.st_size), number: number,
                                         device: info.st_dev, inode: info.st_ino))
    }

    /// What a folder entry is, never through a link.
    enum EntryKind { case dir, link, other }

    /// The name and kind of a `readdir` entry (by d_type, lstat when the file
    /// system does not say).
    private static func named(_ item: UnsafeMutablePointer<dirent>, in dir: String) -> (name: String, kind: EntryKind) {
        let name = withUnsafeBytes(of: item.pointee.d_name) { raw -> String in
            String(decoding: raw.prefix(Int(item.pointee.d_namlen)), as: UTF8.self)
        }
        switch item.pointee.d_type {
        case UInt8(DT_DIR): return (name, .dir)
        case UInt8(DT_LNK): return (name, .link)
        case UInt8(DT_UNKNOWN):
            var info = stat()
            guard lstat(dir + "/" + name, &info) == 0 else { return (name, .other) }
            switch info.st_mode & S_IFMT {
            case S_IFDIR: return (name, .dir)
            case S_IFLNK: return (name, .link)
            default: return (name, .other)
            }
        default: return (name, .other)
        }
    }

    /// The entries of `dir` (`.` and `..` left out), at most `cap`, with
    /// their kinds. Nil with errno set when it cannot be listed.
    static func list(_ dir: String, cap: Int) -> [(name: String, kind: EntryKind)]? {
        guard let handle = opendir(dir) else { return nil }
        defer { closedir(handle) }
        var out: [(String, EntryKind)] = []
        var seen = 0
        while seen < cap, let item = readdir(handle) {
            seen += 1
            let entry = named(item, in: dir)
            if entry.name == "." || entry.name == ".." { continue }
            out.append(entry)
        }
        return out
    }

    /// The store folders of a mailbox folder, read incrementally: real
    /// folders that are not nested mailboxes, GUID-shaped names first (each
    /// group sorted), at most `maxStoreFolders`; and whether a link was met.
    /// Reading stops at `storeScanMaxEntries` entries, at `cap` folders, or
    /// once `maxStoreFolders` GUID-shaped folders are found, so a store is
    /// not missed behind many other entries. Nil with errno set when the
    /// folder cannot be listed.
    static func storeFolders(_ dir: String, cap: Int) -> (stores: [String], linkSeen: Bool)? {
        guard let handle = opendir(dir) else { return nil }
        defer { closedir(handle) }
        var guids: [String] = []
        var others: [String] = []
        var linkSeen = false
        var total = 0
        var folders = 0
        while total < storeScanMaxEntries, folders < cap, guids.count < maxStoreFolders, let item = readdir(handle) {
            total += 1
            let entry = named(item, in: dir)
            if entry.name == "." || entry.name == ".." { continue }
            switch entry.kind {
            case .link: linkSeen = true
            case .other: continue
            case .dir:
                folders += 1
                guard !entry.name.hasSuffix(".mbox"), safe(entry.name) else { continue }
                if isUUID(entry.name) {
                    guids.append(entry.name)
                } else if others.count < maxStoreFolders {
                    others.append(entry.name)
                }
            }
        }
        return (Array((guids.sorted() + others.sorted()).prefix(maxStoreFolders)), linkSeen)
    }

    /// The candidate files of a message under the resolved `root` (`V<n>`):
    /// for each of `numbers`, the computed path under each store folder and
    /// nowhere else, so a file off those paths (an attachment) is never
    /// taken for the message's. Nothing here says a file is the message's:
    /// `fetch` reads the candidates and keeps one only when its headers
    /// match the row. In one store folder a full file stands for its number
    /// and the partial beside it is not looked at. A candidate path that is
    /// refused (a link, EPERM, not a regular file) is remembered and the
    /// others still tried. No file at all: the first such refusal, else
    /// `malformed` after a link among the store folders, else `missing`.
    /// Only lstat and realpath: no file is opened.
    static func locate(numbers: [Int64], mailboxURL: String, root: String,
                       layout: MailEmlxLayout = .standard) -> Result<MailEmlxCandidates, MailEmlxReadError> {
        let numbers = numbers.filter { $0 > 0 }
        guard !numbers.isEmpty else { return .failure(.missing) }
        let mailbox: [String]
        do { mailbox = try layout.mailboxFolders(mailboxURL) } catch {
            return .failure(error as? MailEmlxReadError ?? .malformed)
        }
        guard !mailbox.isEmpty else { return .failure(.malformed) }
        for number in numbers {
            let names = layout.fileNames(number)
            guard safe(names.full), safe(names.partial) else { return .failure(.malformed) }
        }

        let mboxPath: String
        switch walk(root, mailbox) {
        case .failure(let error): return .failure(error)
        case .success(let path): mboxPath = path
        }

        // the computed paths, under the store folders (real directories that
        // are not nested mailboxes, GUID names first)
        guard let scan = storeFolders(mboxPath, cap: storeMaxFolders) else {
            return .failure(refused(errno) ? .unreadable : .missing)
        }
        var fulls: [MailEmlxLocation] = []
        var partials: [MailEmlxLocation] = []
        var failure: MailEmlxReadError?
        func refuse(_ error: MailEmlxReadError) { if failure == nil { failure = error } }
        for number in numbers {
            let names = layout.fileNames(number)
            for store in scan.stores {
                let rel = mailbox + [store] + layout.messageFolders(number)
                let dir: String
                switch walk(root, rel) {
                case .failure(.missing): continue
                case .failure(let error): refuse(error); continue
                case .success(let path): dir = path
                }
                switch entry(dir, names.full) {
                case .regular(let info):
                    switch location(dir, rel, names.full, info, kind: .emlx, via: .computed, number: number, root: root) {
                    case .success(let found): fulls.append(found)
                    case .failure(let error): refuse(error)
                    }
                case .refusedAs(let error): refuse(error)
                case .absent: break
                }
                // beside a full file too: that one may be another message's
                switch entry(dir, names.partial) {
                case .regular(let info):
                    switch location(dir, rel, names.partial, info, kind: .partial, via: .computed, number: number, root: root) {
                    case .success(let found): partials.append(found)
                    case .failure(let error): refuse(error)
                    }
                case .refusedAs(let error): refuse(error)
                case .absent: break
                }
            }
        }
        let files = fulls + partials
        if files.isEmpty { return .failure(failure ?? (scan.linkSeen ? .malformed : .missing)) }
        return .success(MailEmlxCandidates(files: files, failure: failure))
    }

    // ── read ──

    /// The located file's bytes: re-resolved inside `root`, opened
    /// read-only without following a link, the same inode as when it was
    /// found, a regular file no larger than `maxBytes`, read whole and
    /// unchanged while read, and opened at a path (F_GETPATH) inside
    /// `root`. `beforeOpen` lets a test change the folders between the
    /// realpath check and the open, `afterOpen` the file between the stat
    /// and the read.
    static func read(_ found: MailEmlxLocation, root: String, maxBytes: Int = maxFileBytes,
                     beforeOpen: (() -> Void)? = nil,
                     afterOpen: (() -> Void)? = nil) -> Result<Data, MailEmlxReadError> {
        guard let real = MailDisk.resolved(found.path) else { return .failure(refused(errno) ? .unreadable : .missing) }
        guard MailDisk.isInside(real, root) else { return .failure(.malformed) }
        beforeOpen?()
        let fd = Darwin.open(found.path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        if fd < 0 {
            let err = errno
            if err == ELOOP { return .failure(.malformed) }
            if err == ENOENT || err == ENOTDIR { return .failure(.missing) }
            return .failure(.unreadable)
        }
        defer { Darwin.close(fd) }
        var info = stat()
        guard fstat(fd, &info) == 0 else { return .failure(.unreadable) }
        guard info.st_mode & S_IFMT == S_IFREG, info.st_dev == found.device, info.st_ino == found.inode,
              info.st_size >= 0 else { return .failure(.malformed) }
        // O_NOFOLLOW guards the last name only: where the kernel says the
        // open file is must still be inside Mail's folder
        var opened = [CChar](repeating: 0, count: Int(MAXPATHLEN))
        guard fcntl(fd, F_GETPATH, &opened) != -1 else { return .failure(.malformed) }
        let openedPath = opened.withUnsafeBufferPointer { String(cString: $0.baseAddress!) }
        guard MailDisk.isInside(openedPath, root) else { return .failure(.malformed) }
        guard info.st_size <= Int64(maxBytes) else { return .failure(.tooLarge) }
        afterOpen?()
        let size = Int(info.st_size)
        // one byte more than the size: a file that grew is seen
        var data = Data(count: size + 1)
        var total = 0
        let ok = data.withUnsafeMutableBytes { buf -> Bool in
            guard let base = buf.baseAddress else { return false }
            while total < buf.count {
                let n = Darwin.read(fd, base + total, buf.count - total)
                if n < 0 {
                    if errno == EINTR { continue }
                    return false
                }
                if n == 0 { break }
                total += n
            }
            return true
        }
        guard ok else { return .failure(.unreadable) }
        var after = stat()
        guard total == size, fstat(fd, &after) == 0, after.st_size == info.st_size,
              after.st_mtimespec.tv_sec == info.st_mtimespec.tv_sec,
              after.st_mtimespec.tv_nsec == info.st_mtimespec.tv_nsec else { return .failure(.malformed) }
        data.count = size
        return .success(data)
    }

    /// The message's own file, the one place a file is proved to be the
    /// row's (asm-w472g6), for `mail.disk_message_get` and the disk crawl's
    /// bodies alike: every candidate `locate` found for `identity.numbers`
    /// is read in its order (full files before partial ones) and the first
    /// whose top headers `identity.matches` is returned, a partial one with
    /// `partial` true (whether its bytes are served is
    /// `message(_:partial:)`'s call). Copies in two store folders that both
    /// match are the same message. When none matches: the first candidate
    /// that could not be checked keeps its token (a refused path from
    /// `locate`, then a read or header failure in candidate order; a partial
    /// file whose headers the parser refuses is `partial`), else `missing`.
    /// The caller bounds the whole of it by `fileDeadlineMs`.
    static func fetch(identity: MailEmlxIdentity, mailboxURL: String, root: String,
                      layout: MailEmlxLayout) -> Result<(data: Data, via: MailEmlxLocation.Via, partial: Bool), MailEmlxReadError> {
        let candidates: MailEmlxCandidates
        switch locate(numbers: identity.numbers, mailboxURL: mailboxURL, root: root, layout: layout) {
        case .failure(let error): return .failure(error)
        case .success(let found): candidates = found
        }
        var failure = candidates.failure
        for found in candidates.files {
            let data: Data
            switch read(found, root: root) {
            case .failure(let error):
                if failure == nil { failure = error }
                continue
            case .success(let bytes): data = bytes
            }
            let headers: MailEmlxHeaderIdentity
            do { headers = try MailEmlx.identity(data) } catch {
                if failure == nil {
                    failure = found.kind == .partial ? .partial : (error as? MailEmlxError).map { MailEmlxReadError($0) } ?? .malformed
                }
                continue
            }
            if identity.matches(headers) { return .success((data, found.via, found.kind == .partial)) }
        }
        return .failure(failure ?? .missing)
    }

    /// The one rule for what a read file serves (asm-r7d5kp), used by
    /// `mail.disk_message_get` and the disk crawl's bodies alike: a full
    /// `.emlx` is its parse (a refusal is the parser's token); a
    /// `.partial.emlx` is served only when it holds the message's text, a
    /// non-empty body with no text part that would have been the body
    /// emptied out (`MailEmlxMessage.bodyEmptied`), and is `partial`
    /// otherwise, a file the parser refuses included. Emptied attachments do
    /// not stop it: they are listed with a size from their header.
    public static func message(_ data: Data, partial: Bool) throws -> MailEmlxMessage {
        let parsed: MailEmlxMessage
        do { parsed = try MailEmlx.parse(data, partial: partial) } catch let e as MailEmlxError {
            throw partial ? MailEmlxReadError.partial : MailEmlxReadError(e)
        }
        if partial, parsed.body.isEmpty || parsed.bodyEmptied { throw MailEmlxReadError.partial }
        return parsed
    }

    // ── what the probe may say of a path ──

    /// The path's shape with every name replaced by its class: `uuid` (an
    /// account folder), `mbox`, `guid` (a UUID below a mailbox), `Data`,
    /// `Messages`, `digit`, otherwise `name`; the file is `ROWID.emlx`,
    /// `ROWID.partial.emlx` or `name`. No name, id or path survives.
    static func shape(_ relative: [String], names: (full: String, partial: String)) -> String {
        guard let file = relative.last else { return "" }
        var inMailbox = false
        var parts: [String] = []
        for name in relative.dropLast() {
            if name == "Data" || name == "Messages" {
                parts.append(name)
            } else if !name.isEmpty && name.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }) {
                parts.append("digit")
            } else if name.hasSuffix(".mbox") {
                inMailbox = true
                parts.append("mbox")
            } else if isUUID(name) {
                parts.append(inMailbox ? "guid" : "uuid")
            } else {
                parts.append("name")
            }
        }
        parts.append(file == names.full ? "ROWID.emlx" : file == names.partial ? "ROWID.partial.emlx" : "name")
        return parts.joined(separator: "/")
    }

    static func isUUID(_ s: String) -> Bool {
        let bytes = Array(s.utf8)
        guard bytes.count == 36 else { return false }
        for (i, b) in bytes.enumerated() {
            if i == 8 || i == 13 || i == 18 || i == 23 {
                if b != UInt8(ascii: "-") { return false }
            } else if !((b >= 0x30 && b <= 0x39) || (b >= 0x41 && b <= 0x46) || (b >= 0x61 && b <= 0x66)) {
                return false
            }
        }
        return true
    }

    /// `<1KB`, `<100KB`, `<1MB`, `<10MB` or `bigger`.
    static func sizeClass(_ size: Int64) -> String {
        switch size {
        case ..<1024: return "<1KB"
        case ..<(100 * 1024): return "<100KB"
        case ..<(1024 * 1024): return "<1MB"
        case ..<(10 * 1024 * 1024): return "<10MB"
        default: return "bigger"
        }
    }
}

/// One message as the probe saw it: never a name, id, path or value.
public struct MailEmlxProbeEntry: Equatable {
    public let found: Bool
    /// `emlx`, `partial` or `missing`.
    public let kind: String
    /// The path's shape (`MailEmlxLocate.shape`), nil when none was found.
    public let shape: String?
    /// `computed` or `search`, nil when none was found.
    public let via: String?
    /// The size class, nil when none was found.
    public let size: String?
    /// Why it would fall back: `too_large`, or the failure token when none
    /// was found; nil for a file the reader would read. A partial file is
    /// nil too (`kind` says `partial`): it is served when it holds the text,
    /// and the probe never reads a file's bytes to know.
    public let reason: String?
}

/// What `bite-crawl --mail-disk-probe --emlx` prints.
public struct MailEmlxProbeReport: Equatable {
    /// `ready`, or the token of what kept the database or the folder from being read.
    public let state: String
    public let messages: [MailEmlxProbeEntry]
    public let elapsedMs: Int
    /// `deadline` when the file stage ran out of time, else nil.
    public let stopped: String?

    /// One JSON object, sorted keys: `state`, `count`, `elapsed_ms`,
    /// `stopped` (null when none) and `messages`, each
    /// `{found, kind, shape, via, size, reason}` with null for what does not apply.
    public func json() -> String {
        let obj: [String: Any] = [
            "state": state,
            "count": messages.count,
            "elapsed_ms": elapsedMs,
            "stopped": stopped ?? NSNull(),
            "messages": messages.map { m -> [String: Any] in
                ["found": m.found, "kind": m.kind, "shape": m.shape ?? NSNull(), "via": m.via ?? NSNull(),
                 "size": m.size ?? NSNull(), "reason": m.reason ?? NSNull()]
            },
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys, .withoutEscapingSlashes]),
              let text = String(data: data, encoding: .utf8) else {
            return "{\"state\":\"\(state)\"}"
        }
        return text
    }
}

extension MailDiskReader {
    /// What the row of one message gives the locator and the reply.
    struct EmlxRow {
        let rowid: Int64
        /// The candidate numbers and what the row says of the message.
        let identity: MailEmlxIdentity
        let url: String?
        let read: Bool
        let flagged: Bool
        let dateReceived: Date?
    }

    /// Whether the database holds each message's stored Message-ID:
    /// `message_global_data.message_id_header` and
    /// `messages.global_message_id`, joined `message_global_data.ROWID =
    /// messages.global_message_id`. Optional and asked at run time, never a
    /// required column of a layout: without it a file is matched by its
    /// date and sender alone. One statement; nothing is read but names.
    static func hasStoredMessageID(_ db: OpaquePointer) throws -> Bool {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        let sql = "SELECT (SELECT COUNT(*) FROM pragma_table_info('message_global_data') WHERE name = 'message_id_header')"
            + " + (SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'global_message_id')"
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK,
              sqlite3_step(stmt) == SQLITE_ROW else { throw MailDiskReadError.queryError }
        return sqlite3_column_int64(stmt, 0) == 2
    }

    /// The row's select: its mailbox url, marks, dates, uid and sender
    /// address, and with `storedID` the stored Message-ID (column 9).
    static func emlxSelect(storedID: Bool) -> String {
        "SELECT m.ROWID, b.url, m.read, m.flagged, m.date_received, m.remote_id, m.date_sent, a.address, "
            + MailDiskReader.subjectExpr
            + (storedID ? ", g.message_id_header " : " ")
            + "FROM messages m LEFT JOIN mailboxes b ON b.ROWID = m.mailbox LEFT JOIN addresses a ON a.ROWID = m.sender "
            + "LEFT JOIN subjects s ON s.ROWID = m.subject "
            + (storedID ? "LEFT JOIN message_global_data g ON g.ROWID = m.global_message_id " : "")
    }

    /// The text of a column, nil when NULL.
    static func columnText(_ stmt: OpaquePointer?, _ column: Int32) -> String? {
        guard sqlite3_column_type(stmt, column) != SQLITE_NULL, let p = sqlite3_column_text(stmt, column) else { return nil }
        return String(decoding: UnsafeBufferPointer(start: p, count: Int(sqlite3_column_bytes(stmt, column))), as: UTF8.self)
    }

    /// The rows of `emlxSelect` + `clause`, whose parameters are all integers.
    func emlxRows(_ db: OpaquePointer, _ clause: String, _ values: [Int64]) throws -> [EmlxRow] {
        let storedID = try Self.hasStoredMessageID(db)
        let sql = Self.emlxSelect(storedID: storedID) + clause
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, sql, -1, &stmt, nil) == SQLITE_OK else { throw MailDiskReadError.queryError }
        for (i, v) in values.enumerated() where sqlite3_bind_int64(stmt, Int32(i + 1), v) != SQLITE_OK {
            throw MailDiskReadError.queryError
        }
        var out: [EmlxRow] = []
        while true {
            let rc = sqlite3_step(stmt)
            if rc == SQLITE_DONE { break }
            guard rc == SQLITE_ROW else { throw MailDiskReadError.queryError }
            let url = Self.columnText(stmt, 1)
            let received = sqlite3_column_int64(stmt, 4)
            let rowid = sqlite3_column_int64(stmt, 0)
            let identity = MailEmlxIdentity(rowid: rowid, remoteID: sqlite3_column_int64(stmt, 5),
                                            dateSent: sqlite3_column_int64(stmt, 6), sender: Self.columnText(stmt, 7),
                                            messageID: storedID ? Self.columnText(stmt, 9) : nil,
                                            subject: Self.columnText(stmt, 8) ?? "")
            out.append(EmlxRow(rowid: rowid, identity: identity, url: url,
                               read: sqlite3_column_int64(stmt, 2) != 0, flagged: sqlite3_column_int64(stmt, 3) != 0,
                               dateReceived: received > 0 ? Date(timeIntervalSince1970: TimeInterval(received)) : nil))
        }
        return out
    }

    /// The resolved `V<n>` the database is in, or the reader's failure.
    func mailRoot() -> Result<String, MailEmlxReadError> {
        switch MailDisk.locate(home: source.home) {
        case .success(let found): return .success(found.folder)
        case .failure(.noAccess): return .failure(.noAccess)
        case .failure: return .failure(.notFound)
        }
    }

    /// The `.emlx` bytes of the message with this row id, with the row's
    /// mailbox name, read and flagged marks and date received: the file
    /// `MailEmlxLocate.fetch` proves is the row's message. A
    /// `.partial.emlx` is returned with `partial` true, for
    /// `MailEmlxLocate.message(_:partial:)` to serve or refuse. Throws
    /// `MailEmlxReadError`: `missing` (no candidate, or none that matches),
    /// `unreadable`, `malformed`, `too_large`, or the reader's own token.
    /// Read-only; no Apple Event.
    public func emlx(rowid: Int64, layout: MailEmlxLayout = .standard) throws -> MailEmlxFile {
        let rows: [EmlxRow]
        do {
            rows = try withEnvelope { db, _ in try emlxRows(db, "WHERE m.ROWID = ?1", [rowid]) }
        } catch let error as MailDiskReadError {
            throw MailEmlxReadError(error)
        }
        guard let row = rows.first, let url = row.url else { throw MailEmlxReadError.missing }
        let root: String
        switch mailRoot() {
        case .failure(let error): throw error
        case .success(let r): root = r
        }
        let fetched = MailDisk.within(ms: MailEmlxLocate.fileDeadlineMs) {
            MailEmlxLocate.fetch(identity: row.identity, mailboxURL: url, root: root, layout: layout)
        }
        switch fetched {
        case .none: throw MailEmlxReadError.unreadable
        case .some(.failure(let error)): throw error
        case .some(.success(let (data, via, partial))):
            source.stats?.noteFileRead()
            return MailEmlxFile(data: data, via: via, partial: partial, mailbox: Self.split(url: url)?.name ?? "",
                                accountID: Self.split(url: url)?.account ?? "",
                                read: row.read, flagged: row.flagged, dateReceived: row.dateReceived)
        }
    }

    /// For the `count` newest messages that are not deleted (by row id, at
    /// most `MailEmlxLocate.probeMaxCount`): whether a candidate file exists
    /// for any of its numbers (a full one first), its path's shape and size
    /// class. Whether it is the message's is not known: that takes its
    /// bytes, and the probe never reads a file's bytes. Never a name, id,
    /// path or value. The file stage shares one
    /// `MailDisk.deadlineMs` budget.
    public func emlxProbe(count: Int = MailEmlxLocate.probeDefaultCount,
                          layout: MailEmlxLayout = .standard) -> MailEmlxProbeReport {
        let clock = source.clock
        let start = clock()
        func elapsed() -> Int {
            let now = clock()
            return now > start ? Int((now - start) / 1_000_000) : 0
        }
        func failed(_ token: String, stopped: String? = nil) -> MailEmlxProbeReport {
            MailEmlxProbeReport(state: token, messages: [], elapsedMs: elapsed(), stopped: stopped)
        }
        let n = min(max(count, 1), MailEmlxLocate.probeMaxCount)
        let rows: [EmlxRow]
        do {
            rows = try withEnvelope { db, _ in
                try emlxRows(db, "WHERE m.deleted = 0 ORDER BY m.ROWID DESC LIMIT ?1", [Int64(n)])
            }
        } catch {
            return failed((error as? MailDiskReadError)?.token ?? MailDiskReadError.queryError.token)
        }
        let root: String
        switch mailRoot() {
        case .failure(let error): return failed(error.token)
        case .success(let r): root = r
        }
        let ms = MailDisk.deadlineMs
        let done = MailDisk.within(ms: ms) { () -> ([MailEmlxProbeEntry], Bool) in
            let budget = MailDiskBudget(ms: ms, clock: clock)
            let entries = rows.map { row -> MailEmlxProbeEntry in
                guard let url = row.url else {
                    return MailEmlxProbeEntry(found: false, kind: "missing", shape: nil, via: nil, size: nil,
                                              reason: MailEmlxReadError.missing.token)
                }
                switch MailEmlxLocate.locate(numbers: row.identity.numbers, mailboxURL: url, root: root, layout: layout) {
                case .failure(let error):
                    return MailEmlxProbeEntry(found: false, kind: "missing", shape: nil, via: nil, size: nil,
                                              reason: error.token)
                case .success(let candidates):
                    let found = candidates.files[0]
                    // a partial file may be served (the probe reads no bytes to tell)
                    let reason: String? = found.size > Int64(MailEmlxLocate.maxFileBytes)
                        ? MailEmlxReadError.tooLarge.token : nil
                    return MailEmlxProbeEntry(found: true, kind: found.kind.rawValue,
                                              shape: MailEmlxLocate.shape(found.relative, names: layout.fileNames(found.number)),
                                              via: found.via.rawValue, size: MailEmlxLocate.sizeClass(found.size),
                                              reason: reason)
                }
            }
            return (entries, budget.expired)
        }
        guard let (entries, expired) = done else { return failed(MailDiskState.ready.rawValue, stopped: "deadline") }
        return MailEmlxProbeReport(state: MailDiskState.ready.rawValue, messages: entries, elapsedMs: elapsed(),
                                   stopped: expired ? "deadline" : nil)
    }
}
