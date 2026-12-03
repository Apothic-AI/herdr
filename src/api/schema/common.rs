use serde::{Deserialize, Serialize};

pub(super) fn metadata_token_patch_schema(
    _generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "maxProperties": 16,
        "propertyNames": { "pattern": "^[A-Za-z0-9_-]{1,32}$" },
        "additionalProperties": { "type": ["string", "null"] }
    })
}

pub(super) fn metadata_token_values_schema(
    _generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "maxProperties": 32,
        "propertyNames": { "pattern": "^[A-Za-z0-9_-]{1,32}$" },
        "additionalProperties": { "type": "string" }
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
pub struct EmptyParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorkspaceTarget {
    pub workspace_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PaneTarget {
    pub pane_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProductAnnouncementDismissParams {
    pub version: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ReleaseNotesDismissParams {
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TabTarget {
    pub tab_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentTarget {
    pub target: String,
}

crate::cli::projection::cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct ClientWindowTitleSetParams => ClientWindowTitleSetProjection {
        pub title: String => crate::cli::projection::Field::new(String::new()).input(
            crate::cli::projection::Input::positional("title", 0, |title, value| {
                *title = value.to_owned();
                Ok(())
            }).value_name("TITLE").verbatim()
        ),
    }
}

/// Updates whether the requesting client shell receives and controls pane presentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ClientShellSurfaceSetParams {
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplitDirection {
    Right,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReadSource {
    Visible,
    Recent,
    RecentUnwrapped,
    Detection,
}

pub(crate) const READ_SOURCES: &[crate::cli::projection::Choice<ReadSource>] = &[
    crate::cli::projection::Choice::new("visible", ReadSource::Visible),
    crate::cli::projection::Choice::new("recent", ReadSource::Recent),
    crate::cli::projection::Choice::new("recent-unwrapped", ReadSource::RecentUnwrapped),
    crate::cli::projection::Choice::hidden("recent_unwrapped", ReadSource::RecentUnwrapped),
    crate::cli::projection::Choice::new("detection", ReadSource::Detection),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ReadIntent {
    #[default]
    Interactive,
    Passive,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum ReadFormat {
    #[default]
    Text,
    Ansi,
}

pub(crate) const READ_FORMATS: &[crate::cli::projection::Choice<ReadFormat>] = &[
    crate::cli::projection::Choice::new("text", ReadFormat::Text),
    crate::cli::projection::Choice::new("ansi", ReadFormat::Ansi),
];

crate::cli::projection::cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct NotificationShowParams => NotificationShowProjection {
        pub title: String => notification_cli::title(),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub body: Option<String> => notification_cli::body(),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub position: Option<crate::config::ToastHerdrPosition> => notification_cli::position(),
        #[serde(default, skip_serializing_if = "NotificationShowSound::is_none")]
        pub sound: NotificationShowSound => notification_cli::sound(),
    }
}

mod notification_cli {
    use super::NotificationShowSound;
    use crate::cli::projection::{Field, Input, ParseError};
    use crate::config::ToastHerdrPosition;

    const POSITIONS: [(&str, ToastHerdrPosition); 4] = [
        ("top-left", ToastHerdrPosition::TopLeft),
        ("top-right", ToastHerdrPosition::TopRight),
        ("bottom-left", ToastHerdrPosition::BottomLeft),
        ("bottom-right", ToastHerdrPosition::BottomRight),
    ];
    const SOUNDS: [(&str, NotificationShowSound); 3] = [
        ("none", NotificationShowSound::None),
        ("done", NotificationShowSound::Done),
        ("request", NotificationShowSound::Request),
    ];

    pub(super) fn title() -> Field<String> {
        Field::new(String::new()).input(
            Input::positional("title", 0, |slot, value| {
                *slot = value.to_owned();
                Ok(())
            })
            .value_name("TITLE")
            .verbatim(),
        )
    }

    pub(super) fn body() -> Field<Option<String>> {
        Field::new(None)
            .input(crate::cli::workspace_bindings::optional_text("body", "TEXT").order(0))
    }

    pub(super) fn position() -> Field<Option<ToastHerdrPosition>> {
        Field::new(None).input(Input::value("position", "POSITION", |slot, value| {
            *slot = Some(POSITIONS.iter().find(|(name, _)| *name == value).map(|(_, value)| *value)
                .ok_or_else(|| ParseError::Usage(format!("invalid position: {value} (expected top-left, top-right, bottom-left, or bottom-right)")))?);
            Ok(())
        }).configure(|arg| arg.value_parser(clap::builder::PossibleValuesParser::new(POSITIONS.iter().map(|(name, _)| *name)))).order(1))
    }

    pub(super) fn sound() -> Field<NotificationShowSound> {
        Field::new(NotificationShowSound::None).input(
            Input::value("sound", "SOUND", |slot, value| {
                *slot = SOUNDS
                    .iter()
                    .find(|(name, _)| *name == value)
                    .map(|(_, value)| *value)
                    .ok_or_else(|| {
                        ParseError::Usage(format!(
                            "invalid sound: {value} (expected none, done, or request)"
                        ))
                    })?;
                Ok(())
            })
            .configure(|arg| {
                arg.value_parser(clap::builder::PossibleValuesParser::new(
                    SOUNDS.iter().map(|(name, _)| *name),
                ))
            })
            .order(2),
        )
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum NotificationShowSound {
    #[default]
    None,
    Done,
    Request,
}

impl NotificationShowSound {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotificationShowReason {
    Shown,
    Disabled,
    RateLimited,
    NoForegroundClient,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClientWindowTitleReason {
    Set,
    Cleared,
    NoForegroundClient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaneAgentState {
    Idle,
    Working,
    Blocked,
    Unknown,
}

/// The process holding a pane's input path when it is not an agent.
///
/// A `rez keeper` holds a hibernated lane's pane: it owns the keyboard queue,
/// so work cannot be delivered to that pane even though a stale agent record
/// may still name the lane. `holder` names the holder kind (`rez-keeper`);
/// `lane` and `pid` are present when the holder's own command line says which
/// lane it holds and which process is doing the holding.
///
/// This is additive: when no holder is known the field is absent, and
/// `agent_status` keeps the value it had. When a holder is known,
/// `agent_status` is the existing `unknown` — a consumer that never reads
/// `held` still stops treating the pane as idle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PaneHeldInfo {
    pub holder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Agent status as reported to consumers.
///
/// `Stalled` and `Dead` are the two additive states fed by the Behold liveness
/// snapshot (`~/.local/state/behold/liveness.json`). They are only reported
/// while that snapshot is fresh; without it nothing here changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Idle,
    Working,
    Blocked,
    Done,
    Unknown,
    // Fed by the Behold liveness snapshot; screen chrome does not override
    // either. No per-variant docs: schemars would stop emitting a plain string
    // enum and every consumer's strict parser would see a oneOf instead.
    Stalled,
    Dead,
}

pub(crate) fn default_true() -> bool {
    true
}
