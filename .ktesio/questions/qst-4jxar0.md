+++
id = "qst-4jxar0"
kind = "question"
title = "A blocked crawl writes crawl-state.json with state blocked, a reason token and a probe token, leaves failur..."
created = "2026-12-09"
links = ["depends_on:int-s3zjz1"]
tags = ["unattended"]
+++

A blocked crawl writes crawl-state.json with state blocked, a reason token and a probe token, leaves failures untouched, so it never engages the failure backoff

Recommended: reason and probe keys beside window; failures unchanged
