// OSA (NSAppleScript) transport for Mail — re-implementation of the raw
// Apple Event toolkit after macOS 27 broke direct AE sending.
//
// Why: on macOS 27, `NSAppleEventDescriptor.sendEvent` and raw
// `AESendMessage` return silent empty null() replies for ALL events from
// non-OSA senders (verified with minimal repros against Mail AND TextEdit:
// literal-string `getd` echoes come back null; AESendMessage gets errn
// -1700). OSA-mediated sending — NSAppleScript, ScriptingBridge, osascript —
// works, so every Mail interaction here is a compiled script executed
// through `OSAExecutor`.
//
// Shape constraints baked into this module:
// - NSAppleScript is not thread-safe: ALL executions run on ONE serial
//   queue. Every submission is watchdog-guarded; on overrun the execution
//   is abandoned (the NSAppleScript leaks rather than deadlocking) and a
//   timeout error is surfaced. While the executor is wedged, further
//   submissions fail fast instead of piling up behind the stuck script.
// - EVERY script wraps its work in `with timeout of N seconds` with N
//   strictly below the caller's watchdog, so Mail's default 120 s
//   AppleEvent timeout can never keep the executor blocked ~2 minutes
//   after the watchdog has already given up.
// - Message reads are ONE Apple Event per chunk. `get properties` fetches
//   full records (content included); a 7-property explicit bundle is used
//   when bodies are not wanted (bodies cost ~half the read time). Loops
//   that fetch properties in separate accesses wedge Mail's AE queue.
// - Mail's mailboxes are ACCOUNT-scoped: always account → mailbox →
//   messages. No script ever targets a stopped Mail (guarding with
//   `mailRunning()` prevents NSAppleScript auto-launching it).

import Foundation
import AppKit

private let lastErrorLock = NSLock()
private var _lastError: String?
private var _lastErrorNumber: Int?

/// Last Mail transport error (script error message or watchdog overrun).
/// Thread-safe: the SIGTERM handler thread can write it via flush-failure
/// paths while the crawl thread reads it.
public var lastError: String? {
    get { lastErrorLock.lock(); defer { lastErrorLock.unlock() }; return _lastError }
    set { lastErrorLock.lock(); defer { lastErrorLock.unlock() }; _lastError = newValue }
}

/// The script error NUMBER of the last failed execution (e.g. -1719
/// Invalid index, -1712 AppleEvent timed out) — blind pagination
/// classifies failures by number. nil after success / non-script failures.
public var lastErrorNumber: Int? {
    get { lastErrorLock.lock(); defer { lastErrorLock.unlock() }; return _lastErrorNumber }
    set { lastErrorLock.lock(); defer { lastErrorLock.unlock() }; _lastErrorNumber = newValue }
}

/// (message, number) of the last transport failure, captured under ONE
/// lock acquisition — two separate getter calls could interleave with a
/// concurrent execution and mix a message from one failure with a number
/// from another.
public func lastTransportError() -> (message: String?, number: Int?) {
    lastErrorLock.lock(); defer { lastErrorLock.unlock() }
    return (_lastError, _lastErrorNumber)
}

// Message record keywords (sdef four-char codes, validated live on macOS 27).
let kwMessageIDD = AEKeyword(0x49442020)      // 'ID  '  — id
let kwSubjectD = AEKeyword(0x7375626a)        // 'subj'  — subject
let kwSenderD = AEKeyword(0x736e6472)         // 'sndr'  — sender
let kwDateSentD = AEKeyword(0x64726376)       // 'drcv'  — date sent
let kwReadD = AEKeyword(0x69737264)           // 'isrd'  — read status
let kwFlaggedD = AEKeyword(0x6973666c)        // 'isfl'  — flagged status
let kwJunkD = AEKeyword(0x69736a6b)           // 'isjk'  — junk mail status
let kwContentD = AEKeyword(0x63746e74)        // 'ctnt'  — content
// 'pAdr' — recipient address property (record-shaped recipient items).
// Only consulted when a recipient item is NOT a plain string (unresolved
// specifiers land here).
let kwAddressD = AEKeyword(0x70416472)        // 'pAdr'  — recipient address

// Descriptor types we must tell apart when mapping replies.
let typeListD = DescType(0x6c697374)          // 'list'
let typeDoubleD = DescType(0x646f7562)        // 'doub'
let typeCompD = DescType(0x636f6d70)          // 'comp' — 64-bit integer

/// Mail types `get properties` rows 'mssg' (the message CLASS code), not
/// generic 'reco' — a 'reco'-style type-code gate missed every with-body
/// read. Detect record rows by their known type codes OR functionally by
/// the id keyword (bundle/property-column lists carry no keywords).
public func isRecordRow(_ d: NSAppleEventDescriptor?) -> Bool {
    guard let d else { return false }
    if d.descriptorType == 0x6d737367  // 'mssg' — Mail's row type (observed live)
        || d.descriptorType == 0x7265636f {  // 'reco' — generic AE record
        return true
    }
    return d.forKeyword(kwMessageIDD) != nil
}

/// Serialized NSAppleScript executor. All OSA work funnels through the one
/// dedicated queue; `run` blocks the caller up to `timeoutSeconds` and
/// returns nil (with `lastError` set) on watchdog overrun or script error.
final class OSAExecutor {
    static let shared = OSAExecutor()
    private let queue = DispatchQueue(label: "bite.osa.mail", qos: .userInitiated)
    private let lock = NSLock()
    private var inFlight = false

    private final class ResultBox {
        var reply: NSAppleEventDescriptor?
        var failure: String?
        var number: Int?
    }

    /// Compile + execute one script. Runs on the executor queue only.
    private func executeScript(_ source: String) -> (NSAppleEventDescriptor?, String?, Int?) {
        let script = NSAppleScript(source: source)
        var err: NSDictionary?
        if let desc = script?.executeAndReturnError(&err) {
            return (desc, nil, nil)
        }
        // Documented NSAppleScriptErrorDictionary keys (the SDK's constant
        // declarations don't play well with dictionary subscripts here)
        let num = err?["NSAppleScriptErrorNumber"] as? Int
        let msg = (err?["NSAppleScriptErrorMessage"] as? String) ?? "unknown OSA failure"
        return (nil, "AppleScript error \(num.map(String.init) ?? "?"): \(msg)", num)
    }

    func run(_ source: String, timeoutSeconds: TimeInterval) -> NSAppleEventDescriptor? {
        lock.lock()
        if inFlight {
            // A previous script is still executing (likely wedged on Mail).
            // Fail fast instead of queueing behind it — piled-up scripts
            // would keep hammering Mail after the wedge clears.
            lock.unlock()
            lastError = "osa executor busy — previous script still in flight"
            lastErrorNumber = nil
            return nil
        }
        inFlight = true
        lock.unlock()

        let sem = DispatchSemaphore(value: 0)
        let box = ResultBox()
        let work = DispatchWorkItem {
            let (reply, failure, number) = self.executeScript(source)
            box.reply = reply
            box.failure = failure
            box.number = number
            self.lock.lock()
            self.inFlight = false
            self.lock.unlock()
            sem.signal()
        }
        queue.async(execute: work)
        if sem.wait(timeout: .now() + timeoutSeconds) == .timedOut {
            // Abandon this execution: the executor thread stays blocked on
            // Mail (the NSAppleScript leaks), `inFlight` keeps further
            // submissions failing fast, and the caller gets a timeout now
            // instead of a deadlock. The in-script `with timeout` guarantees
            // the blocked event errors out well before the watchdog would.
            lastError = "AppleScript timeout after \(Int(timeoutSeconds))s — Mail unresponsive"
            lastErrorNumber = nil
            return nil
        }
        if let failure = box.failure {
            lastError = failure
            lastErrorNumber = box.number
            return nil
        }
        lastError = nil
        lastErrorNumber = nil
        return box.reply
    }
}

public enum MailAE {
    // ── shared keywords (public for record mapping + tests) ──

    public static let kwMessageID = kwMessageIDD
    public static let kwSubject = kwSubjectD
    public static let kwSender = kwSenderD
    public static let kwDateSent = kwDateSentD
    public static let kwRead = kwReadD
    public static let kwFlagged = kwFlaggedD
    public static let kwJunk = kwJunkD
    public static let kwContent = kwContentD

    /// Properties fetched by the no-body bundle, in bundle order.
    static let bundleProps = "id, subject, sender, date sent, read status, flagged status, junk mail status"
    // NOTE: to-recipient addresses are fetched by a SEPARATE per-chunk
    // script (`readToRecipients`), not added here — recipient collections
    // are elements, not properties, so they cannot ride a `get properties`
    // record; and an 8th bundle column would break the walk's 7-wide
    // bundle-ambiguity guards (`walkPlan(avoidWidth: 7)`).

    // ── script text builders (pure; unit-tested) ──

    /// AppleScript string literal: escapes backslash, quote, and the
    /// representable control characters; other scalars below 0x20 are
    /// stripped (AppleScript has no hex escapes and they never belong in
    /// mailbox/account names).
    public static func quotedAppleString(_ s: String) -> String {
        var out = "\""
        for scalar in s.unicodeScalars {
            switch scalar {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\n": out += "\\n"
            case "\r": out += "\\r"
            case "\t": out += "\\t"
            default:
                if scalar.value >= 0x20 { out.unicodeScalars.append(scalar) }
            }
        }
        return out + "\""
    }

    static func tellPrefix(_ inScriptTimeout: Int) -> String {
        """
        with timeout of \(inScriptTimeout) seconds
        tell application id "com.apple.mail"
        """
    }
    static let tellSuffix = """
        end tell
        end timeout
        """

    /// Mailboxes are addressed by INDEX within the account, never by name:
    /// `mailboxList` returns nested (child) mailboxes too, and a name path
    /// like `mailbox "Child" of account "A"` only resolves top-level ones
    /// (verified: -1728 for a nested name that enumeration itself returned).
    /// Index form resolves the same collection the enumeration walked.
    static func mailboxRef(_ mailboxIndex: Int, _ account: String) -> String {
        "mailbox \(mailboxIndex) of account \(quotedAppleString(account))"
    }

    /// " whose read status is false and date sent is less than or equal to
    /// ((current date) - 30 * days)" — date arithmetic stays locale-safe.
    /// Empty string when the selection is unrestricted.
    public static func whoseClause(_ selection: BulkSelection) -> String {
        var terms: [String] = []
        if let unread = selection.unread {
            terms.append("read status is \(unread ? "false" : "true")")
        }
        if let days = selection.olderThanDays {
            terms.append("date sent is less than or equal to ((current date) - \(days) * days)")
        }
        return terms.isEmpty ? "" : " whose " + terms.joined(separator: " and ")
    }

    /// Contiguous index ranges covering one mailbox walk, in walk order,
    /// plus the order-probe range and whether the probe result should be
    /// processed as walk data.
    ///
    /// - newest-first: positions 1…min(total, walkLimit) in ascending
    ///   chunks; `plan[0]` IS the probe range, so the probe result is
    ///   processed and the loop starts at plan index 1.
    /// - oldest-first: the walk starts at the far (newest) end; the probe
    ///   chunk (head of the mailbox) is order-detection only — the walk
    ///   covers those rows when it reaches that chunk. Probe and plan
    ///   overlap is harmless either way: ids dedupe at ingest.
    ///
    /// `avoidWidth` (the bundle property count, 7): no issued chunk may be
    /// exactly that wide — a bundle reply of width == property count is
    /// structurally ambiguous (7 columns × 7 messages vs 7 rows × 7 props),
    /// and one mixed-type column would flip the interpretation. The cut is
    /// greedy and shrinks any would-be avoid-width piece by one (the
    /// leftover becomes its own tiny piece), so the invariant holds by
    /// construction — no post-hoc boundary stealing that could push a
    /// neighbour onto the banned width. Descending plans cut the same
    /// ascending pieces and REVERSE them, so the far (newest) piece is
    /// always emitted first.
    public static func walkPlan(total: Int, walkLimit: Int, chunkSize: Int, newestFirst: Bool,
                                avoidWidth: Int? = nil)
        -> (plan: [ClosedRange<Int>], probeRange: ClosedRange<Int>, processProbeFirst: Bool) {
        // descending walks cover the walkLimit slice ENDING at total (the
        // newest row); ascending walks cover the slice STARTING at 1
        let start = newestFirst ? 1 : max(1, total - walkLimit + 1)
        let end = newestFirst ? min(total, walkLimit) : total
        var ranges: [ClosedRange<Int>] = []
        var s = start
        while s <= end {
            var e = min(s + chunkSize - 1, end)
            if let avoid = avoidWidth, avoid > 1, e - s + 1 == avoid {
                e -= 1  // shrink the piece; the leftover forms its own tiny piece
            }
            ranges.append(s...e)
            s = e + 1
        }
        if !newestFirst {
            ranges.reverse()  // descending walk visits the far (newest) piece first
        }
        let probe: ClosedRange<Int>
        if let first = ranges.first, newestFirst {
            probe = first  // plan[0] IS the probe range
        } else if newestFirst {
            // degenerate domain (total<=0 || walkLimit<=0): nothing to walk
            // and nothing to probe — do NOT report the probe as processable
            return (ranges, 1...1, false)
        } else {
            var end = min(chunkSize, walkLimit, total)
            if end == avoidWidth { end -= 1 }  // the probe reply hits the same ambiguity
            probe = 1...max(1, end)
        }
        return (ranges, probe, newestFirst)
    }

    /// Decision after a failed chunk read. `refreshedTotal` is a re-run
    /// `countMessages` (nil when that also failed). Ranges beyond a
    /// shrunken mailbox evaporate without counting a transport failure;
    /// everything else retries the SAME range until the strike budget is
    /// out — a transient failure must never silently drop 12 messages.
    public static func failureDecision(range: ClosedRange<Int>, refreshedTotal: Int?,
                                       consecutiveFailures: Int, maxConsecutive: Int = 3) -> FailureDecision {
        if let nt = refreshedTotal, range.lowerBound > nt { return .advance }
        if consecutiveFailures >= maxConsecutive { return .abort }
        return .retrySame
    }

    public enum FailureDecision {
        case retrySame   // re-fetch the same range after backoff
        case advance     // range evaporated (mailbox shrank) — move on
        case abort       // strike budget exhausted — end the walk
    }

    /// newestFirst decision from two dated samples, in walk order.
    /// nil (either date missing, or equal — ambiguous) lets the caller
    /// resample before falling back to the default.
    public static func orderFromSamples(_ first: Date?, _ second: Date?) -> Bool? {
        guard let a = first, let b = second else { return nil }
        if a == b { return nil }
        return a > b
    }

    /// Map a reply descriptor to per-message rows, handling every shape
    /// Mail answers with (all confirmed live on macOS 27):
    /// - bare record: `messages S thru S` (single message) → one row
    /// - list of records: `get properties of messages …` → rows as-is
    /// - list of lists, outer ≠ expectedProps: ROW-major bundle (one list
    ///   per message)
    /// - list of exactly expectedProps uniform lists: PROPERTY-major
    ///   COLUMNS — repacked into rows (see the branch comment for why the
    ///   column reading wins the ambiguous width case)
    /// - flat scalar list: property-major flat bundle — repacked into rows
    public static func rowsFromReply(_ reply: NSAppleEventDescriptor, expectedProps: Int) -> [NSAppleEventDescriptor?] {
        if reply.descriptorType != typeListD {
            return [reply]
        }
        let n = Int(reply.numberOfItems)
        guard n > 0, let first = reply.atIndex(1) else { return [] }
        if isRecordRow(first) {
            return (1...n).map { reply.atIndex($0) }  // one record per message
        }
        if first.descriptorType == typeListD {
            let innerCounts = (1...n).compactMap { reply.atIndex($0).map { Int($0.numberOfItems) } }
            if n == expectedProps, let inner = innerCounts.first, uniform(innerCounts),
               inner > 1 || expectedProps > 1 {
                // width == property count is structurally ambiguous; chunk
                // planning avoids issuing it, and when one arrives anyway
                // the COLUMN reading wins — bundle fetches are property-
                // major (live-verified), and a mixed-type id column (long/
                // comp ids straddling 2^31) would defeat any homogeneity
                // heuristic
                return repackColumns(reply, props: n, count: inner)
            }
            return (1...n).map { reply.atIndex($0) }  // row-major bundle
        }
        // flat property-major scalar bundle: [p1·all, p2·all, …]
        guard expectedProps > 0, n % expectedProps == 0 else { return [] }
        let count = n / expectedProps
        var rows: [NSAppleEventDescriptor?] = []
        for pos in 0..<count {
            let row = NSAppleEventDescriptor.list()
            for p in 0..<expectedProps {
                row.insert(reply.atIndex(p * count + pos + 1) ?? NSAppleEventDescriptor.null(),
                           at: Int(row.numberOfItems) + 1)
            }
            rows.append(row)
        }
        return rows
    }

    /// Build per-message row lists from property columns: column p holds
    /// property p for every message.
    private static func repackColumns(_ reply: NSAppleEventDescriptor, props: Int, count: Int) -> [NSAppleEventDescriptor?] {
        var rows: [NSAppleEventDescriptor?] = []
        for pos in 0..<count {
            let row = NSAppleEventDescriptor.list()
            for p in 1...props {
                let col = reply.atIndex(p)
                row.insert(col?.atIndex(pos + 1) ?? NSAppleEventDescriptor.null(),
                           at: Int(row.numberOfItems) + 1)
            }
            rows.append(row)
        }
        return rows
    }

    private static func uniform(_ counts: [Int]) -> Bool {
        counts.allSatisfy { $0 == counts.first }
    }

    /// Date sent from a row of either shape: record rows carry it under the
    /// sdef keyword; bundle rows hold it at the fixed bundle position
    /// (bundleProps order: id, subject, sender, date sent, read, flagged,
    /// junk → index 4). A forKeyword-only read returns nil for list-shaped
    /// rows — silently disabling order detection under --no-body — so both
    /// shapes must be handled here.
    public static func dateFromRow(_ row: NSAppleEventDescriptor?) -> Date? {
        guard let row else { return nil }
        if isRecordRow(row) {
            return row.forKeyword(kwDateSentD)?.dateValue
        }
        return row.atIndex(4)?.dateValue
    }

    // ── identity re-validation (index-addressed mailboxes) ──

    public enum IdentityDecision: Equatable {
        case verified
        case retrySame              // transient — count a strike, retry
        case abort(reason: String)  // definitive mismatch — abort immediately
    }

    /// Decision after re-validating an index-addressed mailbox. A nil or
    /// empty/whitespace name is TRANSIENT (executor busy / watchdog overrun
    /// / null reply coerced to "") and shares the chunk-failure strike
    /// budget; a DIFFERENT non-empty name is definitive — the enumeration
    /// order shifted and continuing would mislabel records. Known
    /// limitation: nested mailboxes sharing a display name are
    /// indistinguishable here.
    public static func identityDecision(currentName: String?, expected: String, mailboxAt: Int,
                                        account: String, consecutiveFailures: Int,
                                        maxConsecutive: Int = 3) -> IdentityDecision {
        if let current = currentName, !current.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            if current.caseInsensitiveCompare(expected) == .orderedSame { return .verified }
            return .abort(reason: "mailbox \(mailboxAt) in '\(account)' now resolves to '\(current)', expected '\(expected)' — aborting to avoid mislabeled records")
        }
        if consecutiveFailures + 1 >= maxConsecutive {
            return .abort(reason: "mailbox identity check failed \(maxConsecutive)× for '\(expected)' in '\(account)' — \(lastError ?? "unknown error")")
        }
        return .retrySame
    }

    /// Decimal string for an id descriptor. Wide/real ids ('comp', 'doub')
    /// decode FIRST — their stringValue comes back as lossy scientific
    /// notation. ids just need to be non-empty and stable; ingest dedupes
    /// on them.
    public static func intString(_ d: NSAppleEventDescriptor?) -> String? {
        guard let d else { return nil }
        if d.descriptorType == typeCompD {
            // 'comp' is a 64-bit big-endian integer in descriptor data
            let data = d.data
            if data.count == 8 {
                let v = data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> Int64 in
                    Int64(bitPattern: UInt64(bigEndian: raw.loadUnaligned(fromByteOffset: 0, as: UInt64.self)))
                }
                if v != 0 { return String(v) }
            }
        }
        if d.descriptorType == typeDoubleD {
            // same big-endian convention as 'comp'; doubleValue as fallback
            let data = d.data
            if data.count == 8 {
                let bits = data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> UInt64 in
                    raw.loadUnaligned(fromByteOffset: 0, as: UInt64.self)
                }
                let v = Double(bitPattern: UInt64(bigEndian: bits))
                if v != 0 { return String(Int64(v)) }
            }
            let dv = d.doubleValue
            return dv != 0 ? String(Int64(dv)) : nil
        }
        if let s = d.stringValue, !s.isEmpty { return s }
        let i = d.int32Value
        if i != 0 { return String(i) }
        let v = d.doubleValue
        return v != 0 ? String(Int64(v)) : nil
    }

    /// Map one row (record from `get properties`, or bundle row list in
    /// bundleProps order) to a CrawlRecord with the exact field mapping the
    /// JSONL contract pins (docs/protocol.md, bite-index::store::Record).
    /// Returns nil for rows without a usable id.
    /// `account` is non-optional here BY CONTRACT: Mail ids are
    /// account-scoped and the index's merge/dedup key is
    /// (app, account, id) — a nil account would silently cross-account
    /// collapse records at merge time.
    public static func recordFromRow(_ row: NSAppleEventDescriptor?, account: String, mailbox: String,
                                     includeContent: Bool) -> CrawlRecord? {
        guard let row else { return nil }
        if isRecordRow(row) {
            return recordFromProperties(row, account: account, mailbox: mailbox, includeContent: includeContent)
        }
        func at(_ i: Int) -> NSAppleEventDescriptor? { row.atIndex(i) }
        let mailID = intString(at(1))
        guard let mailID, !mailID.isEmpty, mailID != "0" else { return nil }
        let sent = at(4)?.dateValue.map { Int64($0.timeIntervalSince1970 * 1000) }
        return CrawlRecord(
            app: "mail", id: mailID, account: account, container: mailbox,
            title: at(2)?.stringValue,
            content: includeContent ? at(8)?.stringValue : nil,
            participants: at(3)?.stringValue,
            start_ms: sent, end_ms: nil, updated_ms: sent,
            read: at(5)?.booleanValue,
            flagged: at(6)?.booleanValue,
            junk: at(7)?.booleanValue,
            completed: nil, priority: nil, props: nil
        )
    }

    /// Record-shape mapping ('get properties' rows), keyed by sdef codes.
    static func recordFromProperties(_ row: NSAppleEventDescriptor, account: String, mailbox: String,
                                     includeContent: Bool) -> CrawlRecord? {
        let mailID = intString(row.forKeyword(kwMessageIDD))
        guard let mailID, !mailID.isEmpty, mailID != "0" else { return nil }
        let sent = row.forKeyword(kwDateSentD)?.dateValue.map { Int64($0.timeIntervalSince1970 * 1000) }
        return CrawlRecord(
            app: "mail", id: mailID, account: account, container: mailbox,
            title: row.forKeyword(kwSubjectD)?.stringValue,
            content: includeContent ? row.forKeyword(kwContentD)?.stringValue : nil,
            participants: row.forKeyword(kwSenderD)?.stringValue,
            start_ms: sent, end_ms: nil, updated_ms: sent,
            read: row.forKeyword(kwReadD)?.booleanValue,
            flagged: row.forKeyword(kwFlaggedD)?.booleanValue,
            junk: row.forKeyword(kwJunkD)?.booleanValue,
            completed: nil, priority: nil, props: nil
        )
    }

    // ── target / health ──

    /// The bundle identifiers of the apps the worker automates.
    public static let mailBundleID = "com.apple.mail"
    public static let notesBundleID = "com.apple.Notes"

    /// Whether the app with `bundleID` is running — checked WITHOUT Apple
    /// Events, so asking about a closed app never launches it.
    public static func appRunning(bundleID: String) -> Bool {
        !NSRunningApplication.runningApplications(withBundleIdentifier: bundleID).isEmpty
    }

    /// Mail's running state — checked WITHOUT Apple Events so probing a
    /// stopped Mail never launches it.
    public static func mailRunning() -> Bool {
        appRunning(bundleID: mailBundleID)
    }

    /// How long the permission check may take: it asks tccd, not Mail, so
    /// anything slower is a system that is not answering.
    static let accessCheckSeconds: TimeInterval = 10

    /// May this process automate Mail? Answered by TCC without ever showing
    /// the automation dialog, so a detached crawl can ask it unattended: a
    /// script against Mail that has not been asked yet would raise the
    /// dialog with nobody there to answer it. A closed Mail is answered here
    /// (-600, as TCC would) without any Apple Event, so it is never launched.
    public static func automationAccess() -> AccessProbe {
        guard mailRunning() else { return AccessProbe(name: AccessProbe.mailAutomation, code: -600) }
        return AccessProbe(name: AccessProbe.mailAutomation,
                           code: determinePermission(bundleID: mailBundleID, askUserIfNeeded: false,
                                                     deadline: accessCheckSeconds))
    }

    /// The one call that may show macOS's automation dialog for Mail, for
    /// `bite-crawl --probe-mail --ask` only: a person ran that command and
    /// is there to answer. The crawl never calls it.
    public static func automationAccessAskingUser() -> AccessProbe {
        guard mailRunning() else { return AccessProbe(name: AccessProbe.mailAutomation, code: -600) }
        // the dialog waits on a person, so the deadline is theirs
        return AccessProbe(name: AccessProbe.mailAutomation,
                           code: determinePermission(bundleID: mailBundleID, askUserIfNeeded: true, deadline: 300))
    }

    /// May this process automate Notes? The Notes mirror's check, the same
    /// non-asking question as `automationAccess()` (dec-86v03a): 0 granted,
    /// -1743 refused, -1744 never asked, -600 for a closed Notes (answered
    /// without any Apple Event, so Notes is never launched), nil when TCC
    /// did not answer in time.
    public static func notesAutomationAccess() -> AccessProbe {
        guard appRunning(bundleID: notesBundleID) else { return AccessProbe(name: AccessProbe.notesAutomation, code: -600) }
        return AccessProbe(name: AccessProbe.notesAutomation,
                           code: determinePermission(bundleID: notesBundleID, askUserIfNeeded: false,
                                                     deadline: accessCheckSeconds))
    }

    /// The one call that may show macOS's automation dialog for Notes,
    /// reached only from `Mirrors.askForAccess()` (so only behind
    /// `bite-crawl --probe-mail --ask`). A closed Notes cannot be asked.
    static func notesAutomationAccessAskingUser() -> AccessProbe {
        guard appRunning(bundleID: notesBundleID) else { return AccessProbe(name: AccessProbe.notesAutomation, code: -600) }
        // the dialog waits on a person, so the deadline is theirs
        return AccessProbe(name: AccessProbe.notesAutomation,
                           code: determinePermission(bundleID: notesBundleID, askUserIfNeeded: true, deadline: 300))
    }

    /// AEDeterminePermissionToAutomateTarget for any event to the app with
    /// `bundleID`, under a deadline; nil when it did not answer in time.
    private static func determinePermission(bundleID: String, askUserIfNeeded: Bool, deadline: TimeInterval) -> Int? {
        let answer = Mirrors.withDeadline(deadline) { () -> Int? in
            let target = NSAppleEventDescriptor(bundleIdentifier: bundleID)
            return withExtendedLifetime(target) {
                guard let desc = target.aeDesc else { return nil }
                return Int(AEDeterminePermissionToAutomateTarget(desc, typeWildCard, typeWildCard, askUserIfNeeded))
            }
        }
        return answer ?? nil
    }

    /// True when Mail answers a trivial scripted event within `seconds`.
    public static func healthy(timeoutSeconds: Int32 = 15) -> Bool {
        guard mailRunning() else {
            lastError = "Mail is not running"
            lastErrorNumber = nil
            return false
        }
        return run("""
        \(tellPrefix(10))
        count accounts
        \(tellSuffix)
        """, timeoutSeconds: TimeInterval(timeoutSeconds)) != nil
    }

    // ── enumeration one-shots ──

    /// Probe: can this process read basic Mail data? (doctor/diagnostics)
    /// nil = transport failure; Some(0) = Mail answered but has no accounts.
    public static func probeMailAccounts(timeoutSeconds: Int32 = 60) -> Int? {
        countAccounts(timeoutSeconds: timeoutSeconds)
    }

    public static func countAccounts(timeoutSeconds: Int32 = 60) -> Int? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        guard let reply = run("""
        \(tellPrefix(45))
        count accounts
        \(tellSuffix)
        """, timeoutSeconds: TimeInterval(timeoutSeconds)) else { return nil }
        return normalizeCount(reply)
    }

    /// Account names in Mail's own order (index = 1-based position).
    public static func accountList(timeoutSeconds: Int32 = 60) -> [String]? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        guard let reply = run("""
        \(tellPrefix(45))
        get name of every account
        \(tellSuffix)
        """, timeoutSeconds: TimeInterval(timeoutSeconds)) else { return nil }
        var out: [String] = []
        for i in 1...max(reply.numberOfItems, 1) where i <= reply.numberOfItems {
            if let s = reply.atIndex(i)?.stringValue { out.append(s) }
        }
        return out.isEmpty ? nil : out
    }

    /// Mailbox names of one account, in Mail's own order.
    public static func mailboxList(account: String, timeoutSeconds: Int32 = 60) -> [String]? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        let src = """
        \(tellPrefix(45))
        get name of every mailbox of account \(quotedAppleString(account))
        \(tellSuffix)
        """
        guard let reply = run(src, timeoutSeconds: TimeInterval(timeoutSeconds)) else { return nil }
        var out: [String] = []
        for i in 1...max(reply.numberOfItems, 1) where i <= reply.numberOfItems {
            if let s = reply.atIndex(i)?.stringValue { out.append(s) }
        }
        return out.isEmpty ? nil : out
    }

    public static func countMessages(mailboxAt: Int, account: String, timeoutSeconds: Int32 = 360) -> Int? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        let src = """
        \(tellPrefix(240))
        count messages of \(mailboxRef(mailboxAt, account))
        \(tellSuffix)
        """
        guard let reply = run(src, timeoutSeconds: TimeInterval(timeoutSeconds)) else { return nil }
        return normalizeCount(reply)
    }

    // ── message reads ──

    /// One script execution per chunk. With bodies: `get properties …`
    /// (full record, ~2× the cost). Without: an explicit 7-property bundle
    /// so bodies are never fetched. Returns one row descriptor per message
    /// in ascending position order; nil on script error / watchdog overrun
    /// (see `lastError`).
    public static func readProperties(mailboxAt: Int, account: String, start: Int, end: Int,
                                      includeContent: Bool, timeoutSeconds: Int32 = 400) -> [NSAppleEventDescriptor?]? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        let fetch: String
        if includeContent {
            fetch = "get properties of messages \(start) thru \(end) of mb"
        } else {
            fetch = "get {\(bundleProps)} of messages \(start) thru \(end) of mb"
        }
        let src = """
        \(tellPrefix(240))
        set mb to \(mailboxRef(mailboxAt, account))
        \(fetch)
        \(tellSuffix)
        """
        guard let reply = run(src, timeoutSeconds: TimeInterval(timeoutSeconds)) else { return nil }
        // 8 = full record's property count for the flat-repack fallback (the
        // record-list shape ignores it); 7 = no-body bundle
        let rows = rowsFromReply(reply, expectedProps: includeContent ? 8 : 7)
        if rows.isEmpty {
            // never fail silently: an unusable reply must carry diagnostics (and
            // must NOT inherit a stale error number — it would misclassify the
            // failure in blind-mode decisions)
            lastError = "unusable reply (type \(reply.descriptorType), items \(reply.numberOfItems), first item \(reply.atIndex(1)?.descriptorType ?? 0))"
            lastErrorNumber = nil
            return nil
        }
        return rows
    }

    /// To-recipient addresses for one chunk of messages, keyed by Mail
    /// message id: `get {id, address of every to recipient} of messages S
    /// thru E of mb`. Runs as a SEPARATE best-effort script per chunk —
    /// recipients are elements (not properties) so they cannot ride the
    /// property bundle or a `get properties` record, and a recipient-read
    /// failure must never fail the walk (records degrade to sender-only).
    /// Returns nil on any script error; an empty map means "no usable
    /// addresses" (either genuinely none or shapes we don't parse).
    public static func readToRecipients(mailboxAt: Int, account: String, start: Int, end: Int,
                                        timeoutSeconds: Int32 = 400) -> [String: [String]]? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        let src = """
        \(tellPrefix(240))
        set mb to \(mailboxRef(mailboxAt, account))
        get {id, address of every to recipient} of messages \(start) thru \(end) of mb
        \(tellSuffix)
        """
        guard let reply = run(src, timeoutSeconds: TimeInterval(timeoutSeconds)) else { return nil }
        return recipientsFromReply(reply)
    }

    /// Map a `{id, address of every to recipient}` bundle reply to
    /// id → [address]. The reply is property-major: two columns (id list,
    /// per-message recipient-list list) when Mail cooperates, but the
    /// parser stays shape-tolerant because raw-AE reads of element
    /// collections have been observed to come back in more than one shape:
    /// row-major (one {id, recipients} list per message) is also accepted.
    /// Public for unit tests.
    public static func recipientsFromReply(_ reply: NSAppleEventDescriptor?) -> [String: [String]] {
        guard let reply else { return [:] }
        var out: [String: [String]] = [:]
        let parseRecipientCell: (NSAppleEventDescriptor?) -> [String] = { cell in
            // one cell = every to recipient of ONE message: a list of
            // recipient records whose `address` we read defensively — some
            // transports return unresolved object specifiers or 'msr1'
            // class records instead of plain strings
            guard let cell, cell.descriptorType == typeListD else { return [] }
            var addrs: [String] = []
            for i in 1...max(1, cell.numberOfItems) {
                guard let item = cell.atIndex(i) else { continue }
                if let s = item.stringValue, !s.isEmpty {
                    addrs.append(s)
                    continue
                }
                // record-shaped recipient: address property by keyword
                if let addr = item.forKeyword(kwAddressD)?.stringValue, !addr.isEmpty {
                    addrs.append(addr)
                }
            }
            return addrs
        }
        if reply.descriptorType == typeListD, reply.numberOfItems == 2,
           let idsColumn = reply.atIndex(1), let cellsColumn = reply.atIndex(2) {
            // property-major: idsColumn = flat id list, cellsColumn = one
            // recipient-list per message (position-aligned). Disambiguate
            // from row-major: ids must ALL be scalars and cells ALL lists
            // (a 2-message row-major reply is also 2 items wide).
            let n = idsColumn.numberOfItems
            let idsAllScalars = n > 0 && (1...n).allSatisfy { idsColumn.atIndex($0)?.descriptorType != typeListD }
            let cellsAllLists = cellsColumn.numberOfItems == n && n > 0
                && (1...n).allSatisfy { cellsColumn.atIndex($0)?.descriptorType == typeListD }
            if idsAllScalars && cellsAllLists {
                for pos in 1...n {
                    guard let idDesc = idsColumn.atIndex(pos), let id = intString(idDesc), !id.isEmpty else { continue }
                    out[id] = parseRecipientCell(cellsColumn.atIndex(pos))
                }
                return out
            }
        }
        if reply.descriptorType == typeListD {
            // row-major fallback: one {id, recipients} list per message
            for i in 1...max(1, reply.numberOfItems) {
                guard let row = reply.atIndex(i), row.descriptorType == typeListD,
                      row.numberOfItems == 2,
                      let idDesc = row.atIndex(1), let id = intString(idDesc), !id.isEmpty else { continue }
                out[id] = parseRecipientCell(row.atIndex(2))
            }
        }
        return out
    }

    /// `name of mailbox «i» of account «A»` — used to re-validate
    /// index-addressed mailboxes before reads/writes: the enumeration order
    /// can shift between listing and use, and stale indices would silently
    /// mislabel records.
    public static func mailboxName(at index: Int, account: String, timeoutSeconds: Int32 = 60) -> String? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        let src = """
        \(tellPrefix(45))
        get name of mailbox \(index) of account \(quotedAppleString(account))
        \(tellSuffix)
        """
        return run(src, timeoutSeconds: TimeInterval(timeoutSeconds))?.stringValue
    }

    // ── bulk primitives (whose-based; one script per operation) ──

    /// `count (every message … whose …)` — bounded by the caller via
    /// timeoutSeconds; bulk counts on the big INBOX may run minutes.
    public static func countWhose(mailboxAt: Int, account: String, selection: BulkSelection,
                                  timeoutSeconds: Int32 = 900) -> Int? {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return nil }
        let src = """
        \(tellPrefix(600))
        count (every message of \(mailboxRef(mailboxAt, account))\(whoseClause(selection)))
        \(tellSuffix)
        """
        guard let reply = run(src, timeoutSeconds: TimeInterval(timeoutSeconds)) else { return nil }
        return normalizeCount(reply)
    }

    /// `set <property> of (every message … whose …) to value` — one script.
    public static func setWhose(mailboxAt: Int, account: String, selection: BulkSelection,
                                property: String, value: Bool, timeoutSeconds: Int32 = 900) -> (ok: Bool, error: String?) {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return (false, "Mail is not running") }
        let src = """
        \(tellPrefix(600))
        set \(property) of (every message of \(mailboxRef(mailboxAt, account))\(whoseClause(selection))) to \(value)
        \(tellSuffix)
        """
        return runOk(src, timeoutSeconds: TimeInterval(timeoutSeconds))
    }

    /// `move (every message … whose …) to mailbox …` — one script.
    public static func moveWhose(mailboxAt: Int, account: String, selection: BulkSelection,
                                 toMailboxAt: Int, toAccount: String, timeoutSeconds: Int32 = 900) -> (ok: Bool, error: String?) {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return (false, "Mail is not running") }
        let src = """
        \(tellPrefix(600))
        move (every message of \(mailboxRef(mailboxAt, account))\(whoseClause(selection))) to \(mailboxRef(toMailboxAt, toAccount))
        \(tellSuffix)
        """
        return runOk(src, timeoutSeconds: TimeInterval(timeoutSeconds))
    }

    /// `delete (every message … whose …)` — one script.
    public static func deleteWhose(mailboxAt: Int, account: String, selection: BulkSelection,
                                   timeoutSeconds: Int32 = 900) -> (ok: Bool, error: String?) {
        guard mailRunning() else { lastError = "Mail is not running"; lastErrorNumber = nil; return (false, "Mail is not running") }
        let src = """
        \(tellPrefix(600))
        delete (every message of \(mailboxRef(mailboxAt, account))\(whoseClause(selection)))
        \(tellSuffix)
        """
        return runOk(src, timeoutSeconds: TimeInterval(timeoutSeconds))
    }

    // ── executor plumbing ──

    static func run(_ source: String, timeoutSeconds: TimeInterval) -> NSAppleEventDescriptor? {
        OSAExecutor.shared.run(source, timeoutSeconds: timeoutSeconds)
    }

    static func runOk(_ source: String, timeoutSeconds: TimeInterval) -> (ok: Bool, error: String?) {
        if run(source, timeoutSeconds: timeoutSeconds) != nil { return (true, nil) }
        return (false, lastError ?? "unknown OSA failure")
    }

    static func normalizeCount(_ reply: NSAppleEventDescriptor) -> Int? {
        let v = reply.int32Value
        return v < 0 ? nil : Int(v)
    }
}
