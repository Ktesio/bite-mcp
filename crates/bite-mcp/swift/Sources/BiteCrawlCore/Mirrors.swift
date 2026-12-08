// Mirror crawlers for the native-framework apps (Calendar, Reminders,
// Contacts). These frameworks are already fast — the mirror exists so the
// unified `search` index is total across apps. Same JSONL batch pipeline
// as the Mail crawler.

import Foundation
import EventKit
import Contacts

public final class SeqCounter {
    public var value: Int
    public init(_ v: Int = 0) { value = v }
}

/// How a mirror's run in one pass ended. One case per way it can go, so
/// `bite index status` can say what is missing without guessing.
public enum MirrorOutcome {
    /// The pass has not reached this mirror.
    case pending
    /// The framework refused access: a permission a person has to grant.
    case denied
    /// The deadline passed before the mirror answered (a pending permission
    /// dialog holds it).
    case timedOut
    /// A batch could not be written.
    case writeFailed
    /// Read and staged: `rows` records, every batch written.
    case synced(rows: Int)
}

/// What each mirror did in the pass under way, kept in crawl-state.json
/// under `mirrors`: `{job_id, <source>: {synced, reason, at_ms, rows}}`.
/// A crawl pass begins with every mirror `pending` and a mirror overwrites
/// its own entry when it has run, so a pass that ended before the mirrors
/// is seen for what it is. Every state write carries the record, and a job
/// that runs no mirrors (a bulk job) leaves the one it found alone.
public final class MirrorLog {
    public static let shared = MirrorLog()

    /// The mirrors a full pass runs, in the order it runs them.
    public static let sources = ["calendar", "reminders", "contacts"]

    private let lock = NSLock()
    /// The record as this process last wrote it: nil until a pass begins,
    /// or a write asks for the record the state file holds.
    private var record: [String: Any]?
    private let statePath: () -> URL

    init(statePath: @escaping () -> URL = { MailCrawler.statePath() }) {
        self.statePath = statePath
    }

    /// A crawl pass begins: every mirror is pending until it has run.
    public func begin(jobID: String, atMs: Int64) {
        lock.lock(); defer { lock.unlock() }
        var record: [String: Any] = ["job_id": jobID]
        for source in MirrorLog.sources {
            record[source] = MirrorLog.entry(atMs: atMs, outcome: .pending)
        }
        self.record = record
    }

    /// How one mirror's run ended.
    public func set(_ source: String, atMs: Int64, outcome: MirrorOutcome) {
        lock.lock(); defer { lock.unlock() }
        var current = (record ?? MirrorLog.existing(at: statePath())) ?? [:]
        current[source] = MirrorLog.entry(atMs: atMs, outcome: outcome)
        record = current
    }

    /// The record every state write carries: the pass's own, or the one the
    /// state file holds when no pass began in this process.
    public func current() -> [String: Any]? {
        lock.lock(); defer { lock.unlock() }
        if record == nil { record = MirrorLog.existing(at: statePath()) }
        return record
    }

    /// Forget the record, as a process that is just starting has none.
    func reset() {
        lock.lock(); defer { lock.unlock() }
        record = nil
    }

    /// The record the state file at `url` holds.
    static func existing(at url: URL) -> [String: Any]? {
        guard let data = try? Data(contentsOf: url),
              let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        else { return nil }
        return obj["mirrors"] as? [String: Any]
    }

    /// One mirror's entry, the same four keys whatever happened: `reason` is
    /// null only when synced, and `rows` is set only when every batch was
    /// written.
    public static func entry(atMs: Int64, outcome: MirrorOutcome) -> [String: Any] {
        var entry: [String: Any] = [
            "synced": false, "reason": NSNull(), "at_ms": NSNull(), "rows": NSNull(),
        ]
        switch outcome {
        case .pending:
            entry["reason"] = "pending"
        case .denied:
            entry["reason"] = "needs_permission"
        case .timedOut:
            entry["reason"] = "timeout"
        case .writeFailed:
            entry["reason"] = "write_failed"
        case .synced(let rows):
            entry["synced"] = true
            entry["rows"] = rows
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

    static func nowMs() -> Int64 {
        Int64(Date().timeIntervalSince1970 * 1000)
    }

    /// Run one mirror and record how it went under `source` in the pass's
    /// `mirrors` record. A mirror that was refused access, or that did not
    /// answer within the deadline, is skipped as it always was; only a
    /// batch that could not be written fails the job (false).
    private static func run(_ source: String, progress: @escaping (String, Int, Int) -> Void,
                            body: @escaping () -> MirrorOutcome) -> Bool {
        let outcome = withDeadline(deadlineSeconds, body: body) ?? .timedOut
        MirrorLog.shared.set(source, atMs: nowMs(), outcome: outcome)
        if case .timedOut = outcome {
            // Said in the state's window too, as before: that is what a
            // person watches while the pass runs.
            progress("mirror_skipped:\(source)", CrawlState.shared.snapshot.processed, CrawlState.shared.snapshot.found)
        }
        if case .writeFailed = outcome { return false }
        return true
    }

    /// Calendar mirror: events from -90d to +180d across all calendars.
    @discardableResult
    public static func calendar(staging: URL, jobID: String, seq: SeqCounter, progress: @escaping (String, Int, Int) -> Void) -> Bool {
        return run("calendar", progress: progress) {
            var writesOK = true
            var staged = 0
            func stage(_ records: inout [CrawlRecord]) {
                if !write(records, staging: staging, jobID: jobID, seq: seq) { writesOK = false }
                staged += records.count
                records.removeAll(keepingCapacity: true)
            }
            let store = EKEventStore()
            let sem = DispatchSemaphore(value: 0)
            var granted = false
            if #available(macOS 14.0, *) {
                store.requestFullAccessToEvents { ok, _ in granted = ok; sem.signal() }
            } else {
                store.requestAccess(to: .event) { ok, _ in granted = ok; sem.signal() }
            }
            sem.wait()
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
            progress("running", CrawlState.shared.snapshot.processed, events.count)
            return writesOK ? .synced(rows: staged) : .writeFailed
        }
    }

    /// Reminders mirror: all lists, completed + incomplete.
    @discardableResult
    public static func reminders(staging: URL, jobID: String, seq: SeqCounter, progress: @escaping (String, Int, Int) -> Void) -> Bool {
        return run("reminders", progress: progress) {
            var writesOK = true
            var staged = 0
            func stage(_ records: inout [CrawlRecord]) {
                if !write(records, staging: staging, jobID: jobID, seq: seq) { writesOK = false }
                staged += records.count
                records.removeAll(keepingCapacity: true)
            }
            let store = EKEventStore()
            let sem = DispatchSemaphore(value: 0)
            var granted = false
            if #available(macOS 14.0, *) {
                store.requestFullAccessToReminders { ok, _ in granted = ok; sem.signal() }
            } else {
                store.requestAccess(to: .reminder) { ok, _ in granted = ok; sem.signal() }
            }
            sem.wait()
            guard granted else { return .denied }

            let lists = store.calendars(for: .reminder)
            var all: [EKReminder] = []
            let done = DispatchSemaphore(value: 0)
            store.fetchReminders(matching: store.predicateForReminders(in: lists)) { items in
                all = items ?? []
                done.signal()
            }
            done.wait()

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
            progress("running", CrawlState.shared.snapshot.processed, all.count)
            return writesOK ? .synced(rows: staged) : .writeFailed
        }
    }

    /// Contacts mirror: all contacts in all containers.
    @discardableResult
    public static func contacts(staging: URL, jobID: String, seq: SeqCounter, progress: @escaping (String, Int, Int) -> Void) -> Bool {
        return run("contacts", progress: progress) {
            var writesOK = true
            var staged = 0
            func stage(_ records: inout [CrawlRecord]) {
                if !write(records, staging: staging, jobID: jobID, seq: seq) { writesOK = false }
                staged += records.count
                records.removeAll(keepingCapacity: true)
            }
            let store = CNContactStore()
            let sem = DispatchSemaphore(value: 0)
            var granted = false
            store.requestAccess(for: .contacts) { ok, _ in granted = ok; sem.signal() }
            sem.wait()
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
            try? store.enumerateContacts(with: request) { c, _ in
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
            stage(&records)
            progress("running", CrawlState.shared.snapshot.processed, staged)
            return writesOK ? .synced(rows: staged) : .writeFailed
        }
    }

    static func jsonString(_ s: String) -> String {
        guard let data = try? JSONEncoder().encode(s), let out = String(data: data, encoding: .utf8) else { return "\"\"" }
        return out
    }
}
