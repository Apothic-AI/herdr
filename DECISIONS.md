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
