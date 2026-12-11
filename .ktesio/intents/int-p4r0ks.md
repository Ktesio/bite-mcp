+++
id = "int-p4r0ks"
kind = "intent"
title = "A message's body and attachments are read from its .emlx file, falling back to Apple Events when the file is partial..."
created = "2026-12-11"
tags = ["confirmed", "mail", "public-api", "security"]
+++

...or missing

Why: `mail_message_get` needs a message's headers, body and attachment list; on disk they are in a `.emlx` file (a byte-count line, the MIME message and a trailing property list). For anyone reading a message through an agent.
Out of scope: saving, sending or changing anything; attachment content (saving an attachment stays on Apple Events).
ac1: `mail_message_get` returns headers, the plain-text body and the attachment names and sizes parsed from a fixture `.emlx`, with `source: "disk"` and the same shape as the Apple Events path; table tests cover multipart/alternative, quoted-printable and base64 bodies, non-UTF-8 charsets, an inline image and a message with no text part.
ac2: a `.partial.emlx`, a missing file or a message not downloaded yet falls back to Apple Events with a reason token, never an error to the caller.
ac3: a hostile or malformed file (a declared length larger than the file, a truncated MIME part, deeply nested multipart, a huge header) is refused with bounded memory and falls back; tests pin each, with the size bounds named constants.
ac4: the disk path never writes and never follows a link out of Mail's folder: a path from the database that escapes the Mail folder (dot-dot, a symlink) is refused and falls back; tested.
