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

## 2026-12-30 — the headless test harness removes the scratch directory it creates (swarm-bblw9)

- **Problem:** `test_headless_server_with_event_hub` created a `hh-<pid>-<nanos>` directory in the system temp dir for the client socket, and nothing ever removed it. The socket inside was unlinked when the server dropped; the empty directory stayed. Measured 2026-12-30 on vici: 7,456 such directories, the oldest from 2026-11-05, every one of them an inode the filesystem had to keep. The filesystem said nothing about it, because a directory nobody names is a directory nobody can reclaim. `hh-` appeared exactly once in the herdr source — the creation site — so there was no removal anywhere in the tree.
- **Change:** the server now owns the directory it was given. `HeadlessServer` carries `owned_client_socket_dir: Option<PathBuf>`, a `#[cfg(test)]` field (the struct already had one, for `host_shutdown_probe`), and its `Drop` removes the directory after `cleanup_sockets()` has unlinked the socket. The test harness sets it to the scratch directory it created; production leaves it `None`, because production puts the client socket in the shared runtime directory and nothing extra may be removed on shutdown. The lifetime is the server's, so the directory goes even when a test panics — a `Drop` guard, not an end-of-function cleanup.
- **Why this approach:** the directory cannot be a per-test temporary, because two servers can be alive at once in one test (`native_graphics.rs` builds an `exact` and a `revised` server side by side) and the socket path has to be private to its server. The alternative was a process-lifetime registry cleaned at exit, which leaves the directories on disk for the whole run and needs a process-exit hook; the server's own `Drop` is already the right place, because the directory exists exactly as long as the socket inside it does. A production field rather than a `#[cfg(test)]` one was rejected: the ownership is a property of the server, not of the build, and `Option<PathBuf>` with a documented meaning is clearer than a field that exists in some builds and not others.
- **Tested:** `server::headless::tests::the_test_server_removes_the_scratch_directory_it_created` — the directory exists while the server is alive and is gone once the server drops — passes, and it was checked against the pre-fix shape: with the removal reverted the same test FAILS with "the scratch directory survived the server that created it", so the check is not vacuous. `scripts/test_headless_test_scratch_cleanup.py` is the out-of-process control: it runs that test with TMPDIR pointed at a directory it owns, counts what survives, asserts the probe test actually ran, and carries the pre-fix shape — a directory created and never removed — as its own control; 2 checks. The whole headless server suite is green: `cargo nextest run -E 'test(/^server::headless::tests::/)'` reports 187 tests run, 187 passed.
- **If reverted:** the directories come back, one per headless server the suite builds, and nothing in the tree removes them. The Rust test fails and the merge gate would catch it. The 7,456 directories already on disk were reclaimed separately, under the operator's grant, and are not recoverable.

## 2026-12-17 — retry Pi capability negotiation without downgrading (swarm-8bvkt)

- **Problem:** a lost initial ping was cached as unsupported, so a verified-capable server could receive an unverified session report forever. Verified rejection was silent. This is a reproduced isolated failure, not a proven cause of the live wE:p1 incident.
- **Change:** cache capability only after a valid pong; on transport/malformed response defer reporting and retry once per subsequent session event. A verified-capable server never gets a legacy session report, including for an ID-only reference. Log one generic rejection warning without server text or session paths; retain reporter PID verification and bump Pi integration version to 10.
- **Why:** an unknown transport outcome is not explicit lack of support. Old servers returning pong without the capability retain legacy reporting; retrying per event is bounded and avoids a timer/retry loop. Rejected silent downgrade and logging arbitrary response text.
- **Tested:** socket fixture red before fix for dropped ping and silent verified rejection; integration asset suite exercises retry, explicit unsupported, ID-only no downgrade, rejection privacy and no fallback, plus existing cases. No live relaunch or Rust build performed under the task gate.
- **If reverted:** a transient negotiation failure again locks the process into legacy reporting, and verified refusals become silent.

## 2026-12-14 — `agent prompt` accepts a currently externally reported agent (route B, swarm-3k7g.2)

- **Problem:** an externally reported Starla lane (`starla-pilot-1`, pane `wCX:p8` on herdr 0.9.5)
  reports itself with `pane report-agent` (display-only authority). Every prompt path refused it
  pre-write: by name `resolve_agent_target` matched only herdr-assigned `agent_name`, so the
  reported label was `agent_not_found`; by pane, `validate_agent_prompt` refused `agent_not_ready`
  because `effective_known_agent()` is None (the label parses to no known Agent) and then required
  `runtime_hosts_agent`, which needs that known Agent to match the foreground — a python wrapper /
  starla child herdr does not identify. `agent explain` was likewise `agent_explain_unavailable`
  (out of scope here).
- **Change:** route B. `resolve_agent_target`'s name arm also matches `effective_agent_label`,
  mirroring `resolve_terminal_target` (pane arm stays gated by `target_is_agent`; ambiguity stays
  `single_terminal_match`). `validate_agent_prompt`: `expected_agent` is now `Option<Agent>`;
  when it is None the reported path requires `self_reported_agent_active()` (a current program
  status or custom unknown-label hook authority — not label presence alone, so a stale label on an
  exited agent still refuses) and skips ONLY `runtime_hosts_agent`. Blocked, launch-pending,
  runtime-exists, `validate_agent_input`, and `agent_info` Some are shared by both paths.
  `ValidatedAgentPrompt.expected_agent` is `Option`; the GithubCopilot-focus and (Windows) Codex
  submit special cases fire only on `Some`. Known-agent behavior is unchanged.
- **Why route B over route A:** route A (an `Agent::Starla` detection variant + foreground
  identification) was rejected by the leader: the reported label is `starla-pilot-1`, not a bare
  label a new variant parses, and foreground identification of a wrapper/child process is fragile.
  Route B is generic for every externally reported harness and mirrors the resolution
  `resolve_terminal_target` already had. The `swarm-72vu` invariant is preserved: every refusal
  stays inside `validate_agent_prompt`, before any write, with the same codes;
  `test/verify-agent-not-ready-prewrite.sh` is green on the new shape (7 emissions, all audited).
  `agent explain` is untouched: it has no known Agent to explain for a reported label, and no
  prompt-path consumer depends on it.
- **Tested (RED first, degraded-local):** tests-only run against unmodified source: 30 run / 24
  passed / 6 failed (rc=100, 67s) — by-label resolve, duplicate-label ambiguity, prompt by name,
  prompt by pane, AgentGet by label, and blocked-reported (which failed as `agent_not_found`
  before reaching the blocked guard). After the change: `reported` filter 30/30; targeted batch
  (unlabeled_shell, agent_prompt, agent_send_keys, terminal_target, a_prompt_into) 25/25;
  `bash test/verify-agent-not-ready-prewrite.sh` rc=0. One pre-existing arm retargeted, not
  weakened: `agent_prompt_sends_text_then_delays_enter` used `"opencode"` as its "wrong target",
  but "opencode" is that fixture pane's own detected-agent label — it resolved only because the
  old resolver ignored labels. The arm now uses a genuinely unknown name and still pins
  `agent_not_found` + zero writes. Full suite: nextest 4255 run / 4255 passed / 0 failed /
  17 skipped (42s), then `just maintenance-test`, `ui-hot-path-architecture-test`,
  `integration-assets-test`, `docs-contract-test` all passed; clippy rc=0 (only pre-existing
  warnings). Build: degraded-local (Fly builder suspended), toolchain 1.96.1 via
  `env -u RUSTUP_TOOLCHAIN PATH=$HOME/.cargo/bin:$PATH`, `ZIG=.../zig/0.16.0/zig`.
- **Not proven here:** the known-foreground-mismatch refusal at App level — the test-runtime seam
  makes `runtime_hosts_agent` return true for any expected agent (no child pid), and no spawnable
  foreground-job seam exists at this layer, so that branch is unchanged code without a new App
  test. Live delivery on a respawned `starla-pilot-1` (prompt by name and by pane, exact sentinel)
  is the leader's live-handoff verify, not this commit's.
- **If reverted:** externally reported agents are unpromptable again — `agent_not_found` by name,
  `agent_not_ready` by pane — and `agent prompt --wait` cannot poll them (its AgentGet preflight
  resolves through the same resolver).

## 2026-12-04 — a key press is refused while no agent has taken the terminal (swarm-xg9u)

- **Problem:** `agent prompt` learned to preflight the pty's line discipline (swarm-bykl, above);
  the send-keys door did not. The bead that tracked the remainder recommended leaving it, on the
  premise that herdr already refused and other writers were on their own. That premise was false
  as measured: `handle_agent_send_keys` called `validate_agent_input` ZERO times (its only
  callsite is in `validate_agent_prompt`), so a key press into a pty still in canonical/echo mode
  was echoed by the kernel, read by a shell or a still-booting harness, and answered `ok`. The
  callers left on that door are exactly the ones with no retry helper. Measured
  (`grep -rln send-keys home/.overlord/tools scripts`): 16 files, of which 10 use the literal
  `agent send-keys` — slash-command delivery in `rollout-modes.sh`, `defer-mode-reapprove.py`,
  `broadcast-to-fleet.py`; interrupt/quit in `self-restart.sh`, `migrate-lane.sh`,
  `migrate-unnamed-lane.sh`, `relaunch-lane.sh`, `relaunch-lane-monorepo.sh` (which also uses the
  raw `pane send-keys`), `seed-role-records.sh`, `submit-stuck-drafts.sh` — and 6 reach it through
  their own invocation form (`restart-fleet.py`, `prompt-watch.py`, `reconcile-mode.py`,
  `propagate-mode-change.py`, `undo-self.py`, `lane-supervise`).
- **Change:** `handle_agent_send_keys` refuses with `agent_send_keys_not_ready` when the pty's
  line discipline says no interactive agent is reading it, using the existing predicate
  (`PtyInputGuard::validate_agent_input`) — the predicate is shared, the answer is not. The check
  sits after key validation and after `runtime_hosts_agent`, before the single `try_send_bytes`,
  so a refused key press writes nothing. `AGENT_TERMINAL_NOT_READY` is now door-neutral ("input
  would be echoed, not delivered") because both doors quote it; the send-keys CLI `after_help` and
  `docs/next/website/src/content/docs/cli-reference.mdx` say when the code appears.
- **Why this cannot refuse a shell or a composer:** the check is reached only once
  `runtime_hosts_agent` has proved the AGENT BINARY is the pane's foreground job. A pane sitting at
  a shell prompt is refused earlier by the existing `effective_known_agent` / foreground checks
  (unchanged), and a human typing into a live TUI's composer is in raw mode, so it is accepted.
  What the check actually covers is the boot window — agent in the foreground, terminal not yet
  taken — which is precisely where the keystrokes were being lost. The interrupt flows
  (`ctrl+c` twice from `restart-fleet.py`, `self-restart.sh`, `migrate-*.sh`) target a live agent
  in raw mode and keep working; if an agent has released the tty while remaining the foreground
  job, those keys were already being discarded, so the refusal reports a loss that existed.
- **Why a second code instead of `agent_not_ready`:** `agent_not_ready` is the code
  `~/.overlord/tools/prompt-deliver.sh` RE-ATTEMPTS (swarm-72vu). A keys refusal that borrowed it
  would look retryable to that helper and would make "one code, one meaning" false for every
  reader of the contract. Callers can now tell a refused key press from a refused prompt without
  parsing a message; the remedy (wait until the agent owns the terminal) is the same on both doors,
  and anything written later for keys can retry this code instead, safely, because it is pre-write.
- **Why `pane.send_keys` is untouched:** it is the raw pane-level door, with no agent precondition
  and callers that legitimately type into an ordinary shell (`relaunch-lane-monorepo.sh` uses
  `pane send-keys <pane> Enter`). Refusing a canonical pty there would refuse an operator's shell;
  the agent door is where "the pane is claimed by an agent that has not taken it" is knowable.
  `pane run` / `pane send-text` are likewise unchanged.
- **Tested:** `platform/agent_input_tests.rs` drives `agent.send_keys` through the same
  `handle_api_request` dispatch the server uses, against a REAL pty: with the slave in
  canonical+echo (the booting state) the answer is `agent_send_keys_not_ready`, the message names
  canonical/echo, and the slave side reads ZERO bytes; flipping that same pty to raw mode, the same
  call is accepted and the keys arrive (`ESC[A` then the line ending ICRNL produces from Enter).
  A third test, `the_slave_side_instrument_reports_bytes_that_are_actually_written`, writes bytes
  to the master directly and requires the slave read to see them — without it a "zero bytes"
  assertion on a canonical pty could be a property of the instrument rather than of the refusal.
  `test/verify-agent-not-ready-prewrite.sh` is extended to audit the new code (emitted, only from
  `handle_agent_send_keys`, before that function's first write) and to pin both new evidence tests
  by name; mutation-tested four ways, each reverted afterwards with the tree returning green:
  (M1) a second `agent_send_keys_not_ready` after the write — caught as post-write; (M2) the code
  renamed — caught as disappeared; (M3) the code emitted from `validate_agent_prompt` — caught as
  un-audited; (M4) the instrument test renamed away — caught as a lost proof. The prompt path's
  own evidence and `home/.overlord/tools/test_prompt_deliver.py` (10 tests) stay green.
- **Build:** degraded-local (the Fly builder is suspended for overdue invoices), toolchain 1.96.1
  via `env -u RUSTUP_TOOLCHAIN PATH=$HOME/.cargo/bin:$PATH` (the ambient `RUSTUP_TOOLCHAIN=1.99.0`
  overrides `rust-toolchain.toml`), `ZIG=$HOME/.local/share/mise/installs/zig/0.16.0/zig`,
  `just test` with nextest's `--no-fail-fast`. Full suite green: nextest 4215 run / 4215 passed /
  0 failed / 17 skipped (31.9s, first test-profile build 3m20s, `target/` 5.9G), then the
  maintenance, ui-hot-path-architecture, integration-assets and docs-contract recipes passed.
- **What this does NOT prove:** the termios predicate itself (bykl's tests own that); that a
  `pi` boot window has exactly this length; anything on Windows, where the guard is still the
  no-op stub — the fact is a Unix line-discipline fact; and that every caller reacts well to the
  new code. Where a caller fails loudly it is `broadcast-to-fleet.py`, which returns
  `clear input: …` instead of typing into a booting pane and later reporting "palette did not
  highlight" — the delivery was already lost, so a named refusal is the better failure.
- **If reverted:** key presses are silently typed into a booting pane again, on the paths that
  have no retry helper — slash-command delivery and lane interrupts — and `agent send-keys`
  reports `ok` for a delivery the kernel ate.

## 2026-12-04 — `agent_not_ready` is a pre-write refusal, and a shell tool bets on it (swarm-72vu)

- **Problem:** `agent prompt` answers `agent_not_ready` while a pane's pty is still canonical/echoing
  (swarm-bykl, 295e7ed5). `~/.overlord/tools/prompt-deliver.sh` (swarm-plzb, merged 5746e8870)
  RE-ATTEMPTS that answer and nothing else, so the delivery patience the whole fleet now uses rests
  on one unstated property: the refusal is emitted before any byte is written. The shell layer
  cannot re-verify it — it only trusts the error's name. If that error ever grows a SECOND cause
  that fires after the write, every wake, nudge, compaction and newly spawned lane's first prompt
  becomes a possible DUPLICATE TURN, silently: the receipt is honest, the turn just runs twice.
- **The invariant:** **`agent_not_ready` means "nothing was written, retrying is safe"**. It is not
  "the agent is busy" and not "the request was rejected"; those may follow a write. Any new cause
  of this code that can fire after input reaches the pty is a breaking change to a consumer outside
  this crate.
- **The dependent:** `~/.overlord/tools/prompt-deliver.sh` (mirror `home/.overlord/tools/`). It
  retries only this code, exits 1 with the quoted refusal when its bound runs out, and exits 3
  without retrying anything else. Both `agent prompt`'s boot-window refusal and anything a future
  caller routes through the same helper depend on this section.
- **Audit of every emit site** (2026-12-04, `grep -rn agent_not_ready src/apps/herdr/src`), all
  pre-write:
  - `app/api/agents.rs:179` — no agent record (`effective_known_agent()` is None). In
    `validate_agent_prompt`, which runs before `submit_agent_prompt` and contains no write.
  - `app/api/agents.rs:182` — a managed launch is still pending. Same function, same ordering.
  - `app/api/agents.rs:190` — the agent is no longer the pane's foreground process. Same function.
  - `app/api/agents.rs:204` — `validate_agent_input` refused the line discipline (the termios fact).
    Same function; proven end-to-end by `a_prompt_into_a_booting_harness_is_refused_and_writes_
    nothing`, which reads the SLAVE side of a real pty after the refusal and requires zero bytes.
  - `app/api/agents.rs:425`, `:431` — `handle_agent_send_keys`: no agent / not the foreground
    process. Both precede the single `try_send_bytes` in that function. Not retried by anything
    today (send-keys is not routed through prompt-deliver), and note this path does NOT consult the
    line discipline: keys are typed into a booting pane. **(Amended 2026-12-04, swarm-xg9u: that
    last clause stopped being true the same day — `handle_agent_send_keys` now preflights the same
    predicate under its own code `agent_send_keys_not_ready`, so keys are refused rather than
    typed into a booting pane. The line numbers in this audit predate that edit; see the
    swarm-xg9u entry at the top.)**
  - `app/api/agents.rs:456`, `:459` — the `fn agent_not_ready` constructor itself: a message.
  - `cli/agent.rs:441` — `agent start`'s own poll outcome, emitted when the started agent is
    `blocked`. This is a CLI result, not a prompt refusal, and its "write" is the launch that has
    already happened; prompt-deliver never runs `agent start`, so it cannot be confused with the
    retryable case. It is listed so nobody has to rediscover that it is out of scope.
  - `platform/unix_common.rs:672`, `:707` — the reason string and its refusal inside
    `validate_agent_input`: a termios read, no write.
- **Change:** this entry; a doc comment on `validate_agent_prompt` (the choke point, where the
  prompt-path emissions are constructed) naming the dependent and this section; and
  `test/verify-agent-not-ready-prewrite.sh`, wired into `test/run.sh gates`. The guard reads the
  source shape: validation may not contain a write primitive, the writing function may not answer
  this code, every emission in `agents.rs` must sit in a function someone audited, the send-keys
  refusals must precede its first write, the two evidence tests must still exist by name, and the
  dependent must still restrict its retry to this code. **NO BUILD:** the Rust change is
  comment-only (verified: only `///` lines in the diff) and the guard is static, so a degraded-
  local Rust build would have bought nothing.
- **Why this and not a Rust test:** the ordering is already EXECUTED end-to-end by bykl's pty test,
  which asserts zero bytes on the slave; a Rust test asserting "validate was called before submit"
  would restate a call order the handler makes obvious and would still pass if a write were added
  inside validation. The realistic regression is exactly the one this guard catches: someone adds
  `agent_not_ready` to `submit_agent_prompt`, or an eager write to validation, and no test notices
  because both look locally reasonable. Rejected: building the full gate for a markdown change
  (degraded-local, ~4.9G target, against a suspended builder); a read-only `terminal_input`
  raw/line-buffered API (swarm-s3tx, filed, unplanned — and the predicate is a property of the line
  discipline at that instant, so caching it into a status field is how a stale `done` returns).
- **Tested:** guard green on the merged tree. Mutation-tested, each reverted afterwards with the
  tree returning green: (M1) `agent_not_ready` added after the write in `submit_agent_prompt` —
  caught; (M2) a `try_send_bytes` added inside `validate_agent_prompt` — caught; (M3) a new
  function emitting the code — caught as un-audited; (M4) the pty evidence test renamed away —
  caught; (M5) `prompt-deliver.sh`'s retry widened past this code — caught.
- **What this does NOT prove:** a write performed indirectly through a helper that validation calls
  (only the literal write tokens are scanned), a code string assembled at runtime, this code being
  synthesised or renamed at a layer above `agents.rs`, a change in `try_send_bytes` semantics that
  flushes earlier, and the correctness of the termios predicate itself (bykl's test owns that). It
  is a tripwire on the shape of the code, not a proof about the running process.
- **If reverted:** the coupling exists only in the retry loop again — the next person to add a
  cause to `agent_not_ready` has nothing telling them a shell tool outside this crate is betting on
  its pre-write timing, and the failure, when it comes, is a duplicated turn with no failing test.

## 2026-12-04 — a prompt is refused while no agent has taken the terminal (swarm-bykl)

- **Problem:** `herdr agent prompt w17:p7K "<brief>"` returned
  `{"result":{"type":"agent_prompted"}}` with exit 0, the brief rendered in full in the pane,
  and no turn ever ran: the session file did not contain it, its mtime never moved, and
  `agent_status` stayed `done` across 30 polls. Three signals said "delivered" and nothing was.
  Measured cause: the lane had been woken by rez at 12:23:24 and its pi was still booting
  (first session record 12:23:27, TUI up around 12:23:33); a pty whose agent harness has not
  taken it is in canonical mode with echo on, so the kernel echoed the bytes to the screen and
  the booting harness discarded them. Reproduced on the real pi binary in a pty
  (2026-12-04, `python3 pty` probe, marker written then read back from the session): at T+1.5s
  and T+3.0s ICANON+ECHO were set, the marker was echoed at the moment it was written and
  never became a turn; at T+4.5s and T+6.0s ICANON/ECHO were clear, nothing was echoed and the
  marker became a turn. So the state that leaves pi rendering input without consuming it is
  "its TUI has not taken the pty yet", and the false receipt was herdr's.
- **Change:** `herdr agent prompt` now preflights the pane's own line discipline before writing
  anything. New `platform::unix_common::pty_input_owner` classifies a pty master as
  `Interactive` (raw, no echo) or `LineBuffered` (canonical and/or echoing), `PtyInputGuard::validate_agent_input`
  refuses the latter with `AGENT_TERMINAL_NOT_READY`, and `validate_agent_prompt` answers
  `agent_not_ready` (nothing sent) instead of `agent_prompted`. On Linux the guard stops being
  the no-op stub it was: the canonical/echo fact is the same on every Unix, only the
  `_PC_MAX_CANON` preflight stays Darwin-specific. The CLI help and the refusal message say the
  agent has not taken the terminal and that the caller should retry.
- **Why this approach:** termios is the kernel's record of who is reading the terminal, so it is
  a fact about the process, not a guess about how a given agent version renders — and it is the
  same predicate rez's replay already relies on (`tuiTerminalState` in `replay.go`: "a shell, and
  a harness that is still in its boot sequence, leave the pty in canonical mode with echo on;
  a TUI that owns the keyboard puts it in raw mode"). The two facts are complementary and herdr
  now checks both: `runtime_hosts_agent` asks "is an agent process in the foreground job?"
  and the new preflight asks "has it taken the terminal?", which is exactly the pair rez pairs
  (`resumedHarnessRunning` plus `tuiTerminalState`) because raw mode alone can be left behind by
  a suspended harness." Rejected: waiting inside `agent prompt`
  (changes the call's latency and blocking semantics for every caller, and rez already polls);
  observing the echo and matching our own text (same fact, slower and racy); a new error code
  (strict consumers already retry `agent_not_ready`, and the message carries the reason);
  patching pi (a TUI that accepts keystrokes before it renders would be lying differently — its
  side of the finding is recorded here instead).
- **Tested:** `src/platform/agent_input_tests.rs` — `pty_input_owner` on real `openpty` pairs
  (fresh pty, raw, echo-without-canonical, canonical-without-echo, a pipe as "no line
  discipline"), `validate_agent_input`'s refusal text, and an in-process app test over a real
  pty actor: a prompt into a booting (canonical+echo) pane is refused with `agent_not_ready`,
  the refusal names canonical/echo, and not one byte reaches the slave; after the same pane is
  put in raw mode the prompt is accepted and the bytes arrive. Isolated e2e (own `--session`, own
  `XDG_CONFIG_HOME`/`HOME`, fixture `/tmp/bykl-e2e/pi`: a bash harness that prints, sleeps with
  the pty in canonical+echo, then `stty raw -echo` and drains whatever arrived while it was
  booting) run against both the patched dev binary and the installed 0.9.5 on the identical
  fixture: 0.9.5 answered `agent_prompted` during the boot window, the text rendered in the pane
  and never reached the fixture; the patched binary answered `agent_not_ready` naming
  canonical/echo, wrote nothing and rendered nothing; both accepted the prompt after the fixture
  took the terminal, and the text did arrive there. `tests/cli/agents.rs`'s fake agent used to
  read lines from a canonical pty; it now takes the terminal with `stty raw -echo` and reads
  byte-wise, because a fake agent that never takes the terminal is exactly the state this change
  refuses (its `bin`-only PATH gets a copy of `stty`). Clippy is red at HEAD on unrelated
  `too_many_arguments` errors in `src/persist/restore.rs` and a deprecated `fetch_update` in
  `src/client/endpoint/writer.rs`; none of the touched files produced a clippy warning, and
  `cargo fmt --check` is pre-existing red in files this change does not touch.
- **If reverted:** a prompt into a booting or keeper-adjacent pane returns `agent_prompted`,
  echoes into the pane, and silently never runs — the failure this bead measured.

## 2026-12-03 — a keeper-held pane is not reported as an idle agent (swarm-mknm)

- **Problem:** a hibernated lane's pane keeps its persisted agent session and its last status
  (idle), because the pane outlives the agent: rez's keeper holds it. `herdr agent get w1E:p1`
  reported `agent_status: idle` while `pane process-info` showed only
  `rez keeper --lane synomone-leader`. The status disagreed with the delivery path
  (`agent prompt` answered `agent_not_ready`), so a leader read "idle" and tried to give work to
  a pane whose input a keeper queues.
- **Change:** `detect::keeper_in_job` recognises an exact `rez keeper --lane <lane>` foreground
  process and returns its pid and lane. `pane_metadata` reads the pane's foreground job; when a
  keeper holds the pane, the reported status becomes the existing `unknown` (and any
  `stalled_seconds` is dropped) and an additive `held: {holder, lane, pid}` appears on
  `PaneInfo` and `AgentInfo`. No status variant was added.
- **Why this approach:** the foreground process is ground truth for "who owns input here?", and it
  is the same fact the delivery path uses to refuse the prompt; the persisted agent record cannot
  answer it. Rejected: a new `AgentStatus` variant (every strict consumer would have to learn it,
  while `unknown` already means "no usable agent status"); clearing the agent record (that changes
  target identity and is delivery-adjacent); a display-only change (the leader reads the API via
  `agent get`, so a TUI-only fix would not have reached them).
- **Tested:** unit tests cover the classifier (`rez keeper --lane`, a non-leading keeper,
  `rez status` rejected, a missing lane kept missing, an agent ignored), the status rule
  (Idle/Stalled become `unknown`, stalled seconds dropped, only when held), and the absent-field
  shape (`pane_info_omits_held_unless_a_holder_is_known`); the API schema artifact is regenerated.
  Isolated e2e with the dev binary: a pane whose reported resume is `rez keeper --lane probe-e2e`
  reports `status=unknown held={"holder":"rez-keeper","lane":"probe-e2e","pid":…}`; the same
  fixture with `sleep 60` reports `status=unknown held=null`.
- **If reverted:** a keeper-held lane reports idle again, and a leader's first attempt is wasted on
  a pane the keeper owns.

## 2026-12-03 — a hibernated lane is not started on restore (swarm-zlcz)

- **Problem:** session restore planned an agent resume for every pane carrying a persisted agent
  session; the only gate was the global `session.resume_agents_on_restore`. A lane rez had
  deliberately parked still carries that record — the keeper holds the pane, not the agent — so
  the next herdr start started the agent again and undid the park. swarm-zlcz measured 27 of 41
  lanes sleeping and a restart reviving all of them at once; the rez log after the 2026-12-02
  reboot corroborates (lanes re-hibernated `idle 3600s` that rez had recorded sleeping at boot).
- **Change:** new `src/hibernation.rs` reads rez's lane records (`$REZ_STATE_DIR`, else
  `~/.local/state/rez`, then `lanes/*.json`) once per restore and indexes records with
  `state: "sleeping"` by session path, session id and lane name. `restore()` and
  `restore_handoff()` pass that index down; `pane_restore_startup` yields no resume plan for a
  parked pane, which then keeps its saved screen instead of an agent. rez's keeper re-attaches and
  paints its own `state=sleeping` banner with the suspend time, so the pane says why it is down.
  A parked pane also drops the stale persisted agent session/name: the pane has no agent, so it
  must not claim one. `waking` is not treated as parked (a wake is in flight and rez owns it);
  handoff-imported panes are never gated (their agent process is live).
- **Why this approach:** rez's record is the only durable statement that a lane is parked, and
  herdr's own snapshot cannot tell "deliberately parked" from "agent present" because the keeper
  holds the pane. Rejected: a global config flag (the fact is per lane, not per machine); a new
  `AgentStatus` variant (a parked lane has no agent, and consumers would have to learn a state
  to stay correct); matching on rez's `pane` id (records go stale — the daemon already logs
  "record names pane w6B:p1, which no longer exists" — and restore remaps pane ids). The session
  reference is authoritative when the pane has one, so an awake twin with the same lane name is
  not mistaken for the sleeping lane; the name is only used when the pane has no session
  reference at all. A missing, unreadable or malformed record means "not parked", so a machine
  without rez keeps the pre-existing resume-everything behaviour.
- **Tested:** unit tests in `hibernation.rs` (session-path/id/name match, awake and waking are
  not parked, awake-twin mismatch, malformed/absent state fails open) and in `restore.rs` (a
  parked pane gets no plan even with a reported resume, and keeps its history). Isolated e2e with
  the dev binary: `XDG_CONFIG_HOME=/tmp/... herdr --session probe server` plus a pty client,
  one pane pointing at a copy of a real session file. With no rez record the pane executes
  `pi --session <file>`; with a `state: "sleeping"` record for that session the server logs
  `leaving hibernated lane parked on restore: no agent process started` and the resume command
  never appears in the pane.
- **If reverted:** a herdr start revives every parked lane whose snapshot still carries an agent
  session — the revive-all surge returns, and a reboot is the fastest way to hit it.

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

## 2026-12-03 — plugin tests own their config roots instead of the process environment (swarm-zfwj)

- **Problem:** the plugin test module mutated `XDG_CONFIG_HOME`/`XDG_STATE_HOME` with
  `std::env::set_var` while the test harness ran its tests in parallel threads, and every plugin
  path was resolved by reading that same global. A sibling test could therefore see another
  test's temp root, or compare a child's injected paths against a root that had already been
  restored. Measured on this checkout before the change: `cargo test --bin herdr
  app::api::plugins::tests::` failed in 4 of 5 runs (1-2 failures each), on three different tests
  (`plugin_pane_open_injects_plugin_paths_and_protects_overrides`,
  `manifest_action_invoke_injects_plugin_paths`,
  `plugin_link_seeds_stable_config_dir_from_legacy_unhashed_dir`). The same test passed alone.
- **Change:** `crate::config::ConfigRoots` (`src/config/roots.rs`) is a small value holding the
  config and state roots. It is threaded as an explicit parameter through the whole plugin
  subsystem — `plugin_paths`, `persist::plugin_registry`, `plugin_installations`,
  `app/api/plugins/{env,manifest,panes,runtime}` and `cli::plugin` — so no function in that path
  reads `config_dir()`/`state_dir()` any more. `App` owns one (`App::new`/`try_new` resolve it
  from the environment once; `App::new_with_roots` takes one), and the plugin tests build their
  app over a unique temp root (`test_roots()`), assert against `app.roots()`, and no longer call
  `std::env::set_var` at all. The CLI resolves `ConfigRoots::from_env()` at the command entry and
  passes it down; child processes still get paths through their own environment
  (`HERDR_PLUGIN_CONFIG_DIR`, `Command::env`), which is per-process data, not a shared global.
  Two further process-global hazards found while measuring are fixed in the same entry:
  `platform::begin_cli_output` no longer installs `SIGPIPE=SIG_DFL` in test builds (a unit test
  printing through `cli::println!` used to disarm the whole harness, which then died with exit
  141 on an unrelated test's closed pipe), and `plugin_launch_survives_executable_replacement`
  retries its spawn on `ETXTBSY`, which a concurrent fork during its `fs::copy` would cause.
- **Why this approach:** the parameter removes the shared state instead of scheduling access to it.
  A shared mutex (the tree already has `config::test_config_env_lock` and a second,
  `integration::env::integration_env_lock`) hides the coupling: a reader that does not opt in is
  still racy, which is exactly how this bug survived — the failing test held no lock, because
  holding a lock is not something a reader can be made to do reliably. `#[ignore]` was not
  considered: an ignored test is an untested path with a receipt. Process-per-test runners
  (`cargo nextest`) would also work but change the suite command and leave the same hazard in
  `cargo test`. The type system now enforces the property: a plugin path function cannot be
  called without roots, so the environment cannot leak back in without a compile error.
- **Tested:** plugin module `cargo test --bin herdr app::api::plugins::tests::` green 25/25 times
  back to back (58 tests). Before the change, 4 of 5 runs failed. Regression test added:
  `plugin_paths_come_from_the_app_roots_not_the_environment`. Full runs are in the task report.
  Build/tests ran **degraded-local**: `cargo-remote-3000` is unavailable (the fly builder does not
  resolve and there is no token — open operator ask), so everything above ran locally with the
  pinned `ZIG=/home/bitnom/.local/share/mise/installs/zig/0.16.0/zig cargo test`, without changing
  the machine's default toolchain. Note that `cargo test --test cli` has mass failures on this
  machine (17-20 tests: sessions, agents, worktrees) that reproduce identically on pristine
  `HEAD` without this change; they are environmental and are not addressed here.
- **If reverted:** the plugin module goes back to reading and writing a process-global to choose
  its directories, so `cargo test` fails intermittently in that module again (measured 4 of 5
  runs), the plugin tests write into the user's real `~/.config/herdr-dev` when they do not pin a
  root, the unit-test binary can be killed by SIGPIPE after any test prints through the CLI
  macros, and the executable-replacement test flakes with `ETXTBSY` under parallel load.

### 2026-12-03 — a restored pi lane carries its recorded role (swarm-4d6q)

- **Problem:** after one reboot, 17 panes came back reading `mode:native`. Measured, not guessed: at
  19:30:46Z the herdr server typed `pi --session <path>` into each restored pane's shell (the exact
  lines are in `~/.zsh_history` at those timestamps); in a herdr pane `pi` is the operator's shell
  function `pi() { pil "$@"; }`, so `pil` ran with no `--role`; `pil` finds a role only by deriving
  the lane name from the herdr tab label, and a restored single-tab workspace's label is the bare
  number `"1"`, which `pil` refuses to build an identity from. The result was a pi process with no
  `PI_MODE` (18 of them measured), a session that still recorded `baseKey: worker`, and a footer
  painted by the keeper that shows no mode at all — so nothing said anything.
- **Change:** `agent_resume::plan_with_role` builds `pil --role <role> --session <path>` for
  `herdr:pi` when a role is recorded for that exact session, and otherwise leaves the command
  byte-for-byte as it was (`pi --session <path>`) plus a `tracing::warn!` naming the cwd and
  session. `lane_role::LaneRoles` reads the record — `$XDG_STATE_HOME/pil/session-roles/<session
  file name>.env`, written by `pil` at launch — and validates it against the only two words
  `pil --role` accepts. `persist::restore` loads it once per restore (same lifetime as
  `ParkedLanes`) and threads it through `AgentRestoreState`.
- **Why this approach:** the resume command is the one place the role can travel intact, and it is
  the contract rez already resumes with (`resumeArgv` in `src/apps/rez/agents.go`), so the restore
  stops depending on a shell function and on a tab label that a restore is free to renumber. The key
  is the session path, not the lane name, because the session is what a resume names and what herdr
  persists; the name is exactly the thing that failed. Rejected: defaulting an absent role to
  `worker` (it would label a leader lane a worker and convert "unknown" into a confident guess);
  reading pi's recorded `baseKey` (it is a *selection* the incident proved can be stale, not
  provenance); and having `pil` resolve the role itself with no role in the argv (it would satisfy
  the behaviour but leave the launch line unable to say what it started, and the unit test could
  only assert a boolean).
- **Tested:** `cargo test --bin herdr -- pi_resume` and `-- persist::restore` green (24 restore
  tests, 31 agent_resume/plan tests). The new assertions fail against the preceding code: reverting
  the `herdr:pi` arm to `vec!["pi","--session",…]` makes
  `pi_resume_carries_the_recorded_role_and_the_session_path` fail with `left: ["pi","--session",…]`,
  `right: ["pil","--role","worker","--session",…]`. `pil --selftest` covers the record write and
  restore; dialect note: the live pil change is in `home/.overlord/bin/pil`, mirrored with the
  commit. Build/tests ran degraded-local (`ZIG=…/zig/0.16.0/zig`) because `cargo-remote-3000`'s
  fly builder does not resolve (open operator ask); no toolchain change on the machine.
- **If reverted:** restores go back to a roleless command that reaches `pil` only through the
  operator's shell function, so any lane whose tab label is not a name — every restored single-tab
  workspace — starts with no mode again, and the warning that names it disappears with the role.

### 2026-12-04 — a display-agent clear that cleared nothing is an error, not `ok` (swarm-8ati)

- **Problem:** `pane.report_metadata --clear-display-agent` is scoped to the reporting source, which
  is right — one agent must not clear another's binding — but a clear from a source that owned no
  binding removed nothing and still answered `{"type":"ok"}` with exit 0. Measured by the fleet on a
  live pane (wE:p1), control pair: publish `--source probe:test-a` → binding appears; clear
  `--source fleet:bd` → **exit 0 and the binding survives**; clear `--source probe:test-a` → gone.
  A lane that followed a printed remedy naming a mismatched source concluded it had released its
  claim while it kept publishing a bead it had finished — the fleet's recurring "report success for
  work not done" defect, in the binary rather than in a shell script.
- **Change:** before applying a report, `handle_pane_report_metadata` now asks the terminal whether
  the reporting source holds a *visible* display-agent binding (entry present, TTL not expired,
  `agent`/`applies_to_source` guards matching) and, if it does not, answers
  `display_agent_cleared_nothing` naming the source that does own the visible binding (or saying no
  display agent is set), exits the CLI 1, and applies none of the report. Two read-only helpers on
  `TerminalState` (`display_agent_binding_owner`, `display_agent_binding_is_visible`) carry the rule,
  the owner one mirroring `newest_metadata_display_agent`'s exact selection so the named source is
  the one a retry with `--source <owner>` will actually clear.
- **Why this approach:** an error is the only signal that survives every caller — the CLI maps an
  error response to exit 1 (`print_response`), the fleet's own `~/.overlord/bin/bd` `binding_clear`
  already branches on the exit status and re-reads the pane afterwards, and `stalled-lanes.py`
  already prints the remedy with a `<publisher-source>` placeholder. Rejected: a new success result
  variant carrying `cleared: bool` (it would break every client deserialising the current
  `{"type":"ok"}` and the tree's endpoint rule forbids changing an advertised method's result
  shape); clearing the *effective* binding regardless of source (that is the scoping hole the
  original design closed on purpose); and applying the rest of the report while erroring on the
  clear (an error that half-applied is worse than one that applied nothing). Deliberately unchanged:
  a report rejected as a stale sequence still answers `ok`, because that is a duplicate of work
  already done, not a clear that did nothing. `clear_title`/`clear_state_labels` keep the old
  silent-success behaviour — same defect class, but changing three fields at once would make
  existing hook callers fail for a reason this bead did not measure; they are a follow-up.
- **Tested:** `cargo test --bin herdr -- app::api::panes::tests::pane_clear_display_agent` →
  **2 passed, 3812 filtered out, exit 0** (`pane_clear_display_agent_refuses_a_clear_that_clears_nothing`,
  `pane_clear_display_agent_refusal_applies_no_other_field`). Negative control on the same command:
  with the guard disabled (`if false && params.clear_display_agent`) both tests fail with
  `missing field error` — i.e. the old code answered success — exit 101. End-to-end through the real
  binary and a spawned server: `cargo test --test cli --
  clearing_a_display_agent_from_a_foreign_source_fails_and_names_the_owner` → **1 passed, 125
  filtered out, exit 0**; it reproduces the measured control pair and asserts exit code 1, the error
  code, both source names in the message, the surviving binding, and that the owner's own clear
  still exits 0 and removes it. Build/tests ran **degraded-local** (`cargo +1.96.1`,
  `ZIG=…/zig/0.16.0/zig`): the remote path was attempted first and failed — `cargo remote-3000 -r fly
  -d 1.96.1 -- test …` exits 4, `ssh: connect to host fdaa:df:f67a:a7b:ce:f3af:a7d5:2 port 2222:
  Connection timed out` / rsync 255, `flyctl` has no token and the dxdb proxy port is refused — the
  same open operator ask as the 2026-12-03 entries. `test/verify-mirror-live.sh` is red on this
  branch for three files this change does not touch (`tools/overlord-wake.sh`,
  `tools/stalled-lanes.py`, `tools/test_stalled_lanes.py`: their live content is committed on
  `herdr-unknown-held`, a lineage neither HEAD nor `origin/master` reaches).
- **If reverted:** a mismatched-source clear silently succeeds again, so a caller cannot tell
  "cleared" from "cleared nothing", and the next lane that follows a remedy naming the wrong source
  keeps advertising a bead it has finished while looking busy.

## 2026-12-04 — CLI integration tests own their agent config roots (swarm-thtz)

- **Problem:** the suite was filed as red on a clean mainline (~20 failures in `tests/cli.rs`, 2 in
  `tests/live_handoff.rs`), which makes a red run unattributable and `cargo test` useless as a gate.
  Re-measured at trunk tip `daebb9e66`: **4185 run, 4183 passed, 2 failed** with `--no-fail-fast`.
  The ~22 does not reproduce at this tip, and the 2 that remain are one cause, not two:
  `cases::sessions::integration_commands_run_locally_when_server_is_missing` and
  `integration_status_outdated_only_prints_action_for_legacy_install`. Both pin HOME to a temp dir,
  but `pi_extension_dir()` (`src/integration/env.rs:36`) reads `PI_CODING_AGENT_DIR` *before* `$HOME`,
  so the CLI child wrote the developer's real
  `~/.pi-profile-switch/instances/<lane>/extensions/herdr-agent-state.ts` while the test asserted the
  temp file. Measured as an A/B on the same binary: with the lane's own `PI_CODING_AGENT_DIR` set,
  the three `cases::sessions::integration_*` tests are 1 passed / 2 failed; with it unset, 3 passed.
  The suite had been writing into the operator's live pi instance dirs since at least 2026-11-06.
- **Change:** `AGENT_CONFIG_ROOT_ENV_VARS` and `isolated_cli_command()` in `tests/cli/harness.rs` —
  every config-root override the product honours (`src/integration/env.rs:12-27`, plus
  `XDG_CONFIG_HOME`/`XDG_STATE_HOME`) is `env_remove`d from a CLI child a test spawns with a pinned
  HOME, and `tests/cli/sessions.rs` spawns through it. A test,
  `isolated_cli_command_strips_agent_config_root_overrides`, asserts the list is stripped by
  inspecting `Command::get_envs()`, so a regression is caught on a machine whose shell exports none of
  them. `justfile`'s `test` and `ci-tests` now pass `--no-fail-fast`.
- **Why this approach:** the bead's option (a), hermetic environment, rather than a named skip,
  because nothing is missing — the test accepts an input it does not own. A skip would also have
  hidden a real bug: an install that lands in the developer's live agent directory. Rejected:
  `#[ignore]` (bead forbids it, and it is the same silence in another colour); pointing
  `PI_CODING_AGENT_DIR` at a decoy inside the temp home (that asserts the override *is* honoured,
  i.e. the opposite of isolation). `--no-fail-fast` was added because nextest is fail-fast by
  default: the gate's first run executed **196 of 4185** and cancelled, which is precisely the
  "partial suite reads as a small problem" defect the bead describes.
- **Tested:** `just test` (nextest + maintenance + ui-hot-path + integration-assets + docs-contract)
  green in 53 s, `4186 tests run: 4186 passed, 17 skipped`, exit 0; the three integration tests pass
  with `PI_CODING_AGENT_DIR` still exported, and the leak directory's mtime is unchanged across a run
  (before = after = 1796389692). Ran **degraded-local**: the fly builder cannot start because org
  `apothic-ai-hq` is suspended for overdue invoices (`machine start` refused, ask `ub_grm86w`), so
  builds ran here with `ZIG=…/zig/0.16.0/zig` and toolchain 1.96.1 per `rust-toolchain.toml`; with
  zig 0.17.0 the ghostty-vt build fails as designed.
- **If reverted:** the two integration tests fail again on any machine whose shell exports an agent
  config root — every pi lane, which is most of the fleet — and the suite resumes writing into the
  operator's live `~/.pi*` instance directories on each run.

## 2026-12-05 — herdr owns the content policy and refuses it at its own doors (swarm-emdo)

- **Problem:** the held-workspace hold was the roster's own constant
  (`behold.guard.DENIED_WORKSPACES = {w2}`, `DENIED_TABS/PANES = {wE:t19}`) enforced only in the
  roster's read path, and this tree had zero references to any hold concept: `handle_agent_read`
  resolved a target, looked up the runtime and read the terminal snapshot. Measured on a pane held
  by the identical policy (swarm-7oe, w17 denied by a private roster run):
  `herdr agent read w17:p7T --source visible` answered `rc=0`, 5125 bytes of terminal text. Two
  layers with two policies, so the record layer withheld values the transport served.
- **Change:** a content policy this component owns and enforces. `<config root>/content-policy.json`
  lists withheld workspaces, tabs and panes; an absent file means the built-in default (today's
  **no file means nothing is withheld** while an unreadable file **fails closed** — every content
  read refused with `content_policy_unreadable` — instead of decaying into "no policy". There is
  deliberately no compiled-in list of held ids, and that is worth stating because the first cut of
  this change had one: public workspace ids restart at `w1` per install, so a list in the binary
  would hold the *second workspace every user of herdr ever creates*, and would make this fleet's
  ids mean something in a stranger's install. The snapshot therefore distinguishes
  `source: file:<path>` (configured, possibly holding nothing) from `source: missing:<path>` (no
  policy configured), so a consumer can keep its own floor in the second case without guessing. `agent.read`, `pane.read` (and therefore `herdr api wait`, which polls
  it), `pane.selection_read`, `pane.copy_search` and `pane.edit_scrollback` consult it through one
  helper (`app/api/content_policy.rs`) and answer `content_withheld` naming the id and the source.
  `herdr policy list|withhold|release|path` reads and writes the file locally, with an atomic
  rename, so an edit needs no running server and no restart; `herdr policy list` prints `none
  configured` with the path when no file exists, because "no policy here" is a fact worth reading. `session.snapshot` publishes the
  effective policy as `content_policy`, with its `source`, so a consumer derives its held set from
  the list enforced here rather than keeping a second one.
- **Why this approach:** the decision record
  (`docs/fleet-model/DECISION-held-workspace-scope-2026-12-04.md`) left two directions and named
  this one — invert the source of truth instead of duplicating it. In this tree that means the
  transport enforces and publishes, and the roster reads. Rejected: keeping the lists in
  `config.toml` (an invalid value falls back to a safe default and warns: fail-**open**, exactly
  wrong for a hold); a socket method to set the policy (only works with a server running, and adds
  request/schema surface to an operator edit); enforcing on the client subscription stream (that
  stream is how the operator sees their own screen — refusing it blanks a terminal and withholds
  nothing from anyone who wanted the text); caching the file at startup (a policy edit would need a
  fleet-wide restart); and refusing *everything* on an absent file, which would make a fresh
  install unusable and teach the next person to bypass the check.
- **What it is, precisely:** which tools may pull **text out of a pane through the API**. Not a
  visibility switch — the TUI draws from the server's own terminal state and is untouched — and not
  a security boundary: every lane runs as the same uid and the API socket is `0600`, so it stops an
  accident, not an intent.
- **Tested (degraded-local build, see below):** `cargo test --bin herdr -- content_policy` — 16
  passed, 0 failed. Nine are the loader's own: absent file = built-in default; a file is
  authoritative even when it holds nothing (the default is not merged back in); malformed JSON,
  a future version and an id that could never match are all refused rather than half-enforced;
  save→load round-trips, including that a release writes a file which genuinely omits the entry;
  and a missing file is a different published fact from a file holding nothing. Seven
  drive the real handlers over a private config root: a held workspace refuses `pane.read` with
  `content_withheld`, the message names the id and the policy, and the response carries no result
  or text at all; an unheld workspace still reads (the positive control, without which a filter
  that refused everything would pass); a pane id named directly is refused in an unheld workspace;
  an unparsable file refuses with `content_policy_unreadable`; selection text is refused; and the
  snapshot's `content_policy` equals the lists the refusal consults. The API schema artifact was
  regenerated (`HERDR_UPDATE_API_SCHEMA=1`), and `generated_protocol_schema_artifact_is_current`
  passes. Build/tests ran **degraded-local** (`ZIG=/home/bitnom/.local/share/mise/installs/zig/0.16.0/zig`)
  because `cargo-remote-3000`'s builder is not reachable: `ssh fly-builder` times out and
  `ub_grm86w` records the machine as stopped, with starting it needing fly.io auth this box lacks.
  No toolchain or machine configuration was changed. Note the local compiler is 1.99.0 through the
  mise shim, while `rust-toolchain.toml` pins 1.96.1.
- **If reverted:** the transport serves terminal text for a held pane again, and every consumer
  that derives its held set from `content_policy` (Behold does) falls back to its own constant — the
  two layers disagree again, silently, which is the state swarm-emdo was filed about.
## 2026-12-08 — a missing worktree checkout is a field, not a label suffix (swarm-cjzw)

- **Problem:** a worktree workspace whose checkout_path no longer exists still appeared in the
  workspace list with " (deleted)" appended to its LABEL, while the RECORD was real:
  is_linked_worktree true, a checkout_path pointing at nothing, present in the payload. A label is
  where a fleet reader looks first, so a record-state word there manufactures exactly the
  read-the-rendering-not-the-record mistake the fleet rules exist to prevent. The first read of a
  leaked-workspace list took the label as evidence the record was gone.
- **Where the suffix comes from (measured):** there is no append site in herdr. Linux decorates the
  target of /proc/<pid>/cwd with ' (deleted)' once the directory has been unlinked. Measured: a
  scratch process whose cwd was rmdir'ed read back as /tmp/herdr-delcheck.hb6gcd (deleted). herdr
  reads that path through platform::process_cwd (src/platform/linux.rs:806-811), uses it as the
  workspace identity cwd (workspace_info -> display_name_from -> resolved_identity_cwd_from), and
  derives the automatic label with fallback_label_from_cwd
  (src/workspace/git/discovery.rs), which took cwd.file_name() including the kernel decoration.
  The only literal ' (deleted)' in herdr source is src/platform/linux.rs:105, which strips it from
  the executable path; it is not the label site.
- **Change:** WorkspaceWorktreeInfo carries a new checkout_state field, a kebab-case enum
  linked | checkout-missing (linked means the checkout directory exists; it is independent of
  is_linked_worktree), computed at report time from checkout_path.is_dir()
  (src/app/creation.rs). fallback_label_from_cwd now strips the kernel's deleted-path marker from
  a label name, but only when the path itself is not a directory, so a real directory legitimately
  named 'name (deleted)' keeps its name. The API schema artifact was regenerated.
- **Why a field rather than a smarter label:** a label is human-facing, derived, cacheable and
  operator-renamable (custom_name); record state must be machine-readable and current at the moment
  it is read. A caller cannot key on a string it must parse, and an operator rename would erase the
  state. It is read from the filesystem at report time because a stored boolean would go stale
  exactly the way the label did.
- **Tested (degraded-local build):** ZIG=/home/bitnom/.local/share/mise/installs/zig/0.16.0/zig;
  the local compiler is 1.99.0 through the mise shim while rust-toolchain.toml pins 1.96.1; the
  build reused the existing target dir. RED control: against the old fallback_label_from_cwd,
  deleted_cwd_marker_is_not_part_of_the_label failed with left = "leaked-worktree (deleted)" and
  right = "leaked-worktree". With the fix, 3/3 pass: the label unit test, the workspace_info unit
  test (linked -> checkout-missing, plus a label-only reader that still finds the record) and the
  CLI integration test (kept checkout reads linked, deleted checkout reads checkout-missing, the
  deleted record's label is unchanged and found). HERDR_UPDATE_API_SCHEMA=1 regenerated
  docs/next/api/herdr-api.schema.json, and generated_protocol_schema_artifact_is_current passes.
  Full component suite: cargo nextest run --locked --no-fail-fast, 4218 passed, 17 skipped.
- **If reverted:** a workspace whose checkout is gone again renders the kernel decoration in its
  label, and no printed field distinguishes that live record from an absent workspace. Any fleet
  reader that keys on labels repeats the misread, and a cleanup loop that skips such a record never
  sees its count fall.

## 2026-12-12 — JJ workspaces tree-nest via synthesized membership (swarm-eu5is)

- **Problem:** JJ worker workspaces carry no `.git` and never received a
  `WorktreeSpaceMembership`, so they rendered flat in the sidebar while git
  worktrees nest. Only worktree create/open set membership, and the plugin API
  cannot set it (FT-46 assumed a plugin could; measured: it cannot), so no
  plugin can fake the tree.
- **Change:** fork-side JJ detection (`jj_space_metadata` in
  `workspace/git/discovery.rs`): walk ancestors for `.jj/repo` (directory =
  primary; file = pointer relative to the `.jj` dir, canonicalized). The
  grouping key is the primary's git common-dir key when the primary is
  colocated, else the canonical JJ repo dir, so JJ and git checkouts of one
  repo share a group. Constructors (`new_with_tab`, `from_existing_pane`)
  synthesize membership from JJ discovery (JJ wins for the membership record
  only; cached git space, auto-label, and status are unchanged), so plain
  workspace creation in a JJ checkout nests with no further calls. Restore
  keeps a persisted membership when it still matches live JJ discovery (JJ
  discovery is authoritative when the checkout is a live JJ checkout) and
  synthesizes one when the persisted record has none, so existing JJ
  workspaces nest after a restart without recreation. No schema change.
- **Why this approach / why route A over route B (colocate):** enabling
  `git.colocate` would make new JJ workspaces create a git worktree, but it
  changes the JJ workflow, does nothing for the existing non-colocated fleet,
  and plain workspace creation still would not set membership — it would also
  need creation switched to worktree open. Route A handles the existing fleet
  shape with no workflow change and reuses the existing tree rendering and
  group-close. Rejected: a plugin-side fake (the plugin API cannot set
  membership, so adopt-dont-build cannot cover tree nesting — the FT-46 note).
- **Tested (degraded-local):** targeted `cargo test --bin herdr` suites for
  discovery, workspace constructors, and `persist::restore`; exact commands
  and counts are in the commit report. Scratch JJ repos lived under `/tmp`
  only and were cleaned up.
- **If reverted:** JJ workspaces render flat again and restore drops their
  grouping; git worktree nesting is unaffected.

## 2026-12-29 — a fresh published `idle` overrides a working claim (swarm-9skjt)

- **Problem:** `agent_status` reported `working` for lanes that were doing nothing. On
  Dec 29 the operator named two: the overlord (`wE:p1`) and the yellowstone leader
  (`w17:pE0`), both sitting at an empty prompt while the herdr agent list and the
  Behold roster read `working`. The screen was not the source: `herdr agent explain`
  evaluated both panes as `idle` with no rule matched. The `working` came from the pi
  integration's last report (`pane.report_agent`), which the hook authority treats as
  authoritative and which has no expiry — a lane whose agent never settles keeps the last
  report forever. The liveness snapshot could correct it and could not: this consumer
  honoured only `stuck` and `dead`, so a published `idle` — the verdict the daemon
  publishes for a lane whose session has made no progress — was dropped.
- **Change:** `src/liveness.rs` gained a third verdict, `LaneVerdict::Idle`, produced by a
  fresh entry whose published state is `idle` (the same freshness rule as `stuck` and
  `dead`: its own `observedAt`, else the document's, no more than 90 s old).
  `src/app/api_helpers.rs::pane_agent_status_with_liveness` maps that verdict to
  `AgentStatus::Idle` **only when the screen or hook says `Working`**: a stale working
  claim is what it corrects, and a blocked lane still reads blocked and a finished one
  still reads done. No new enum variant reaches the wire (`AgentStatus::Idle` already
  exists) and no field changed, so the frozen endpoint fixtures and digests are
  untouched.
- **Why this approach:** the design contract
  (`/home/bitnom/.local/state/yellowstone/behold-liveness/design.md`) makes the Behold
  daemon the single liveness derivation, and herdr consumes it — so the fix is the
  consumption the contract already describes, not a second derivation here. The threshold
  stays in the daemon (it owns `idle_after_s`), and herdr applies the published verdict
  rather than re-deciding it, so the two sides cannot drift. Rejected: deriving
  liveness in herdr from the session log (a second derivation is the defect being fixed);
  a TTL on the hook report (the operator rejected TTLs for the agent registry: they turn
  a one-off restart-shaped loss into a silent continuous one, and here they would make
  the status flicker on a long tool call); overriding `blocked` with a published `idle`
  (a blocked lane needs the operator, and the daemon publishes `idle` for every lane
  whose screen does not claim work, blocked included).
- **Tested:** `src/liveness.rs` — a fresh `idle` entry yields the idle verdict, a stale
  one leaves the screen verdict in charge, and `working`/`unknown` still never override;
  the previous "idle does not override" case is replaced by these two. `src/app/creation.rs`
  — a fresh `idle` snapshot reports `AgentStatus::Idle` over a working pane, through both
  `pane_metadata` and `agent_info`, with no stall flag.
- **If reverted:** herdr keeps reporting `working` for any lane whose last pi report
  said so, however long ago that was, and the daemon's published `idle` verdict is
  dropped again.
