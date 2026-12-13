+++
id = "dec-6vkj2m"
kind = "decision"
title = "The next release is 0.6.0 and carries the whole indexer goal; it is cut and published once every part is merged and..."
created = "2026-12-08"
links = ["implements:int-41hzr6"]
tags = ["confirmed", "release", "goal", "release"]
+++

...main is green

Islam's choice, when asked on 2026-12-08 after the login item slice was built. One release for the whole goal (int-41hzr6: the tick loop, the login item, status, permissions, Notes and Messages, resilience) as 0.6.0, over shipping the first two parts now; today's version is 0.5.0. When the last part has merged and main is green: fold the changelog's Unreleased section, bump the version in a release PR, tag `v0.6.0` (which builds, tests, publishes to crates.io and creates the GitHub release), and re-capture `bite --help` on ktesio.dev and ktesio.com, whose `setup` and `daemon` rows changed.
