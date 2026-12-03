# Decisions — herdr

Why each change to this component was made. Read this before changing the component;
append an entry after landing a change. A few lines per entry, not an essay.

## Template

- **Date:** YYYY-MM-DD
- **Problem:** what was wrong or what was needed
- **Change:** what was done
- **Why this approach:** why this way, and what was rejected
- **Tested:** what it was tested against, and what happened
- **If reverted:** what breaks

## Entries

## 2026-12-03 — consume the Behold liveness snapshot for agent status (swarm-upov)

- **Problem:** agent status came only from terminal tail pattern matching
  (`src/detect/mod.rs::detect_state`). A lane waiting on a hung subprocess keeps its spinner
  animating, so herdr reported `working` for a lane that had written nothing for 2h (w89: a test
  "running" 62 min, pi at 1.9% CPU). The status described the screen, not the work.
- **Change:** new `src/liveness.rs` reads `~/.local/state/behold/liveness.json` (path override:
  `HERDR_LIVENESS_SNAPSHOT`, otherwise `$HOME/.local/state/behold/liveness.json`), cached and
  re-read at most once per second. An entry is authoritative only while fresh: its own
  `observedAt` (falling back to the document `observedAt`) must be no more than 90s old.
  Entries are keyed by pane id (`w89:p1`); lookup also honours `evidence.pane` and, for the
  design document's sample shape, an unadorned workspace-keyed entry. A fresh `state: "stuck"`
  reports the additive `AgentStatus::Stalled` (JSON `"stalled"`) instead of `working` and exposes
  `stalled_seconds` (JSON integer, absent otherwise) = `evidence.quietSeconds`, or the minimum of
  `sessionAgeSeconds`/`worktreeAgeSeconds` when the daemon did not publish it, so callers
  threshold the age themselves. A fresh `state: "dead"` reports the additive
  `AgentStatus::Dead` (JSON `"dead"`). Applied at the read path (`pane_metadata`, so
  `agent get`/`agent list`/`pane get` all agree). Everything else — no file, unreadable file,
  stale entry, missing timestamp, `working`/`idle`/`unknown` — leaves the screen-derived status
  exactly as it was, so a machine without the daemon is unchanged.
- **Why consume rather than derive:** the operator's design contract
  (`/home/bitnom/.local/state/yellowstone/behold-liveness/design.md`) makes the Behold daemon the
  single liveness derivation; herdr, Overlord and rez consume the same snapshot. A second
  derivation in Rust is the defect being fixed, not a fallback: two derivations that disagree is
  how a hung lane looks healthy. Screen detection stays as the fallback it already was, and a
  fresh stall overrides it — the fallback fills gaps, it does not veto. Rejected: a `Stalled`
  variant on `detect::AgentState` pushed into `terminal.state`, which would make the screen
  detection pipeline own an external verdict, fire state-change events for a polled input, and
  force arbitration against hook authority and the persistence codecs for no contract benefit.
- **Tested:** rustfmt parse/format check clean (`rustfmt --edition 2021 --check`). The cargo test
  run was still blocked when this landed: the shared Fly build box is stopped and `fly machine
  start` is refused with "your account has overdue invoices", and local builds are out of scope
  for this tree. Pending on the box: `cargo remote-3000 -r fly -d 1.96.1 -- test --package herdr`.
  Directions the committed tests assert: fresh `stuck` + working chrome => `stalled` with the age
  (pane metadata and `agent get`); fresh `working` => `working`, no stall flag; no snapshot at all
  => today's status; stale snapshot => falls back instead of freezing on the old verdict; fresh
  `dead` => not running; `unknown`/malformed/future-schema => unchanged; pane-id keys do not leak
  between sibling panes.
- **If reverted:** herdr reports `working` for a hung lane whenever the stale screen shows a
  spinner, and consumers lose the `stalled`/`dead` statuses and `stalled_seconds`.
