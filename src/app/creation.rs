use std::path::PathBuf;

use super::{
    api_helpers::{
        pane_agent_status, pane_agent_status_reporting, pane_agent_status_with_liveness,
        tab_attention_priority,
    },
    App, Mode,
};
use crate::api::schema::{EventData, EventEnvelope, EventKind};
use crate::{config::NewTerminalCwdConfig, workspace::Workspace};

pub(crate) fn resolve_new_terminal_cwd(
    policy: &NewTerminalCwdConfig,
    follow_cwd: Option<PathBuf>,
) -> PathBuf {
    match policy {
        NewTerminalCwdConfig::Follow => follow_cwd
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("/")),
        NewTerminalCwdConfig::Home => std::env::var_os("HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("/")),
        NewTerminalCwdConfig::Current => {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
        }
        NewTerminalCwdConfig::Path(path) => crate::worktree::expand_tilde_path(path),
    }
}

pub(super) fn launch_cwd_for_terminal(
    terminal_id: &crate::terminal::TerminalId,
    terminals: &std::collections::HashMap<
        crate::terminal::TerminalId,
        crate::terminal::TerminalState,
    >,
    terminal_runtimes: &crate::terminal::TerminalRuntimeRegistry,
) -> Option<PathBuf> {
    terminal_runtimes
        .get(terminal_id)
        .and_then(|runtime| runtime.follow_cwd())
        .or_else(|| {
            terminals
                .get(terminal_id)
                .map(|terminal| terminal.cwd.clone())
        })
}

impl App {
    pub(super) fn seed_cwd_from_workspace(&self, ws_idx: usize) -> Option<PathBuf> {
        self.state
            .workspaces
            .get(ws_idx)?
            .resolved_identity_cwd_from(&self.state.terminals, &self.terminal_runtimes)
    }

    pub(super) fn launch_cwd_for_pane_in_workspace(
        &self,
        ws_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<PathBuf> {
        let workspace = self.state.workspaces.get(ws_idx)?;
        let tab = workspace
            .tabs
            .get(workspace.find_tab_index_for_pane(pane_id)?)?;
        launch_cwd_for_terminal(
            tab.terminal_id(pane_id)?,
            &self.state.terminals,
            &self.terminal_runtimes,
        )
    }

    pub(super) fn focused_pane_cwd_in_workspace(&self, ws_idx: usize) -> Option<PathBuf> {
        let pane_id = self.state.workspaces.get(ws_idx)?.focused_pane_id()?;
        self.launch_cwd_for_pane_in_workspace(ws_idx, pane_id)
    }

    pub(super) fn resolve_new_terminal_cwd(&self, follow_cwd: Option<PathBuf>) -> PathBuf {
        resolve_new_terminal_cwd(&self.state.new_terminal_cwd, follow_cwd)
    }

    pub(crate) fn resolved_new_workspace_cwd_from(&self, ws_idx: usize) -> PathBuf {
        let tab_idx = self
            .state
            .workspaces
            .get(ws_idx)
            .map(crate::workspace::Workspace::active_tab_index);
        self.resolved_new_workspace_cwd_from_tab(ws_idx, tab_idx)
    }

    pub(crate) fn resolved_new_workspace_cwd_from_tab(
        &self,
        ws_idx: usize,
        tab_idx: Option<usize>,
    ) -> PathBuf {
        let follow_cwd = tab_idx
            .and_then(|tab_idx| self.state.workspaces.get(ws_idx)?.tabs.get(tab_idx))
            .map(|tab| tab.layout.focused())
            .and_then(|pane_id| self.launch_cwd_for_pane_in_workspace(ws_idx, pane_id))
            .or_else(|| self.seed_cwd_from_workspace(ws_idx));
        self.resolve_new_terminal_cwd(follow_cwd)
    }

    pub(super) fn workspace_creation_source(&self) -> Option<usize> {
        if self.state.mode == Mode::Navigate
            && self.state.workspaces.get(self.state.selected).is_some()
        {
            return Some(self.state.selected);
        }

        self.state.active.or_else(|| {
            self.state
                .workspaces
                .get(self.state.selected)
                .map(|_| self.state.selected)
        })
    }

    pub(crate) fn create_workspace_with_options(
        &mut self,
        initial_cwd: PathBuf,
        focus: bool,
    ) -> std::io::Result<usize> {
        self.create_workspace_with_launch_env(initial_cwd, focus, Vec::new())
    }

    pub(crate) fn create_workspace_with_launch_env(
        &mut self,
        initial_cwd: PathBuf,
        focus: bool,
        extra_env: Vec<(String, String)>,
    ) -> std::io::Result<usize> {
        let (rows, cols) = self.state.new_pane_size(crate::ui::NewPanePlacement::Alone);
        let (ws, terminal, runtime) = Workspace::new_with_extra_env(
            initial_cwd,
            rows,
            cols,
            self.state.pane_scrollback_limit_bytes,
            self.state.host_terminal_theme,
            self.pane_host_terminal_appearance(),
            crate::pane::PaneShellConfig::new(&self.state.default_shell, self.state.shell_mode),
            self.event_tx.clone(),
            self.render_notify.clone(),
            self.render_dirty.clone(),
            extra_env,
        )?;
        self.terminal_runtimes.insert(terminal.id.clone(), runtime);
        self.state.terminals.insert(terminal.id.clone(), terminal);
        self.state.workspaces.push(ws);
        let idx = self.state.workspaces.len() - 1;
        self.state
            .remove_alias_shadowed_by_new_pane(self.state.workspaces[idx].tabs[0].root_pane);
        let workspace_id = self.state.workspaces[idx].id.clone();
        let root_pane = self.state.workspaces[idx].tabs[0].root_pane.raw();
        crate::logging::workspace_created(&workspace_id, root_pane);
        if focus || self.state.active.is_none() {
            self.state.switch_workspace(idx);
            self.state.mode = Mode::Terminal;
        }
        self.schedule_session_save();
        Ok(idx)
    }

    pub(super) fn collect_panes_for_workspace(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<crate::api::schema::PaneInfo>, (String, String)> {
        if let Some(workspace_id) = workspace_id {
            let Some(ws_idx) = self.parse_workspace_id(workspace_id) else {
                return Err((
                    "workspace_not_found".into(),
                    format!("workspace {workspace_id} not found"),
                ));
            };
            let Some(ws) = self.state.workspaces.get(ws_idx) else {
                return Err((
                    "workspace_not_found".into(),
                    format!("workspace {workspace_id} not found"),
                ));
            };
            Ok(ws
                .tabs
                .iter()
                .flat_map(|tab| tab.layout.pane_ids().into_iter())
                .filter_map(|pane_id| self.pane_info(ws_idx, pane_id))
                .collect())
        } else {
            Ok(self
                .state
                .workspaces
                .iter()
                .enumerate()
                .flat_map(|(ws_idx, ws)| {
                    ws.tabs
                        .iter()
                        .flat_map(|tab| tab.layout.pane_ids().into_iter())
                        .filter_map(move |pane_id| self.pane_info(ws_idx, pane_id))
                })
                .collect())
        }
    }

    pub(super) fn tab_info(
        &self,
        ws_idx: usize,
        tab_idx: usize,
    ) -> Option<crate::api::schema::TabInfo> {
        let ws = self.state.workspaces.get(ws_idx)?;
        let tab = ws.tabs.get(tab_idx)?;
        let (agg_state, seen) = tab
            .panes
            .values()
            .filter_map(|pane| {
                self.state
                    .terminals
                    .get(&pane.attached_terminal_id)
                    .map(|terminal| (terminal.state, pane.seen))
            })
            .max_by_key(|(state, seen)| tab_attention_priority(*state, *seen))
            .unwrap_or((crate::detect::AgentState::Unknown, true));
        Some(crate::api::schema::TabInfo {
            tab_id: self.public_tab_id(ws_idx, tab_idx)?,
            workspace_id: self.public_workspace_id(ws_idx),
            number: tab.number,
            label: ws.tab_display_name(tab_idx)?,
            focused: self.state.active == Some(ws_idx) && ws.active_tab == tab_idx,
            pane_count: tab.panes.len(),
            agent_status: pane_agent_status(agg_state, seen),
        })
    }

    pub(crate) fn emit_workspace_open_events(&mut self, ws_idx: usize) {
        let workspace_info = self.workspace_info(ws_idx);
        let Some(tab) = self.tab_info(ws_idx, 0) else {
            return;
        };
        let Some(root_pane) = self.root_pane_info(ws_idx, 0) else {
            return;
        };
        self.emit_event(EventEnvelope {
            event: EventKind::WorkspaceCreated,
            data: EventData::WorkspaceCreated {
                workspace: workspace_info,
            },
        });
        self.emit_tab_and_pane_created_events(tab, root_pane);
        self.emit_layout_updated_event(ws_idx, 0);
    }

    pub(crate) fn emit_tab_created_events(&mut self, ws_idx: usize, tab_idx: usize) {
        let Some(tab) = self.tab_info(ws_idx, tab_idx) else {
            return;
        };
        let Some(root_pane) = self.root_pane_info(ws_idx, tab_idx) else {
            return;
        };
        self.emit_tab_and_pane_created_events(tab, root_pane);
        self.emit_layout_updated_event(ws_idx, tab_idx);
    }

    fn emit_tab_and_pane_created_events(
        &mut self,
        tab: crate::api::schema::TabInfo,
        root_pane: crate::api::schema::PaneInfo,
    ) {
        self.emit_event(EventEnvelope {
            event: EventKind::TabCreated,
            data: EventData::TabCreated { tab },
        });
        self.emit_event(EventEnvelope {
            event: EventKind::PaneCreated,
            data: EventData::PaneCreated { pane: root_pane },
        });
    }

    pub(super) fn workspace_created_result(
        &self,
        ws_idx: usize,
    ) -> Option<crate::api::schema::ResponseResult> {
        Some(crate::api::schema::ResponseResult::WorkspaceCreated {
            workspace: self.workspace_info(ws_idx),
            tab: self.tab_info(ws_idx, 0)?,
            root_pane: self.root_pane_info(ws_idx, 0)?,
        })
    }

    pub(super) fn tab_created_result(
        &self,
        ws_idx: usize,
        tab_idx: usize,
    ) -> Option<crate::api::schema::ResponseResult> {
        Some(crate::api::schema::ResponseResult::TabCreated {
            tab: self.tab_info(ws_idx, tab_idx)?,
            root_pane: self.root_pane_info(ws_idx, tab_idx)?,
        })
    }

    pub(super) fn root_pane_info(
        &self,
        ws_idx: usize,
        tab_idx: usize,
    ) -> Option<crate::api::schema::PaneInfo> {
        let ws = self.state.workspaces.get(ws_idx)?;
        let tab = ws.tabs.get(tab_idx)?;
        self.pane_info(ws_idx, tab.root_pane)
    }

    pub(super) fn pane_info(
        &self,
        ws_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<crate::api::schema::PaneInfo> {
        let mut pane = self.pane_metadata(ws_idx, pane_id)?;
        pane.scroll = self
            .state
            .runtime_for_pane_in_workspace(&self.terminal_runtimes, ws_idx, pane_id)
            .and_then(|runtime| runtime.scroll_metrics())
            .map(|metrics| crate::api::schema::PaneScrollInfo {
                offset_from_bottom: metrics.offset_from_bottom as u64,
                max_offset_from_bottom: metrics.max_offset_from_bottom as u64,
                viewport_rows: metrics.viewport_rows as u64,
            });
        Some(pane)
    }

    pub(super) fn pane_metadata(
        &self,
        ws_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<crate::api::schema::PaneInfo> {
        let ws = self.state.workspaces.get(ws_idx)?;
        let pane = ws.pane_state(pane_id)?;
        let terminal = self.state.terminals.get(&pane.attached_terminal_id)?;
        let tab_idx = ws.find_tab_index_for_pane(pane_id)?;
        let focused = self.state.active == Some(ws_idx)
            && ws.active_tab == tab_idx
            && ws
                .focused_pane_id()
                .is_some_and(|focused| focused == pane_id);
        let presentation = terminal.effective_presentation();
        let verdict = self.lane_liveness_verdict(ws_idx, pane_id);
        let held = self.pane_held_by_keeper(terminal);
        let (agent_status, stalled_seconds) =
            pane_agent_status_with_liveness(terminal.state, pane.seen, verdict);
        let (agent_status, stalled_seconds) =
            pane_agent_status_reporting(agent_status, stalled_seconds, held.is_some());
        Some(crate::api::schema::PaneInfo {
            pane_id: self.public_pane_id(ws_idx, pane_id)?,
            terminal_id: terminal.id.to_string(),
            workspace_id: self.public_workspace_id(ws_idx),
            tab_id: self.public_tab_id(ws_idx, tab_idx)?,
            focused,
            cwd: ws.tabs[tab_idx]
                .cwd_for_pane(pane_id, &self.state.terminals, &self.terminal_runtimes)
                .map(|cwd| cwd.display().to_string()),
            foreground_cwd: ws.tabs[tab_idx]
                .foreground_cwd_for_pane(pane_id, &self.terminal_runtimes)
                .map(|cwd| cwd.display().to_string()),
            restore_error: terminal.restore_error.clone(),
            label: terminal.manual_label.clone(),
            agent: terminal.effective_agent_label().map(str::to_string),
            title: presentation.title,
            terminal_title: terminal.terminal_title.clone(),
            terminal_title_stripped: terminal.terminal_title_stripped(),
            display_agent: presentation.display_agent,
            agent_status,
            state_labels: presentation.state_labels,
            tokens: terminal.metadata_tokens.values(),
            agent_session: terminal_agent_session_info(terminal),
            scroll: None,
            revision: terminal.revision,
            stalled_seconds,
            held,
        })
    }

    /// The process holding the pane's input path, when it is not the agent the
    /// pane's record names.
    ///
    /// A hibernated lane's pane keeps its last agent record — the keeper holds
    /// the pane, not the agent — so the record alone would report the lane as
    /// idle and invite work that the keeper cannot accept. The foreground
    /// process is the pane's own answer to "who owns input here?", and it is
    /// the same fact the delivery path uses when it refuses the prompt.
    fn pane_held_by_keeper(
        &self,
        terminal: &crate::terminal::TerminalState,
    ) -> Option<crate::api::schema::PaneHeldInfo> {
        let runtime = self.terminal_runtimes.get(&terminal.id)?;
        let job = crate::detect::foreground_job(runtime.child_pid()?)?;
        let keeper = crate::detect::keeper_in_job(&job)?;
        Some(crate::api::schema::PaneHeldInfo {
            holder: "rez-keeper".to_string(),
            lane: keeper.lane,
            pid: Some(keeper.pid),
        })
    }

    /// Fresh liveness verdict for a pane, from the Behold daemon's published
    /// snapshot. `None` means the screen-derived status stands: the daemon is
    /// not running, the file is stale, the pane has no entry, or the entry says
    /// something other than `stuck`/`dead`.
    ///
    /// This only reads the snapshot. herdr deliberately has no second liveness
    /// derivation (see the design contract in `crate::liveness`).
    pub(super) fn lane_liveness_verdict(
        &self,
        ws_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<crate::liveness::LaneVerdict> {
        let lane_key = self.public_workspace_id(ws_idx);
        let public_pane_id = self.public_pane_id(ws_idx, pane_id)?;
        self.state.liveness.verdict_for(&lane_key, &public_pane_id)
    }

    pub(super) fn lookup_runtime(
        &self,
        ws_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<(&crate::terminal::TerminalRuntime, String)> {
        let runtime =
            self.state
                .runtime_for_pane_in_workspace(&self.terminal_runtimes, ws_idx, pane_id)?;
        Some((runtime, self.public_workspace_id(ws_idx)))
    }

    pub(super) fn lookup_runtime_sender(
        &self,
        ws_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<&crate::terminal::TerminalRuntime> {
        self.state
            .runtime_for_pane_in_workspace(&self.terminal_runtimes, ws_idx, pane_id)
    }

    pub(super) fn workspace_info(&self, index: usize) -> crate::api::schema::WorkspaceInfo {
        let ws = &self.state.workspaces[index];
        let (agg_state, seen) = ws.aggregate_state(&self.state.terminals);
        crate::api::schema::WorkspaceInfo {
            workspace_id: self.public_workspace_id(index),
            number: index + 1,
            label: ws.display_name_from(&self.state.terminals, &self.terminal_runtimes),
            focused: self.state.active == Some(index),
            pane_count: ws.public_pane_numbers.len(),
            tab_count: ws.tabs.len(),
            active_tab_id: self.public_tab_id(index, ws.active_tab).unwrap_or_else(|| {
                crate::workspace::public_tab_id_for_number(&ws.id, ws.active_tab + 1)
            }),
            agent_status: pane_agent_status(agg_state, seen),
            tokens: ws.metadata_tokens.values(),
            worktree: ws
                .worktree_space()
                .map(|space| crate::api::schema::WorkspaceWorktreeInfo {
                    repo_key: space.key.clone(),
                    repo_name: space.label.clone(),
                    repo_root: space.repo_root.display().to_string(),
                    checkout_path: space.checkout_path.display().to_string(),
                    is_linked_worktree: space.is_linked_worktree,
                    // Read the filesystem at report time: a stored boolean
                    // would go stale exactly the way the label did.
                    checkout_state: if space.checkout_path.is_dir() {
                        crate::api::schema::CheckoutState::Linked
                    } else {
                        crate::api::schema::CheckoutState::CheckoutMissing
                    },
                }),
        }
    }
}

fn terminal_agent_session_info(
    terminal: &crate::terminal::TerminalState,
) -> Option<crate::api::schema::AgentSessionInfo> {
    if let Some(authority) = terminal.hook_authority.as_ref() {
        if let Some(session_ref) = authority.session_ref.as_ref() {
            return Some(crate::api::schema::AgentSessionInfo {
                source: authority.source.clone(),
                agent: authority.agent_label.clone(),
                kind: session_ref.kind,
                value: session_ref.value.clone(),
            });
        }
    }

    terminal
        .persisted_agent_session
        .as_ref()
        .map(|session| crate::api::schema::AgentSessionInfo {
            source: session.source.clone(),
            agent: session.agent.clone(),
            kind: session.session_ref.kind,
            value: session.session_ref.value.clone(),
        })
}

#[cfg(test)]
mod liveness_status_tests {
    use super::*;
    use crate::api::schema::AgentStatus;
    use crate::detect::{Agent, AgentState};

    /// One workspace whose only pane runs pi and whose screen chrome says
    /// `working` — the exact shape of the w89 stall that motivated the
    /// snapshot consumer.
    fn app_with_working_pi_pane() -> (App, crate::layout::PaneId) {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &crate::config::Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = vec![Workspace::test_new("lane")];
        app.state.ensure_test_terminals();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0]
            .pane_state(pane_id)
            .expect("test pane")
            .attached_terminal_id
            .clone();
        app.state
            .terminals
            .get_mut(&terminal_id)
            .expect("test terminal")
            .set_detected_state(Some(Agent::Pi), AgentState::Working);
        (app, pane_id)
    }

    fn rfc3339_seconds_ago(seconds: i64) -> String {
        let at = time::OffsetDateTime::now_utc() - time::Duration::seconds(seconds);
        at.format(&time::format_description::well_known::Rfc3339)
            .expect("test timestamp formats")
    }

    fn snapshot_json(lane: &str, pane: &str, state: &str, observed_seconds_ago: i64) -> String {
        let observed = rfc3339_seconds_ago(observed_seconds_ago);
        let mut lanes = serde_json::Map::new();
        lanes.insert(
            lane.to_string(),
            serde_json::json!({
                "state": state,
                "observedAt": observed,
                "evidence": {
                    "pane": pane,
                    "pid": 36217,
                    "pidAlive": true,
                    "sessionAgeSeconds": 7200,
                    "worktreeAgeSeconds": 7210
                }
            }),
        );
        serde_json::json!({
            "schemaVersion": 1,
            "observedAt": observed,
            "source": "behold-daemon",
            "lanes": lanes
        })
        .to_string()
    }

    fn install_snapshot(app: &mut App, json: &str) {
        app.state.liveness = crate::liveness::LivenessCache::pinned(
            json,
            crate::liveness::DEFAULT_MAX_AGE,
            std::time::Duration::ZERO,
        );
    }

    fn lane_and_pane(app: &App, pane_id: crate::layout::PaneId) -> (String, String) {
        (
            app.public_workspace_id(0),
            app.public_pane_id(0, pane_id).expect("public pane id"),
        )
    }

    fn pane_status(app: &App, pane_id: crate::layout::PaneId) -> (AgentStatus, Option<u64>) {
        let pane = app.pane_metadata(0, pane_id).expect("pane metadata");
        (pane.agent_status, pane.stalled_seconds)
    }

    #[test]
    fn fresh_stuck_snapshot_reports_stalled_over_working_chrome() {
        let (mut app, pane_id) = app_with_working_pi_pane();
        let (lane, pane) = lane_and_pane(&app, pane_id);
        install_snapshot(&mut app, &snapshot_json(&lane, &pane, "stuck", 5));

        assert_eq!(
            pane_status(&app, pane_id),
            (AgentStatus::Stalled, Some(7200)),
            "a visible spinner must not win over a fresh stuck verdict"
        );
        let agent = app.agent_info(0, pane_id).expect("agent info");
        assert_eq!(agent.agent_status, AgentStatus::Stalled);
        assert_eq!(agent.stalled_seconds, Some(7200));
    }

    #[test]
    fn fresh_working_snapshot_leaves_working_with_no_stall_flag() {
        let (mut app, pane_id) = app_with_working_pi_pane();
        let (lane, pane) = lane_and_pane(&app, pane_id);
        install_snapshot(&mut app, &snapshot_json(&lane, &pane, "working", 5));

        assert_eq!(pane_status(&app, pane_id), (AgentStatus::Working, None));
        let agent = app.agent_info(0, pane_id).expect("agent info");
        assert_eq!(agent.agent_status, AgentStatus::Working);
        assert_eq!(agent.stalled_seconds, None);
    }

    #[test]
    fn fresh_idle_snapshot_reports_idle_over_a_working_claim() {
        // The bead's shape (swarm-9skjt): the screen still claims working while the
        // lane's session has made no progress for hours. The daemon measured it and
        // published `idle`; the reported status must follow the measurement.
        let (mut app, pane_id) = app_with_working_pi_pane();
        let (lane, pane) = lane_and_pane(&app, pane_id);
        install_snapshot(&mut app, &snapshot_json(&lane, &pane, "idle", 5));

        assert_eq!(
            pane_status(&app, pane_id),
            (AgentStatus::Idle, None),
            "a stale working claim must not survive a fresh idle verdict"
        );
        let agent = app.agent_info(0, pane_id).expect("agent info");
        assert_eq!(agent.agent_status, AgentStatus::Idle);
        assert_eq!(agent.stalled_seconds, None);
    }

    #[test]
    fn no_snapshot_at_all_keeps_todays_screen_derived_status() {
        let (mut app, pane_id) = app_with_working_pi_pane();
        app.state.liveness = crate::liveness::LivenessCache::new(
            Some(
                std::env::temp_dir()
                    .join(format!("herdr-liveness-absent-{}.json", std::process::id())),
            ),
            crate::liveness::DEFAULT_MAX_AGE,
        );

        assert_eq!(
            pane_status(&app, pane_id),
            (AgentStatus::Working, None),
            "a machine where the daemon never ran must behave exactly as before"
        );
    }

    #[test]
    fn stale_snapshot_falls_back_instead_of_freezing_on_the_old_verdict() {
        let (mut app, pane_id) = app_with_working_pi_pane();
        let (lane, pane) = lane_and_pane(&app, pane_id);
        install_snapshot(&mut app, &snapshot_json(&lane, &pane, "stuck", 600));

        assert_eq!(
            pane_status(&app, pane_id),
            (AgentStatus::Working, None),
            "a stale verdict is not authoritative"
        );
    }

    #[test]
    fn fresh_dead_snapshot_reports_the_lane_as_not_running() {
        let (mut app, pane_id) = app_with_working_pi_pane();
        let (lane, pane) = lane_and_pane(&app, pane_id);
        install_snapshot(&mut app, &snapshot_json(&lane, &pane, "dead", 5));

        assert_eq!(pane_status(&app, pane_id), (AgentStatus::Dead, None));
    }

    #[test]
    fn unknown_state_keeps_the_screen_verdict() {
        let (mut app, pane_id) = app_with_working_pi_pane();
        let (lane, pane) = lane_and_pane(&app, pane_id);
        install_snapshot(&mut app, &snapshot_json(&lane, &pane, "unknown", 5));

        assert_eq!(pane_status(&app, pane_id), (AgentStatus::Working, None));
    }
}
