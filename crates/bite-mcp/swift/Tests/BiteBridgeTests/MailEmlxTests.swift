import XCTest
@testable import BiteCrawlCore

/// int-p4r0ks: the pure .emlx parser, over messages built in memory. No file,
/// no Mail. The messages are written with LF and sent with CRLF, as Mail
/// stores them.
final class MailEmlxTests: XCTestCase {
    private static let plist = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>flags</key><integer>8590195713</integer></dict></plist>\n"

    private func crlf(_ s: String) -> Data { Data(s.replacingOccurrences(of: "\n", with: "\r\n").utf8) }

    /// The file: length line, the message, the property list.
    private func emlx(_ message: Data, declared: Int? = nil, plist: Bool = true) -> Data {
        var d = Data("\(declared ?? message.count)\n".utf8)
        d.append(message)
        if plist { d.append(Data(Self.plist.utf8)) }
        return d
    }

    private func emlx(_ message: String, declared: Int? = nil, plist: Bool = true) -> Data {
        emlx(crlf(message), declared: declared, plist: plist)
    }

    private func parse(_ message: String, partial: Bool = false) throws -> MailEmlxMessage {
        try MailEmlx.parse(emlx(message), partial: partial)
    }

    private func failure(_ data: Data, file: StaticString = #filePath, line: UInt = #line) -> MailEmlxError? {
        do { _ = try MailEmlx.parse(data); XCTFail("expected a failure", file: file, line: line); return nil } catch {
            XCTAssertTrue(error is MailEmlxError, "untyped error \(error)", file: file, line: line)
            return error as? MailEmlxError
        }
    }

    private let head = "From: Ann Lee <ann@example.com>\nTo: bob@example.com\nSubject: Hello\nDate: Tue, 3 Dec 2024 10:00:00 +0100\n"

    private func mixed(_ parts: String, boundary: String = "B1", type: String = "mixed") -> String {
        head + "Content-Type: multipart/\(type); boundary=\"\(boundary)\"\n\nPreamble\n" + parts + "--\(boundary)--\n"
    }

    private func part(_ headers: String, _ body: String, boundary: String = "B1") -> String {
        "--\(boundary)\n\(headers)\n\n\(body)\n"
    }

    // MARK: ac1 headers and a simple body

    func testSimpleMessageHeadersAndBody() throws {
        // int-p4r0ks#ac1
        let m = try parse(head + "Received: from x by y; Tue, 3 Dec 2024 09:00:05 +0000\nContent-Type: text/plain; charset=utf-8\n\nHello there\nSecond line\n")
        XCTAssertEqual(m.subject, "Hello")
        XCTAssertEqual(m.from, "Ann Lee <ann@example.com>")
        XCTAssertEqual(m.to, ["bob@example.com"])
        XCTAssertEqual(m.date, Date(timeIntervalSince1970: 1_733_216_400))
        XCTAssertEqual(m.dateReceived, Date(timeIntervalSince1970: 1_733_216_405))
        XCTAssertEqual(m.body, "Hello there\nSecond line")
        XCTAssertFalse(m.bodyTruncated)
        XCTAssertEqual(m.attachments, [])
    }

    func testTheFileWithoutItsPropertyListAndWithOne() throws {
        // int-p4r0ks#ac1
        let msg = head + "\nbody\n"
        XCTAssertEqual(try MailEmlx.parse(emlx(msg, plist: false)).body, "body")
        XCTAssertEqual(try MailEmlx.parse(emlx(msg, plist: true)).body, "body")
    }

    func testAddressForms() throws {
        // int-p4r0ks#ac1: from is "Name <addr>" or the bare address; to is addresses only
        let cases: [(String, String, [String])] = [
            ("bare@example.com", "bare@example.com", []),
            ("\"Lee, Ann\" <ann@example.com>", "Lee, Ann <ann@example.com>", []),
            ("=?utf-8?Q?Andr=C3=A9?= <a@example.com>", "André <a@example.com>", []),
            ("=?utf-8?B?5pel5pys6Kqe?= <j@example.com>", "日本語 <j@example.com>", []),
            ("ann@example.com (Ann Lee)", "ann@example.com", []),
        ]
        for (from, want, _) in cases {
            let m = try parse("From: \(from)\nTo: x@example.com\n\nb\n")
            XCTAssertEqual(m.from, want, from)
        }
        let m = try parse("From: a@example.com\nTo: One <one@example.com>, \"Two, Jr\" <two@example.com>,\n  three@example.com, undisclosed-recipients:;\n\nb\n")
        XCTAssertEqual(m.to, ["one@example.com", "two@example.com", "three@example.com"])
        let g = try parse("From: a@example.com\nTo: Team: x@example.com, y@example.com;\n\nb\n")
        XCTAssertEqual(g.to, ["x@example.com", "y@example.com"])
        XCTAssertEqual(try parse("From: a@example.com\n\nb\n").to, [])
    }

    func testEncodedWordsAndFoldedHeaders() throws {
        // int-p4r0ks#ac1
        let cases: [(String, String)] = [
            ("=?utf-8?B?SGVsbG8g8J+RiyB3b3JsZA==?=", "Hello 👋 world"),
            ("=?UTF-8?q?caf=C3=A9_au_lait?=", "café au lait"),
            ("=?iso-8859-1?Q?Caf=E9?= bar", "Café bar"),
            ("=?utf-8?B?5pel?= =?utf-8?B?5pys?=", "日本"),
            ("=?utf-8?B?\(Data([0xE6, 0x97]).base64EncodedString())?= =?utf-8?B?\(Data([0xA5, 0xE6, 0x9C, 0xAC]).base64EncodedString())?=", "日本"),  // one character split across two words
            ("a =?utf-8?Q?b?= c", "a b c"),
            ("=?bogus?Q?x?= and =?utf-8?Z?x?=", "x and =?utf-8?Z?x?="),
            ("plain =? not a word", "plain =? not a word"),
        ]
        for (raw, want) in cases {
            XCTAssertEqual(try parse("Subject: \(raw)\n\nb\n").subject, want, raw)
        }
        let folded = try parse("Subject: a long\n subject that\n\tfolds\nFrom: a@example.com\n\nb\n")
        XCTAssertEqual(folded.subject, "a long subject that\tfolds")
        XCTAssertEqual(try parse("Subject: =?utf-8?Q?one?=\n =?utf-8?Q?two?=\n\nb\n").subject, "onetwo")
    }

    func testDates() {
        // int-p4r0ks#ac1
        let cases: [(String, TimeInterval?)] = [
            ("Tue, 3 Dec 2024 10:00:00 +0100", 1_733_216_400),
            ("3 Dec 2024 09:00 GMT", 1_733_216_400),
            ("Tue, 03 Dec 2024 09:00:00 +0000 (UTC)", 1_733_216_400),
            ("Tue, 3 Dec 2024 09:00:00 +0000 GMT", 1_733_216_400),
            ("Tue, 3 Dec 2024 01:00:00 -0800 (PST)", 1_733_216_400),
            ("Tue, 3 Dec 2024 04:00:00 EST", 1_733_216_400),
            ("Wed, 29 Feb 2023 10:00:00 +0000", 1_677_664_800),
            ("Tue, 3 Dec 24 09:00:00 Z", 1_733_216_400),
            ("not a date", nil),
            ("Tue, 3 Foo 2024 09:00:00 +0000", nil),
            ("Tue, 3 Dec 2024 25:00:00 +0000", nil),
        ]
        for (raw, want) in cases {
            XCTAssertEqual(MailEmlx.parseDate(raw)?.timeIntervalSince1970, want, raw)
        }
    }

    // MARK: ac1 bodies

    func testBodyTransferEncodingsAndCharsets() throws {
        // int-p4r0ks#ac1: quoted-printable (soft breaks, =XX, charsets), base64 with wrapping
        let b64 = Data("Grüße, 日本".utf8).base64EncodedString(options: [.lineLength64Characters])
        let cases: [(name: String, headers: String, body: String, want: String)] = [
            ("qp utf-8", "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: quoted-printable",
             "caf=C3=A9 =E2=82=AC=\n 5 soft=\n break\nend", "café € 5 soft break\nend"),
            ("qp trailing blank soft break", "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: quoted-printable",
             "one=  \ntwo", "onetwo"),
            ("qp literal equals", "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: quoted-printable",
             "a=ZZ b", "a=ZZ b"),
            ("qp iso-8859-1", "Content-Type: text/plain; charset=iso-8859-1\nContent-Transfer-Encoding: quoted-printable",
             "caf=E9 na=EFve", "café naïve"),
            ("qp windows-1252", "Content-Type: text/plain; charset=windows-1252\nContent-Transfer-Encoding: quoted-printable",
             "=93quoted=94 =80 5", "\u{201C}quoted\u{201D} \u{20AC} 5"),
            ("qp iso-8859-2", "Content-Type: text/plain; charset=iso-8859-2\nContent-Transfer-Encoding: quoted-printable",
             "=A3=F3d=BC", "Łódź"),
            ("qp shift_jis", "Content-Type: text/plain; charset=shift_jis\nContent-Transfer-Encoding: quoted-printable",
             "=93=FA=96=7B=8C=EA", "日本語"),
            ("qp gb2312", "Content-Type: text/plain; charset=gb2312\nContent-Transfer-Encoding: quoted-printable",
             "=D6=D0=CE=C4", "中文"),
            ("base64 wrapped utf-8", "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: base64",
             b64, "Grüße, 日本"),
            ("base64 padded, odd lengths", "Content-Type: text/plain; charset=us-ascii\nContent-Transfer-Encoding: base64",
             "YQ==", "a"),
            ("unknown charset is lossy utf-8", "Content-Type: text/plain; charset=x-no-such-charset\nContent-Transfer-Encoding: quoted-printable",
             "ok =FF end", "ok \u{FFFD} end"),
            ("no content-type at all", "", "plain default", "plain default"),
            ("8bit utf-8", "Content-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: 8bit", "naïve", "naïve"),
        ]
        for c in cases {
            let m = try parse(head + (c.headers.isEmpty ? "" : c.headers + "\n") + "\n" + c.body + "\n")
            XCTAssertEqual(m.body, c.want, c.name)
        }
    }

    func testUnknownTransferEncodingOnATextBodyIsUnsupported() {
        // int-p4r0ks#ac3
        let d = emlx(head + "Content-Type: text/plain\nContent-Transfer-Encoding: x-uuencode\n\nbegin 644 x\n")
        XCTAssertEqual(failure(d), .unsupported)
    }

    func testOpaqueSignedOrEncryptedMessagesAreUnsupported() {
        // int-p4r0ks#ac3
        XCTAssertEqual(failure(emlx(head + "Content-Type: application/pkcs7-mime; smime-type=enveloped-data\nContent-Transfer-Encoding: base64\n\nAAAA\n")), .unsupported)
        XCTAssertEqual(failure(emlx(mixed(part("Content-Type: application/pgp-encrypted", "Version: 1"), type: "encrypted"))), .unsupported)
    }

    func testMultipartAlternativePrefersPlainThenHtml() throws {
        // int-p4r0ks#ac1
        let both = try parse(mixed(
            part("Content-Type: text/html; charset=utf-8", "<p>Rich <b>body</b></p>") +
            part("Content-Type: text/plain; charset=utf-8", "Plain body"), type: "alternative"))
        XCTAssertEqual(both.body, "Plain body")
        XCTAssertEqual(both.attachments, [])

        let htmlOnly = try parse(mixed(
            part("Content-Type: text/html; charset=utf-8", "<html><head><style>p{color:red}</style><title>t</title></head><body><!-- c --><p>Hello&nbsp;<b>world</b> &amp; &lt;you&gt; &#233; &#x263A;</p><script>var x = '<p>no</p>';</script><div>Line two</div><ul><li>a</li><li>b</li></ul><br>end</body></html>"),
            type: "alternative"))
        XCTAssertEqual(htmlOnly.body, "Hello world & <you> é ☺\n\nLine two\na\nb\n\nend")

        // a blank plain part falls back to the html one
        let blank = try parse(mixed(
            part("Content-Type: text/plain", "  ") + part("Content-Type: text/html", "<p>real</p>"), type: "alternative"))
        XCTAssertEqual(blank.body, "real")
    }

    func testNestedMixedWithAlternativeAndAttachments() throws {
        // int-p4r0ks#ac1
        let pdf = Data((0..<1000).map { UInt8($0 % 251) }).base64EncodedString(options: [.lineLength76Characters])
        let inner = "--A1\nContent-Type: text/plain; charset=utf-8\n\nPlain\n--A1\nContent-Type: text/html; charset=utf-8\n\n<p>Html</p>\n--A1--"
        let m = try parse(mixed(
            part("Content-Type: multipart/alternative; boundary=A1", inner) +
            part("Content-Type: application/pdf; name=\"report.pdf\"\nContent-Disposition: attachment; filename=\"Q4 report.pdf\"\nContent-Transfer-Encoding: base64", pdf) +
            part("Content-Type: application/octet-stream\nContent-Disposition: attachment; filename=raw.bin\nContent-Transfer-Encoding: 7bit", "12345")))
        XCTAssertEqual(m.body, "Plain")
        XCTAssertEqual(m.attachments, [
            MailEmlxAttachment(name: "Q4 report.pdf", index: 0, size: 1000),
            MailEmlxAttachment(name: "raw.bin", index: 1, size: 5),
        ])
    }

    func testInlineImageIsListedAsAnAttachment() throws {
        // int-p4r0ks#ac1: decided: every leaf that is not a chosen body is listed, inline images included
        let png = Data(repeating: 0x89, count: 300).base64EncodedString(options: [.lineLength64Characters])
        let m = try parse(mixed(
            part("Content-Type: text/html; charset=utf-8", "<p>See <img src=\"cid:logo\"></p>") +
            part("Content-Type: image/png\nContent-ID: <logo>\nContent-Disposition: inline\nContent-Transfer-Encoding: base64", png) +
            part("Content-Type: image/png; name=\"pic.png\"\nContent-ID: <pic>\nContent-Transfer-Encoding: base64", png), type: "related"))
        XCTAssertEqual(m.body, "See")
        XCTAssertEqual(m.attachments, [
            MailEmlxAttachment(name: "attachment", index: 0, size: 300),
            MailEmlxAttachment(name: "pic.png", index: 1, size: 300),
        ])
    }

    func testMessageWithNoTextPart() throws {
        // int-p4r0ks#ac1
        let m = try parse(mixed(part("Content-Type: application/zip; name=a.zip\nContent-Transfer-Encoding: base64", "UEsDBA==")))
        XCTAssertEqual(m.body, "")
        XCTAssertFalse(m.bodyTruncated)
        XCTAssertEqual(m.attachments, [MailEmlxAttachment(name: "a.zip", index: 0, size: 4)])
        let bare = try parse(head + "Content-Type: image/gif\nContent-Transfer-Encoding: base64\n\nR0lGODlh\n")
        XCTAssertEqual(bare.body, "")
        XCTAssertEqual(bare.attachments.map(\.size), [6])
    }

    func testAttachmentNames() throws {
        // int-p4r0ks#ac1: Content-Disposition filename, Content-Type name, RFC 2231 forms, encoded words
        let cases: [(String, String)] = [
            ("Content-Type: application/pdf\nContent-Disposition: attachment; filename=\"a b.pdf\"", "a b.pdf"),
            ("Content-Type: application/pdf; name=\"only-name.pdf\"", "only-name.pdf"),
            ("Content-Type: application/pdf; name=\"loser.pdf\"\nContent-Disposition: attachment; filename=winner.pdf", "winner.pdf"),
            ("Content-Type: application/pdf\nContent-Disposition: attachment; filename*=UTF-8''r%C3%A9sum%C3%A9%20v2.pdf", "résumé v2.pdf"),
            ("Content-Type: application/pdf\nContent-Disposition: attachment; filename*0*=UTF-8''long%20na; filename*1*=me%20%E2%82%AC;\n filename*2=.pdf", "long name €.pdf"),
            ("Content-Type: application/pdf\nContent-Disposition: attachment; filename*0=\"part one \"; filename*1=\"part two.pdf\"", "part one part two.pdf"),
            ("Content-Type: application/pdf\nContent-Disposition: attachment; filename*=iso-8859-1'en'caf%E9.pdf", "café.pdf"),
            ("Content-Type: application/pdf\nContent-Disposition: attachment; filename=\"=?utf-8?B?5pel5pys6KqeLnBkZg==?=\"", "日本語.pdf"),
            ("Content-Type: text/plain; name=\"notes.txt\"", "notes.txt"),
            ("Content-Type: text/plain\nContent-Disposition: attachment", "attachment"),
        ]
        for (headers, want) in cases {
            let m = try parse(mixed(part(headers, "xx")))
            XCTAssertEqual(m.attachments.map(\.name), [want], headers)
            XCTAssertEqual(m.body, "", headers)
        }
    }

    func testAttachmentSizeIsTheDecodedSize() throws {
        // int-p4r0ks#ac1
        let bytes = Data((0..<777).map { UInt8($0 % 256) })
        let qp = "ab=\n=C3=A9cd"
        let m = try parse(mixed(
            part("Content-Type: application/x-a; name=a\nContent-Transfer-Encoding: base64", bytes.base64EncodedString(options: [.lineLength76Characters])) +
            part("Content-Type: application/x-b; name=b\nContent-Transfer-Encoding: quoted-printable", qp) +
            part("Content-Type: application/x-c; name=c\nContent-Transfer-Encoding: binary", "\u{00}\u{01}ab")))
        XCTAssertEqual(m.attachments.map(\.size), [777, 6, 4])
    }

    func testMessageRfc822AttachmentIsListedNotEntered() throws {
        // int-p4r0ks#ac1
        let inner = "From: z@example.com\nSubject: Inner subject\nContent-Type: multipart/mixed; boundary=\"IN\"\n\n--IN\nContent-Type: text/plain\n\ninner body\n--IN\nContent-Type: application/pdf; name=inner.pdf\n\nxx\n--IN--"
        let m = try parse(mixed(
            part("Content-Type: text/plain", "Outer") +
            part("Content-Type: message/rfc822", inner) +
            part("Content-Type: message/rfc822\nContent-Disposition: attachment; filename=\"fwd.eml\"", "Subject: x\n\nbody")))
        XCTAssertEqual(m.body, "Outer")
        XCTAssertEqual(m.attachments.map(\.name), ["Inner subject.eml", "fwd.eml"])
        XCTAssertEqual(m.attachments.map(\.index), [0, 1])
        XCTAssertEqual(m.attachments[0].size, crlf(inner).count)
    }

    func testBoundaryLookalikesAndTransportPadding() throws {
        // int-p4r0ks#ac1: a longer boundary that starts with ours is content; blanks after a delimiter are padding
        let m = try parse(head + "Content-Type: multipart/mixed; boundary=B\n\n--B   \nContent-Type: text/plain\n\nline\n--BX not a delimiter\nmore\n--B--  \n")
        XCTAssertEqual(m.body, "line\n--BX not a delimiter\nmore")
    }

    // MARK: ac3 the length line

    func testTheLengthLine() {
        // int-p4r0ks#ac3
        let body = Data((head + "\nx\n").utf8)
        let ok = emlx(body)
        XCTAssertNotNil(try? MailEmlx.parse(ok))
        // N exactly the file, one past, many past
        XCTAssertNotNil(try? MailEmlx.parse(emlx(body, plist: false)))
        XCTAssertEqual(failure(emlx(body, declared: body.count + 1, plist: false)), .truncated)
        XCTAssertEqual(failure(emlx(body, declared: body.count + 500_000, plist: false)), .truncated)
        // N smaller than the message cuts it there; the rest is the "plist"
        XCTAssertNotNil(try? MailEmlx.parse(emlx(body, declared: body.count - 2)))
        // not a number, negative, missing newline, empty, zero
        for (name, d) in [("negative", "-5\nabc"), ("text", "abc\nabc"), ("no newline", "12345"), ("empty file", ""),
                          ("empty line", "\nabc"), ("zero", "0\nabc"), ("hex", "0x10\nabcdefghijklmnopq"),
                          ("blanks only", "     \nabc"), ("blank inside", "1 2\nabcdefghijklmn"), ("sign", "+5\nabcde"),
                          ("long digits no newline", String(repeating: "9", count: MailEmlx.maxLengthLineBytes + 6) + "\n")] {
            XCTAssertEqual(failure(Data(d.utf8)), .malformed, name)
        }
        // maxLengthLineBytes digits is a line, and a number past Int
        XCTAssertEqual(failure(Data((String(repeating: "9", count: MailEmlx.maxLengthLineBytes) + "\nabc").utf8)), .tooLarge)
        // one byte more with no newline in them
        XCTAssertEqual(failure(Data((String(repeating: "9", count: MailEmlx.maxLengthLineBytes + 1) + "\nabc").utf8)), .malformed)
        // CRLF after the count is read
        XCTAssertNotNil(try? MailEmlx.parse(Data("\(body.count)\r\n".utf8) + body))
    }

    func testALengthLinePaddedWithBlanksIsRead() throws {
        // Mail writes the count padded with blanks ("1234      \n"); a real
        // fully downloaded file was refused as malformed for it
        let body = crlf(head + "Content-Type: text/plain\n\nPadded body\n")
        for line in ["\(body.count)          \n", "\(body.count)\t\n", "  \(body.count)  \r\n", "\(body.count) \t \r\n"] {
            let m = try MailEmlx.parse(Data(line.utf8) + body + Data(Self.plist.utf8))
            XCTAssertEqual(m.body, "Padded body", line.debugDescription)
        }
        // padding does not stretch the line past its bound
        let long = "\(body.count)" + String(repeating: " ", count: MailEmlx.maxLengthLineBytes) + "\n"
        XCTAssertEqual(failure(Data(long.utf8) + body), .malformed)
    }

    // MARK: parts Mail emptied out (.partial.emlx)

    func testAnEmptiedAttachmentIsListedAtItsIndexWithItsSizeFromTheHeader() throws {
        let m = try parse(mixed(
            part("Content-Type: text/plain", "The text is here")
            + part("Content-Type: application/pdf; name=\"big.pdf\"\nContent-Disposition: attachment; filename=\"big.pdf\"\n"
                   + "Content-Transfer-Encoding: base64\nX-Apple-Content-Length: 4000", "")
            + part("Content-Type: application/zip; name=\"raw.zip\"\nX-Apple-Content-Length:  1234 ", "")
            + part("Content-Type: image/png; name=\"kept.png\"\nContent-Transfer-Encoding: base64", "aGVsbG8=")), partial: true)
        XCTAssertEqual(m.body, "The text is here")
        XCTAssertFalse(m.bodyEmptied)
        XCTAssertEqual(m.attachments, [
            MailEmlxAttachment(name: "big.pdf", index: 0, size: 3000),
            MailEmlxAttachment(name: "raw.zip", index: 1, size: 1234),
            MailEmlxAttachment(name: "kept.png", index: 2, size: 5),
        ])
    }

    func testAFullFileIgnoresTheSendersAppleContentLength() throws {
        let m = try parse(mixed(
            part("Content-Type: text/plain\nX-Apple-Content-Length: 120", "")
            + part("Content-Type: application/pdf; name=\"a.pdf\"\nX-Apple-Content-Length: 999999999999999999", "")))
        XCTAssertFalse(m.bodyEmptied)
        XCTAssertEqual(m.attachments.map(\.size), [0])
    }

    // an emptied html part is the message unless plain text stands beside it
    func testAnEmptiedHTMLPartBesideAPlainFooterIsSaid() throws {
        let m = try parse(mixed(
            part("Content-Type: text/html\nX-Apple-Content-Length: 300", "")
            + part("Content-Type: text/plain", "a list footer")), partial: true)
        XCTAssertTrue(m.bodyEmptied)
    }

    func testAHostileAppleContentLengthNeitherTrapsNorOverflows() throws {
        for (value, want) in [("abc", 0), ("-5", 0), ("12x", 0), ("", 0), ("0x10", 0),
                              (String(repeating: "9", count: 40), 0),
                              (String(repeating: "9", count: MailEmlx.maxAppleLengthDigits), 0),
                              (String(MailEmlx.maxAppleContentLength), 3_221_225_472),
                              (String(MailEmlx.maxAppleContentLength + 1), 0),
                              ("1", 0), ("2", 1), ("3", 2), ("4", 3)] {
            let m = try parse(mixed(
                part("Content-Type: text/plain", "text")
                + part("Content-Type: application/pdf; name=\"a.pdf\"\nContent-Transfer-Encoding: base64\n"
                       + "X-Apple-Content-Length: \(value)", "")), partial: true)
            XCTAssertEqual(m.attachments.map(\.size), [want], value)
            XCTAssertEqual(m.attachments.map(\.index), [0], value)
        }
        XCTAssertEqual(MailEmlx.emptiedSize(Int.max, cte: "base64"), Int.max / 4 * 3 + Int.max % 4 * 3 / 4)
        XCTAssertEqual(MailEmlx.emptiedSize(-1, cte: "base64"), 0)
    }

    func testAnEmptiedTextPartIsSaidAndAFullOneIsNot() throws {
        // the plain part emptied: the html part's text is not the body Mail shows
        let plainGone = try parse(mixed(
            part("Content-Type: text/plain; charset=utf-8\nX-Apple-Content-Length: 120", "")
            + part("Content-Type: text/html", "<p>html</p>"), type: "alternative"), partial: true)
        XCTAssertTrue(plainGone.bodyEmptied)
        // the html part emptied while plain text is there: the body is whole
        let htmlGone = try parse(mixed(
            part("Content-Type: text/plain", "plain text")
            + part("Content-Type: text/html\nX-Apple-Content-Length: 300", ""), type: "alternative"), partial: true)
        XCTAssertFalse(htmlGone.bodyEmptied)
        XCTAssertEqual(htmlGone.body, "plain text")
        // html only, emptied
        let onlyHTML = try parse(head + "Content-Type: text/html\nX-Apple-Content-Length: 300\n\n", partial: true)
        XCTAssertTrue(onlyHTML.bodyEmptied)
        XCTAssertEqual(onlyHTML.body, "")
        // a header with a body under it is not an emptied part
        let kept = try parse(head + "Content-Type: text/plain\nX-Apple-Content-Length: 5\n\nhello\n", partial: true)
        XCTAssertFalse(kept.bodyEmptied)
        XCTAssertEqual(kept.body, "hello")
    }

    // asm-r7d5kp: the one rule for a partial file, beside a full one
    func testAPartialFileIsServedOnlyWhenItHoldsTheText() throws {
        let withText = emlx(mixed(
            part("Content-Type: text/plain", "All the text")
            + part("Content-Type: application/pdf; name=\"a.pdf\"\nContent-Transfer-Encoding: base64\nX-Apple-Content-Length: 8", "")))
        let served = try MailEmlxLocate.message(withText, partial: true)
        XCTAssertEqual(served.body, "All the text")
        XCTAssertEqual(served.attachments, [MailEmlxAttachment(name: "a.pdf", index: 0, size: 6)])

        let noText = emlx(head + "Content-Type: text/plain\n\n\n")
        let textGone = emlx(mixed(
            part("Content-Type: text/plain\nX-Apple-Content-Length: 120", "")
            + part("Content-Type: text/html", "<p>html</p>"), type: "alternative"))
        let refused = emlx("not a message", declared: 999)
        for (name, data) in [("no text", noText), ("text part emptied", textGone), ("refused by the parser", refused)] {
            XCTAssertThrowsError(try MailEmlxLocate.message(data, partial: true), name) {
                XCTAssertEqual($0 as? MailEmlxReadError, .partial, name)
            }
        }
        // a full file behaves as before: served whatever its body, the parser's token on a refusal
        XCTAssertEqual(try MailEmlxLocate.message(noText, partial: false).body, "")
        XCTAssertThrowsError(try MailEmlxLocate.message(refused, partial: false)) {
            XCTAssertEqual($0 as? MailEmlxReadError, .truncated)
        }
    }

    func testMessageBytesBoundary() throws {
        // int-p4r0ks#ac3: N = maxMessageBytes is read, one past is refused before looking at the file
        let h = "Content-Type: text/plain\n\n"
        let filler = MailEmlx.maxMessageBytes - crlf(h).count
        var msg = crlf(h)
        msg.append(Data(repeating: 0x78, count: filler))
        XCTAssertEqual(msg.count, MailEmlx.maxMessageBytes)
        let m = try MailEmlx.parse(emlx(msg, plist: false))
        XCTAssertEqual(m.body.count, MailEmlx.maxBodyChars)
        XCTAssertTrue(m.bodyTruncated)
        XCTAssertEqual(failure(emlx(Data("x".utf8), declared: MailEmlx.maxMessageBytes + 1)), .tooLarge)
        XCTAssertEqual(failure(emlx(Data("x".utf8), declared: MailEmlx.maxMessageBytes)), .truncated)
    }

    // MARK: ac3 headers

    func testHeaderBytesBoundary() throws {
        // int-p4r0ks#ac3: a header section of exactly maxHeaderBytes (line breaks included) is read, one more is not
        func message(bytes: Int) -> Data {
            var line = "Subject: "
            let rest = bytes - line.utf8.count - 1       // the LF
            line += String(repeating: "s", count: rest)
            return Data((line + "\n\nbody\n").utf8)
        }
        let ok = message(bytes: MailEmlx.maxHeaderBytes)
        XCTAssertEqual(try MailEmlx.parse(emlx(ok)).subject.count, MailEmlx.maxHeaderBytes - 10)
        XCTAssertEqual(failure(emlx(message(bytes: MailEmlx.maxHeaderBytes + 1))), .tooLarge)
        // a header of 1 MB on one line, and one with no end at all
        XCTAssertEqual(failure(emlx(Data(("Subject: " + String(repeating: "s", count: 1 << 20) + "\n\nb").utf8))), .tooLarge)
        XCTAssertEqual(failure(emlx(Data(("Subject: " + String(repeating: "s", count: 1 << 20)).utf8))), .tooLarge)
        // many short lines add up
        let lines = (0..<(MailEmlx.maxHeaderBytes / 20)).map { _ in "X-Fill: 1234567890" }.joined(separator: "\n")
        XCTAssertEqual(failure(emlx(Data((lines + "\n\nb").utf8))), .tooLarge)
    }

    func testHeaderLinesBoundary() throws {
        // int-p4r0ks#ac3: maxHeaderLines lines are read, one more is not (folded lines count)
        func message(lines n: Int, folded: Bool) -> Data {
            let l = (0..<n).map { folded && $0 > 0 ? " v" : "X\($0): v" }.joined(separator: "\n")
            return Data((l + "\n\nbody\n").utf8)
        }
        XCTAssertNotNil(try? MailEmlx.parse(emlx(message(lines: MailEmlx.maxHeaderLines, folded: false))))
        XCTAssertEqual(failure(emlx(message(lines: MailEmlx.maxHeaderLines + 1, folded: false))), .tooLarge)
        XCTAssertNotNil(try? MailEmlx.parse(emlx(message(lines: MailEmlx.maxHeaderLines, folded: true))))
        XCTAssertEqual(failure(emlx(message(lines: MailEmlx.maxHeaderLines + 1, folded: true))), .tooLarge)
    }

    func testRecipientsBoundary() throws {
        // int-p4r0ks#ac3
        func message(_ n: Int) -> Data {
            Data(("To: " + (0..<n).map { "u\($0)@e.co" }.joined(separator: ", ") + "\n\nb\n").utf8)
        }
        XCTAssertEqual(try MailEmlx.parse(emlx(message(MailEmlx.maxRecipients))).to.count, MailEmlx.maxRecipients)
        XCTAssertEqual(failure(emlx(message(MailEmlx.maxRecipients + 1))), .tooLarge)
    }

    // MARK: ac3 structure

    func testPartsBoundary() throws {
        // int-p4r0ks#ac3: the root counts; maxParts entities are read, one more is not
        func message(children n: Int) -> String {
            mixed((0..<n).map { _ in part("Content-Type: application/x-a; name=a", "z") }.joined())
        }
        let ok = try parse(message(children: MailEmlx.maxParts - 1))
        XCTAssertEqual(ok.attachments.count, MailEmlx.maxParts - 1)
        XCTAssertEqual(failure(emlx(message(children: MailEmlx.maxParts))), .tooLarge)
        // a boundary that repeats forever: far more parts than allowed, refused before they pile up
        let repeated = head + "Content-Type: multipart/mixed; boundary=B\n\n" + String(repeating: "--B\n\n", count: 50_000) + "--B--\n"
        XCTAssertEqual(failure(emlx(repeated)), .tooLarge)
    }

    func testDepthBoundary() throws {
        // int-p4r0ks#ac3: maxDepth nested multiparts are read, one more is not
        func nested(_ depth: Int) -> String {
            var inner = "Content-Type: text/plain\n\ndeep\n"
            for level in stride(from: depth, through: 1, by: -1) {
                inner = "Content-Type: multipart/mixed; boundary=L\(level)\n\n--L\(level)\n" + inner + "\n--L\(level)--\n"
            }
            return head + inner
        }
        XCTAssertEqual(try parse(nested(MailEmlx.maxDepth)).body, "deep")
        XCTAssertEqual(failure(emlx(nested(MailEmlx.maxDepth + 1))), .tooLarge)
        XCTAssertEqual(failure(emlx(nested(500))), .tooLarge)
    }

    func testTruncatedMimeIsRefused() {
        // int-p4r0ks#ac3
        let cut = head + "Content-Type: multipart/mixed; boundary=B1\n\n--B1\nContent-Type: text/plain\n\nstart of the body"
        XCTAssertEqual(failure(emlx(cut)), .truncated)
        XCTAssertEqual(failure(emlx(head + "Content-Type: multipart/mixed; boundary=B1\n\n--B1\nContent-Type: text/plain\n\nbody\n--B1\n")), .truncated)
        XCTAssertEqual(failure(emlx(head + "Content-Type: multipart/mixed; boundary=B1\n\nno delimiter at all\n")), .truncated)
        // the inner one is cut but the outer one closes
        let inner = head + "Content-Type: multipart/mixed; boundary=O\n\n--O\nContent-Type: multipart/mixed; boundary=I\n\n--I\nContent-Type: text/plain\n\nx\n--O--\n"
        XCTAssertEqual(failure(emlx(inner)), .truncated)
        // N cuts the message in the middle of a multipart
        let whole = crlf(mixed(part("Content-Type: text/plain", "hello")))
        XCTAssertEqual(failure(emlx(whole.prefix(whole.count - 8), declared: whole.count - 8, plist: false)), .truncated)
    }

    func testBoundaryProblems() {
        // int-p4r0ks#ac3
        func message(boundary: String) -> Data {
            emlx(head + "Content-Type: multipart/mixed; boundary=\"\(boundary)\"\n\n--\(boundary)\nContent-Type: text/plain\n\nx\n--\(boundary)--\n")
        }
        XCTAssertNotNil(try? MailEmlx.parse(message(boundary: String(repeating: "b", count: MailEmlx.maxBoundaryBytes))))
        XCTAssertEqual(failure(message(boundary: String(repeating: "b", count: MailEmlx.maxBoundaryBytes + 1))), .malformed)
        XCTAssertEqual(failure(message(boundary: String(repeating: "b", count: 1 << 20))), .tooLarge)  // the header itself is over its bound
        XCTAssertEqual(failure(emlx(head + "Content-Type: multipart/mixed\n\nx\n")), .malformed)
        XCTAssertEqual(failure(emlx(head + "Content-Type: multipart/mixed; boundary=\"\"\n\nx\n")), .malformed)
    }

    // MARK: ac3 body and decode bounds

    func testBodyCharsBoundary() throws {
        // int-p4r0ks#ac3: maxBodyChars characters are returned whole, one more is cut and flagged, not a failure
        func message(chars n: Int, charset: String = "utf-8") -> Data {
            emlx(Data((head + "Content-Type: text/plain; charset=\(charset)\n\n" + String(repeating: "é", count: n) + "\n").utf8))
        }
        let ok = try MailEmlx.parse(message(chars: MailEmlx.maxBodyChars))
        XCTAssertEqual(ok.body.count, MailEmlx.maxBodyChars)
        XCTAssertFalse(ok.bodyTruncated)
        let over = try MailEmlx.parse(message(chars: MailEmlx.maxBodyChars + 1))
        XCTAssertEqual(over.body.count, MailEmlx.maxBodyChars)
        XCTAssertTrue(over.bodyTruncated)
        // html is cut at the same bound after stripping
        let html = emlx(Data((head + "Content-Type: text/html\n\n<p>" + String(repeating: "x", count: MailEmlx.maxBodyChars + 5) + "</p>\n").utf8))
        let h = try MailEmlx.parse(html)
        XCTAssertEqual(h.body.count, MailEmlx.maxBodyChars)
        XCTAssertTrue(h.bodyTruncated)
    }

    func testBodyDecodeBoundIsPerKind() throws {
        // int-p4r0ks#ac3: a body encoded past maxBodyDecodedBytes stops decoding and is flagged
        func message(base64Bytes n: Int) -> Data {
            let chars = (n * 8 + 5) / 6
            var d = Data((head + "Content-Type: text/plain; charset=us-ascii\nContent-Transfer-Encoding: base64\n\n").utf8)
            d.append(Data(repeating: UInt8(ascii: "Q"), count: chars))      // decodes to "A" + garbage; lossy text
            d.append(Data("\n".utf8))
            return emlx(d)
        }
        let ok = try MailEmlx.parse(message(base64Bytes: MailEmlx.maxBodyDecodedBytes))
        XCTAssertEqual(ok.body.count, MailEmlx.maxBodyChars)    // cut by characters anyway
        let over = try MailEmlx.parse(message(base64Bytes: MailEmlx.maxBodyDecodedBytes + 1))
        XCTAssertTrue(over.bodyTruncated)
        // quoted-printable: every =41 is one byte
        let qp = Data((head + "Content-Type: text/plain\nContent-Transfer-Encoding: quoted-printable\n\n" + String(repeating: "=41", count: MailEmlx.maxBodyDecodedBytes + 1) + "\n").utf8)
        let q = try MailEmlx.parse(emlx(qp))
        XCTAssertTrue(q.bodyTruncated)
        XCTAssertEqual(q.body.count, MailEmlx.maxBodyChars)
        // many text parts share the bound: memory does not grow with the part count
        let many = mixed((0..<150).map { _ in part("Content-Type: text/plain", String(repeating: "y", count: 60_000)) }.joined())
        let mm = try parse(many)
        XCTAssertEqual(mm.body.count, MailEmlx.maxBodyChars)
        XCTAssertTrue(mm.bodyTruncated)
    }

    func testAHugeAttachmentIsListedWithItsSizeAndTheBodyIsKept() throws {
        // int-p4r0ks#ac3: an attachment past any decode bound is listed, sized from its encoded length, and does not refuse the message
        func message(encoding: String, payload: Int, fill: UInt8) -> Data {
            let pre = crlf(head + "Content-Type: multipart/mixed; boundary=B\n\n--B\nContent-Type: text/plain\n\nthe body\n--B\nContent-Type: application/octet-stream; name=big.bin\nContent-Transfer-Encoding: \(encoding)\n\n")
            let post = crlf("\n--B--\n")
            var d = Data("\(pre.count + payload + post.count)\n".utf8)
            d.reserveCapacity(d.count + pre.count + payload + post.count)
            d.append(pre)
            d.append(Data(repeating: fill, count: payload))
            d.append(post)
            return d
        }
        let forty = 40 * 1024 * 1024
        let b64 = try MailEmlx.parse(message(encoding: "base64", payload: (forty * 8 + 5) / 6, fill: UInt8(ascii: "A")))
        XCTAssertEqual(b64.body, "the body")
        XCTAssertEqual(b64.attachments, [MailEmlxAttachment(name: "big.bin", index: 0, size: forty)])
        let raw = try MailEmlx.parse(message(encoding: "binary", payload: forty, fill: 0x41))
        XCTAssertEqual(raw.body, "the body")
        XCTAssertEqual(raw.attachments.map(\.size), [forty])
        let qp = try MailEmlx.parse(message(encoding: "quoted-printable", payload: forty, fill: 0x41))
        XCTAssertEqual(qp.attachments.map(\.size), [forty])
        XCTAssertEqual(MailEmlx.base64Size([UInt8](repeating: 0x41, count: 4), 0..<4), 3)
    }

    func testNameIsCapped() throws {
        // int-p4r0ks#ac3
        let m = try parse(mixed(part("Content-Type: application/pdf; name=\"" + String(repeating: "n", count: 1000) + "\"", "x")))
        XCTAssertEqual(m.attachments.first?.name.count, MailEmlx.maxNameChars)
    }

    // MARK: ac3 hostile input

    func testNulsAndOddBytesDoNotTrap() throws {
        // int-p4r0ks#ac3
        var d = Data("Subject: a".utf8)
        d.append(0)
        d.append(Data("b\nFrom: \u{0}\u{0}\nTo: <>, ,, <a@b\nDate: \u{0}\n\nbody ".utf8))
        d.append(Data([0, 0xFF, 0xFE, 0xC3]))
        let m = try MailEmlx.parse(emlx(d))
        XCTAssertTrue(m.body.hasPrefix("body"))
        XCTAssertNil(m.date)
        // a header with no colon, a colon first, a continuation first
        XCTAssertNotNil(try? MailEmlx.parse(emlx(Data(" folded first\n: nothing\nno colon here\nSubject: ok\n\nb".utf8))))
    }

    func testFuzzedInputNeverTraps() {
        // int-p4r0ks#ac3: random bytes, every prefix of a real message, random byte flips; any result must be a message or a typed failure
        var seed: UInt64 = 0x9E3779B97F4A7C15
        func next() -> UInt64 { seed = seed &* 6364136223846793005 &+ 1442695040888963407; return seed >> 33 }
        func check(_ data: Data) {
            do { _ = try MailEmlx.parse(data) } catch { XCTAssertTrue(error is MailEmlxError, "\(error)") }
        }
        for _ in 0..<400 {
            let n = Int(next() % 3000)
            var bytes = (0..<n).map { _ in UInt8(truncatingIfNeeded: next()) }
            check(Data(bytes))
            check(Data("\(n)\n".utf8) + Data(bytes))
            if !bytes.isEmpty { bytes[Int(next()) % bytes.count] = 0x0A }
            check(Data("\(bytes.count)\r\n".utf8) + Data(bytes))
        }
        let sample = crlf(mixed(
            part("Content-Type: multipart/alternative; boundary=A1", "--A1\nContent-Type: text/plain\n\nhi =\nthere\n--A1\nContent-Type: text/html\nContent-Transfer-Encoding: base64\n\naGk=\n--A1--") +
            part("Content-Type: application/pdf; name*=UTF-8''a%20b.pdf\nContent-Transfer-Encoding: base64", "AAAA") +
            part("Content-Type: message/rfc822", "Subject: =?utf-8?B?5pel?=\n\nx")))
        for cut in 0...sample.count {
            check(emlx(Data(sample.prefix(cut)), declared: cut, plist: false))
            check(emlx(Data(sample.prefix(cut)), declared: sample.count))
        }
        for _ in 0..<600 {
            var s = [UInt8](sample)
            for _ in 0..<(1 + Int(next() % 6)) { s[Int(next()) % s.count] = UInt8(truncatingIfNeeded: next()) }
            check(emlx(Data(s)))
        }
        // a boundary that is a prefix of itself in every line; a delimiter-only message
        check(emlx(head + "Content-Type: multipart/mixed; boundary=-\n\n" + String(repeating: "--\n---\n----\n", count: 20_000)))
        check(emlx(head + "Content-Type: multipart/mixed; boundary=a\n\n" + String(repeating: "--a", count: 10_000)))
    }

    // MARK: follow-ups

    private func elapsed(_ work: () throws -> Void) rethrows -> TimeInterval {
        let t = Date()
        try work()
        return Date().timeIntervalSince(t)
    }

    /// A linear parse of these inputs takes well under a second; a quadratic one
    /// (a 250,000-byte value trimmed one byte at a time) takes tens of seconds.
    /// The bound is wide so a loaded CI machine running the whole suite in
    /// parallel does not fail it (it did, at 2 s), yet a quadratic parse still does.
    private let hostileBudgetSeconds: Double = 10

    func testHostileShapesStayLinear() throws {
        // int-p4r0ks#ac3: each of these was quadratic or could be; each must finish well inside a generous bound
        let spaces = Data(("X: " + String(repeating: " ", count: 250_000) + "\nSubject: ok\n\nb\n").utf8)
        XCTAssertLessThan(elapsed { _ = try? MailEmlx.parse(emlx(spaces)) }, hostileBudgetSeconds)
        let quotes = Data(("To: " + String(repeating: "\"a\\\" <", count: 30_000) + "\nFrom: " + String(repeating: "(\"", count: 100_000)
                           + "\nSubject: " + String(repeating: "=?", count: 100_000) + "\nContent-Type: text/plain; x=" + String(repeating: "\"'", count: 20_000)
                           + "\n\nb\n").utf8)
        XCTAssertLessThan(elapsed { _ = try? MailEmlx.parse(emlx(quotes)) }, hostileBudgetSeconds)
        let script = Data(("Content-Type: text/html\n\n<script>" + String(repeating: "<", count: 3_000_000)).utf8)
        XCTAssertLessThan(elapsed { _ = try? MailEmlx.parse(emlx(script)) }, hostileBudgetSeconds)
        let lt = Data(("Content-Type: text/html\n\n" + String(repeating: "<a ", count: 1_000_000)).utf8)
        XCTAssertLessThan(elapsed { _ = try? MailEmlx.parse(emlx(lt)) }, hostileBudgetSeconds)
        let quoteTags = Data(("Content-Type: text/html\n\n" + String(repeating: "<a b=\"", count: 500_000)).utf8)
        XCTAssertLessThan(elapsed { _ = try? MailEmlx.parse(emlx(quoteTags)) }, hostileBudgetSeconds)
        let comments = Data(("Content-Type: text/html\n\n" + String(repeating: "<!--", count: 800_000)).utf8)
        XCTAssertLessThan(elapsed { _ = try? MailEmlx.parse(emlx(comments)) }, hostileBudgetSeconds)
        // the blanks are trimmed, not lost
        XCTAssertEqual(try MailEmlx.parse(emlx(spaces)).subject, "ok")
    }

    func testHtmlTagRules() {
        // int-p4r0ks#ac1
        let cases: [(String, String)] = [
            ("1 < 2 and 3 > 2", "1 < 2 and 3 > 2"),
            ("a<b", "a<b"),
            ("<a href=\"x\" title=\"a>b\">link</a>", "link"),
            ("<a title='x>y'>one</a> two", "one two"),
            ("before <b unterminated and the rest stays", "before <b unterminated and the rest stays"),
            ("<a href=\"x>unclosed quote</a> after", "unclosed quote after"),
            ("<!-- never closed text", "<!-- never closed text"),
            ("<p>Tom &amp; Jerry &euro;5 &reg; &trade; &bull; &middot; &laquo;x&raquo; &#8364; &#x20AC; &bogus; &#0;</p>", "Tom & Jerry €5 ® ™ • · «x» € € &bogus; &#0;"),
            ("<STYLE>p{}</STYLE>x<SCRIPT>a<b</SCRIPT>y", "xy"),
            ("<?xml version=\"1.0\"?><!DOCTYPE html>text", "text"),
        ]
        for (html, want) in cases { XCTAssertEqual(MailEmlx.stripHTML(html), want, html) }
    }

    func testCharsetFallbacks() throws {
        // int-p4r0ks#ac1: a charset that rejects the bytes retries windows-1252, then latin-1; us-ascii holding UTF-8 reads as UTF-8
        let cases: [(String, String, String)] = [
            ("us-ascii with utf-8", "us-ascii", "caf=C3=A9"),
            ("utf-8 label on cp1252 bytes", "utf-8", "caf=E9 =93q=94"),
            ("shift_jis label on latin bytes", "shift_jis", "caf=E9"),
        ]
        let want = ["café", "café \u{201C}q\u{201D}", "café"]
        for (i, c) in cases.enumerated() {
            let m = try parse(head + "Content-Type: text/plain; charset=\(c.1)\nContent-Transfer-Encoding: quoted-printable\n\n\(c.2)\n")
            XCTAssertEqual(m.body, want[i], c.0)
        }
    }

    func testZoneNames() {
        // int-p4r0ks#ac1
        let utc = 1_733_216_400.0   // 2024-12-03 09:00:00 UTC
        let cases: [(String, Double?)] = [
            ("Tue, 3 Dec 2024 10:00:00 CET", utc), ("Tue, 3 Dec 2024 11:00:00 CEST", utc), ("Tue, 3 Dec 2024 09:00:00 BST", utc - 3600),
            ("Tue, 3 Dec 2024 14:30:00 IST", utc), ("Tue, 3 Dec 2024 18:00:00 JST", utc), ("Tue, 3 Dec 2024 11:00:00 EET", utc),
            ("Tue, 3 Dec 2024 12:00:00 EEST", utc), ("Tue, 3 Dec 2024 19:00:00 AEST", utc),
            ("Tue, 3 Dec 2024 09:00:00 XYZ", nil), ("Tue, 3 Dec 2024 09:00:00 +99", nil), ("Tue, 3 Dec 2024 09:00:00 +0075", nil),
        ]
        for (raw, want) in cases { XCTAssertEqual(MailEmlx.parseDate(raw)?.timeIntervalSince1970, want, raw) }
    }

    func testQuotedPrintableDropsBlanksBeforeAHardBreak() throws {
        // int-p4r0ks#ac1
        let m = try parse(head + "Content-Type: text/plain\nContent-Transfer-Encoding: quoted-printable\n\nkeep  inner \t\nsecond=20\nthird   \n")
        XCTAssertEqual(m.body, "keep  inner\nsecond \nthird")
        let a = try parse(mixed(part("Content-Type: application/x-a; name=a\nContent-Transfer-Encoding: quoted-printable", "ab  \ncd e")))
        XCTAssertEqual(a.attachments.map(\.size), [8])  // ab, CRLF, "cd e"
    }

    func testAttachmentNamesAreDisplayText() throws {
        // int-p4r0ks#ac3: path separators, control and bidi characters are removed; the save path is chosen elsewhere
        let cases: [(String, String)] = [
            ("../../etc/passwd", "passwd"), ("C:\\\\Users\\\\x\\\\evil.exe", "evil.exe"), ("/abs/path/a.pdf", "a.pdf"),
            ("a\u{202E}fdp.exe", "afdp.exe"), ("ctl\u{0007}\u{200B}name.txt", "ctlname.txt"), ("..", "attachment"), ("dir/", "attachment"),
        ]
        for (raw, want) in cases { XCTAssertEqual(MailEmlx.displayName(raw), want, raw) }
        let m = try parse(mixed(part("Content-Type: application/pdf\nContent-Disposition: attachment; filename*=UTF-8''..%2F..%2Fx%E2%80%AEy.pdf", "z")))
        XCTAssertEqual(m.attachments.map(\.name), ["xy.pdf"])
    }

    func testFailuresCarryNoPathOrAddress() {
        // int-p4r0ks#ac3: the only things a failure holds are its token
        XCTAssertEqual(MailEmlxError.allCases.map(\.token).sorted(), ["malformed", "too_large", "truncated", "unsupported"])
        let e = failure(emlx(head + "Content-Type: multipart/mixed; boundary=B1\n\n--B1\n\nx"))
        XCTAssertEqual(e, .truncated)
        XCTAssertFalse(String(describing: e as Any).contains("example.com"))
    }
}
