// A pure parser of Mail's `.emlx` files (int-p4r0ks): it takes the bytes of a
// file and returns a message or a typed failure. It touches no file system,
// no Mail and no Apple Events, and no failure carries a path, a name or an
// address.
//
// Format: a first line with the decimal byte count N of the message (Mail
// pads it with blanks: "1234      \n"), a newline, exactly N bytes of RFC 822
// message, then an Apple XML property list (flags and so on) that this parser
// never reads; its absence is tolerated. A message whose MIME structure is cut
// short (a multipart with no closing delimiter, or N larger than the file) is
// refused as `truncated`.
//
// A `.partial.emlx` (a message Mail has not fully downloaded) has the same
// format, with some parts emptied out: the part's headers stay, one of them
// `X-Apple-Content-Length: <encoded bytes>`, and its body is empty. The parser
// reads such a file like any other and says what was emptied
// (`bodyEmptied`); whether it is served is decided in one place,
// `MailEmlxLocate.message(_:partial:)`. An emptied attachment is still listed,
// at its index, with a size worked out from that header.
//
// What it returns follows the Apple Events path of `mail_message_get`:
// `subject`, `from` ("Name <address>" or the bare address), `to` (addresses
// only), `date`, `dateReceived`, the plain-text body (`content`) and the
// attachments as `{name, index, size}`.
//
// Choices (assumptions, recorded with the task):
//  - Body: the text/plain parts (joined with a newline); when there is none
//    (or only blank ones), the text/html parts passed through a small bounded
//    tag stripper written here (`BiteCrawlCore` cannot import BiteHelper's
//    htmlToText and Markdown is not duplicated). CRLF becomes LF and trailing
//    whitespace is trimmed.
//  - Attachments: every leaf part that is not a chosen body: a part with a
//    filename or Content-Type `name`, a Content-Disposition of `attachment`,
//    any type other than text/plain and text/html (inline images with a
//    Content-ID included) and message/rfc822 (listed, never entered). `index`
//    counts them from 0 in message order; `size` is the decoded size in bytes
//    (for a part Mail emptied out, worked out from X-Apple-Content-Length).
//    A part without any name is called after its message subject for
//    message/rfc822 (`<subject>.eml`) and "attachment" otherwise.
//  - `dateReceived`: the date after the last `;` of the topmost Received
//    header (a .emlx holds no other record of it).
import Foundation

/// Why a message was refused. `token` is what a caller reports as the reason
/// it fell back to Apple Events.
public enum MailEmlxError: String, Error, CaseIterable {
    /// Not an .emlx or not a MIME message this parser can read: a bad length
    /// line, a multipart with no or an absurd boundary.
    case malformed
    /// A bound below was exceeded.
    case tooLarge = "too_large"
    /// Cut short: N larger than the file, or a multipart with no closing delimiter.
    case truncated
    /// Readable but not by this parser: an opaque S/MIME or encrypted
    /// message, a text body in a transfer encoding it does not know.
    case unsupported

    public var token: String { rawValue }
}

public struct MailEmlxAttachment: Equatable {
    public let name: String
    /// 0-based, in message order (the Apple Events path's `index`).
    public let index: Int
    /// Decoded size in bytes; for a part Mail emptied out (a `.partial.emlx`),
    /// worked out from its `X-Apple-Content-Length` (`MailEmlx.emptiedSize`).
    public let size: Int
}

public struct MailEmlxMessage: Equatable {
    public let subject: String
    /// "Name <address>" when a display name exists, else the address.
    public let from: String
    /// To-recipient addresses only.
    public let to: [String]
    public let date: Date?
    public let dateReceived: Date?
    /// The plain-text body; empty when the message has no text part.
    public let body: String
    /// The body was cut at `MailEmlx.maxBodyChars` or its decode bound.
    public let bodyTruncated: Bool
    public let attachments: [MailEmlxAttachment]
    /// A text part that would have been the body is emptied out (an empty
    /// part carrying `X-Apple-Content-Length`, as a `.partial.emlx` holds
    /// one whose text is not downloaded): a text/plain part, or a text/html
    /// part when no text/plain part has text.
    public let bodyEmptied: Bool
}

/// A message file's own word on which message it is (`MailEmlx.identity`):
/// the raw `Message-ID`, the parsed `Date` and the first `From` address,
/// each nil when the header is absent or unreadable.
public struct MailEmlxHeaderIdentity: Equatable {
    public let messageID: String?
    public let date: Date?
    public let fromAddress: String?
    /// The decoded `Subject`; nil when the header is absent.
    public var subject: String? = nil
}

public enum MailEmlx {
    /// Largest message N may declare: 64 MiB (a message with a 25-50 MB
    /// attachment in base64 fits; anything larger goes to Apple Events).
    public static let maxMessageBytes = 64 * 1024 * 1024
    /// The length line: up to this many bytes before its newline (Mail pads
    /// the count with blanks).
    public static let maxLengthLineBytes = 64
    /// Digits of an `X-Apple-Content-Length` value read; a longer one is ignored.
    public static let maxAppleLengthDigits = 18
    /// One header section (a message's or a part's), line breaks included.
    public static let maxHeaderBytes = 256 * 1024
    /// Physical lines in one header section (folded lines count).
    public static let maxHeaderLines = 1_000
    /// MIME entities in the whole message, the root and containers included.
    public static let maxParts = 200
    /// Multipart containers on one path: a top-level multipart is depth 1.
    public static let maxDepth = 10
    /// The boundary parameter (RFC 2046 says 70).
    public static let maxBoundaryBytes = 200
    /// Characters of body returned.
    public static let maxBodyChars = 1_000_000
    /// Bytes decoded for the body, per kind (plain, html); 4 bytes a character.
    public static let maxBodyDecodedBytes = 4 * maxBodyChars
    /// Addresses in the To header.
    public static let maxRecipients = 1_000
    /// The largest `X-Apple-Content-Length` believed (4 GiB): the header is
    /// in a message someone else wrote.
    public static let maxAppleContentLength = 1 << 32
    /// Characters of an attachment name.
    public static let maxNameChars = 255
    /// Segments of one RFC 2231 continued parameter.
    public static let maxParamSegments = 64

    /// `partial`: the bytes are a `.partial.emlx`, the one kind of file whose
    /// parts Mail empties out. In a full file an `X-Apple-Content-Length`
    /// header is only what the sender wrote, and is ignored.
    public static func parse(_ data: Data, partial: Bool = false) throws -> MailEmlxMessage {
        let buf = try messageBytes(data)
        let walker = Walker(buf: buf, partial: partial)
        try walker.walk(0..<buf.count, depth: 0)
        return try walker.result()
    }

    /// What the message's own top headers say of which message it is
    /// (`Message-ID`, `Date`, the `From` address), for
    /// `MailEmlxIdentity.matches`: the length line and the top header
    /// section only, under the same bounds as `parse` (`maxMessageBytes`,
    /// `maxHeaderBytes`, `maxHeaderLines`); no part is walked. Throws what
    /// `parse` would for those two stages.
    public static func identity(_ data: Data) throws -> MailEmlxHeaderIdentity {
        let buf = try messageBytes(data)
        let (top, _) = try parseHeaders(buf, 0..<buf.count)
        return MailEmlxHeaderIdentity(messageID: top.raw("message-id"),
                                      date: top.raw("date").flatMap { parseDate($0) },
                                      // an unquoted comma in a name splits it: take the first with an "@"
                                      fromAddress: top.raw("from").flatMap { raw in
                                          parseAddresses(raw).first(where: { $0.address.contains("@") })?.address
                                      },
                                      subject: top.text("subject"))
    }

    // MARK: the length line

    static func messageBytes(_ data: Data) throws -> [UInt8] {
        let head = [UInt8](data.prefix(maxLengthLineBytes + 1))
        guard let lf = head.firstIndex(of: 0x0A) else { throw MailEmlxError.malformed }
        var digits = head[0..<lf]
        if digits.last == 0x0D { digits = digits.dropLast() }
        // Mail writes the count padded with blanks ("1234      \n")
        let blank: (UInt8) -> Bool = { $0 == 0x20 || $0 == 0x09 }
        while let b = digits.last, blank(b) { digits = digits.dropLast() }
        while let b = digits.first, blank(b) { digits = digits.dropFirst() }
        guard !digits.isEmpty, digits.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }) else { throw MailEmlxError.malformed }
        guard let n = Int(String(decoding: digits, as: UTF8.self)) else { throw MailEmlxError.tooLarge }
        guard n <= maxMessageBytes else { throw MailEmlxError.tooLarge }
        guard n > 0 else { throw MailEmlxError.malformed }
        let start = data.startIndex + lf + 1
        guard data.count - (lf + 1) >= n else { throw MailEmlxError.truncated }
        return [UInt8](data[start..<(start + n)])
    }

    // MARK: header values

    static func headerString(_ bytes: [UInt8]) -> String {
        String(bytes: bytes, encoding: .utf8) ?? String(bytes: bytes, encoding: .isoLatin1) ?? ""
    }

    /// RFC 2047 encoded words (`=?charset?B|Q?text?=`), adjacent ones joined.
    static func decodeWords(_ s: String) -> String {
        let u = Array(s.utf8)
        guard u.count >= 8, s.contains("=?") else { return s }
        var out = ""
        var literal: [UInt8] = []
        var pending: (charset: String, bytes: [UInt8])?
        var lastEncoded = false
        func flushPending() {
            if let p = pending { out += decodeText(p.bytes, charset: p.charset); pending = nil }
        }
        var i = 0
        while i < u.count {
            if u[i] == 0x3D, i + 1 < u.count, u[i + 1] == 0x3F, let w = encodedWord(u, at: i) {
                if lastEncoded && literal.allSatisfy({ $0 == 0x20 || $0 == 0x09 || $0 == 0x0D || $0 == 0x0A }) {
                    literal = []
                }
                if !literal.isEmpty {
                    flushPending()
                    out += String(decoding: literal, as: UTF8.self)
                    literal = []
                }
                if pending?.charset == w.charset { pending?.bytes += w.bytes } else {
                    flushPending()
                    pending = (w.charset, w.bytes)
                }
                lastEncoded = true
                i = w.end
            } else {
                literal.append(u[i])
                i += 1
            }
        }
        if !literal.isEmpty { flushPending(); out += String(decoding: literal, as: UTF8.self) }
        flushPending()
        return out
    }

    private static func encodedWord(_ u: [UInt8], at i: Int) -> (charset: String, bytes: [UInt8], end: Int)? {
        let q1 = i + 2
        var j = q1
        while j < u.count, j - q1 <= 64, u[j] != 0x3F { j += 1 }
        guard j < u.count, u[j] == 0x3F, j > q1 else { return nil }
        var charset = String(decoding: u[q1..<j], as: UTF8.self)
        if let star = charset.firstIndex(of: "*") { charset = String(charset[..<star]) }
        guard j + 2 < u.count, u[j + 2] == 0x3F else { return nil }
        let enc = u[j + 1] | 0x20
        var k = j + 3
        let textStart = k
        while k < u.count, k - textStart <= 4096, u[k] != 0x3F, u[k] != 0x20 { k += 1 }
        guard k + 1 < u.count, u[k] == 0x3F, u[k + 1] == 0x3D else { return nil }
        let text = Array(u[textStart..<k])
        let bytes: [UInt8]
        switch enc {
        case 0x62: bytes = base64Decode(text[...], limit: 8192).bytes
        case 0x71:
            var out: [UInt8] = []
            var p = 0
            while p < text.count {
                if text[p] == 0x5F { out.append(0x20); p += 1 }
                else if text[p] == 0x3D, p + 2 < text.count + 0, let h = hex(text[p + 1]), let l = hex(text[p + 2]) {
                    out.append(h << 4 | l); p += 3
                } else { out.append(text[p]); p += 1 }
            }
            bytes = out
        default: return nil
        }
        return (charset, bytes, k + 2)
    }

    static func hex(_ b: UInt8) -> UInt8? {
        switch b {
        case 0x30...0x39: return b - 0x30
        case 0x41...0x46: return b - 0x41 + 10
        case 0x61...0x66: return b - 0x61 + 10
        default: return nil
        }
    }

    // MARK: charsets

    static func encoding(named raw: String) -> String.Encoding? {
        let name = raw.trimmingCharacters(in: .whitespaces).lowercased()
        guard !name.isEmpty, name.count <= 64 else { return nil }
        if name == "utf-8" || name == "utf8" { return .utf8 }
        if name == "us-ascii" || name == "ascii" { return .utf8 }
        if ["gb2312", "gbk", "gb_2312-80", "gb18030"].contains(name) {
            let cf = CFStringEncoding(CFStringEncodings.GB_18030_2000.rawValue)
            return String.Encoding(rawValue: CFStringConvertEncodingToNSStringEncoding(cf))
        }
        let cf = CFStringConvertIANACharSetNameToEncoding(name as CFString)
        guard cf != kCFStringEncodingInvalidId else { return nil }
        return String.Encoding(rawValue: CFStringConvertEncodingToNSStringEncoding(cf))
    }

    /// Bytes to text in a charset; an unknown charset, or bytes that are not
    /// valid in it, become lossy UTF-8, never a failure.
    static func decodeText(_ bytes: [UInt8], charset: String?) -> String {
        if let cs = charset, let enc = encoding(named: cs) {
            if let s = String(bytes: bytes, encoding: enc) { return s }
            // the declared charset rejected the bytes (us-ascii with 8-bit
            // bytes, a mislabeled utf-8): the usual real-world answers
            if let s = String(bytes: bytes, encoding: .windowsCP1252) ?? String(bytes: bytes, encoding: .isoLatin1) { return s }
        }
        return String(decoding: bytes, as: UTF8.self)
    }

    // MARK: transfer encodings

    private static let b64Table: [Int8] = {
        var t = [Int8](repeating: -1, count: 256)
        for (i, c) in "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".utf8.enumerated() { t[Int(c)] = Int8(i) }
        return t
    }()

    /// Decodes at most `limit` bytes; characters outside the alphabet
    /// (line breaks, `=`) are skipped.
    static func base64Decode(_ s: ArraySlice<UInt8>, limit: Int) -> (bytes: [UInt8], truncated: Bool) {
        var out: [UInt8] = []
        out.reserveCapacity(min(limit, s.count * 3 / 4 + 3))
        var acc: UInt32 = 0
        var bits = 0
        for c in s {
            let v = b64Table[Int(c)]
            if v < 0 { continue }
            acc = acc << 6 | UInt32(v)
            bits += 6
            if bits >= 8 {
                bits -= 8
                if out.count >= limit { return (out, true) }
                out.append(UInt8((acc >> UInt32(bits)) & 0xFF))
            }
        }
        return (out, false)
    }

    /// Only line breaks and blanks in `r`: a part Mail emptied out.
    static func isBlank(_ buf: [UInt8], _ r: Range<Int>) -> Bool {
        var i = r.lowerBound
        while i < r.upperBound {
            let b = buf[i]
            if b != 0x20, b != 0x09, b != 0x0D, b != 0x0A { return false }
            i += 1
        }
        return true
    }

    /// A part's `X-Apple-Content-Length` (Mail's count of the encoded bytes of
    /// a part it emptied out): 1 to `maxAppleLengthDigits` ASCII digits with
    /// blanks around them, else nil, so a hostile value cannot trap or overflow.
    static func appleContentLength(_ raw: String?) -> Int? {
        guard let raw else { return nil }
        let v = raw.trimmingCharacters(in: CharacterSet(charactersIn: " \t"))
        guard !v.isEmpty, v.utf8.count <= maxAppleLengthDigits,
              v.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }),
              let n = Int(v), n <= maxAppleContentLength else { return nil }
        return n
    }

    /// The decoded size of an emptied part from its encoded byte count `n`:
    /// three bytes for four for base64 (line breaks Mail counted are counted
    /// as data, so it can be a little high), `n` otherwise. Never overflows
    /// for `n` up to `maxAppleLengthDigits` digits.
    static func emptiedSize(_ n: Int, cte: String) -> Int {
        guard n > 0 else { return 0 }
        return cte == "base64" ? n / 4 * 3 + n % 4 * 3 / 4 : n
    }

    /// The decoded size of a base64 body, without decoding it.
    static func base64Size(_ buf: [UInt8], _ r: Range<Int>) -> Int {
        var n = 0
        b64Table.withUnsafeBufferPointer { t in
            buf.withUnsafeBufferPointer { p in
                var i = r.lowerBound
                let end = r.upperBound
                while i < end {
                    if t[Int(p[i])] >= 0 { n += 1 }
                    i += 1
                }
            }
        }
        return n * 6 / 8
    }

    /// The decoded size of a quoted-printable body, without decoding it.
    static func quotedPrintableSize(_ buf: [UInt8], _ r: Range<Int>) -> Int {
        var n = 0
        buf.withUnsafeBufferPointer { p in
            var i = r.lowerBound
            while i < r.upperBound {
                if p[i] == 0x3D {
                    if i + 2 < r.upperBound, hex(p[i + 1]) != nil, hex(p[i + 2]) != nil { n += 1; i += 3; continue }
                    var j = i + 1
                    while j < r.upperBound, p[j] == 0x20 || p[j] == 0x09 { j += 1 }
                    if j < r.upperBound, p[j] == 0x0D { j += 1 }
                    if j < r.upperBound, p[j] == 0x0A { i = j + 1; continue }
                    if j >= r.upperBound { i = r.upperBound; continue }
                }
                if p[i] == 0x20 || p[i] == 0x09 {
                    var j = i
                    while j < r.upperBound, p[j] == 0x20 || p[j] == 0x09 { j += 1 }
                    if j < r.upperBound, p[j] == 0x0D || p[j] == 0x0A { i = j; continue }
                    n += j - i
                    i = j
                    continue
                }
                n += 1
                i += 1
            }
        }
        return n
    }

    static func quotedPrintableDecode(_ s: ArraySlice<UInt8>, limit: Int) -> (bytes: [UInt8], truncated: Bool) {
        var out: [UInt8] = []
        out.reserveCapacity(min(limit, s.count))
        var i = s.startIndex
        let end = s.endIndex
        while i < end {
            let c = s[i]
            if c == 0x3D {
                if i + 2 < end + 0, let h = hex(s[i + 1]), let l = hex(s[i + 2]) {
                    if out.count >= limit { return (out, true) }
                    out.append(h << 4 | l)
                    i += 3
                    continue
                }
                // a soft line break: "=" then optional blanks then the line end
                var j = i + 1
                while j < end, s[j] == 0x20 || s[j] == 0x09 { j += 1 }
                if j < end, s[j] == 0x0D { j += 1 }
                if j < end, s[j] == 0x0A { i = j + 1; continue }
                if j >= end { i = end; continue }
            }
            if c == 0x20 || c == 0x09 {
                // blanks before a hard line break are not content (RFC 2045)
                var j = i
                while j < end, s[j] == 0x20 || s[j] == 0x09 { j += 1 }
                if j < end, s[j] == 0x0D || s[j] == 0x0A { i = j; continue }
                for k in i..<j {
                    if out.count >= limit { return (out, true) }
                    out.append(s[k])
                }
                i = j
                continue
            }
            if out.count >= limit { return (out, true) }
            out.append(c)
            i += 1
        }
        return (out, false)
    }

    // MARK: structured headers

    /// "main; k=v; k2=\"v 2\"": the lowercased main value and the raw parameters.
    static func splitStructured(_ s: String) -> (main: String, params: [(String, String)]) {
        let u = Array(s.utf8)
        var segments: [[UInt8]] = [[]]
        var hadQuote: [Bool] = [false]
        var quoted = false
        var i = 0
        while i < u.count {
            let c = u[i]
            if quoted {
                if c == 0x5C, i + 1 < u.count { segments[segments.count - 1].append(u[i + 1]); i += 2; continue }
                if c == 0x22 { quoted = false } else { segments[segments.count - 1].append(c) }
            } else if c == 0x22 {
                quoted = true
                hadQuote[hadQuote.count - 1] = true
            } else if c == 0x3B {
                segments.append([])
                hadQuote.append(false)
            } else {
                segments[segments.count - 1].append(c)
            }
            i += 1
        }
        func text(_ b: [UInt8]) -> String { String(decoding: b, as: UTF8.self).trimmingCharacters(in: .whitespaces) }
        let main = text(segments[0]).lowercased()
        var params: [(String, String)] = []
        for (n, seg) in segments.enumerated().dropFirst() {
            guard let eq = seg.firstIndex(of: 0x3D) else { continue }
            let key = text(Array(seg[..<eq])).lowercased()
            if key.isEmpty { continue }
            let raw = Array(seg[(eq + 1)...])
            // a quoted value keeps its blanks
            params.append((key, hadQuote[n] ? String(decoding: raw, as: UTF8.self) : text(raw)))
        }
        return (main, params)
    }

    static func percentDecode(_ s: String) -> [UInt8] {
        let u = Array(s.utf8)
        var out: [UInt8] = []
        var i = 0
        while i < u.count {
            if u[i] == 0x25, i + 2 < u.count + 0, let h = hex(u[i + 1]), let l = hex(u[i + 2]) {
                out.append(h << 4 | l); i += 3
            } else { out.append(u[i]); i += 1 }
        }
        return out
    }

    /// RFC 2231: `name*=cs'lang'%XX`, `name*0=`, `name*0*=` continuations.
    static func resolveParams(_ raw: [(String, String)]) -> [String: String] {
        var plain: [String: String] = [:]
        var segs: [String: [Int: (String, Bool)]] = [:]
        for (k, v) in raw {
            guard let star = k.firstIndex(of: "*") else {
                if plain[k] == nil { plain[k] = v }
                continue
            }
            let base = String(k[..<star])
            var rest = Substring(k[k.index(after: star)...])
            var extended = false
            var idx = 0
            if rest.isEmpty { extended = true } else {
                if rest.hasSuffix("*") { extended = true; rest = rest.dropLast() }
                guard let n = Int(rest), n >= 0, n < maxParamSegments else { continue }
                idx = n
            }
            if segs[base]?[idx] == nil { segs[base, default: [:]][idx] = (v, extended) }
        }
        var out = plain
        for (base, parts) in segs {
            var bytes: [UInt8] = []
            var charset: String?
            var first = true
            for (_, part) in parts.sorted(by: { $0.key < $1.key }) {
                var value = part.0
                if part.1 {
                    if first {
                        let pieces = value.split(separator: "'", maxSplits: 2, omittingEmptySubsequences: false)
                        if pieces.count == 3 { charset = String(pieces[0]); value = String(pieces[2]) }
                    }
                    bytes += percentDecode(value)
                } else {
                    bytes += Array(value.utf8)
                }
                first = false
            }
            out[base] = decodeText(bytes, charset: charset)
        }
        return out
    }

    // MARK: addresses

    struct Address: Equatable { let name: String; let address: String }

    static func parseAddresses(_ raw: String) -> [Address] {
        var out: [Address] = []
        var cur = ""
        var quoted = false
        var angle = false
        var comment = 0
        func finish() {
            let a = makeAddress(cur)
            cur = ""
            if let a { out.append(a) }
        }
        var escaped = false
        for ch in raw {
            if escaped { cur.append(ch); escaped = false; continue }
            if quoted {
                if ch == "\\" { escaped = true; cur.append(ch); continue }
                if ch == "\"" { quoted = false }
                cur.append(ch)
                continue
            }
            if comment > 0 {
                if ch == "(" { comment += 1 } else if ch == ")" { comment -= 1 }
                cur.append(ch)
                continue
            }
            switch ch {
            case "\"": quoted = true; cur.append(ch)
            case "(": comment = 1; cur.append(ch)
            case "<": angle = true; cur.append(ch)
            case ">": angle = false; cur.append(ch)
            case "," where !angle, ";" where !angle: finish()
            case ":" where !angle: cur = ""
            default: cur.append(ch)
            }
        }
        finish()
        return out
    }

    private static func makeAddress(_ entry: String) -> Address? {
        func stripComments(_ s: String) -> String {
            var out = ""
            var depth = 0
            var q = false
            for ch in s {
                if q { out.append(ch); if ch == "\"" { q = false }; continue }
                if depth > 0 { if ch == "(" { depth += 1 } else if ch == ")" { depth -= 1 }; continue }
                if ch == "(" { depth = 1 } else { if ch == "\"" { q = true }; out.append(ch) }
            }
            return out
        }
        let s = stripComments(entry).trimmingCharacters(in: .whitespacesAndNewlines)
        if s.isEmpty { return nil }
        var address = s
        var name = ""
        if let lt = s.lastIndex(of: "<"), let gt = s[lt...].firstIndex(of: ">") {
            address = String(s[s.index(after: lt)..<gt]).trimmingCharacters(in: .whitespaces)
            name = String(s[..<lt]).trimmingCharacters(in: .whitespaces)
            if name.hasPrefix("\""), name.hasSuffix("\""), name.count >= 2 { name = String(name.dropFirst().dropLast()) }
            name = name.replacingOccurrences(of: "\\\"", with: "\"").replacingOccurrences(of: "\\\\", with: "\\")
            name = decodeWords(name).trimmingCharacters(in: .whitespaces)
        }
        if address.isEmpty { return nil }
        return Address(name: name, address: address)
    }

    /// `name` is display text only: the save path is chosen elsewhere, never
    /// from it. Keeps the base name (after the last `/` or `\\`), drops
    /// control, bidi and other format characters, and caps the length.
    static func displayName(_ raw: String) -> String {
        var base = Substring(raw)
        if let cut = base.lastIndex(where: { $0 == "/" || $0 == "\\" }) { base = base[base.index(after: cut)...] }
        var out = String.UnicodeScalarView()
        for sc in base.unicodeScalars {
            switch sc.properties.generalCategory {
            case .control, .format, .lineSeparator, .paragraphSeparator, .surrogate, .privateUse, .unassigned: continue
            default: out.append(sc)
            }
        }
        let name = String(out).trimmingCharacters(in: .whitespaces)
        if name.isEmpty || name == "." || name == ".." { return "attachment" }
        return String(name.prefix(maxNameChars))
    }

    // MARK: dates

    private static let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
    private static let zones: [String: Int] = [
        "ut": 0, "utc": 0, "gmt": 0, "z": 0, "wet": 0, "west": 1, "bst": 1, "cet": 1, "cest": 2, "eet": 2, "eest": 3, "msk": 3,
        "ist": 19_800, "sgt": 8, "hkt": 8, "jst": 9, "aest": 10, "aedt": 11, "nzst": 12, "nzdt": 13, "awst": 8, "acst": 34_200,
        "est": -5, "edt": -4, "cst": -6, "cdt": -5, "mst": -7, "mdt": -6, "pst": -8, "pdt": -7, "akst": -9, "akdt": -8, "hst": -10,
    ]

    /// RFC 5322 date-time; comments, a leading weekday and a trailing zone
    /// name are tolerated. nil when it cannot be read.
    static func parseDate(_ raw: String) -> Date? {
        var cleaned = ""
        var depth = 0
        for ch in raw {
            if ch == "(" { depth += 1 } else if ch == ")" { if depth > 0 { depth -= 1 } } else if depth == 0 { cleaned.append(ch) }
        }
        var t = cleaned.split(whereSeparator: { $0 == " " || $0 == "\t" || $0 == "," }).map(String.init)
        if let f = t.first, let c = f.unicodeScalars.first, CharacterSet.letters.contains(c) { t.removeFirst() }
        guard t.count >= 4, let day = Int(t[0]), (1...31).contains(day),
              let mon = months.firstIndex(of: String(t[1].lowercased().prefix(3))),
              var year = Int(t[2]) else { return nil }
        let hms = t[3].split(separator: ":", omittingEmptySubsequences: false).compactMap { Int($0) }
        guard hms.count == 2 || hms.count == 3, hms.count == t[3].split(separator: ":", omittingEmptySubsequences: false).count,
              hms[0] >= 0, hms[0] < 24, hms[1] >= 0, hms[1] < 60 else { return nil }
        let sec = hms.count == 3 ? hms[2] : 0
        guard sec >= 0, sec <= 60 else { return nil }
        if year < 50 { year += 2000 } else if year < 1000 { year += 1900 }
        guard year >= 1970, year < 10_000 else { return nil }
        var offset = 0
        if t.count > 4 {
            var z = t[4]
            let zone = z.lowercased()
            if zone.hasPrefix("gmt+") || zone.hasPrefix("gmt-") || zone.hasPrefix("utc+") || zone.hasPrefix("utc-") {
                z = String(z.dropFirst(3))
            }
            if z.first == "+" || z.first == "-" { z = z.replacingOccurrences(of: ":", with: "") }
            if let sign = z.first, sign == "+" || sign == "-" {
                guard z.count == 5, let v = Int(z.dropFirst()), v % 100 < 60 else { return nil }
                offset = (sign == "-" ? -1 : 1) * ((v / 100) * 3600 + (v % 100) * 60)
            } else if let h = zones[z.lowercased()] {
                offset = abs(h) > 14 ? h : h * 3600     // IST is stored in seconds
            } else {
                return nil      // an unknown zone name is not UTC
            }
        }
        // days since 1970-01-01 (Howard Hinnant's days_from_civil)
        let y = mon < 2 ? year - 1 : year
        let era = y / 400
        let yoe = y - era * 400
        let mp = (mon + 10) % 12
        let doy = (153 * mp + 2) / 5 + day - 1
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
        let days = era * 146_097 + doe - 719_468
        return Date(timeIntervalSince1970: TimeInterval(days * 86_400 + hms[0] * 3600 + hms[1] * 60 + sec - offset))
    }

    // MARK: html

    private static let entities: [String: String] = [
        "amp": "&", "lt": "<", "gt": ">", "quot": "\"", "apos": "'", "nbsp": " ", "copy": "\u{A9}", "reg": "\u{AE}",
        "trade": "\u{2122}", "euro": "\u{20AC}", "bull": "\u{2022}", "middot": "\u{B7}", "laquo": "\u{AB}", "raquo": "\u{BB}",
        "hellip": "\u{2026}", "ndash": "\u{2013}", "mdash": "\u{2014}", "lsquo": "\u{2018}", "rsquo": "\u{2019}",
        "ldquo": "\u{201C}", "rdquo": "\u{201D}", "cent": "\u{A2}", "pound": "\u{A3}", "yen": "\u{A5}", "sect": "\u{A7}",
        "deg": "\u{B0}", "plusmn": "\u{B1}", "times": "\u{D7}", "divide": "\u{F7}", "szlig": "\u{DF}",
        "eacute": "\u{E9}", "egrave": "\u{E8}", "aacute": "\u{E1}", "agrave": "\u{E0}", "uuml": "\u{FC}",
        "ouml": "\u{F6}", "auml": "\u{E4}", "ntilde": "\u{F1}", "ccedil": "\u{E7}",
    ]
    private static let blockTags: Set<String> = ["br", "p", "div", "tr", "li", "ul", "ol", "table", "blockquote", "hr", "pre",
                                                  "h1", "h2", "h3", "h4", "h5", "h6", "section", "article", "header", "footer"]
    private static let paragraphTags: Set<String> = ["p", "ul", "ol", "table", "blockquote", "h1", "h2", "h3", "h4", "h5", "h6"]

    /// A small tag stripper: drops tags, comments and script/style/title
    /// bodies, turns block tags into line breaks, decodes entities and
    /// collapses whitespace. A `<` opens a tag only before a letter, `/`, `!`
    /// or `?`; a tag ends at the first `>` outside a quoted attribute value;
    /// an unterminated one stays text. Total tag scanning is budgeted at
    /// 4 bytes per input byte, so hostile input cannot go quadratic.
    static func stripHTML(_ s: String) -> String {
        let u = Array(s.utf8)
        let n = u.count
        var out: [UInt8] = []
        out.reserveCapacity(n)
        var budget = 4 * n + 1024
        let scriptClose = Array("</script".utf8)
        let styleClose = Array("</style".utf8)
        let titleClose = Array("</title".utf8)
        func isLetter(_ b: UInt8) -> Bool { let l = b | 0x20; return l >= 0x61 && l <= 0x7A }
        func matches(_ at: Int, _ w: [UInt8]) -> Bool {
            guard at + w.count <= n else { return false }
            var k = 0
            while k < w.count { if (u[at + k] | 0x20) != w[k] { return false }; k += 1 }
            return true
        }
        func skipPast(_ close: [UInt8], from: Int) -> Int {
            var k = from
            while k < n, !(u[k] == 0x3C && matches(k, close)) { k += 1 }
            while k < n, u[k] != 0x3E { k += 1 }
            return min(k + 1, n)
        }
        /// The index of the `>` that ends a tag whose body starts at `from`, or nil.
        func tagEnd(_ from: Int) -> Int? {
            var k = from
            var quote: UInt8 = 0
            var prev: UInt8 = 0
            while k < n, budget > 0 {
                let b = u[k]
                budget -= 1
                if quote != 0 {
                    if b == quote { quote = 0 }
                } else if (b == 0x22 || b == 0x27), prev == 0x3D {
                    quote = b
                } else if b == 0x3E {
                    return k
                }
                if b != 0x20, b != 0x09, b != 0x0A, b != 0x0D { prev = b }
                k += 1
            }
            guard quote != 0 else { return nil }
            // an unclosed quote: the first `>` after all
            k = from
            while k < n, budget > 0 { budget -= 1; if u[k] == 0x3E { return k }; k += 1 }
            return nil
        }
        var i = 0
        while i < n {
            let c = u[i]
            if c == 0x3C, i + 1 < n, isLetter(u[i + 1]) || u[i + 1] == 0x2F || u[i + 1] == 0x21 || u[i + 1] == 0x3F, budget > 0 {
                if i + 3 < n, u[i + 1] == 0x21, u[i + 2] == 0x2D, u[i + 3] == 0x2D {
                    var j = i + 4
                    while j + 2 < n, budget > 0, !(u[j] == 0x2D && u[j + 1] == 0x2D && u[j + 2] == 0x3E) { j += 1; budget -= 1 }
                    if j + 2 < n, u[j] == 0x2D, u[j + 1] == 0x2D, u[j + 2] == 0x3E { i = j + 3; continue }
                    out.append(0x3C); i += 1; continue
                }
                var j = i + 1
                let closing = u[j] == 0x2F
                if closing { j += 1 }
                let nameStart = j
                while j < n, isLetter(u[j]) || (u[j] >= 0x30 && u[j] <= 0x39) { j += 1 }
                guard let end = tagEnd(j) else { out.append(0x3C); i += 1; continue }
                let name = String(decoding: u[nameStart..<j], as: UTF8.self).lowercased()
                i = end + 1
                if !closing && (name == "script" || name == "style") {
                    i = skipPast(name == "script" ? scriptClose : styleClose, from: i)
                } else if !closing && name == "title" {
                    i = skipPast(titleClose, from: i)
                } else if name == "td" || name == "th" {
                    out.append(0x20)
                } else if name == "br" {
                    out.append(0x0A)
                } else if blockTags.contains(name) {
                    let want = closing && paragraphTags.contains(name) ? 2 : 1
                    var have = 0
                    while have < 2, have < out.count, out[out.count - 1 - have] == 0x0A { have += 1 }
                    if !out.isEmpty { out += [UInt8](repeating: 0x0A, count: max(0, want - have)) }
                }
                continue
            }
            if c == 0x26 {
                var j = i + 1
                while j < n, j - i <= 10, u[j] != 0x3B, u[j] != 0x20, u[j] != 0x26 { j += 1 }
                if j < n, u[j] == 0x3B, j > i + 1 {
                    let ent = String(decoding: u[(i + 1)..<j], as: UTF8.self)
                    var rep: String?
                    if ent.hasPrefix("#") {
                        let num = ent.dropFirst()
                        let v = (num.first == "x" || num.first == "X") ? UInt32(num.dropFirst(), radix: 16) : UInt32(num)
                        if let v, v != 0, let sc = Unicode.Scalar(v) { rep = String(Character(sc)) }
                    } else {
                        rep = entities[ent] ?? entities[ent.lowercased()]
                    }
                    if let rep { out += Array(rep.utf8); i = j + 1; continue }
                }
            }
            if c == 0x20 || c == 0x09 || c == 0x0D || c == 0x0A {
                if let l = out.last, l != 0x20, l != 0x0A { out.append(0x20) }
            } else {
                out.append(c)
            }
            i += 1
        }
        var lines: [String] = []
        var blank = false
        for line in String(decoding: out, as: UTF8.self).split(separator: "\n", omittingEmptySubsequences: false) {
            let t = line.trimmingCharacters(in: .whitespaces)
            if t.isEmpty {
                if !blank, !lines.isEmpty { lines.append("") }
                blank = true
            } else {
                lines.append(t)
                blank = false
            }
        }
        return lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    // MARK: the MIME walk

    struct Headers {
        var fields: [(name: String, value: [UInt8])] = []
        func raw(_ name: String) -> String? {
            fields.first(where: { $0.name == name }).map { headerString($0.value) }
        }
        func text(_ name: String) -> String? { raw(name).map { decodeWords($0) } }
    }

    fileprivate static func parseHeaders(_ buf: [UInt8], _ r: Range<Int>) throws -> (Headers, Int) {
        var h = Headers()
        var pos = r.lowerBound
        var lines = 0
        var current: (name: String, value: [UInt8])?
        func flush() { if let c = current { h.fields.append(c); current = nil } }
        try buf.withUnsafeBufferPointer { p in
            while pos < r.upperBound {
                let scanEnd = min(r.upperBound, pos + maxHeaderBytes + 1)
                var e = pos
                if let base = p.baseAddress, let hit = memchr(base + pos, 0x0A, scanEnd - pos) {
                    e = base.distance(to: hit.assumingMemoryBound(to: UInt8.self))
                } else {
                    e = scanEnd
                    if e < r.upperBound { throw MailEmlxError.tooLarge }
                }
                var lineEnd = e
                if lineEnd > pos, p[lineEnd - 1] == 0x0D { lineEnd -= 1 }
                let next = min(e + 1, r.upperBound)
                if lineEnd == pos { flush(); pos = next; return }
                lines += 1
                if lines > maxHeaderLines || next - r.lowerBound > maxHeaderBytes { throw MailEmlxError.tooLarge }
                let line = Array(p[pos..<lineEnd])
                if (line[0] == 0x20 || line[0] == 0x09), current != nil {
                    current?.value += line
                } else if let colon = line.firstIndex(of: 0x3A), colon > 0,
                          !line[..<colon].contains(where: { $0 == 0x20 || $0 == 0x09 }) {
                    flush()
                    let rest = line[(colon + 1)...]
                    let blank: (UInt8) -> Bool = { $0 == 0x20 || $0 == 0x09 }
                    let from = rest.firstIndex(where: { !blank($0) }) ?? rest.endIndex
                    let to = rest.lastIndex(where: { !blank($0) }).map { $0 + 1 } ?? from
                    current = (String(decoding: line[..<colon], as: UTF8.self).lowercased(), Array(rest[from..<max(from, to)]))
                }
                pos = next
            }
            flush()
        }
        return (h, pos)
    }

    fileprivate final class Walker {
        let buf: [UInt8]
        var parts = 0
        var plain: [String] = []
        var html: [String] = []
        var plainBytes = 0
        var htmlBytes = 0
        var truncated = false
        var attachments: [MailEmlxAttachment] = []
        var top = Headers()
        /// A text/plain or text/html body part Mail emptied out.
        var emptiedPlain = false
        var emptiedHTML = false

        let partial: Bool

        init(buf: [UInt8], partial: Bool) {
            self.buf = buf
            self.partial = partial
        }

        func walk(_ range: Range<Int>, depth: Int) throws {
            parts += 1
            if parts > MailEmlx.maxParts { throw MailEmlxError.tooLarge }
            let (h, bodyStart) = try MailEmlx.parseHeaders(buf, range)
            if depth == 0 { top = h }
            let ct = MailEmlx.splitStructured(h.raw("content-type") ?? "text/plain")
            let ctParams = MailEmlx.resolveParams(ct.params)
            let kind = ct.main.split(separator: "/", maxSplits: 1).map(String.init)
            let type = kind.first ?? "text"
            let subtype = kind.count > 1 ? kind[1] : "plain"
            let body = bodyStart..<range.upperBound

            if type == "multipart" {
                if depth == 0, subtype == "encrypted" { throw MailEmlxError.unsupported }
                if depth + 1 > MailEmlx.maxDepth { throw MailEmlxError.tooLarge }
                guard let boundary = ctParams["boundary"], !boundary.isEmpty,
                      boundary.utf8.count <= MailEmlx.maxBoundaryBytes else { throw MailEmlxError.malformed }
                let before = (emptiedHTML: emptiedHTML, plain: plain.count)
                for child in try split(body, boundary: Array(boundary.utf8)) {
                    try walk(child, depth: depth + 1)
                }
                // the plain alternative is the same text, so an emptied html
                // one costs nothing; anywhere else it may be the message
                if subtype == "alternative",
                   plain[before.plain...].contains(where: { !$0.allSatisfy(\.isWhitespace) }) {
                    emptiedHTML = before.emptiedHTML
                }
                return
            }
            if depth == 0, ct.main == "application/pkcs7-mime" || ct.main == "application/x-pkcs7-mime" {
                throw MailEmlxError.unsupported
            }

            let disp = MailEmlx.splitStructured(h.raw("content-disposition") ?? "")
            let dispParams = MailEmlx.resolveParams(disp.params)
            var filename = dispParams["filename"] ?? ctParams["name"]
            if let f = filename { filename = MailEmlx.decodeWords(f) }
            if filename?.isEmpty == true { filename = nil }
            let cte = (h.raw("content-transfer-encoding") ?? "").trimmingCharacters(in: .whitespaces).lowercased()
            let isBody = type == "text" && (subtype == "plain" || subtype == "html")
                && filename == nil && disp.main != "attachment"

            // emptied out by Mail (a .partial.emlx): no body, the encoded length in a header
            let appleLength = MailEmlx.appleContentLength(h.raw("x-apple-content-length"))
            let emptied = partial && h.raw("x-apple-content-length") != nil && MailEmlx.isBlank(buf, body)
            if isBody {
                if emptied {
                    if subtype == "html" { emptiedHTML = true } else { emptiedPlain = true }
                }
                try addText(body, cte: cte, charset: ctParams["charset"], html: subtype == "html")
                return
            }
            var name = filename ?? ""
            if name.isEmpty {
                if ct.main == "message/rfc822", let (inner, _) = try? MailEmlx.parseHeaders(buf, body),
                   let s = inner.text("subject"), !s.isEmpty {
                    name = s + ".eml"
                } else if ct.main == "message/rfc822" { name = "message.eml" } else { name = "attachment" }
            }
            let size = emptied ? appleLength.map { MailEmlx.emptiedSize($0, cte: cte) } ?? 0
                : decodedSize(body, cte: cte)
            attachments.append(MailEmlxAttachment(name: MailEmlx.displayName(name),
                                                  index: attachments.count, size: size))
        }

        /// Counted from the encoded bytes; nothing is decoded or buffered, so a
        /// huge attachment costs time, not memory, and is listed with its size.
        func decodedSize(_ r: Range<Int>, cte: String) -> Int {
            let size: Int
            switch cte {
            case "base64": size = MailEmlx.base64Size(buf, r)
            case "quoted-printable":
                size = MailEmlx.quotedPrintableSize(buf, r)
            default: size = r.count
            }
            return size
        }

        func addText(_ r: Range<Int>, cte: String, charset: String?, html: Bool) throws {
            let used = html ? htmlBytes : plainBytes
            let room = MailEmlx.maxBodyDecodedBytes - used
            if room <= 0 { truncated = true; return }
            var bytes: [UInt8]
            var cut = false
            switch cte {
            case "base64": (bytes, cut) = MailEmlx.base64Decode(buf[r], limit: room)
            case "quoted-printable": (bytes, cut) = MailEmlx.quotedPrintableDecode(buf[r], limit: room)
            case "", "7bit", "8bit", "binary":
                cut = r.count > room
                bytes = Array(buf[r.lowerBound..<(r.lowerBound + min(r.count, room))])
            default: throw MailEmlxError.unsupported
            }
            if cut {
                truncated = true
                // a cut inside a UTF-8 sequence would fail a strict decode
                var drop = 0
                while drop < 3, drop < bytes.count, bytes[bytes.count - 1 - drop] & 0xC0 == 0x80 { drop += 1 }
                if let lead = bytes.count > drop ? bytes[bytes.count - 1 - drop] : nil, lead >= 0xC0 { bytes.removeLast(drop + 1) }
            }
            if html { htmlBytes += bytes.count } else { plainBytes += bytes.count }
            let text = MailEmlx.decodeText(bytes, charset: charset).replacingOccurrences(of: "\r\n", with: "\n")
            if html { self.html.append(MailEmlx.stripHTML(text)) } else { plain.append(text) }
        }

        /// The parts between delimiter lines; a multipart that does not end
        /// with its closing delimiter is `truncated`.
        func split(_ body: Range<Int>, boundary: [UInt8]) throws -> [Range<Int>] {
            let delim = [0x2D, 0x2D] + boundary
            var found: [Range<Int>] = []
            var partStart: Int?
            var closed = false
            var pos = body.lowerBound
            try buf.withUnsafeBufferPointer { p in
                while pos < body.upperBound {
                    var e = body.upperBound
                    if let base = p.baseAddress, let hit = memchr(base + pos, 0x0A, body.upperBound - pos) {
                        e = base.distance(to: hit.assumingMemoryBound(to: UInt8.self))
                    }
                    var match = e - pos >= delim.count
                    if match { for k in 0..<delim.count where p[pos + k] != delim[k] { match = false; break } }
                    if match {
                        var rest = pos + delim.count
                        let isClose = rest + 1 < e + 0 && p[rest] == 0x2D && p[rest + 1] == 0x2D
                        if isClose { rest += 2 }
                        var clean = true
                        for k in rest..<e where p[k] != 0x20 && p[k] != 0x09 && p[k] != 0x0D { clean = false; break }
                        if clean {
                            if let s = partStart {
                                var pe = pos
                                if pe > s, p[pe - 1] == 0x0A { pe -= 1; if pe > s, p[pe - 1] == 0x0D { pe -= 1 } }
                                found.append(s..<pe)
                                if found.count > MailEmlx.maxParts - parts { throw MailEmlxError.tooLarge }
                            }
                            if isClose { closed = true; return }
                            partStart = min(e + 1, body.upperBound)
                        }
                    }
                    pos = e + 1
                }
            }
            guard closed else { throw MailEmlxError.truncated }
            return found
        }

        func result() throws -> MailEmlxMessage {
            var recipients: [String] = []
            for f in top.fields where f.name == "to" {
                for a in MailEmlx.parseAddresses(MailEmlx.headerString(f.value)) { recipients.append(a.address) }
                if recipients.count > MailEmlx.maxRecipients { throw MailEmlxError.tooLarge }
            }
            var from = ""
            if let raw = top.raw("from"), let a = MailEmlx.parseAddresses(raw).first {
                from = a.name.isEmpty ? a.address : "\(a.name) <\(a.address)>"
            }
            var received: Date?
            if let r = top.raw("received"), let semi = r.lastIndex(of: ";") {
                received = MailEmlx.parseDate(String(r[r.index(after: semi)...]))
            }
            let plainText = plain.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
            var text = plainText.isEmpty ? html.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines) : plainText
            var cut = truncated
            if text.utf8.count > MailEmlx.maxBodyChars, text.count > MailEmlx.maxBodyChars {
                text = String(text.prefix(MailEmlx.maxBodyChars))
                cut = true
            }
            let emptied = emptiedPlain || emptiedHTML
            return MailEmlxMessage(subject: top.text("subject") ?? "", from: from, to: recipients,
                                   date: top.raw("date").flatMap { MailEmlx.parseDate($0) },
                                   dateReceived: received, body: text, bodyTruncated: cut,
                                   attachments: attachments, bodyEmptied: emptied)
        }
    }
}
