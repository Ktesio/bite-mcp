// The Notes mirror (dec-86v03a): every note, one record each, read through
// ScriptingBridge behind `NotesSource` so a test supplies a stand-in Notes
// and the real app is never touched. A closed Notes is `app_not_running`
// (seen through the running applications, so no Apple Event ever opens
// it), an automation permission refused or never asked is
// `needs_permission` (the non-prompting check; only `bite daemon probe
// --ask` asks), and a read that stopped halfway (Notes quit, access
// withdrawn) is `read_failed`; a single note whose own read failed (a
// locked note) is left out and counted on stderr, and the rest sync. After
// a synced pass, the next one reads only notes modified after the mirror's
// `watermark_ms` minus five minutes (dec-agt5y6); a full crawl reads all.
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
    /// body read). `shouldStop` is asked between notes, and a true answer
    /// ends the read (it throws). A note whose own read failed is left out;
    /// a read that could not go on (Notes quit, access withdrawn) throws.
    func notes(modifiedAfterMs: Int64?, shouldStop: () -> Bool) throws -> [NoteItem]
}

/// The delta rule both sources follow.
public enum NotesDelta {
    /// How far before the watermark a later pass reads again, against a
    /// clock or a write that lands late; ingest upserts by id, so the
    /// overlap costs nothing.
    public static let overlapMs: Int64 = 5 * 60 * 1000

    /// The time a pass reads after: nil (read everything) until the mirror
    /// has synced once, and nil too for a watermark ahead of `nowMs` (a
    /// pass run under a clock set wrong, carried across failed passes): it
    /// would otherwise leave every later pass reading nothing while saying
    /// synced. Otherwise `min(watermark, now)` less the overlap.
    public static func cutoff(watermarkMs: Int64?, nowMs: Int64 = Mirrors.nowMs()) -> Int64? {
        guard let watermarkMs, watermarkMs <= nowMs else { return nil }
        return min(watermarkMs, nowMs) - overlapMs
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

    /// The `>` that ends the tag whose name starts at `start`: the first one
    /// outside a quoted attribute value, so `title="a>b"` is one unit. Nil
    /// when the tag never closes.
    private static func tagEnd(_ html: String, from start: String.Index) -> String.Index? {
        var quote: Character?
        var j = start
        while j < html.endIndex {
            let ch = html[j]
            if let open = quote {
                if ch == open { quote = nil }
            } else if ch == "\"" || ch == "'" {
                quote = ch
            } else if ch == ">" {
                return j
            }
            j = html.index(after: j)
        }
        return nil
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
            let next = html.index(after: lt)
            // a comment is one unit, whatever `>` it holds; one never
            // closed runs to the end
            if html[next...].hasPrefix("!--") {
                let from = html.index(next, offsetBy: 3)
                i = html.range(of: "-->", range: from..<html.endIndex)?.upperBound ?? html.endIndex
                out += " "
                continue
            }
            // only a `<` before a name, `/`, `!` or `?` opens a tag: `1 < 2` is text
            guard let first = html[next...].first, first.isLetter || first == "/" || first == "!" || first == "?" else {
                out += "<"
                i = next
                continue
            }
            // a `<` that never closes is text
            guard let gt = tagEnd(html, from: next) else {
                out += html[lt...]
                break
            }
            let inner = html[next..<gt]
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
    /// An Apple Event failed, and Notes no longer answers as running and
    /// allowed: the read cannot go on.
    case event(Error)
    /// The run was stopped (its deadline passed).
    case stopped
}

/// What failed Apple Events during one note's read mean.
enum NoteReadFailure: Equatable {
    /// The note alone is left out; the read goes on.
    case skipNote
    /// The read cannot go on: `read_failed`.
    case stopRead

    /// With Notes still running and the read still allowed (the
    /// non-prompting check answers 0), the failure was the note's own (a
    /// locked note, a body Notes would not hand over); otherwise the
    /// transport is gone (Notes quit, access withdrawn, no answer).
    static func verdict(running: Bool, accessCode: Int?) -> NoteReadFailure {
        running && accessCode == 0 ? .skipNote : .stopRead
    }
}

/// Counts failed Apple Events and keeps the last. With a delegate,
/// ScriptingBridge reports a failed event here and answers nil instead of
/// raising an exception, which Swift cannot catch.
private final class EventFailures: NSObject, SBApplicationDelegate {
    private let lock = NSLock()
    private var failures = 0
    private var last: Error?

    /// How many events have failed so far.
    var count: Int {
        lock.lock(); defer { lock.unlock() }
        return failures
    }

    var error: Error? {
        lock.lock(); defer { lock.unlock() }
        return last
    }

    func eventDidFail(_ event: UnsafePointer<AppleEvent>, withError error: Error) -> Any? {
        lock.lock(); defer { lock.unlock() }
        failures += 1
        last = error
        return nil
    }
}

/// The real Notes, read through ScriptingBridge: accounts, then their
/// folders, then their notes. Never constructed against a closed Notes.
public final class ScriptingBridgeNotes: NotesSource {
    /// Notes left out of the last read because their own read failed (a
    /// locked note, one Notes would not hand over), while Notes still ran
    /// and still allowed the read.
    public private(set) var skippedNotes = 0

    public init() {}

    public func isRunning() -> Bool {
        MailAE.appRunning(bundleID: MailAE.notesBundleID)
    }

    public func accessCode() -> Int? {
        MailAE.notesAutomationAccess().code
    }

    public func notes(modifiedAfterMs cutoff: Int64?, shouldStop: () -> Bool) throws -> [NoteItem] {
        skippedNotes = 0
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
            try read(app, failures: failures, cutoff: cutoff, shouldStop: shouldStop)
        }
    }

    private func read(_ app: SBApplication, failures: EventFailures, cutoff: Int64?,
                      shouldStop: () -> Bool) throws -> [NoteItem] {
        /// Asked before every event: an event to a Notes that quit would
        /// open it again.
        func stillRunning() throws {
            guard isRunning() else { throw NotesReadError.notRunning }
        }
        /// Whether events failed since `before`: none, false; some, while
        /// Notes still runs and still allows the read, true (the item at
        /// hand is left out); some, and the transport is gone, a throw.
        func failedSince(_ before: Int) throws -> Bool {
            guard failures.count > before else { return false }
            // the running check first: no event goes to a Notes that quit
            let running = isRunning()
            switch NoteReadFailure.verdict(running: running, accessCode: running ? accessCode() : nil) {
            case .skipNote:
                return true
            case .stopRead:
                guard running else { throw NotesReadError.notRunning }
                throw NotesReadError.event(failures.error ?? NotesReadError.unreadable("access"))
            }
        }
        /// A collection the read cannot do without: any failure stops it.
        func collection(_ target: SBObject, _ name: String) throws -> SBElementArray {
            let before = failures.count
            try stillRunning()
            let array = try Self.elements(target, name)
            if failures.count > before { throw NotesReadError.event(failures.error ?? NotesReadError.unreadable(name)) }
            return array
        }

        var items: [NoteItem] = []
        var skipped = 0
        defer { skippedNotes = skipped }
        let accounts = try collection(app, "accounts")
        let accountCount = accounts.count
        for a in 0..<accountCount {
            guard let account = accounts.object(at: a) as? SBObject else { throw NotesReadError.unreadable("account") }
            try stillRunning()
            let accountName = Self.string(account, "name")
            let folders = try collection(account, "folders")
            let folderCount = folders.count
            for f in 0..<folderCount {
                guard let folder = folders.object(at: f) as? SBObject else { throw NotesReadError.unreadable("folder") }
                try stillRunning()
                let folderName = Self.string(folder, "name")
                let notes = try collection(folder, "notes")
                let noteCount = notes.count
                for n in 0..<noteCount {
                    if shouldStop() { throw NotesReadError.stopped }
                    guard let note = notes.object(at: n) as? SBObject else { throw NotesReadError.unreadable("note") }
                    let before = failures.count
                    try stillRunning()
                    let modified = Self.ms(note, "modificationDate")
                    if try failedSince(before) { skipped += 1; continue }
                    // the date decides first: a note left out has no body read
                    guard NotesDelta.wanted(modifiedMs: modified, after: cutoff) else { continue }
                    try stillRunning()
                    let id = String(describing: note.value(forKey: "id") ?? "")
                    let title = Self.string(note, "name")
                    let created = Self.ms(note, "creationDate")
                    // checked again right before the body, the slowest read
                    try stillRunning()
                    let body = Self.string(note, "body")
                    // this note's own read failed (a locked note, a body Notes
                    // would not hand over): leave it out, read the rest
                    if try failedSince(before) || id.isEmpty { skipped += 1; continue }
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
    /// overlap) once it has synced. A full crawl (`--full`, `bite index
    /// rebuild --full`) reads every note whatever the watermark. Returns
    /// false only when a batch write failed: a closed Notes, a refused
    /// permission, a timeout or a read that stopped halfway is the
    /// mirror's reason, and the crawl goes on.
    @discardableResult
    public static func notes(staging: URL, jobID: String, seq: SeqCounter,
                             progress: @escaping (String, Int, Int) -> Void,
                             source: NotesSource = ScriptingBridgeNotes(),
                             full: Bool = false,
                             watermarkMs: Int64? = MirrorLog.shared.watermark(for: .notes),
                             deadline: TimeInterval = notesDeadlineSeconds) -> Bool {
        let mark = full ? nil : watermarkMs
        return run(.notes, deadline: deadline, progress: progress, stoppable: { mirrorRun in
            notesOutcome(staging: staging, jobID: jobID, seq: seq, source: source, watermarkMs: mark,
                         run: mirrorRun)
        })
    }

    /// The Notes mirror's run, without the deadline and the record around it.
    static func notesOutcome(staging: URL, jobID: String, seq: SeqCounter,
                             source: NotesSource, watermarkMs: Int64?,
                             run mirrorRun: MirrorRun = MirrorRun()) -> MirrorOutcome {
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
            items = try source.notes(modifiedAfterMs: NotesDelta.cutoff(watermarkMs: watermarkMs),
                                     shouldStop: { mirrorRun.isStopped })
        } catch NotesReadError.stopped {
            return .timedOut
        } catch {
            return .readFailed
        }
        if let real = source as? ScriptingBridgeNotes, real.skippedNotes > 0 {
            // a count only: a note's title is the person's own words
            FileHandle.standardError.write(Data("[worker] notes: \(real.skippedNotes) unreadable skipped\n".utf8))
        }

        var writesOK = true
        var stopped = false
        var staged = 0
        var records: [CrawlRecord] = []
        func stage() {
            guard !stopped else { return }
            switch mirrorRun.write(records, staging: staging, jobID: jobID, seq: seq) {
            case .some(true): staged += records.count
            case .some(false): writesOK = false
            case .none: stopped = true
            }
            records.removeAll(keepingCapacity: true)
        }
        for item in items {
            if stopped { return .timedOut }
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
        if stopped { return .timedOut }
        return writesOK ? .synced(rows: staged) : .writeFailed
    }
}
