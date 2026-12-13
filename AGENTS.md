<!-- ktesio-build:begin (managed by `ktb init`) -->
## Ktesio Build

This repo runs on Ktesio Build. Use its skills and tools for all work here:

- Code changes (features, fixes, refactors): the `ktb-build` skill. Edit outside it only when the user asks for a one-off edit.
- Context: start from the ktesio `status` (its `next` says what to do) and `pack` tools, not broad repo reads (no MCP: `ktb <tool> --json`).
- Decisions: `recall` before deciding again, `record` what you decide.
- `ktb-shape` for a new product, big feature or broad goal (a release), `ktb-sync` after a pull or branch switch, `ktb-help` when unsure.
- Don't run other workflow frameworks (BMAD, SpecKit) here; `ktb-migrate` imports them.
<!-- ktesio-build:end -->
