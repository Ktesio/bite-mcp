// Mirror crawlers for the native-framework apps (Calendar, Reminders,
// Contacts), Notes (through ScriptingBridge, see NotesMirror.swift) and
// Messages (chat.db, read-only, see MessagesMirror.swift).
// These sources are already fast — the mirror exists so the unified
// `search` index is total across apps. Same JSONL batch pipeline as the
// Mail crawler.

import Foundation
import EventKit
import Contacts

/// Whether a mirror may read its source, from the state macOS holds. It
/// never asks: neither the indexer nor its worker may raise a permission
/// dialog (dec-b3hffa), so a source nobody has been asked about yet reads
/// as not granted, which is `needs_permission`, and `bite doctor --fix` is
/// where the question is put.
enum MirrorAccess {
    static func eventGranted() -> Bool { granted(EKEventStore.authorizationStatus(for: .event)) }

    static func reminderGranted() -> Bool { granted(EKEventStore.authorizationStatus(for: .reminder)) }

    static func contactsGranted() -> Bool { granted(CNContactStore.authorizationStatus(for: .contacts)) }

    /// Only full access reads events and reminders: not determined, refused,
    /// restricted and write-only (an app that may add but not read) are all
    /// a mirror that cannot run.
    static func granted(_ status: EKAuthorizationStatus) -> Bool {
        if #available(macOS 14.0, *) { return status == .fullAccess }
        return status == .authorized
    }

    /// Only a full grant reads contacts; any narrower one stages part of the
    /// book and would pass for the whole of it.
    static func granted(_ status: CNAuthorizationStatus) -> Bool {
        status == .authorized
    }
}

public final class SeqCounter {
    public var value: Int
    public init(_ v: Int = 0) { value = v }
}

/// One mirror's run as its deadline sees it. `withDeadline` cannot cancel a
/// body that outlives it: the body keeps running on its queue while the
/// worker goes on to the next mirror, which stages through the same
/// `SeqCounter`. So the body checks `isStopped` between notes or pages,
/// and every batch it stages goes through `write`, under the lock `stop`
/// takes: once `Mirrors.run` has stopped the run (at the deadline, or when
/// the body returned) no batch is staged and the counter never moves again.
public final class MirrorRun {
    private let lock = NSLock()
    private var stopped = false
    private var resumeAt: Int64?

    public init() {}

    /// Whether the run was stopped: the body ends at its next check.
    public var isStopped: Bool {
        lock.lock(); defer { lock.unlock() }
        return stopped
    }

    /// Stop the run. Waits for a batch being written to land, so nothing is
    /// written after this returns.
    func stop() {
        lock.lock(); defer { lock.unlock() }
        stopped = true
    }

    /// Stage one batch unless the run was stopped: true written, false the
    /// write failed, nil stopped (nothing written, the counter untouched).
    func write(_ records: [CrawlRecord], staging: URL, jobID: String, seq: SeqCounter) -> Bool? {
        lock.lock(); defer { lock.unlock() }
        if stopped { return nil }
        return Mirrors.write(records, staging: staging, jobID: jobID, seq: seq)
    }

    /// Where a later pass may resume: set after a page is wholly staged,
    /// and never once the run was stopped.
    func advance(cursor: Int64) {
        lock.lock(); defer { lock.unlock() }
        if !stopped { resumeAt = max(resumeAt ?? cursor, cursor) }
    }

    /// The highest cursor a wholly staged page reached in this run.
    public var cursor: Int64? {
        lock.lock(); defer { lock.unlock() }
        return resumeAt
    }
}

/// How a mirror's run in a pass went, or that it has not run. One case
/// per way it can go, so `bite index status` can say what is missing
/// without guessing.
public enum MirrorOutcome {
    /// The pass has not reached this mirror.
    case pending
    /// EventKit or Contacts refused access: a permission a person has to
    /// grant.
    case denied
    /// The deadline passed before the mirror answered.
    case timedOut
    /// A batch could not be written.
    case writeFailed
    /// The app the mirror reads through is closed: bite never opens it, so
    /// nothing was asked of it.
    case appNotRunning
    /// The read itself failed, so what was staged is not the whole of it.
    case readFailed
    /// The store exists but this process may not open it: Full Disk
    /// Access, which macOS has no dialog for (Messages).
    case fullDiskAccess
    /// Read and staged: `rows` records, every batch written.
    case synced(rows: Int)
    /// Left out of the index by the person (`--skip-mirrors`, from `bite
    /// config set index-exclude`, dec-ksw310): not run, nothing kept.
    case excluded
}

/// The mirrors a crawl pass runs: the keys of the `mirrors` record.
public enum MirrorSource: String, CaseIterable {
    case calendar, reminders, contacts, notes, messages

    /// The mirrors a `--skip-mirrors` value names (dec-ksw310): a comma
    /// list of `calendar`, `reminders`, `contacts`, `notes`, `messages`,
    /// read without regard to case or spaces. `mail` is dropped (Mail is the
    /// index and cannot be left out), and so is any other word, returned in
    /// `unknown` for the worker to say on stderr; neither fails the crawl.
    public static func parseList(_ raw: String) -> (sources: Set<MirrorSource>, unknown: [String]) {
        var sources = Set<MirrorSource>()
        var unknown: [String] = []
        for part in raw.split(separator: ",") {
            let word = part.trimmingCharacters(in: .whitespaces).lowercased()
            if word.isEmpty || word == "mail" { continue }
            if let source = MirrorSource(rawValue: word) {
                sources.insert(source)
            } else {
                unknown.append(word)
            }
        }
        return (sources, unknown)
    }
}

/// What each mirror did in the latest crawl pass, kept in crawl-state.json
/// under `mirrors`: `{job_id, <source>: {synced, reason, at_ms, rows,
/// watermark_ms}}`. `watermark_ms` is the start of the last pass in which
/// the mirror synced (dec-agt5y6): set when it ends synced, carried
/// unchanged across the `pending` of a later pass and across a pass in
/// which it did not sync, so a failed pass skips nothing. The `messages`
/// entry also has `cursor`, the highest chat.db ROWID read and staged
/// through (null until a page was): carried like `watermark_ms`, but
/// advanced by any pass that staged a whole page, a timed-out one
/// included, so a long first read resumes where it stopped.
/// A crawl pass begins with every mirror `pending` and a mirror overwrites
/// its own entry when its run has ended, so a pass that has not reached the
/// mirrors is seen for what it is. Every state write carries the record,
/// and a job that began no pass (a bulk job) carries the record it found
/// untouched. A mirror the pass excludes (`--skip-mirrors`, dec-ksw310) is
/// `excluded` from the pass's beginning, with nothing kept from before (no
/// `at_ms`, `rows`, `watermark_ms`, nor the Messages `cursor`), so a pass
/// that no longer excludes it reads its source from the start.
public final class MirrorLog {
    public static let shared = MirrorLog()

    /// The mirrors a crawl pass runs, in the order it runs them.
    public static let sources: [MirrorSource] = MirrorSource.allCases

    private let lock = NSLock()
    /// The record as this process last wrote it: nil until a pass begins
    /// here, or a state write loads the one the state file holds.
    private var record: [String: Any]?
    /// When the pass this process began started: the watermark a mirror
    /// that ends synced in it gets.
    private var passStartMs: Int64?
    /// The mirrors the pass this process began leaves out.
    private var excluded: Set<MirrorSource> = []

    /// A crawl pass begins: every mirror is pending until it has run, and
    /// keeps the watermark the previous record gave it (this process's, or
    /// the state file's when this process has none yet); a mirror in
    /// `excluded` is `excluded` instead and keeps nothing.
    public func begin(jobID: String, atMs: Int64, excluding excluded: Set<MirrorSource> = []) {
        lock.lock(); defer { lock.unlock() }
        let previous = record ?? MirrorLog.existing(at: MailCrawler.statePath())
        var watermarks: [MirrorSource: Int64] = [:]
        for source in MirrorLog.sources {
            if let mark = MirrorLog.watermark(in: previous, for: source) { watermarks[source] = mark }
        }
        record = MirrorLog.passBeginning(jobID: jobID, atMs: atMs, watermarks: watermarks,
                                         cursor: MirrorLog.cursor(in: previous), excluded: excluded)
        passStartMs = atMs
        self.excluded = excluded
    }

    /// How one mirror's run went. Synced, its watermark becomes the start
    /// of the pass; otherwise it keeps the one its entry had. `cursor`
    /// (Messages only) replaces the entry's when the run staged a page,
    /// whatever the outcome; nil keeps the one it had. A mirror the pass
    /// excludes keeps its `excluded` entry (the pass never runs it).
    public func set(_ source: MirrorSource, atMs: Int64, outcome: MirrorOutcome, cursor: Int64? = nil) {
        lock.lock(); defer { lock.unlock() }
        if excluded.contains(source) { return }
        // A mirror that reports before any pass began here (which the
        // worker never lets happen) gets a record of a pass that is not
        // named, not a graft onto the one the state file holds: that one
        // describes another pass.
        var current = record ?? MirrorLog.passBeginning(jobID: NSNull(), atMs: atMs, watermarks: [:], cursor: nil)
        if passStartMs == nil { passStartMs = atMs }
        let watermark: Int64?
        if case .synced = outcome {
            watermark = passStartMs
        } else {
            watermark = MirrorLog.watermark(in: current, for: source)
        }
        var entry = MirrorLog.entry(atMs: atMs, outcome: outcome, watermarkMs: watermark)
        if source == .messages {
            let kept = cursor ?? MirrorLog.cursor(in: current)
            entry["cursor"] = kept.map { $0 as Any } ?? NSNull()
        }
        current[source.rawValue] = entry
        record = current
    }

    /// The Messages mirror's `cursor` now: the highest ROWID read and
    /// staged through, or nil when no page was. Read like `watermark(for:)`.
    public func messagesCursor() -> Int64? {
        lock.lock(); defer { lock.unlock() }
        return MirrorLog.cursor(in: record ?? MirrorLog.existing(at: MailCrawler.statePath()))
    }

    /// The watermark `source` carries now: the start of the last pass in
    /// which it synced, or nil when it never has. Read from this process's
    /// record, else from the state file's.
    public func watermark(for source: MirrorSource) -> Int64? {
        lock.lock(); defer { lock.unlock() }
        return MirrorLog.watermark(in: record ?? MirrorLog.existing(at: MailCrawler.statePath()), for: source)
    }

    /// The record every state write carries: the pass's own, or the one the
    /// state file holds when no pass began in this process.
    public func current() -> [String: Any]? {
        lock.lock(); defer { lock.unlock() }
        if record == nil { record = MirrorLog.existing(at: MailCrawler.statePath()) }
        return record
    }

    /// Forget the record, as a process that is just starting has none.
    func reset() {
        lock.lock(); defer { lock.unlock() }
        record = nil
        passStartMs = nil
        excluded = []
    }

    /// The record the state file at `url` holds.
    static func existing(at url: URL) -> [String: Any]? {
        guard let data = try? Data(contentsOf: url),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        else { return nil }
        return obj["mirrors"] as? [String: Any]
    }

    /// The `watermark_ms` of `source`'s entry in `record`, nil when there
    /// is none (or it is not a whole number).
    static func watermark(in record: [String: Any]?, for source: MirrorSource) -> Int64? {
        guard let entry = record?[source.rawValue] as? [String: Any] else { return nil }
        return wholeNumber(entry["watermark_ms"])
    }

    /// The `cursor` of the `messages` entry in `record`, nil when there is
    /// none (or it is not a whole number).
    static func cursor(in record: [String: Any]?) -> Int64? {
        guard let entry = record?[MirrorSource.messages.rawValue] as? [String: Any] else { return nil }
        return wholeNumber(entry["cursor"])
    }

    private static func wholeNumber(_ value: Any?) -> Int64? {
        switch value {
        case let n as Int64: return n
        case let n as Int: return Int64(n)
        case let n as NSNumber:
            let d = n.doubleValue
            return d.rounded() == d && abs(d) < 9.0e15 ? n.int64Value : nil
        default: return nil
        }
    }

    /// The record of a pass that begins: every mirror pending, stamped
    /// `atMs`, with the watermark it had (and Messages its cursor), except
    /// an excluded one, which keeps none of them.
    private static func passBeginning(jobID: Any, atMs: Int64, watermarks: [MirrorSource: Int64],
                                      cursor: Int64?, excluded: Set<MirrorSource> = []) -> [String: Any] {
        var record: [String: Any] = ["job_id": jobID]
        for source in sources {
            let out = excluded.contains(source)
            var e = out ? entry(atMs: atMs, outcome: .excluded)
                        : entry(atMs: atMs, outcome: .pending, watermarkMs: watermarks[source])
            if source == .messages { e["cursor"] = out ? NSNull() : cursor.map { $0 as Any } ?? NSNull() }
            record[source.rawValue] = e
        }
        return record
    }

    /// One mirror's entry, the same five keys whatever happened: `reason` is
    /// null only when synced, `rows` is set only when synced, and
    /// `watermark_ms` is the start of the last pass in which it synced
    /// (null when it never has). An excluded mirror's entry has only its
    /// reason: `at_ms` and `watermark_ms` are null too.
    public static func entry(atMs: Int64, outcome: MirrorOutcome, watermarkMs: Int64? = nil) -> [String: Any] {
        if case .excluded = outcome {
            return ["synced": false, "reason": "excluded", "at_ms": NSNull(), "rows": NSNull(),
                    "watermark_ms": NSNull()]
        }
        var entry: [String: Any] = [
            "synced": false, "reason": NSNull(), "at_ms": NSNull(), "rows": NSNull(),
            "watermark_ms": watermarkMs.map { $0 as Any } ?? NSNull(),
        ]
        switch outcome {
        case .pending:
            entry["reason"] = "pending"
        case .denied:
            entry["reason"] = AccessReason.needsPermission.rawValue
        case .timedOut:
            entry["reason"] = "timeout"
        case .writeFailed:
            entry["reason"] = "write_failed"
        case .readFailed:
            entry["reason"] = "read_failed"
        case .appNotRunning:
            entry["reason"] = "app_not_running"
        case .fullDiskAccess:
            entry["reason"] = "full_disk_access"
        case .synced(let rows):
            entry["synced"] = true
            entry["rows"] = rows
        case .excluded:
            entry["reason"] = "excluded"  // returned above, with no time
        }
        entry["at_ms"] = atMs
        return entry
    }
}

public enum Mirrors {
    /// Stage one batch. Returns false (with lastError) on a write failure —
    /// callers must fail the job rather than report done with holes.
    @discardableResult
    public static func write(_ records: [CrawlRecord], staging: URL, jobID: String, seq: SeqCounter) -> Bool {
        guard !records.isEmpty else { return true }
        let ok = MailCrawler.writeBatch(staging: staging, jobID: jobID, seq: seq.value, records: records)
        if ok { seq.value += 1 }
        return ok
    }

    /// Run `body` on a background queue with a hard deadline. Detached
    /// processes have no UI: a pending TCC dialog would otherwise block a
    /// mirror forever. Returns nil on timeout; the caller records that.
    static func withDeadline<T>(_ seconds: TimeInterval, body: @escaping () -> T) -> T? {
        let sem = DispatchSemaphore(value: 0)
        var result: T?
        DispatchQueue.global().async {
            result = body()
            sem.signal()
        }
        if sem.wait(timeout: .now() + seconds) == .success {
            return result
        }
        return nil
    }

    /// How long a mirror may take before it is given up on for this pass.
    static let deadlineSeconds: TimeInterval = 300

    /// The Notes mirror's deadline: 30 minutes, not 300 s. A first pass
    /// reads every note's body through Apple Events, a few at a time, and a
    /// library of thousands of notes cannot be read in five minutes; under
    /// that deadline it timed out and began again from nothing every pass.
    /// The stop flag (`MirrorRun`) still ends it cleanly at the deadline.
    public static let notesDeadlineSeconds: TimeInterval = 1800

    /// The Messages mirror's deadline: 30 minutes, not 300 s. A first pass
    /// over a history of hundreds of thousands of messages (recovering text
    /// from attributedBody blobs as it goes) can outlast five minutes; it
    /// stops at the deadline through `MirrorRun`, and its ROWID cursor lets
    /// the next pass resume after the last page it staged.
    public static let messagesDeadlineSeconds: TimeInterval = 1800

    /// The one place the crawl worker asks macOS for Calendar, Reminders,
    /// Contacts and the automation of Notes, reached only from `bite-crawl --probe-mail --ask`,
    /// which only `bite daemon probe` passes: run by launchd for `bite
    /// doctor --fix`, so the grant lands on the indexer's program
    /// (dec-b3hffa). A source nobody has been asked about yet is asked,
    /// each under a five-minute deadline since the dialog waits on a
    /// person; a source already decided is only reported, since macOS
    /// shows no dialog for it. Notes is asked only while it is running
    /// (bite never opens it) and its automation was never asked (-1744).
    /// Messages is never asked (Full Disk Access has no dialog): its answer
    /// is whether chat.db can be read now.
    /// Returns whether each mirror may now read its source, keyed by
    /// `MirrorSource`.
    public static func askForAccess() -> [String: Bool] {
        if EKEventStore.authorizationStatus(for: .event) == .notDetermined {
            _ = withDeadline(300) { () -> Bool in
                let store = EKEventStore()
                let sem = DispatchSemaphore(value: 0)
                if #available(macOS 14.0, *) {
                    store.requestFullAccessToEvents { _, _ in sem.signal() }
                } else {
                    store.requestAccess(to: .event) { _, _ in sem.signal() }
                }
                sem.wait()
                return true
            }
        }
        if EKEventStore.authorizationStatus(for: .reminder) == .notDetermined {
            _ = withDeadline(300) { () -> Bool in
                let store = EKEventStore()
                let sem = DispatchSemaphore(value: 0)
                if #available(macOS 14.0, *) {
                    store.requestFullAccessToReminders { _, _ in sem.signal() }
                } else {
                    store.requestAccess(to: .reminder) { _, _ in sem.signal() }
                }
                sem.wait()
                return true
            }
        }
        if CNContactStore.authorizationStatus(for: .contacts) == .notDetermined {
            _ = withDeadline(300) { () -> Bool in
                let store = CNContactStore()
                let sem = DispatchSemaphore(value: 0)
                store.requestAccess(for: .contacts) { _, _ in sem.signal() }
                sem.wait()
                return true
            }
        }
        if MailAE.notesAutomationAccess().code == -1744 {
            // its own deadline is the same five minutes
            _ = MailAE.notesAutomationAccessAskingUser()
        }
        // What macOS holds now, read the way the mirrors read it.
        return [
            MirrorSource.calendar.rawValue: MirrorAccess.eventGranted(),
            MirrorSource.reminders.rawValue: MirrorAccess.reminderGranted(),
            MirrorSource.contacts.rawValue: MirrorAccess.contactsGranted(),
            MirrorSource.notes.rawValue: MailAE.notesAutomationAccess().code == 0,
            MirrorSource.messages.rawValue: ChatDatabase().isReadable(),
        ]
    }

    public static func nowMs() -> Int64 {
        Int64(Date().timeIntervalSince1970 * 1000)
    }

    /// The mirror block of a crawl pass: `run` each mirror in
    /// `MirrorLog.sources` order but those in `excluded` (`--skip-mirrors`,
    /// dec-ksw310), which are never run: their entries stay as
    /// `MirrorLog.begin(excluding:)` wrote them. False when any run
    /// returned false (a batch that could not be written).
    public static func pass(excluding excluded: Set<MirrorSource>, run: (MirrorSource) -> Bool) -> Bool {
        var ok = true
        for source in MirrorLog.sources where !excluded.contains(source) {
            ok = run(source) && ok
        }
        return ok
    }

    /// Run one mirror and record how its run went under `source` in the
    /// pass's `mirrors` record. A mirror that was refused access, cut off
    /// by its deadline or read only partly is skipped without failing the
    /// job, as a timeout always was; only a batch that could not be
    /// written fails it (false).
    static func run(_ source: MirrorSource,
                    deadline: TimeInterval = deadlineSeconds,
                    progress: @escaping (String, Int, Int) -> Void,
                    body: @escaping () -> MirrorOutcome) -> Bool {
        run(source, deadline: deadline, progress: progress, stoppable: { _ in body() })
    }

    /// `run` for a body that stages through a `MirrorRun`: once the
    /// deadline passes (or the body returns) the run is stopped, so a body
    /// still running writes nothing more and the next mirror has the
    /// `SeqCounter` to itself. The run's cursor, if a page was staged, is
    /// recorded whatever the outcome.
    static func run(_ source: MirrorSource,
                    deadline: TimeInterval,
                    progress: @escaping (String, Int, Int) -> Void,
                    stoppable body: @escaping (MirrorRun) -> MirrorOutcome) -> Bool {
        let mirrorRun = MirrorRun()
        let outcome = withDeadline(deadline) { body(mirrorRun) } ?? .timedOut
        mirrorRun.stop()
        MirrorLog.shared.set(source, atMs: nowMs(), outcome: outcome, cursor: mirrorRun.cursor)
        // One heartbeat after every mirror, written once the record is
        // set, so the state file says at once how the mirror went: the
        // next mirror may take its whole deadline, and a worker that is
        // killed writes nothing more. The skip is said in `state` too, as
        // before: that is what a person watches while the pass runs.
        let snapshot = CrawlState.shared.snapshot
        if case .timedOut = outcome {
            progress("mirror_skipped:\(source.rawValue)", snapshot.processed, snapshot.found)
        } else if case .synced(let rows) = outcome {
            progress("running", snapshot.processed, rows)
        } else {
            progress("running", snapshot.processed, snapshot.found)
        }
        if case .writeFailed = outcome { return false }
        return true
    }

    /// Calendar mirror: events from -90d to +180d across all calendars.
    /// Returns false only when a batch write failed.
    @discardableResult
    public static func calendar(staging: URL, jobID: String, seq: SeqCounter, progress: @escaping (String, Int, Int) -> Void) -> Bool {
        return run(.calendar, progress: progress) {
            var writesOK = true
            var staged = 0
            func stage(_ records: inout [CrawlRecord]) {
                if !write(records, staging: staging, jobID: jobID, seq: seq) { writesOK = false }
                staged += records.count
                records.removeAll(keepingCapacity: true)
            }
            let store = EKEventStore()
            // The state is read, never asked for: a dialog from a worker nobody
            // is watching arrives with no context (dec-b3hffa); `bite doctor --fix` asks.
            let granted = MirrorAccess.eventGranted()
            // Refused: nothing can be read, and reading anyway would stage
            // nothing while looking like an empty calendar.
            guard granted else { return .denied }

            let now = Date()
            let from = now.addingTimeInterval(-90 * 86400)
            let to = now.addingTimeInterval(180 * 86400)
            let events = store.events(matching: store.predicateForEvents(withStart: from, end: to, calendars: nil))
            var records: [CrawlRecord] = []
            for e in events {
                let attendees = e.attendees?.compactMap { $0.name ?? $0.url.absoluteString }.prefix(20)
                records.append(CrawlRecord(
                    app: "calendar",
                    id: e.calendarItemIdentifier,
                    account: e.calendar?.source?.title,
                    container: e.calendar?.title,
                    title: e.title,
                    content: e.notes,
                    participants: attendees?.isEmpty == false ? attendees?.joined(separator: ", ") : nil,
                    start_ms: Int64(e.startDate.timeIntervalSince1970 * 1000),
                    end_ms: Int64(e.endDate.timeIntervalSince1970 * 1000),
                    updated_ms: nil,
                    read: nil, flagged: nil, junk: nil, completed: nil,
                    priority: nil,
                    props: e.location.map { "{\"location\":\(jsonString($0))}" }
                ))
                if records.count >= 500 {
                    stage(&records)
                }
            }
            stage(&records)
            return writesOK ? .synced(rows: staged) : .writeFailed
        }
    }

    /// Reminders mirror: all lists, completed + incomplete.
    /// Returns false only when a batch write failed.
    @discardableResult
    public static func reminders(staging: URL, jobID: String, seq: SeqCounter, progress: @escaping (String, Int, Int) -> Void) -> Bool {
        return run(.reminders, progress: progress) {
            var writesOK = true
            var staged = 0
            func stage(_ records: inout [CrawlRecord]) {
                if !write(records, staging: staging, jobID: jobID, seq: seq) { writesOK = false }
                staged += records.count
                records.removeAll(keepingCapacity: true)
            }
            let store = EKEventStore()
            // The state is read, never asked for: a dialog from a worker nobody
            // is watching arrives with no context (dec-b3hffa); `bite doctor --fix` asks.
            let granted = MirrorAccess.reminderGranted()
            guard granted else { return .denied }

            let lists = store.calendars(for: .reminder)
            var fetched: [EKReminder]?
            let done = DispatchSemaphore(value: 0)
            store.fetchReminders(matching: store.predicateForReminders(in: lists)) { items in
                fetched = items
                done.signal()
            }
            done.wait()
            // No list came back: the read failed, and an empty one would
            // look like nothing to sync.
            guard let all = fetched else { return .readFailed }

            var records: [CrawlRecord] = []
            for r in all {
                records.append(CrawlRecord(
                    app: "reminders",
                    id: r.calendarItemIdentifier,
                    account: r.calendar?.source?.title,
                    container: r.calendar?.title,
                    title: r.title,
                    content: r.notes,
                    participants: nil,
                    start_ms: r.dueDateComponents?.date.map { Int64($0.timeIntervalSince1970 * 1000) },
                    end_ms: nil,
                    updated_ms: nil,
                    read: nil, flagged: nil, junk: nil,
                    completed: r.isCompleted,
                    priority: r.priority > 0 ? r.priority : nil,
                    props: nil
                ))
                if records.count >= 500 {
                    stage(&records)
                }
            }
            stage(&records)
            return writesOK ? .synced(rows: staged) : .writeFailed
        }
    }

    /// Contacts mirror: all contacts in all containers.
    /// Returns false only when a batch write failed.
    @discardableResult
    public static func contacts(staging: URL, jobID: String, seq: SeqCounter, progress: @escaping (String, Int, Int) -> Void) -> Bool {
        return run(.contacts, progress: progress) {
            var writesOK = true
            var staged = 0
            func stage(_ records: inout [CrawlRecord]) {
                if !write(records, staging: staging, jobID: jobID, seq: seq) { writesOK = false }
                staged += records.count
                records.removeAll(keepingCapacity: true)
            }
            let store = CNContactStore()
            // Read, never asked for: see the calendar mirror.
            let granted = MirrorAccess.contactsGranted()
            guard granted else { return .denied }

            let keys = [
                CNContactIdentifierKey as CNKeyDescriptor,
                CNContactGivenNameKey as CNKeyDescriptor,
                CNContactFamilyNameKey as CNKeyDescriptor,
                CNContactOrganizationNameKey as CNKeyDescriptor,
                CNContactEmailAddressesKey as CNKeyDescriptor,
                CNContactPhoneNumbersKey as CNKeyDescriptor,
            ]
            var records: [CrawlRecord] = []
            let request = CNContactFetchRequest(keysToFetch: keys)
            request.keysToFetch = keys
            // The enumeration throws when it does not get through them
            // all. That answer used to be dropped, and a read that stopped
            // halfway looked like a short address book.
            do {
                try store.enumerateContacts(with: request) { c, _ in
                    let emails = c.emailAddresses.map { $0.value as String }.prefix(10)
                    let phones = c.phoneNumbers.map { $0.value.stringValue }.prefix(10)
                    let name = [c.givenName, c.familyName].filter { !$0.isEmpty }.joined(separator: " ")
                    records.append(CrawlRecord(
                        app: "contacts",
                        id: c.identifier,
                        account: nil,
                        container: nil,
                        title: name.isEmpty ? c.organizationName : name,
                        content: c.organizationName.isEmpty ? nil : c.organizationName,
                        participants: emails.isEmpty && phones.isEmpty
                            ? nil
                            : (emails + phones).joined(separator: ", "),
                        start_ms: nil, end_ms: nil, updated_ms: nil,
                        read: nil, flagged: nil, junk: nil, completed: nil,
                        priority: nil, props: nil
                    ))
                    if records.count >= 500 {
                        stage(&records)
                    }
                }
            } catch {
                // What was read before the read failed is staged like any
                // batch, and a batch that could not be written still fails
                // the job.
                stage(&records)
                return writesOK ? .readFailed : .writeFailed
            }
            stage(&records)
            return writesOK ? .synced(rows: staged) : .writeFailed
        }
    }

    static func jsonString(_ s: String) -> String {
        guard let data = try? JSONEncoder().encode(s), let out = String(data: data, encoding: .utf8) else { return "\"\"" }
        return out
    }
}
