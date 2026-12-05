//! The one place a content read is refused.
//!
//! Every request/response method that returns terminal text asks this module
//! before it reads, so the operator's content policy (see
//! [`crate::content_policy`]) has a single implementation rather than one per
//! door. A new content method is a call to [`App::content_withheld`]; a method
//! that forgets it is a door the policy does not cover, which is why the module
//! is named for the refusal rather than for any one handler.
//!
//! Two verdicts, deliberately distinct:
//!
//! * `content_withheld` — the policy names this workspace, tab or pane, and the
//!   message says which one. The caller is a cooperating tool: it asked a
//!   question the operator has answered "no" to.
//! * `content_policy_unreadable` — the policy file exists and cannot be read or
//!   parsed. The safe reading of a privacy hold whose policy is broken is "refuse
//!   everything and say why", never "no policy, read freely".

use crate::content_policy::ContentPolicy;
use crate::layout::PaneId;

use super::responses::encode_error;

use crate::app::App;

/// The refusal for one content read: an error code and a message that names the
/// id and the policy that withheld it.
pub(super) type Refusal = (&'static str, String);

impl App {
    /// The refusal for a content read of `pane_id`, if the operator's policy
    /// withholds it or the policy itself cannot be read.
    ///
    /// The ids come from the app's own public-id mapping, not from the request:
    /// a caller cannot dodge the policy by naming a pane a different way, and a
    /// tab is checked through the pane it holds rather than taken on trust.
    pub(super) fn content_withheld(&self, ws_idx: usize, pane_id: PaneId) -> Option<Refusal> {
        let policy = match ContentPolicy::load(self.roots().config()) {
            Ok(policy) => policy,
            Err(err) => {
                return Some(("content_policy_unreadable", err.to_string()));
            }
        };
        let workspace_id = self.public_workspace_id(ws_idx);
        let tab_id = self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.find_tab_index_for_pane(pane_id))
            .and_then(|tab_idx| self.public_tab_id(ws_idx, tab_idx));
        let pane_id = self.public_pane_id(ws_idx, pane_id);
        let withheld =
            policy.matched(Some(&workspace_id), tab_id.as_deref(), pane_id.as_deref())?;
        Some((
            "content_withheld",
            format!(
                "content withheld: {} {} is held by the content policy ({})",
                withheld.kind(),
                withheld.id(),
                policy.source.describe()
            ),
        ))
    }

    /// The same verdict, already encoded for a handler that has its request id in
    /// hand. `None` means the read may proceed.
    pub(super) fn content_withheld_error(
        &self,
        request_id: &str,
        ws_idx: usize,
        pane_id: PaneId,
    ) -> Option<String> {
        let (code, message) = self.content_withheld(ws_idx, pane_id)?;
        Some(encode_error(request_id.to_string(), code, message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{
        PaneReadParams, PaneSelectionReadParams, ReadFormat, ReadIntent, ReadSource,
        ResponseResult, SuccessResponse,
    };
    use crate::config::{Config, ConfigRoots};

    struct TestApp {
        app: App,
        workspace_id: String,
        pane_id: String,
        config_dir: std::path::PathBuf,
        _base: std::path::PathBuf,
    }

    /// An app over a private pair of config/state roots, with one workspace and its
    /// terminal. The policy file is written by each test, so nothing here touches the
    /// machine's real `~/.config/herdr`.
    fn test_app(name: &str) -> TestApp {
        let base = std::env::temp_dir().join(format!(
            "herdr-content-policy-app-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let roots = ConfigRoots::under(&base);
        let config_dir = roots.config().to_path_buf();
        std::fs::create_dir_all(&config_dir).unwrap();
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new_with_roots(
            roots,
            &Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        )
        .expect("test app starts");
        app.state.workspaces = vec![crate::workspace::Workspace::test_new("policy")];
        app.state.ensure_test_terminals();
        let workspace_id = app.state.workspaces[0].id.clone();
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let (runtime, _rx) =
            crate::terminal::TerminalRuntime::test_with_channel_capacity(80, 24, 8);
        app.state.insert_test_runtime(pane, runtime);
        let pane_id = app.public_pane_id(0, pane).unwrap();
        TestApp {
            app,
            workspace_id,
            pane_id,
            config_dir,
            _base: base,
        }
    }

    fn write_policy(config_dir: &std::path::Path, body: &str) {
        std::fs::write(ContentPolicy::path(config_dir), body).unwrap();
    }

    #[tokio::test]
    async fn a_held_workspace_refuses_pane_read_and_returns_no_text() {
        let mut fixture = test_app("held");
        write_policy(
            &fixture.config_dir,
            &format!(
                r#"{{"version": 1, "withheld": {{"workspaces": ["{}"]}}}}"#,
                fixture.workspace_id
            ),
        );

        let response = fixture.app.handle_pane_read(
            "read".into(),
            PaneReadParams {
                pane_id: fixture.pane_id.clone(),
                source: ReadSource::Recent,
                lines: Some(5),
                format: ReadFormat::Text,
                strip_ansi: true,
                intent: ReadIntent::Interactive,
            },
        );

        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "content_withheld");
        assert!(
            error.error.message.contains(&fixture.workspace_id),
            "the refusal has to name what held it: {}",
            error.error.message
        );
        assert!(
            error.error.message.contains("content-policy.json"),
            "the refusal has to name the policy file: {}",
            error.error.message
        );
        // No result at all: the refusal is an error, not an empty read.
        assert!(!response.contains("\"result\""), "{response}");
        assert!(!response.contains("\"text\""), "{response}");
    }

    #[tokio::test]
    async fn an_unheld_workspace_still_gets_its_text() {
        // The positive control: without it, a filter that refused everything would pass
        // the test above.
        let mut fixture = test_app("unheld");
        write_policy(
            &fixture.config_dir,
            r#"{"version": 1, "withheld": {"workspaces": ["w17"]}}"#,
        );
        let response = fixture.app.handle_pane_read(
            "read".into(),
            PaneReadParams {
                pane_id: fixture.pane_id.clone(),
                source: ReadSource::Recent,
                lines: Some(5),
                format: ReadFormat::Text,
                strip_ansi: true,
                intent: ReadIntent::Interactive,
            },
        );
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        assert!(matches!(success.result, ResponseResult::PaneRead { .. }));
    }

    #[tokio::test]
    async fn a_pane_named_directly_is_refused_even_in_an_unheld_workspace() {
        let fixture = test_app("pane-id");
        write_policy(
            &fixture.config_dir,
            &format!(
                r#"{{"version": 1, "withheld": {{"panes": ["{}"]}}}}"#,
                fixture.pane_id
            ),
        );
        let refusal = fixture
            .app
            .content_withheld(0, fixture.app.state.workspaces[0].tabs[0].root_pane);
        let (code, message) = refusal.expect("a pane named by the policy must be refused");
        assert_eq!(code, "content_withheld");
        assert!(message.contains("pane "), "{message}");
    }

    #[tokio::test]
    async fn an_unreadable_policy_refuses_every_content_read() {
        let mut fixture = test_app("unreadable");
        write_policy(&fixture.config_dir, "{ this is not json");
        let response = fixture.app.handle_pane_read(
            "read".into(),
            PaneReadParams {
                pane_id: fixture.pane_id.clone(),
                source: ReadSource::Recent,
                lines: Some(5),
                format: ReadFormat::Text,
                strip_ansi: true,
                intent: ReadIntent::Interactive,
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "content_policy_unreadable");
        assert!(error.error.message.contains("content-policy.json"));
    }

    #[tokio::test]
    async fn selection_text_is_a_content_door_too() {
        let fixture = test_app("selection");
        write_policy(
            &fixture.config_dir,
            &format!(
                r#"{{"version": 1, "withheld": {{"workspaces": ["{}"]}}}}"#,
                fixture.workspace_id
            ),
        );
        let result = fixture.app.pane_selection_text(&PaneSelectionReadParams {
            pane_id: fixture.pane_id.clone(),
            anchor: crate::api::schema::PaneTextPoint { row: 0, col: 0 },
            cursor: crate::api::schema::PaneTextPoint { row: 0, col: 1 },
            content_revision: None,
        });
        let (code, _message) = result.expect_err("selection text is terminal content");
        assert_eq!(code, "content_withheld");
    }

    #[tokio::test]
    async fn the_snapshot_publishes_the_policy_it_enforces() {
        let fixture = test_app("snapshot");
        write_policy(
            &fixture.config_dir,
            &format!(
                r#"{{"version": 1, "withheld": {{"workspaces": ["{}"], "tabs": ["wE:t19"]}}}}"#,
                fixture.workspace_id
            ),
        );
        let info = fixture.app.content_policy_info();
        assert_eq!(info.withheld_workspaces, vec![fixture.workspace_id.clone()]);
        assert_eq!(info.withheld_tabs, vec!["wE:t19".to_string()]);
        assert!(info.source.starts_with("file:"), "{}", info.source);
        assert!(info.load_error.is_none());

        // and the same lists are what the refusal consults: published == enforced
        let snapshot = fixture.app.session_snapshot();
        assert_eq!(snapshot.content_policy, info);
    }

    #[tokio::test]
    async fn an_unconfigured_policy_withholds_nothing_and_says_the_file_is_missing() {
        let fixture = test_app("default");
        let info = fixture.app.content_policy_info();
        // No compiled-in list: public ids restart at w1 per install, so a list in the
        // binary would hold the second workspace every user of herdr creates. "No file"
        // is published as such, which is a different fact from "a file holding nothing".
        assert!(info.source.starts_with("missing:"), "{}", info.source);
        assert!(info.withheld_workspaces.is_empty());
        assert!(info.withheld_tabs.is_empty());
        assert!(info.load_error.is_none());
        // and nothing is refused while no policy is configured
        assert!(fixture
            .app
            .content_withheld(0, fixture.app.state.workspaces[0].tabs[0].root_pane)
            .is_none());

        // the deserialized default is NOT an empty policy a consumer may act on
        let unpublished = crate::api::schema::ContentPolicyInfo::default();
        assert_eq!(unpublished.source, "unpublished");
    }
}
