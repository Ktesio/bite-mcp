import XCTest
@testable import BiteCrawlCore

/// dec-ksw310: `--skip-mirrors <list>` leaves the named mirrors out of a
/// crawl pass. Run against stand-in sources (a counting Calendar, Reminders
/// and Contacts body, the Notes stand-in of NotesMirrorTests and a counting
/// Messages), a scratch staging folder and a scratch state file; nothing
/// asks a framework or an app for anything.
final class MirrorExclusionTests: XCTestCase {
    private var scratch: URL!
    private var staging: URL!

    override func setUpWithError() throws {
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("bite-exclude-\(UUID().uuidString)", isDirectory: true)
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

    private static let day: Int64 = 86_400_000
    private static let t0: Int64 = 1_733_000_000_000

    /// A Messages that answers one page and counts the reads.
    final class CountingMessages: MessagesSource {
        private(set) var reads = 0
        func forEachPage(afterMs: Int64?, afterRowID: Int64?,
                         _ body: (_ page: [MessageItem], _ lastRowID: Int64) throws -> Void) throws {
            reads += 1
            let item = MessageItem(guid: "g-7", chatIdentifier: "+15550100", chatDisplayName: nil,
                                   sender: "+15550100", isFromMe: false, service: "iMessage", text: "hi",
                                   dateMs: MirrorExclusionTests.t0 - MirrorExclusionTests.day)
            try body([item], 7)
        }
    }

    /// The stand-ins of one pass, and how often each was run.
    private final class Sources {
        var runs: [MirrorSource: Int] = [:]
        let notes = NotesMirrorTests.StandInNotes([
            .init(id: "x-coredata://n/1", account: "iCloud", folder: "Work", title: "Plan",
                  html: "<div>Plan</div>", createdMs: t0 - 3 * day, modifiedMs: t0 - 2 * day),
        ])
        let messages = CountingMessages()
    }

    private func progress(_ state: String, _ processed: Int, _ found: Int) {
        MailCrawler.writeState(jobID: "crawl-1", state: state, processed: processed, found: found, window: nil)
    }

    /// One crawl pass as main.swift runs it: the `--skip-mirrors` value
    /// parsed, the pass begun with it, and the mirror block run through
    /// `Mirrors.pass` with the stand-ins.
    @discardableResult
    private func pass(skipMirrors raw: String?, at atMs: Int64 = t0, sources: Sources = Sources()) -> Sources {
        let skip = raw.map { MirrorSource.parseList($0).sources } ?? []
        MirrorLog.shared.begin(jobID: "crawl-1", atMs: atMs, excluding: skip)
        progress("running", 0, 0)
        let seq = SeqCounter()
        XCTAssertTrue(Mirrors.pass(excluding: skip) { source in
            sources.runs[source, default: 0] += 1
            switch source {
            case .calendar, .reminders, .contacts:
                return Mirrors.run(source, deadline: 5, progress: self.progress, body: { .synced(rows: 1) })
            case .notes:
                return Mirrors.notes(staging: self.staging, jobID: "crawl-1", seq: seq, progress: self.progress,
                                     source: sources.notes, deadline: 5)
            case .messages:
                return Mirrors.messages(staging: self.staging, jobID: "crawl-1", seq: seq,
                                        progress: self.progress, source: sources.messages, deadline: 5)
            }
        })
        progress("done", 0, 0)
        return sources
    }

    private func entry(_ source: MirrorSource) throws -> [String: Any] {
        let data = try Data(contentsOf: MailCrawler.statePath())
        let state = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        let mirrors = try XCTUnwrap(state["mirrors"] as? [String: Any])
        return try XCTUnwrap(mirrors[source.rawValue] as? [String: Any])
    }

    /// Records staged, by app.
    private func stagedApps() throws -> [String] {
        let files = try FileManager.default.contentsOfDirectory(at: staging, includingPropertiesForKeys: nil)
            .filter { $0.pathExtension == "jsonl" }
        return try files.flatMap { file -> [String] in
            try String(contentsOf: file, encoding: .utf8).split(separator: "\n").map {
                let obj = try XCTUnwrap(try JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any])
                return obj["app"] as? String ?? ""
            }
        }
    }

    private func assertExcluded(_ source: MirrorSource, file: StaticString = #filePath, line: UInt = #line) throws {
        let e = try entry(source)
        XCTAssertEqual(e["synced"] as? Bool, false, file: file, line: line)
        XCTAssertEqual(e["reason"] as? String, "excluded", file: file, line: line)
        XCTAssertTrue(e["at_ms"] is NSNull, "\(source)", file: file, line: line)
        XCTAssertTrue(e["rows"] is NSNull, "\(source)", file: file, line: line)
        XCTAssertTrue(e["watermark_ms"] is NSNull, "\(source)", file: file, line: line)
        if source == .messages { XCTAssertTrue(e["cursor"] is NSNull, file: file, line: line) }
    }

    /// int-qb8863#ac3: a pass with `--skip-mirrors notes,messages` runs
    /// Calendar, Reminders and Contacts only; Notes and Messages read
    /// `excluded` with zero reads and nothing staged.
    func testExcludedMirrorsAreNotRun() throws {
        let sources = pass(skipMirrors: "notes,messages")
        XCTAssertEqual(sources.runs, [.calendar: 1, .reminders: 1, .contacts: 1])
        XCTAssertEqual(sources.notes.reads, 0)
        XCTAssertEqual(sources.notes.accessChecks, 0, "not even the access check")
        XCTAssertEqual(sources.messages.reads, 0)
        XCTAssertEqual(try stagedApps(), [], "nothing staged for an excluded mirror")
        try assertExcluded(.notes)
        try assertExcluded(.messages)
        for source in [MirrorSource.calendar, .reminders, .contacts] {
            XCTAssertEqual(try entry(source)["synced"] as? Bool, true, "\(source)")
        }
    }

    /// int-qb8863#ac3: an empty list (and no flag at all) runs all five.
    func testAnEmptyListRunsAllFive() throws {
        for raw in ["", nil] as [String?] {
            MirrorLog.shared.reset()
            try? FileManager.default.removeItem(at: MailCrawler.statePath())
            let sources = pass(skipMirrors: raw)
            XCTAssertEqual(sources.runs, [.calendar: 1, .reminders: 1, .contacts: 1, .notes: 1, .messages: 1])
            XCTAssertEqual(sources.notes.reads, 1)
            XCTAssertEqual(sources.messages.reads, 1)
            XCTAssertEqual(try entry(.notes)["synced"] as? Bool, true)
            XCTAssertEqual(try entry(.messages)["synced"] as? Bool, true)
        }
    }

    /// int-qb8863#ac3: an unknown word is ignored (and returned so the
    /// worker can say it on stderr); `mail` is ignored silently; neither
    /// fails the pass, and case and spaces do not matter.
    func testUnknownWordsAndMailAreIgnored() throws {
        let parsed = MirrorSource.parseList("Notes, mail ,frobnicate,,MESSAGES")
        XCTAssertEqual(parsed.sources, [.notes, .messages])
        XCTAssertEqual(parsed.unknown, ["frobnicate"])
        XCTAssertEqual(MirrorSource.parseList("mail").sources, [])
        XCTAssertEqual(MirrorSource.parseList("mail").unknown, [])
        XCTAssertEqual(MirrorSource.parseList("calendar,reminders,contacts,notes,messages").sources,
                       Set(MirrorSource.allCases))

        let unknownOnly = pass(skipMirrors: "frobnicate,mail")
        XCTAssertEqual(unknownOnly.runs.count, 5, "an unknown word or mail excludes nothing")
    }

    /// int-qb8863#ac3: an excluded mirror's entry keeps nothing from before
    /// (its watermark, the Messages cursor), so a pass after the exclusion
    /// is lifted reads the source from the start.
    func testAnExcludedMirrorKeepsNothingAndReadsFromTheStartAfter() throws {
        pass(skipMirrors: nil)
        XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, Self.t0)
        XCTAssertEqual(try entry(.messages)["cursor"] as? Int64, 7)

        MirrorLog.shared.reset()  // a new worker process
        pass(skipMirrors: "notes,messages", at: Self.t0 + Self.day)
        try assertExcluded(.notes)
        try assertExcluded(.messages)
        // a late report for an excluded mirror does not replace its entry
        MirrorLog.shared.set(.notes, atMs: Self.t0 + Self.day, outcome: .synced(rows: 3))
        progress("done", 0, 0)
        try assertExcluded(.notes)

        MirrorLog.shared.reset()
        let after = pass(skipMirrors: "", at: Self.t0 + 2 * Self.day)
        XCTAssertEqual(after.notes.cutoffs, [nil], "Notes read from the start")
        XCTAssertEqual(after.messages.reads, 1)
        XCTAssertEqual(try entry(.notes)["watermark_ms"] as? Int64, Self.t0 + 2 * Self.day)
    }

    /// The excluded entry's shape: the five keys, only the reason set.
    func testTheExcludedEntry() {
        let e = MirrorLog.entry(atMs: 7, outcome: .excluded, watermarkMs: 5)
        XCTAssertEqual(Set(e.keys), ["synced", "reason", "at_ms", "rows", "watermark_ms"])
        XCTAssertEqual(e["reason"] as? String, "excluded")
        XCTAssertTrue(e["at_ms"] is NSNull)
        XCTAssertTrue(e["watermark_ms"] is NSNull)
    }
}
