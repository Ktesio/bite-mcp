// Finding and reading one message's `.emlx` file under Mail's folder
// (int-p4r0ks ac2, ac4): the message's row id gives its mailbox url and its
// file number from the Envelope Index, through `MailDiskReader`'s read-only
// connection; the folders come from the url and the number. The bytes go to
// `MailEmlx.parse`; nothing here parses a message or builds a reply.
//
// The file number is `messages.remote_id` (the IMAP uid) where the row has
// one, else the row id, which is used only outside IMAP (`fileNumber`,
// dec-vhd3hr). The layout lives in one injectable value, `MailEmlxLayout`;
// the folders and the IMAP naming were measured on a real Mac, the naming of
// other accounts' files was not:
//  - a mailbox `imap://<ACCOUNT>/<a>/<b>` is the folder `<ACCOUNT>/<a>.mbox/<b>.mbox`
//    under the resolved `V<n>`, each url component percent-decoded;
//  - inside it a store folder (a GUID) holds `Data/<d…>/Messages/<n>.emlx`,
//    the digit folders being floor(n / 1000) written least significant
//    digit first, none below 1000 (49371 is `Data/9/4/Messages`);
//  - a body not fully downloaded is `<n>.partial.emlx`.
// The computed path is tried first, under the mailbox's store folders (GUID
// names first, so a store is not missed behind thousands of other entries);
// when it misses, or finds only a partial file, a bounded breadth-first
// search of the mailbox folder (nested `.mbox` folders left out) looks for
// either name in a `Messages` folder, never inside `Attachments` (an
// attachment may be called anything): a full file anywhere wins over a partial one. The probe option
// (`bite-crawl --mail-disk-probe --emlx`) reports which one found a file and
// the path's shape, so the layout can be corrected from what it prints.
//
// Safety (ac4): never a write, never a link followed. Every folder from the
// resolved `V<n>` down is checked with lstat and must be a real directory; a
// link on the computed path or as the file is refused at once (`malformed`).
// A link met while listing (a store folder, a folder the search would enter)
// is never entered, and when no file is found after it the answer is
// `malformed`, not `missing`: `missing` means nothing was there. A url
// component that decodes to an empty name, `.`, `..`, or one holding `/` or
// NUL is refused before any file call, and every name walked is checked
// again. The file must be a regular file by lstat, resolve inside the
// resolved `V<n>`, open with O_RDONLY | O_NOFOLLOW | O_NONBLOCK (never
// O_CREAT, never mmap), be the same inode by fstat, have the path the kernel
// reports for the open descriptor (F_GETPATH) inside the resolved `V<n>` (a
// parent swapped for a link after the check, which O_NOFOLLOW does not
// cover, is refused), be no larger than `maxFileBytes` before a byte is read,
// and read back exactly its size with size and mtime unchanged afterwards.
import Foundation
import SQLite3

/// Why no `.emlx` bytes came back. `token` is the reason a caller reports when
/// it falls back to Apple Events: the locator's own (`partial`, `missing`,
/// `unreadable`, `malformed`, `too_large`), the parser's (`malformed`,
/// `too_large`, `truncated`, `unsupported`, through `init(_: MailEmlxError)`)
/// and the database reader's (`no_access`, `not_found`, `unknown_schema`,
/// `open_failed`, `query_error`, `account_names_unavailable`).
public enum MailEmlxReadError: String, Error, CaseIterable {
    /// Only a `<n>.partial.emlx` exists: the body is not fully downloaded.
    case partial
    /// No file for the message: no such row, no mailbox for it, no mailbox
    /// folder, or neither file name under it (not downloaded yet).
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

/// How far the fallback search may go.
public struct MailEmlxSearchBounds: Equatable {
    /// Folders listed, the mailbox folder included.
    public var maxDirs: Int
    /// Entries read from one folder; the rest of it is not looked at.
    public var maxEntriesPerDir: Int
    /// Folders below the mailbox folder (a file in `GUID/Data/9/4/Messages` is at 6).
    public var maxDepth: Int
    /// Milliseconds the search may take.
    public var ms: Int

    public init(maxDirs: Int, maxEntriesPerDir: Int, maxDepth: Int, ms: Int) {
        self.maxDirs = maxDirs
        self.maxEntriesPerDir = maxEntriesPerDir
        self.maxDepth = maxDepth
        self.ms = ms
    }

    public static let standard = MailEmlxSearchBounds(
        maxDirs: MailEmlxLocate.searchMaxDirs, maxEntriesPerDir: MailEmlxLocate.searchMaxEntriesPerDir,
        maxDepth: MailEmlxLocate.searchMaxDepth, ms: MailEmlxLocate.searchMs)
}

/// A file found for a message (lstat said a regular file).
public struct MailEmlxLocation: Equatable {
    public enum Kind: String { case emlx, partial }
    public enum Via: String { case computed, search }

    /// Absolute, under the resolved `V<n>`. Never printed or returned to a client.
    public let path: String
    /// The names from the resolved `V<n>` to the file, the file's last.
    public let relative: [String]
    public let kind: Kind
    public let via: Via
    /// st_size by lstat.
    public let size: Int64
    let device: Int32
    let inode: UInt64
}

/// One message's file, read, with what the row says of the message.
public struct MailEmlxFile: Equatable {
    /// The whole file, for `MailEmlx.parse`.
    public let data: Data
    public let via: MailEmlxLocation.Via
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
    /// (any kind; folders also count against `maxEntriesPerDir`).
    public static let storeScanMaxEntries = 100_000
    public static let searchMaxDirs = 1024
    public static let searchMaxEntriesPerDir = 10_000
    public static let searchMaxDepth = 8
    public static let searchMs = 2000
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

    /// The number Mail names a message's file by (dec-vhd3hr): `remoteID`
    /// when the row has one, else the row id. An IMAP message with no uid has
    /// no file name of its own (a row id there could be another message's
    /// uid), so it is 0, which `locate` finds nothing for.
    static func fileNumber(rowid: Int64, remoteID: Int64, mailboxURL: String?) -> Int64 {
        if remoteID > 0 { return remoteID }
        return mailboxURL?.lowercased().hasPrefix("imap:") == true ? 0 : rowid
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
                                 kind: MailEmlxLocation.Kind, via: MailEmlxLocation.Via,
                                 root: String) -> Result<MailEmlxLocation, MailEmlxReadError> {
        let path = dir + "/" + name
        guard let real = MailDisk.resolved(path) else { return .failure(refused(errno) ? .unreadable : .missing) }
        guard MailDisk.isInside(real, root) else { return .failure(.malformed) }
        return .success(MailEmlxLocation(path: path, relative: rel + [name], kind: kind, via: via,
                                         size: Int64(info.st_size), device: info.st_dev, inode: info.st_ino))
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

    /// The message's file under the resolved `root` (`V<n>`): the computed
    /// path under each store folder first, then (on a miss or a partial
    /// file only) the bounded search. A full file anywhere wins over a
    /// partial one; a partial one is returned as found (`kind` partial) for
    /// the caller to refuse. Nothing found after a link was met is
    /// `malformed`; nothing found at all is `missing`.
    static func locate(rowid: Int64, mailboxURL: String, root: String, layout: MailEmlxLayout = .standard,
                       bounds: MailEmlxSearchBounds = .standard,
                       budget: MailDiskBudget) -> Result<MailEmlxLocation, MailEmlxReadError> {
        guard rowid > 0 else { return .failure(.missing) }
        let mailbox: [String]
        do { mailbox = try layout.mailboxFolders(mailboxURL) } catch {
            return .failure(error as? MailEmlxReadError ?? .malformed)
        }
        guard !mailbox.isEmpty else { return .failure(.malformed) }
        let names = layout.fileNames(rowid)
        guard safe(names.full), safe(names.partial) else { return .failure(.malformed) }

        let mboxPath: String
        switch walk(root, mailbox) {
        case .failure(let error): return .failure(error)
        case .success(let path): mboxPath = path
        }

        // the computed path, under the store folders (real directories that
        // are not nested mailboxes, GUID names first)
        guard let scan = storeFolders(mboxPath, cap: bounds.maxEntriesPerDir) else {
            return .failure(refused(errno) ? .unreadable : .missing)
        }
        var partial: MailEmlxLocation?
        var full: MailEmlxLocation?
        var holding = 0
        for store in scan.stores {
            let rel = mailbox + [store] + layout.messageFolders(rowid)
            let dir: String
            switch walk(root, rel) {
            case .failure(.missing): continue
            case .failure(let error): return .failure(error)
            case .success(let path): dir = path
            }
            switch entry(dir, names.full) {
            case .regular(let info):
                switch location(dir, rel, names.full, info, kind: .emlx, via: .computed, root: root) {
                case .success(let found): full = found
                case .failure(let error): return .failure(error)
                }
                holding += 1
                continue
            case .refusedAs(let error): return .failure(error)
            case .absent: break
            }
            switch entry(dir, names.partial) {
            case .regular(let info):
                switch location(dir, rel, names.partial, info, kind: .partial, via: .computed, root: root) {
                case .success(let found): partial = found
                case .failure(let error): return .failure(error)
                }
                holding += 1
            case .refusedAs(let error): return .failure(error)
            case .absent: break
            }
        }
        // a uid is unique per mailbox and UIDVALIDITY only: with the name in
        // two store folders nothing says which is this message's
        if holding > 1 { return .failure(.missing) }
        if let full { return .success(full) }
        // a partial file at the computed path does not end the look: a full
        // one elsewhere wins
        let searched = search(names: names, mboxPath: mboxPath, mailbox: mailbox, root: root, bounds: bounds,
                              budget: budget)
        if case .success(let found) = searched, found.kind == .emlx { return searched }
        if let partial { return .success(partial) }
        if case .failure(.missing) = searched, scan.linkSeen { return .failure(.malformed) }
        return searched
    }

    /// Breadth first from the mailbox folder, never into a link or a nested
    /// `.mbox`, within `bounds` and the budget; either name in any folder. A
    /// full file wins; then a partial one; then a refusal met on the way (a
    /// link anywhere is `malformed`); then `missing`.
    static func search(names: (full: String, partial: String), mboxPath: String, mailbox: [String], root: String,
                       bounds: MailEmlxSearchBounds, budget: MailDiskBudget) -> Result<MailEmlxLocation, MailEmlxReadError> {
        let deadline = MailDiskBudget(ms: min(bounds.ms, budget.remainingMs), clock: budget.clock)
        var queue: [(path: String, rel: [String], depth: Int)] = [(mboxPath, mailbox, 0)]
        var head = 0
        var listed = 0
        var partial: MailEmlxLocation?
        var refusal: MailEmlxReadError?
        while head < queue.count, listed < bounds.maxDirs, !deadline.expired {
            let (dir, rel, depth) = queue[head]
            head += 1
            guard let entries = list(dir, cap: bounds.maxEntriesPerDir) else {
                if refused(errno) { refusal = refusal ?? .unreadable }
                continue
            }
            listed += 1
            for item in entries {
                if item.kind == .link { refusal = refusal ?? .malformed }
                // only a `Messages` folder holds message files
                if rel.last == "Messages", item.name == names.full || item.name == names.partial {
                    let full = item.name == names.full
                    switch entry(dir, item.name) {
                    case .regular(let info):
                        switch location(dir, rel, item.name, info, kind: full ? .emlx : .partial, via: .search, root: root) {
                        case .success(let found):
                            if full { return .success(found) }
                            partial = partial ?? found
                        case .failure(let error): refusal = error
                        }
                    case .refusedAs(let error): refusal = error
                    case .absent: break
                    }
                    continue
                }
                guard item.kind == .dir, !item.name.hasSuffix(".mbox"), item.name != "Attachments", safe(item.name),
                      depth < bounds.maxDepth,
                      queue.count - head + listed < bounds.maxDirs else { continue }
                queue.append((dir + "/" + item.name, rel + [item.name], depth + 1))
            }
        }
        if let partial { return .success(partial) }
        return .failure(refusal ?? .missing)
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

    /// Locate, refuse a partial file, read.
    static func fetch(rowid: Int64, mailboxURL: String, root: String, layout: MailEmlxLayout,
                      bounds: MailEmlxSearchBounds, budget: MailDiskBudget) -> Result<(Data, MailEmlxLocation.Via), MailEmlxReadError> {
        switch locate(rowid: rowid, mailboxURL: mailboxURL, root: root, layout: layout, bounds: bounds, budget: budget) {
        case .failure(let error): return .failure(error)
        case .success(let found):
            guard found.kind == .emlx else { return .failure(.partial) }
            return read(found, root: root).map { ($0, found.via) }
        }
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
    /// Why it would fall back: `partial`, `too_large`, or the failure token
    /// when none was found; nil for a file the reader would read.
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
        /// `MailEmlxLocate.fileNumber` of the row (dec-vhd3hr).
        let fileNumber: Int64
        let url: String?
        let read: Bool
        let flagged: Bool
        let dateReceived: Date?
    }

    static let emlxSelect = "SELECT m.ROWID, b.url, m.read, m.flagged, m.date_received, m.remote_id "
        + "FROM messages m LEFT JOIN mailboxes b ON b.ROWID = m.mailbox "

    /// The rows of a statement whose parameters are all integers.
    func emlxRows(_ db: OpaquePointer, _ sql: String, _ values: [Int64]) throws -> [EmlxRow] {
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
            var url: String?
            if sqlite3_column_type(stmt, 1) != SQLITE_NULL, let p = sqlite3_column_text(stmt, 1) {
                url = String(decoding: UnsafeBufferPointer(start: p, count: Int(sqlite3_column_bytes(stmt, 1))),
                             as: UTF8.self)
            }
            let received = sqlite3_column_int64(stmt, 4)
            let rowid = sqlite3_column_int64(stmt, 0)
            let number = MailEmlxLocate.fileNumber(rowid: rowid, remoteID: sqlite3_column_int64(stmt, 5), mailboxURL: url)
            out.append(EmlxRow(rowid: rowid, fileNumber: number, url: url,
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
    /// mailbox name, read and flagged marks and date received. Throws
    /// `MailEmlxReadError`: `partial`, `missing`, `unreadable`, `malformed`,
    /// `too_large`, or the reader's own token. Read-only; no Apple Event.
    public func emlx(rowid: Int64, layout: MailEmlxLayout = .standard,
                     bounds: MailEmlxSearchBounds = .standard) throws -> MailEmlxFile {
        let rows: [EmlxRow]
        do {
            rows = try withEnvelope { db, _ in try emlxRows(db, Self.emlxSelect + "WHERE m.ROWID = ?1", [rowid]) }
        } catch let error as MailDiskReadError {
            throw MailEmlxReadError(error)
        }
        guard let row = rows.first, let url = row.url else { throw MailEmlxReadError.missing }
        let root: String
        switch mailRoot() {
        case .failure(let error): throw error
        case .success(let r): root = r
        }
        let clock = source.clock
        let fetched = MailDisk.within(ms: MailEmlxLocate.fileDeadlineMs) { () -> Result<(Data, MailEmlxLocation.Via), MailEmlxReadError> in
            let budget = MailDiskBudget(ms: MailEmlxLocate.fileDeadlineMs, clock: clock)
            return MailEmlxLocate.fetch(rowid: row.fileNumber, mailboxURL: url, root: root, layout: layout, bounds: bounds,
                                        budget: budget)
        }
        switch fetched {
        case .none: throw MailEmlxReadError.unreadable
        case .some(.failure(let error)): throw error
        case .some(.success(let (data, via))):
            source.stats?.noteFileRead()
            return MailEmlxFile(data: data, via: via, mailbox: Self.split(url: url)?.name ?? "",
                                accountID: Self.split(url: url)?.account ?? "",
                                read: row.read, flagged: row.flagged, dateReceived: row.dateReceived)
        }
    }

    /// For the `count` newest messages that are not deleted (by row id, at
    /// most `MailEmlxLocate.probeMaxCount`): whether and how a file was found,
    /// its path's shape and size class. Never a name, id, path or value;
    /// never reads a file's bytes. The file stage shares one
    /// `MailDisk.deadlineMs` budget.
    public func emlxProbe(count: Int = MailEmlxLocate.probeDefaultCount, layout: MailEmlxLayout = .standard,
                          bounds: MailEmlxSearchBounds = .standard) -> MailEmlxProbeReport {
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
        let ms = MailDisk.deadlineMs
        let done = MailDisk.within(ms: ms) { () -> ([MailEmlxProbeEntry], Bool) in
            let budget = MailDiskBudget(ms: ms, clock: clock)
            let entries = rows.map { row -> MailEmlxProbeEntry in
                guard let url = row.url else {
                    return MailEmlxProbeEntry(found: false, kind: "missing", shape: nil, via: nil, size: nil,
                                              reason: MailEmlxReadError.missing.token)
                }
                switch MailEmlxLocate.locate(rowid: row.fileNumber, mailboxURL: url, root: root, layout: layout,
                                             bounds: bounds, budget: budget) {
                case .failure(let error):
                    return MailEmlxProbeEntry(found: false, kind: "missing", shape: nil, via: nil, size: nil,
                                              reason: error.token)
                case .success(let found):
                    let reason: String? = found.kind == .partial ? MailEmlxReadError.partial.token
                        : found.size > Int64(MailEmlxLocate.maxFileBytes) ? MailEmlxReadError.tooLarge.token : nil
                    return MailEmlxProbeEntry(found: true, kind: found.kind.rawValue,
                                              shape: MailEmlxLocate.shape(found.relative, names: layout.fileNames(row.fileNumber)),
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
