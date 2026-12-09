// The Notes mirror (dec-86v03a): every note, one record each, read through
// ScriptingBridge behind `NotesSource` so a test supplies a stand-in Notes
// and the real app is never touched. A closed Notes is `app_not_running`
// (seen through the running applications, so no Apple Event ever opens
// it), an automation permission refused or never asked is
// `needs_permission` (the non-prompting check; only `bite daemon probe
// --ask` asks), and a read that stopped halfway is `read_failed`. After a
// synced pass, the next one reads only notes modified after the mirror's
// `watermark_ms` minus five minutes (dec-agt5y6).
//
// The helper's own Notes calls (BiteHelper/NotesBridge.swift) live in
// another target this one cannot import, so the few it needs are repeated
// here.

import Foundation
import ScriptingBridge

/// One note as a source read it, its body already plain text.
public struct NoteItem: Equatable {
    public let id: String
    public let account: String
    public let folder: String
    public let title: String
    public let plainBody: String
    public let createdMs: Int64?
    public let modifiedMs: Int64?

    public init(id: String, account: String, folder: String, title: String, plainBody: String,
                createdMs: Int64?, modifiedMs: Int64?) {
        self.id = id; self.account = account; self.folder = folder; self.title = title
        self.plainBody = plainBody; self.createdMs = createdMs; self.modifiedMs = modifiedMs
    }
}

/// Where the Notes mirror reads from: the real Notes through
/// ScriptingBridge, or a stand-in in a test.
public protocol NotesSource {
    /// Whether Notes is running, asked without any Apple Event.
    func isRunning() -> Bool
    /// The non-prompting automation check's code: 0 granted, -1743 refused,
    /// -1744 never asked, -600 not running, nil no answer in time.
    func accessCode() -> Int?
    /// Every note in every folder of every account, or, with a cutoff, only
    /// the notes modified after it (a note skipped for its date has no
    /// body read). Throws when the read stopped halfway.
    func notes(modifiedAfterMs: Int64?) throws -> [NoteItem]
}

/// The delta rule both sources follow.
public enum NotesDelta {
    /// How far before the watermark a later pass reads again, against a
    /// clock or a write that lands late; ingest upserts by id, so the
    /// overlap costs nothing.
    public static let overlapMs: Int64 = 5 * 60 * 1000

    /// The modification time a pass reads after: nil (read everything)
    /// until the mirror has synced once.
    public static func cutoff(watermarkMs: Int64?) -> Int64? {
        watermarkMs.map { $0 - overlapMs }
    }

    /// Whether a note modified at `modifiedMs` is read under `cutoff`: every
    /// note without a cutoff, and a note with no modification date always,
    /// since skipping it could skip it for good.
    public static func wanted(modifiedMs: Int64?, after cutoff: Int64?) -> Bool {
        guard let cutoff, let modifiedMs else { return true }
        return modifiedMs > cutoff
    }
}

/// A note's HTML body as the plain text the index holds.
public enum NotesText {
    /// The most characters one note's content keeps.
    public static let maxCharacters = 200_000

    /// Tags dropped without a gap: they sit inside a word as often as
    /// around one. Every other tag (a block, a line break) reads as a
    /// space, so the words on either side stay apart.
    private static let inlineTags: Set<String> = [
        "a", "b", "i", "u", "s", "em", "strong", "span", "font", "tt", "code",
        "strike", "sub", "sup", "small", "big", "mark", "abbr",
    ]

    /// Tags whose content is not text.
    private static let skippedTags: Set<String> = ["style", "script", "head", "title"]

    private static let namedEntities: [String: String] = [
        "amp": "&", "lt": "<", "gt": ">", "quot": "\"", "apos": "'", "nbsp": " ",
        "ndash": "\u{2013}", "mdash": "\u{2014}", "hellip": "\u{2026}",
        "lsquo": "\u{2018}", "rsquo": "\u{2019}", "ldquo": "\u{201C}", "rdquo": "\u{201D}",
        "copy": "\u{00A9}", "reg": "\u{00AE}", "trade": "\u{2122}", "bull": "\u{2022}",
    ]

    /// Strip the tags, decode the entities, collapse the whitespace, and cut
    /// to `limit` characters.
    public static func plain(fromHTML html: String, limit: Int = maxCharacters) -> String {
        let text = decodeEntities(stripTags(html))
        let collapsed = text.split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
        return collapsed.count > limit ? String(collapsed.prefix(limit)) : collapsed
    }

    /// The tag's name, lowercased: `div` for `<div class=x>` and `</div>`.
    private static func tagName(_ inner: Substring) -> String {
        var rest = inner.drop(while: { $0 == "/" || $0 == "!" || $0.isWhitespace })
        rest = rest.prefix(while: { $0.isLetter || $0.isNumber })
        return rest.lowercased()
    }

    static func stripTags(_ html: String) -> String {
        var out = ""
        out.reserveCapacity(html.utf8.count)
        var i = html.startIndex
        while i < html.endIndex {
            guard let lt = html[i...].firstIndex(of: "<") else {
                out += html[i...]
                break
            }
            out += html[i..<lt]
            // a `<` that never closes is text
            guard let gt = html[lt...].firstIndex(of: ">") else {
                out += html[lt...]
                break
            }
            let inner = html[html.index(after: lt)..<gt]
            let name = tagName(inner)
            i = html.index(after: gt)
            if skippedTags.contains(name) && !inner.hasPrefix("/") && !inner.hasSuffix("/") {
                if let close = html.range(of: "</\(name)", options: .caseInsensitive, range: i..<html.endIndex) {
                    i = html[close.upperBound...].firstIndex(of: ">").map { html.index(after: $0) } ?? html.endIndex
                } else {
                    i = html.endIndex
                }
                out += " "
                continue
            }
            out += inlineTags.contains(name) ? "" : " "
        }
        return out
    }

    static func decodeEntities(_ text: String) -> String {
        guard text.contains("&") else { return text }
        var out = ""
        out.reserveCapacity(text.utf8.count)
        var i = text.startIndex
        while i < text.endIndex {
            guard let amp = text[i...].firstIndex(of: "&") else {
                out += text[i...]
                break
            }
            out += text[i..<amp]
            let after = text.index(after: amp)
            // an entity is at most a few characters before its `;`
            let window = text[after...].prefix(12)
            if let semi = window.firstIndex(of: ";"), let decoded = entity(text[after..<semi]) {
                out += decoded
                i = text.index(after: semi)
            } else {
                out += "&"
                i = after
            }
        }
        return out
    }

    private static func entity(_ body: Substring) -> String? {
        if body.hasPrefix("#") {
            let digits = body.dropFirst()
            let value: UInt32?
            if digits.hasPrefix("x") || digits.hasPrefix("X") {
                value = UInt32(digits.dropFirst(), radix: 16)
            } else {
                value = UInt32(digits, radix: 10)
            }
            guard let value, let scalar = Unicode.Scalar(value) else { return nil }
            return String(Character(scalar))
        }
        return namedEntities[body.lowercased()]
    }
}

/// Why the ScriptingBridge read of Notes stopped.
enum NotesReadError: Error {
    /// Notes is not running, or quit while it was read.
    case notRunning
    /// A collection Notes should hold did not come back.
    case unreadable(String)
    /// An Apple Event failed.
    case event(Error)
}

/// Records the first failed Apple Event. With a delegate, ScriptingBridge
/// reports a failed event here and answers nil instead of raising an
/// exception, which Swift cannot catch.
private final class EventFailures: NSObject, SBApplicationDelegate {
    private let lock = NSLock()
    private var first: Error?

    var error: Error? {
        lock.lock(); defer { lock.unlock() }
        return first
    }

    func eventDidFail(_ event: UnsafePointer<AppleEvent>, withError error: Error) -> Any? {
        lock.lock(); defer { lock.unlock() }
        if first == nil { first = error }
        return nil
    }
}

/// The real Notes, read through ScriptingBridge: accounts, then their
/// folders, then their notes. Never constructed against a closed Notes.
public final class ScriptingBridgeNotes: NotesSource {
    public init() {}

    public func isRunning() -> Bool {
        MailAE.appRunning(bundleID: MailAE.notesBundleID)
    }

    public func accessCode() -> Int? {
        MailAE.notesAutomationAccess().code
    }

    public func notes(modifiedAfterMs cutoff: Int64?) throws -> [NoteItem] {
        // An event to a closed app would open it: the app object is made
        // only for a Notes that runs.
        guard isRunning(), let app = SBApplication(bundleIdentifier: MailAE.notesBundleID) else {
            throw NotesReadError.notRunning
        }
        let failures = EventFailures()
        app.delegate = failures
        // in ticks (1/60 s): 60 s an event
        app.timeout = 3600
        return try withExtendedLifetime(failures) {
            try read(app, failures: failures, cutoff: cutoff)
        }
    }

    private func read(_ app: SBApplication, failures: EventFailures, cutoff: Int64?) throws -> [NoteItem] {
        /// A failed event, or a Notes that quit (an event to it now would
        /// open it again), stops the read.
        func check() throws {
            if let error = failures.error { throw NotesReadError.event(error) }
            guard isRunning() else { throw NotesReadError.notRunning }
        }

        var items: [NoteItem] = []
        let accounts = try Self.elements(app, "accounts")
        let accountCount = accounts.count
        try check()
        for a in 0..<accountCount {
            guard let account = accounts.object(at: a) as? SBObject else { throw NotesReadError.unreadable("account") }
            let accountName = Self.string(account, "name")
            let folders = try Self.elements(account, "folders")
            let folderCount = folders.count
            try check()
            for f in 0..<folderCount {
                guard let folder = folders.object(at: f) as? SBObject else { throw NotesReadError.unreadable("folder") }
                let folderName = Self.string(folder, "name")
                let notes = try Self.elements(folder, "notes")
                let noteCount = notes.count
                try check()
                for n in 0..<noteCount {
                    guard let note = notes.object(at: n) as? SBObject else { throw NotesReadError.unreadable("note") }
                    let modified = Self.ms(note, "modificationDate")
                    try check()
                    // the date decides first: a note left out has no body read
                    guard NotesDelta.wanted(modifiedMs: modified, after: cutoff) else { continue }
                    let id = String(describing: note.value(forKey: "id") ?? "")
                    let title = Self.string(note, "name")
                    let created = Self.ms(note, "creationDate")
                    let body = Self.string(note, "body")
                    try check()
                    guard !id.isEmpty else { throw NotesReadError.unreadable("note id") }
                    items.append(NoteItem(
                        id: id, account: accountName, folder: folderName, title: title,
                        plainBody: NotesText.plain(fromHTML: body),
                        createdMs: created, modifiedMs: modified))
                }
            }
        }
        return items
    }

    private static func elements(_ target: SBObject, _ name: String) throws -> SBElementArray {
        guard let array = target.value(forKey: name) as? SBElementArray else {
            throw NotesReadError.unreadable(name)
        }
        return array
    }

    private static func string(_ target: SBObject, _ key: String) -> String {
        (target.value(forKey: key) as? String) ?? ""
    }

    private static func ms(_ target: SBObject, _ key: String) -> Int64? {
        (target.value(forKey: key) as? Date).map { Int64($0.timeIntervalSince1970 * 1000) }
    }
}

extension Mirrors {
    /// Notes mirror: one record per note, every folder of every account,
    /// or only the notes modified since the mirror's watermark (less the
    /// overlap) once it has synced. Returns false only when a batch write
    /// failed: a closed Notes, a refused permission, a timeout or a read
    /// that stopped halfway is the mirror's reason, and the crawl goes on.
    @discardableResult
    public static func notes(staging: URL, jobID: String, seq: SeqCounter,
                             progress: @escaping (String, Int, Int) -> Void,
                             source: NotesSource = ScriptingBridgeNotes(),
                             watermarkMs: Int64? = MirrorLog.shared.watermark(for: .notes)) -> Bool {
        run(.notes, progress: progress) {
            notesOutcome(staging: staging, jobID: jobID, seq: seq, source: source, watermarkMs: watermarkMs)
        }
    }

    /// The Notes mirror's run, without the deadline and the record around it.
    static func notesOutcome(staging: URL, jobID: String, seq: SeqCounter,
                             source: NotesSource, watermarkMs: Int64?) -> MirrorOutcome {
        // Nothing is asked of a closed Notes, not even the permission
        // check: an Apple Event to it would open it.
        guard source.isRunning() else { return .appNotRunning }
        // The state is read, never asked for (dec-b3hffa).
        switch source.accessCode() {
        case .some(0): break
        case .some(-600): return .appNotRunning
        case .none: return .timedOut
        default: return .denied
        }
        let items: [NoteItem]
        do {
            items = try source.notes(modifiedAfterMs: NotesDelta.cutoff(watermarkMs: watermarkMs))
        } catch {
            return .readFailed
        }

        var writesOK = true
        var staged = 0
        var records: [CrawlRecord] = []
        func stage() {
            if !write(records, staging: staging, jobID: jobID, seq: seq) { writesOK = false }
            staged += records.count
            records.removeAll(keepingCapacity: true)
        }
        for item in items {
            records.append(CrawlRecord(
                app: "notes",
                id: item.id,
                account: item.account.isEmpty ? nil : item.account,
                container: item.folder.isEmpty ? nil : item.folder,
                title: item.title,
                content: item.plainBody.isEmpty ? nil : String(item.plainBody.prefix(NotesText.maxCharacters)),
                participants: nil,
                start_ms: item.createdMs,
                end_ms: nil,
                updated_ms: item.modifiedMs,
                read: nil, flagged: nil, junk: nil, completed: nil,
                priority: nil, props: nil
            ))
            if records.count >= 500 { stage() }
        }
        stage()
        return writesOK ? .synced(rows: staged) : .writeFailed
    }
}
