import XCTest
@testable import BiteCrawlCore

/// int-zaz9hs: the Notes mirror, run against a stand-in Notes (never the
/// real app), a scratch staging folder and a scratch state file.
final class NotesMirrorTests: XCTestCase {
    private var scratch: URL!
    private var staging: URL!

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-notes-\(UUID().uuidString)", isDirectory: true)
        staging = scratch.appendingPathComponent("batches", isDirectory: true)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        MailCrawler.statePathOverride = scratch.appendingPathComponent("crawl-state.json")
        MirrorLog.shared.reset()
    }

    override func tearDownWithError() throws {
        MailCrawler.statePathOverride = nil
        MirrorLog.shared.reset()
        try? FileManager.default.removeItem(at: scratch)
    }

    // ── the stand-in ──

    /// A Notes that answers from a list and counts what is asked of it.
    final class StandInNotes: NotesSource {
        struct Note {
            let id, account, folder, title, html: String
            let createdMs, modifiedMs: Int64
        }

        var running = true
        var code: Int? = 0
        var failure: Error?
        var list: [Note]
        /// When set, the read waits for it before answering, and never
        /// asks `shouldStop`: a read that outlives its deadline.
        var gate: DispatchSemaphore?
        private(set) var accessChecks = 0
        private(set) var reads = 0
        private(set) var bodyReads = 0
        private(set) var cutoffs: [Int64?] = []

        init(_ list: [Note]) { self.list = list }

        func isRunning() -> Bool { running }

        func accessCode() -> Int? {
            accessChecks += 1
            return code
        }

        func notes(modifiedAfterMs cutoff: Int64?, shouldStop: () -> Bool) throws -> [NoteItem] {
            reads += 1
            cutoffs.append(cutoff)
            gate?.wait()
            if let failure { throw failure }
            return list.compactMap { note in
                // the real source's rule: the date first, the body only
                // for a note that is read
                guard NotesDelta.wanted(modifiedMs: note.modifiedMs, after: cutoff) else { return nil }
                bodyReads += 1
                return NoteItem(id: note.id, account: note.account, folder: note.folder, title: note.title,
                                plainBody: NotesText.plain(fromHTML: note.html),
                                createdMs: note.createdMs, modifiedMs: note.modifiedMs)
            }
        }
    }

    struct Broken: Error {}

    private static let day: Int64 = 86_400_000
    private static let t0: Int64 = 1_733_000_000_000

    /// Three notes in two folders of one account.
    private func threeNotes() -> StandInNotes {
        StandInNotes([
            .init(id: "x-coredata://n/1", account: "iCloud", folder: "Work", title: "Plan",
                  html: "<div><b>Plan</b></div><div>ship &amp; tell</div>",
                  createdMs: Self.t0 - 3 * Self.day, modifiedMs: Self.t0 - 2 * Self.day),
            .init(id: "x-coredata://n/2", account: "iCloud", folder: "Work", title: "Ideas",
                  html: "<div>one<br>two</div>",
                  createdMs: Self.t0 - 5 * Self.day, modifiedMs: Self.t0 - 4 * Self.day),
            .init(id: "x-coredata://n/3", account: "iCloud", folder: "Home", title: "Groceries",
                  html: "<ul><li>milk</li><li>eggs</li></ul>",
                  createdMs: Self.t0 - 7 * Self.day, modifiedMs: Self.t0 - 6 * Self.day),
        ])
    }

    private func progress(_ state: String, _ processed: Int, _ found: Int) {
        MailCrawler.writeState(jobID: "crawl-1", state: state, processed: processed, found: found, window: nil)
    }

    /// The mirror as the worker runs it: the watermark is the one the log
    /// holds (the default argument), not one the test hands it.
    private func runNotes(_ source: StandInNotes, staging: URL? = nil) -> Bool {
        Mirrors.notes(staging: staging ?? self.staging, jobID: "crawl-1", seq: SeqCounter(),
                      progress: progress, source: source)
    }

    /// Every record staged so far, in batch order.
    private func staged() throws -> [[String: Any]] {
        let files = try FileManager.default.contentsOfDirectory(at: staging, includingPropertiesForKeys: nil)
            .filter { $0.pathExtension == "jsonl" }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
        return try files.flatMap { file -> [[String: Any]] in
            try String(contentsOf: file, encoding: .utf8).split(separator: "\n").map {
                try XCTUnwrap(try JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any])
            }
        }
    }

    private func entry(_ source: MirrorSource) throws -> [String: Any] {
        let data = try Data(contentsOf: MailCrawler.statePath())
        let state = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        let mirrors = try XCTUnwrap(state["mirrors"] as? [String: Any])
        return try XCTUnwrap(mirrors[source.rawValue] as? [String: Any])
    }

    // ── staging ──

    /// int-zaz9hs#ac1: a stand-in Notes with three notes in two folders
    /// stages exactly three app-`notes` records with folder, account, dates
    /// and the plain body, and the real Notes is never touched.
    func testAStandInNotesStagesOneRecordPerNote() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        let notes = threeNotes()
        XCTAssertTrue(runNotes(notes))

        let records = try staged()
        XCTAssertEqual(records.count, 3)
        XCTAssertEqual(Set(records.compactMap { $0["app"] as? String }), ["notes"])
        let byID = Dictionary(uniqueKeysWithValues: records.map { ($0["id"] as? String ?? "", $0) })
        let plan = try XCTUnwrap(byID["x-coredata://n/1"])
        XCTAssertEqual(plan["account"] as? String, "iCloud")
        XCTAssertEqual(plan["container"] as? String, "Work")
        XCTAssertEqual(plan["title"] as? String, "Plan")
        XCTAssertEqual(plan["content"] as? String, "Plan ship & tell")
        XCTAssertEqual(plan["start_ms"] as? Int64, Self.t0 - 3 * Self.day)
        XCTAssertEqual(plan["updated_ms"] as? Int64, Self.t0 - 2 * Self.day)
        XCTAssertNil(plan["participants"] as? String)
        let groceries = try XCTUnwrap(byID["x-coredata://n/3"])
        XCTAssertEqual(groceries["container"] as? String, "Home")
        XCTAssertEqual(groceries["content"] as? String, "milk eggs")
        XCTAssertEqual(try XCTUnwrap(byID["x-coredata://n/2"])["content"] as? String, "one two")

        // the first pass reads everything, and the record says synced
        XCTAssertEqual(notes.cutoffs, [nil])
        XCTAssertEqual(notes.bodyReads, 3)
        let entry = try entry(.notes)
        XCTAssertEqual(entry["synced"] as? Bool, true)
        XCTAssertEqual(entry["rows"] as? Int, 3)
        XCTAssertEqual(entry["watermark_ms"] as? Int64, Self.t0, "the watermark is the start of the pass")
    }

    func testTheBodyIsPlainText() {
        let table: [(String, String)] = [
            ("<div>Hello</div><div>World</div>", "Hello World"),
            ("<div><b>bold</b>er and <i>it</i>alic</div>", "bolder and italic"),
            ("line<br>break<br/>again", "line break again"),
            ("<ul><li>a</li><li>b</li></ul>", "a b"),
            ("Tom &amp; Jerry &lt;3 &quot;hi&quot; &#39;x&#39; &apos;y&apos;", "Tom & Jerry <3 \"hi\" 'x' 'y'"),
            ("a&nbsp;b &#x41;&#66; &mdash; &hellip;", "a b AB \u{2014} \u{2026}"),
            ("&lt;div&gt; stays text", "<div> stays text"),
            ("AT&T &unknown; & alone", "AT&T &unknown; & alone"),
            ("<style>p { color: red }</style><p>shown</p>", "shown"),
            ("<html><head><title>t</title></head><body><h1>Title</h1>  body\n\n\ttext</body></html>", "Title body text"),
            ("<!-- a comment --><div>after</div>", "after"),
            // a `>` inside a quoted value or a comment does not end it
            ("<div><a title=\"a>b\">x</a></div>", "x"),
            ("<p data-x='1>2'>y</p>", "y"),
            ("<!-- a>b -->after", "after"),
            ("<!-- never closed > text", ""),
            ("<script>var s = \"<b>\"; if (a > b) {}</script><p>shown</p>", "shown"),
            ("<SCRIPT type=\"x\">hidden</SCRIPT>seen", "seen"),
            ("<style>a > b { x: 1 }</style>kept", "kept"),
            ("1 < 2", "1 < 2"),
            ("1 < 2 and 3 > 2", "1 < 2 and 3 > 2"),
            ("", ""),
        ]
        for (html, plain) in table {
            XCTAssertEqual(NotesText.plain(fromHTML: html), plain, html)
        }
        // a long note is cut
        let long = String(repeating: "word ", count: 100_000)
        let cut = NotesText.plain(fromHTML: long)
        XCTAssertEqual(cut.count, NotesText.maxCharacters)
        XCTAssertEqual(NotesText.plain(fromHTML: "abcdef", limit: 3), "abc")
    }

    // ── reasons (int-zaz9hs#ac3) ──

    /// int-zaz9hs#ac3: a closed Notes is `app_not_running`: no permission
    /// check, no read, nothing staged, and the crawl goes on to its other
    /// sources.
    func testAClosedNotesIsAppNotRunningWithNoReads() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(Mirrors.run(.calendar, deadline: 5, progress: progress, body: { .synced(rows: 4) }))
        let notes = threeNotes()
        notes.running = false
        XCTAssertTrue(runNotes(notes), "a closed Notes does not fail the crawl")
        XCTAssertEqual(notes.accessChecks, 0, "no Apple Event before the running check")
        XCTAssertEqual(notes.reads, 0)
        XCTAssertEqual(try staged().count, 0)
        XCTAssertEqual(try entry(.notes)["reason"] as? String, "app_not_running")
        XCTAssertEqual(try entry(.notes)["synced"] as? Bool, false)
        // the source that ran before keeps what it did
        XCTAssertEqual(try entry(.calendar)["synced"] as? Bool, true)
        XCTAssertEqual(try entry(.calendar)["rows"] as? Int, 4)
    }

    /// int-zaz9hs#ac3: a refused or never-asked automation permission is
    /// `needs_permission`, a check with no answer `timeout`, a Notes that
    /// quit before the check `app_not_running`; none reads, and none fails
    /// the crawl.
    func testARefusedPermissionIsNeedsPermission() throws {
        let table: [(Int?, String)] = [
            (-1743, "needs_permission"), (-1744, "needs_permission"), (1, "needs_permission"),
            (-600, "app_not_running"), (nil, "timeout"),
        ]
        for (code, reason) in table {
            MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
            let notes = threeNotes()
            notes.code = code
            XCTAssertTrue(runNotes(notes), "\(String(describing: code))")
            XCTAssertEqual(notes.accessChecks, 1)
            XCTAssertEqual(notes.reads, 0, "\(String(describing: code))")
            XCTAssertEqual(try entry(.notes)["reason"] as? String, reason, "\(String(describing: code))")
        }
        XCTAssertEqual(try staged().count, 0)
        // the crawl's own state is not a failure
        let data = try Data(contentsOf: MailCrawler.statePath())
        let state = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        // (the last row timed out, which the heartbeat says as a skip)
        XCTAssertEqual(state["state"] as? String, "mirror_skipped:notes")
        XCTAssertEqual(state["failures"] as? Int, 0)
    }

    func testAReadThatThrowsIsReadFailed() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        let notes = threeNotes()
        notes.failure = Broken()
        XCTAssertTrue(runNotes(notes), "a failed read is the mirror's reason, not a failed crawl")
        XCTAssertEqual(notes.reads, 1)
        XCTAssertEqual(try entry(.notes)["reason"] as? String, "read_failed")
        XCTAssertEqual(try staged().count, 0)
    }

    func testABatchThatCannotBeWrittenFailsTheJob() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        let missing = scratch.appendingPathComponent("no-such-dir", isDirectory: true)
        XCTAssertFalse(runNotes(threeNotes(), staging: missing))
        XCTAssertEqual(try entry(.notes)["reason"] as? String, "write_failed")
    }

    // ── the watermark (int-zaz9hs#ac5, dec-agt5y6) ──

    /// int-zaz9hs#ac5: after a synced pass, the next one reads only notes
    /// modified after the watermark (less five minutes): a stand-in that
    /// counts its body reads sees none for the older notes and one for the
    /// note modified since.
    func testALaterPassReadsOnlyNotesModifiedAfterTheWatermark() throws {
        let pass1 = Self.t0
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: pass1)
        XCTAssertTrue(runNotes(threeNotes()))
        XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, pass1)

        // a new worker process: the watermark comes from the state file
        MirrorLog.shared.reset()
        let pass2 = pass1 + Self.day
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: pass2)
        let notes = threeNotes()
        notes.list.append(.init(id: "x-coredata://n/4", account: "iCloud", folder: "Home", title: "New",
                                html: "<div>fresh</div>", createdMs: pass1 + 1_000, modifiedMs: pass1 + 1_000))
        try FileManager.default.removeItem(at: staging)
        try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        XCTAssertTrue(runNotes(notes))

        XCTAssertEqual(notes.cutoffs, [pass1 - NotesDelta.overlapMs])
        XCTAssertEqual(notes.bodyReads, 1, "no body read for the older notes")
        let records = try staged()
        XCTAssertEqual(records.compactMap { $0["id"] as? String }, ["x-coredata://n/4"])
        let entry = try entry(.notes)
        XCTAssertEqual(entry["rows"] as? Int, 1, "rows is what this pass staged")
        XCTAssertEqual(entry["watermark_ms"] as? Int64, pass2)
    }

    /// A watermark ahead of the clock (a pass run under a wrong clock,
    /// carried across failed passes) is no watermark: the pass reads
    /// everything instead of nothing while saying synced.
    func testAWatermarkAheadOfTheClockReadsEverything() {
        let now: Int64 = 10_000_000
        let table: [(watermark: Int64?, cutoff: Int64?)] = [
            (nil, nil),
            (now, now - NotesDelta.overlapMs),
            (now - 1, now - 1 - NotesDelta.overlapMs),
            (now - 86_400_000, now - 86_400_000 - NotesDelta.overlapMs),
            (now + 1, nil),
            (now + 86_400_000 * 365, nil),
            (.max, nil),
        ]
        for (watermark, cutoff) in table {
            XCTAssertEqual(NotesDelta.cutoff(watermarkMs: watermark, nowMs: now), cutoff, "\(String(describing: watermark))")
        }
        // through the mirror: a watermark a year ahead reads every note
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        let notes = threeNotes()
        XCTAssertTrue(Mirrors.notes(staging: staging, jobID: "crawl-1", seq: SeqCounter(), progress: progress,
                                    source: notes, watermarkMs: Mirrors.nowMs() + 365 * Self.day))
        XCTAssertEqual(notes.cutoffs, [nil])
        XCTAssertEqual(try? staged().count, 3)
    }

    /// `bite index rebuild --full` (the worker's `--full`) reads every note
    /// whatever the watermark the log holds.
    func testAFullCrawlReadsEveryNoteWhateverTheWatermark() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        XCTAssertTrue(runNotes(threeNotes()))
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: Self.t0 + Self.day)
        XCTAssertEqual(MirrorLog.shared.watermark(for: .notes), Self.t0)

        let incremental = threeNotes()
        XCTAssertTrue(runNotes(incremental))
        XCTAssertEqual(incremental.cutoffs, [Self.t0 - NotesDelta.overlapMs])
        XCTAssertEqual(incremental.bodyReads, 0)

        let full = threeNotes()
        XCTAssertTrue(Mirrors.notes(staging: staging, jobID: "crawl-2", seq: SeqCounter(), progress: progress,
                                    source: full, full: true))
        XCTAssertEqual(full.cutoffs, [nil], "a full crawl reads with no cutoff")
        XCTAssertEqual(full.bodyReads, 3)
        XCTAssertEqual(try entry(.notes)["rows"] as? Int, 3)
        // the worker passes its --full flag through
        let main = try String(contentsOf: URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/BiteCrawlMain/main.swift"), encoding: .utf8)
        XCTAssertEqual(main.components(separatedBy: "full: fullCrawl)").count - 1, 2, "notes and messages")
    }

    /// N4: a read that outlives its deadline stages nothing once the mirror
    /// has returned timeout, and the batch counter the next mirror uses
    /// never moves again.
    func testARunPastItsDeadlineWritesNothingAfterTheTimeout() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        let notes = threeNotes()
        let gate = DispatchSemaphore(value: 0)
        notes.gate = gate
        let seq = SeqCounter(7)
        XCTAssertTrue(Mirrors.notes(staging: staging, jobID: "crawl-1", seq: seq, progress: progress,
                                    source: notes, deadline: 0.2))
        XCTAssertEqual(try entry(.notes)["reason"] as? String, "timeout")
        // the body now goes on, past its deadline
        gate.signal()
        Thread.sleep(forTimeInterval: 0.5)
        XCTAssertEqual(notes.reads, 1)
        XCTAssertEqual(try staged().count, 0, "no batch after the mirror returned timeout")
        XCTAssertEqual(seq.value, 7, "the counter did not move")
        XCTAssertEqual(Mirrors.notesDeadlineSeconds, 1800)
    }

    /// N3: events that fail while one note is read leave that note out
    /// when Notes still runs and still allows the read; otherwise the read
    /// stops (`read_failed`).
    func testAFailedNoteIsSkippedAndAGoneTransportStops() {
        XCTAssertEqual(NoteReadFailure.verdict(running: true, accessCode: 0), .skipNote)
        XCTAssertEqual(NoteReadFailure.verdict(running: false, accessCode: nil), .stopRead)
        XCTAssertEqual(NoteReadFailure.verdict(running: true, accessCode: -1743), .stopRead)
        XCTAssertEqual(NoteReadFailure.verdict(running: true, accessCode: -600), .stopRead)
        XCTAssertEqual(NoteReadFailure.verdict(running: true, accessCode: nil), .stopRead)
    }

    /// N5: the running check comes right before every body read, and before
    /// every note's first event; a note left out is a count on stderr, never
    /// its title.
    func testNotesIsCheckedRunningBeforeEachBodyRead() throws {
        let path = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/BiteCrawlCore/NotesMirror.swift")
        let lines = try String(contentsOf: path, encoding: .utf8).split(separator: "\n")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.hasPrefix("//") && !$0.isEmpty }
        let body = try XCTUnwrap(lines.firstIndex(of: "let body = Self.string(note, \"body\")"))
        XCTAssertEqual(lines[body - 1], "try stillRunning()")
        let date = try XCTUnwrap(lines.firstIndex(of: "let modified = Self.ms(note, \"modificationDate\")"))
        XCTAssertEqual(lines[date - 1], "try stillRunning()")
        let skipped = try XCTUnwrap(lines.first { $0.contains("unreadable skipped") })
        XCTAssertTrue(skipped.contains("\\(real.skippedNotes)") && !skipped.contains("title"), skipped)
    }

    func testTheOverlapRule() {
        XCTAssertNil(NotesDelta.cutoff(watermarkMs: nil))
        XCTAssertEqual(NotesDelta.cutoff(watermarkMs: 1_000_000), 1_000_000 - 300_000)
        XCTAssertTrue(NotesDelta.wanted(modifiedMs: 5, after: nil))
        XCTAssertTrue(NotesDelta.wanted(modifiedMs: nil, after: 10), "a note with no date is read")
        XCTAssertTrue(NotesDelta.wanted(modifiedMs: 11, after: 10))
        XCTAssertFalse(NotesDelta.wanted(modifiedMs: 10, after: 10))
        XCTAssertFalse(NotesDelta.wanted(modifiedMs: 9, after: 10))
    }

    /// dec-agt5y6: the watermark survives a later pass's `pending` and a
    /// pass in which the mirror did not sync, in this process and across a
    /// new one.
    func testTheWatermarkSurvivesPendingAndAFailedPass() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: 1_000)
        MirrorLog.shared.set(.notes, atMs: 1_500, outcome: .synced(rows: 2))
        progress("done", 0, 0)
        XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, 1_000)

        // pending in the next pass (same process)
        MirrorLog.shared.begin(jobID: "crawl-2", atMs: 2_000)
        progress("running", 0, 0)
        XCTAssertEqual(try entry(.notes)["reason"] as? String, "pending")
        XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, 1_000)
        XCTAssertEqual(MirrorLog.shared.watermark(for: .notes), 1_000)

        // a pass that did not sync keeps it
        let failing = threeNotes()
        failing.failure = Broken()
        XCTAssertTrue(runNotes(failing))
        XCTAssertEqual(failing.cutoffs, [1_000 - NotesDelta.overlapMs])
        XCTAssertEqual(try entry(.notes)["reason"] as? String, "read_failed")
        XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, 1_000)
        for outcome in [MirrorOutcome.denied, .timedOut, .appNotRunning, .writeFailed] {
            MirrorLog.shared.set(.notes, atMs: 2_500, outcome: outcome)
            progress("running", 0, 0)
            XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, 1_000, "\(outcome)")
        }

        // a new process loads it from the state file at the next pass
        MirrorLog.shared.reset()
        MirrorLog.shared.begin(jobID: "crawl-3", atMs: 3_000)
        progress("running", 0, 0)
        XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, 1_000)
        XCTAssertTrue(try entry(.calendar)["watermark_ms"] is NSNull, "a mirror that never synced has none")
    }

    /// The Notes entry has the five keys of every mirror entry.
    func testTheNotesEntryHasTheShapeOfEveryEntry() throws {
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: Self.t0)
        progress("running", 0, 0)
        let keys: Set<String> = ["synced", "reason", "at_ms", "rows", "watermark_ms"]
        XCTAssertEqual(Set(try entry(.notes).keys), keys)
        XCTAssertTrue(runNotes(threeNotes()))
        let synced = try entry(.notes)
        XCTAssertEqual(Set(synced.keys), keys)
        XCTAssertTrue(synced["reason"] is NSNull)
        XCTAssertNotNil(synced["at_ms"] as? Int64)
    }
}
