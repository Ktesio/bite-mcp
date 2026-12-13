+++
id = "dec-ym3naw"
kind = "decision"
title = "The crawl state's blocked keys are `reason` and `probe`, beside `window`, and failures stay as they were"
created = "2026-12-09"
links = ["implements:int-s3zjz1", "depends_on:dec-39q2g1"]
supersedes = ["qst-4jxar0"]
tags = ["unattended", "schema", "permissions"]
+++

Settles qst-4jxar0 as dec-39q2g1 recorded it on 2026-12-09, while nobody could answer, and as built in ddb7d83: a blocked crawl writes `state` `blocked` with a `reason` token and a `probe` token beside `window`, leaves `failures` untouched, and exits after one attempt. The worker only writes the three reasons of its vocabulary; the status and the daemon read both keys only as tokens. Kept as the recommended answer of the open question.
