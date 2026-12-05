use serde::{Deserialize, Serialize};

use super::agents::AgentInfo;
use super::panes::{PaneInfo, PaneLayoutSnapshot};
use super::tabs::TabInfo;
use super::workspaces::WorkspaceInfo;

/// The operator's content policy, as `herdr api snapshot` publishes it.
///
/// This is the transport's own answer to "which panes may have their terminal text
/// read through the API", and it is published so that a consumer does not keep a
/// parallel list that can drift from the one actually enforced here (swarm-emdo).
/// `source` says which of three states the server is in: `file:<path>` (configured,
/// possibly holding nothing), `missing:<path>` (no policy configured here -- a consumer
/// should keep its own hold), or `unpublished` in a document that carried no block at all.
///
/// `load_error` is set when the policy file exists and cannot be read or parsed. In
/// that state *every* content read is refused, so a consumer must treat the empty
/// lists as "unknown", not as "nothing is held".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ContentPolicyInfo {
    pub withheld_workspaces: Vec<String>,
    pub withheld_tabs: Vec<String>,
    pub withheld_panes: Vec<String>,
    /// `file:<absolute path>` when the policy file is authoritative,
    /// `missing:<absolute path>` when no policy file exists, or `refused:<path>: <error>`
    /// when the file cannot be read (in which case every content read is refused).
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_error: Option<String>,
}

impl Default for ContentPolicyInfo {
    /// The value a document *without* a policy block deserializes to. It is not an
    /// empty policy that a reader may act on: `source` says this document published
    /// none, which a consumer has to treat as "this herdr predates the policy" rather
    /// than as "nothing is held".
    fn default() -> Self {
        Self {
            withheld_workspaces: Vec::new(),
            withheld_tabs: Vec::new(),
            withheld_panes: Vec::new(),
            source: "unpublished".to_string(),
            load_error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSnapshot {
    pub version: String,
    pub protocol: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_pane_id: Option<String>,
    /// Which content reads this server refuses, and where that policy came from.
    ///
    /// Always published, including when nothing is held: a consumer has to be able to
    /// tell "this herdr enforces a policy" from "this herdr predates the policy",
    /// because only the first lets it derive its own holds from this document.
    #[serde(default)]
    pub content_policy: ContentPolicyInfo,
    pub workspaces: Vec<WorkspaceInfo>,
    pub tabs: Vec<TabInfo>,
    pub panes: Vec<PaneInfo>,
    pub layouts: Vec<PaneLayoutSnapshot>,
    pub agents: Vec<AgentInfo>,
}
