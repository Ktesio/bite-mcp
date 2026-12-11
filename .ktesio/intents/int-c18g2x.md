+++
id = "int-c18g2x"
kind = "intent"
title = "Mail reads come from Mail's own files: milliseconds, no Mail app running, with Apple Events kept for writes and as..."
created = "2026-12-11"
links = ["depends_on:int-bc6pqk", "depends_on:int-gjwx9v", "depends_on:int-p4r0ks", "depends_on:int-20h904", "depends_on:int-x6p2nj"]
tags = ["confirmed", "mail", "goal"]
+++

...the fallback

Why: Mail through Apple Events needs Mail running and answers one event at a time, so the index took hours or days to fill and every read could stall; Apple offers no public read API (checked 2026-12-11), so bite reads Mail's own files read-only behind a runtime schema check and falls back when anything is not as expected (dec-wchc5x, dec-b2f2p9, dec-bjyev8). For Islam and anyone who searches mail through an agent. Parts in build order: the probe and the honest `mail_disk` state; metadata reads; bodies and attachments; the disk-fed index; the 0.7.0 release.
Out of scope: any write to Mail's files; Mail writes by any route but Apple Events; the sites' re-capture.
