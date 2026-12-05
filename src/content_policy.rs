//! The operator's content policy: which workspaces, tabs and panes herdr refuses
//! to hand terminal text out of through the API.
//!
//! Why the policy lives here (swarm-emdo, from
//! `docs/fleet-model/DECISION-held-workspace-scope-2026-12-04.md`): the hold used
//! to be the roster's own constant, enforced only in the roster's read path, so
//! `herdr agent read <pane id>` answered `rc=0` with a held pane's terminal text.
//! Two layers with two policies cannot agree, and the layer that can actually
//! refuse is this one. So herdr owns the policy, refuses content at its own
//! doors, and publishes the lists in `herdr api snapshot`; consumers derive their
//! held set from that publication instead of keeping a parallel list.
//!
//! What the hold is, precisely: **which tools may pull text out of a pane through
//! the API**. It is not a visibility switch — the operator's own TUI draws from
//! the server's terminal state and is untouched by it — and it is not a security
//! boundary: every lane runs as the same uid and the API socket is `0600`, so it
//! stops an accident, not an intent.
//!
//! Where it is enforced: `agent.read`, `pane.read` (which is also what
//! `herdr api wait` polls), `pane.selection_read`, `pane.copy_search` and
//! `pane.edit_scrollback` — the request/response methods that return terminal
//! text or move it somewhere else. The client's subscription stream is
//! deliberately *not* a door: that stream is the operator's view of their own
//! screen, and refusing it would blank that screen while withholding nothing from
//! anyone who wanted the text.
//!
//! The policy is `<config root>/content-policy.json`, and it is the operator's:
//! **there is no compiled-in list of held ids.** That is deliberate and it is not
//! a detail. Public workspace ids are per-install (`w1`, `w2`, … in creation
//! order), so a list written into this binary would hold the second workspace
//! every user of herdr ever creates — and it would make the fleet's own ids mean
//! something in a stranger's install. The hold is a decision about one machine, so
//! it lives in that machine's config.
//!
//! Two rules keep the source of truth unambiguous:
//!
//! * **No file means no hold**, and the snapshot says so (`source:
//!   missing:<path>`), which is a different fact from `source: file:<path>` with
//!   empty lists. A consumer that keeps its own hold can tell "this server has no
//!   policy configured" from "the operator released everything", and must keep
//!   its own floor in the first case.
//! * **An unreadable file fails closed**: every content read is refused with
//!   `content_policy_unreadable`, naming the file and the parse error. A privacy
//!   hold whose policy cannot be parsed must not decay into "no hold"; the
//!   failure has to be loud and total rather than silent and partial.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The policy file's name inside herdr's own config root.
pub(crate) const POLICY_FILE: &str = "content-policy.json";

/// The only `version` this build understands. A newer file is refused rather
/// than half-read: a policy written by a future herdr may mean something this
/// build cannot enforce, and enforcing part of it silently is the failure mode
/// this whole module exists to avoid.
const POLICY_VERSION: u32 = 1;

/// Which list matched an id, and the id itself, so a refusal can say what held it
/// instead of only that something did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Withheld {
    kind: &'static str,
    id: String,
}

impl Withheld {
    pub(crate) fn kind(&self) -> &'static str {
        self.kind
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }
}

/// Where the effective policy came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PolicySource {
    /// The file at this path is authoritative.
    File(PathBuf),
    /// No file exists. Nothing is withheld, and the snapshot says *why* so a
    /// consumer can tell this from a file that holds nothing.
    Missing(PathBuf),
}

impl PolicySource {
    /// A stable, absolute description: published in the snapshot, printed by
    /// `herdr policy list`, and named in every refusal.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::File(path) => format!("file:{}", path.display()),
            Self::Missing(path) => format!("missing:{}", path.display()),
        }
    }
}

/// The effective policy: exactly one of the file, or the fact that no file exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentPolicy {
    pub withheld_workspaces: BTreeSet<String>,
    pub withheld_tabs: BTreeSet<String>,
    pub withheld_panes: BTreeSet<String>,
    pub source: PolicySource,
}

impl ContentPolicy {
    /// No file: nothing is withheld, and the source says the file is missing rather
    /// than present-and-empty.
    pub(crate) fn none_configured(config_dir: &Path) -> Self {
        Self {
            withheld_workspaces: BTreeSet::new(),
            withheld_tabs: BTreeSet::new(),
            withheld_panes: BTreeSet::new(),
            source: PolicySource::Missing(Self::path(config_dir)),
        }
    }

    pub(crate) fn path(config_dir: &Path) -> PathBuf {
        config_dir.join(POLICY_FILE)
    }

    /// Load the effective policy from a config root.
    ///
    /// An absent file is "nothing is withheld, and no policy is configured". Anything
    /// else that goes wrong —
    /// an unreadable file, invalid JSON, an unknown version, a malformed id — is
    /// an error, because the alternative is silently enforcing less than the
    /// operator asked for.
    pub(crate) fn load(config_dir: &Path) -> Result<Self, PolicyError> {
        let path = Self::path(config_dir);
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::none_configured(config_dir))
            }
            Err(err) => {
                return Err(PolicyError::Unreadable {
                    path,
                    detail: err.to_string(),
                })
            }
        };
        Self::parse(&raw, path)
    }

    fn parse(raw: &str, path: PathBuf) -> Result<Self, PolicyError> {
        let file: PolicyFile = serde_json::from_str(raw).map_err(|err| PolicyError::Malformed {
            path: path.clone(),
            detail: err.to_string(),
        })?;
        if file.version != POLICY_VERSION {
            return Err(PolicyError::UnsupportedVersion {
                path,
                found: file.version,
            });
        }
        let withheld = file.withheld.unwrap_or_default();
        Ok(Self {
            withheld_workspaces: validate_list(&path, "workspaces", withheld.workspaces, "w")?,
            withheld_tabs: validate_list(&path, "tabs", withheld.tabs, "t:")?,
            withheld_panes: validate_list(&path, "panes", withheld.panes, "p:")?,
            source: PolicySource::File(path),
        })
    }

    /// The id herdr withholds, if any, for one pane and its real topology.
    ///
    /// The workspace is checked before the tab, and the tab before the pane, so a
    /// refusal names the broadest true reason. Every id is optional because the
    /// topology may not have an answer (a pane with no public number yet); an
    /// absent id simply cannot match.
    pub(crate) fn matched(
        &self,
        workspace_id: Option<&str>,
        tab_id: Option<&str>,
        pane_id: Option<&str>,
    ) -> Option<Withheld> {
        let candidates = [
            ("workspace", workspace_id, &self.withheld_workspaces),
            ("tab", tab_id, &self.withheld_tabs),
            ("pane", pane_id, &self.withheld_panes),
        ];
        for (kind, value, withheld) in candidates {
            let Some(value) = value else { continue };
            if withheld.contains(value) {
                return Some(Withheld {
                    kind,
                    id: value.to_string(),
                });
            }
        }
        None
    }

    /// Write this policy as the file at `config_dir`, creating the directory if it
    /// is missing. The write is atomic: a temporary file in the same directory,
    /// then a rename, so a reader never sees half a policy and a crash cannot
    /// leave the file unparsable.
    pub(crate) fn save(&self, config_dir: &Path) -> io::Result<PathBuf> {
        let path = Self::path(config_dir);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = PolicyFile {
            version: POLICY_VERSION,
            withheld: Some(WithheldLists {
                workspaces: self.withheld_workspaces.iter().cloned().collect(),
                tabs: self.withheld_tabs.iter().cloned().collect(),
                panes: self.withheld_panes.iter().cloned().collect(),
            }),
        };
        let mut body = serde_json::to_string_pretty(&file).expect("policy file serializes");
        body.push('\n');
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, body.as_bytes())?;
        if let Err(err) = fs::rename(&temporary, &path) {
            let _ = fs::remove_file(&temporary);
            return Err(err);
        }
        Ok(path)
    }

    /// The list a CLI mutation should modify, by id shape.
    pub(crate) fn set_withheld(&mut self, kind: &str, id: &str) {
        match kind {
            "workspace" => {
                self.withheld_workspaces.insert(id.to_string());
            }
            "tab" => {
                self.withheld_tabs.insert(id.to_string());
            }
            "pane" => {
                self.withheld_panes.insert(id.to_string());
            }
            other => unreachable!("unknown withheld kind: {other}"),
        }
    }

    pub(crate) fn clear_withheld(&mut self, kind: &str, id: &str) -> bool {
        match kind {
            "workspace" => self.withheld_workspaces.remove(id),
            "tab" => self.withheld_tabs.remove(id),
            "pane" => self.withheld_panes.remove(id),
            other => unreachable!("unknown withheld kind: {other}"),
        }
    }
}

#[derive(Debug)]
pub(crate) enum PolicyError {
    Unreadable {
        path: PathBuf,
        detail: String,
    },
    Malformed {
        path: PathBuf,
        detail: String,
    },
    UnsupportedVersion {
        path: PathBuf,
        found: u32,
    },
    InvalidId {
        path: PathBuf,
        list: &'static str,
        id: String,
    },
}

impl PolicyError {
    /// The file the policy was being read from, when there is one.
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Unreadable { path, .. }
            | Self::Malformed { path, .. }
            | Self::UnsupportedVersion { path, .. }
            | Self::InvalidId { path, .. } => path,
        }
    }
}

impl std::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable { path, detail } => write!(
                f,
                "the content policy at {} cannot be read ({detail}); every content read is \
                 refused until it can be — run `herdr policy list`",
                path.display()
            ),
            Self::Malformed { path, detail } => write!(
                f,
                "the content policy at {} is not valid JSON for version {POLICY_VERSION} \
                 ({detail}); every content read is refused until it parses",
                path.display()
            ),
            Self::UnsupportedVersion { path, found } => write!(
                f,
                "the content policy at {} declares version {found}, and this herdr understands \
                 version {POLICY_VERSION}; every content read is refused rather than enforcing \
                 part of a policy it does not understand",
                path.display()
            ),
            Self::InvalidId { path, list, id } => write!(
                f,
                "the content policy at {} lists {id:?} in {list}, which is not a herdr id; every \
                 content read is refused until it is fixed",
                path.display()
            ),
        }
    }
}

impl std::error::Error for PolicyError {}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct PolicyFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    withheld: Option<WithheldLists>,
}

fn default_version() -> u32 {
    POLICY_VERSION
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct WithheldLists {
    #[serde(default)]
    workspaces: Vec<String>,
    #[serde(default)]
    tabs: Vec<String>,
    #[serde(default)]
    panes: Vec<String>,
}

/// A list of ids, de-duplicated, each one checked against the shape its kind has.
///
/// The shape check is deliberately shallow — herdr's public ids are
/// `w<base32>` for a workspace, `w<base32>:t<n>` for a tab and `w<base32>:p<n>`
/// for a pane — because the job is to catch a typo that would otherwise be a
/// silent non-match, not to duplicate the id generator here.
fn validate_list(
    path: &Path,
    list: &'static str,
    ids: Vec<String>,
    shape: &str,
) -> Result<BTreeSet<String>, PolicyError> {
    let mut out = BTreeSet::new();
    for id in ids {
        let id = id.trim().to_string();
        if !valid_id(&id, shape) {
            return Err(PolicyError::InvalidId {
                path: path.to_path_buf(),
                list,
                id,
            });
        }
        out.insert(id);
    }
    Ok(out)
}

fn valid_id(id: &str, shape: &str) -> bool {
    let Some(rest) = id.strip_prefix('w') else {
        return false;
    };
    match shape {
        "w" => !rest.is_empty() && rest.chars().all(is_id_char),
        // `t:` and `p:` name the qualifier the id must carry: a tab id is
        // `w<workspace>:t<number>`, a pane id `w<workspace>:p<number>`.
        qualifier => {
            let Some((workspace, tail)) = rest.split_once(':') else {
                return false;
            };
            let key = &qualifier[..1];
            !workspace.is_empty()
                && workspace.chars().all(is_id_char)
                && tail.len() > key.len()
                && tail.starts_with(key)
                && tail[key.len()..].chars().all(is_id_char)
        }
    }
}

fn is_id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Classify an id the operator typed into the list it belongs to.
///
/// The shape is herdr's own public id vocabulary, so no flag is needed:
/// `w17` is a workspace, `w17:t81` a tab, `w17:p89` a pane.
pub(crate) fn classify_id(id: &str) -> Option<&'static str> {
    let id = id.trim();
    if id.contains(":p") {
        valid_id(id, "p:").then_some("pane")
    } else if id.contains(":t") {
        valid_id(id, "t:").then_some("tab")
    } else {
        valid_id(id, "w").then_some("workspace")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "herdr-content-policy-{}-{}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_file_withholds_nothing_and_says_the_file_is_missing() {
        let root = temp_root("absent");
        let policy = ContentPolicy::load(&root).unwrap();
        assert_eq!(
            policy.source,
            PolicySource::Missing(ContentPolicy::path(&root))
        );
        assert!(policy
            .matched(Some("w2"), Some("w2:p1A"), Some("w2:p1A"))
            .is_none());
        assert!(policy.matched(Some("w17"), None, None).is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_missing_file_is_a_different_fact_from_an_empty_one() {
        // What a consumer needs to tell apart: "no policy configured" is not "the
        // operator released everything". A compiled-in list would blur the two and
        // would hold the second workspace of every fresh herdr install, because
        // public ids restart at w1 per install.
        let root = temp_root("missing-vs-empty");
        let missing = ContentPolicy::load(&root).unwrap();
        fs::write(
            ContentPolicy::path(&root),
            r#"{"version": 1, "withheld": {"workspaces": [], "tabs": [], "panes": []}}"#,
        )
        .unwrap();
        let empty = ContentPolicy::load(&root).unwrap();
        assert_eq!(missing.withheld_workspaces, empty.withheld_workspaces);
        assert!(missing.source.describe().starts_with("missing:"));
        assert!(empty.source.describe().starts_with("file:"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_is_authoritative_even_when_it_holds_nothing() {
        let root = temp_root("authoritative");
        fs::write(
            ContentPolicy::path(&root),
            r#"{"version": 1, "withheld": {"workspaces": [], "tabs": [], "panes": []}}"#,
        )
        .unwrap();
        let policy = ContentPolicy::load(&root).unwrap();
        assert_eq!(
            policy.source,
            PolicySource::File(ContentPolicy::path(&root))
        );
        assert!(policy.withheld_workspaces.is_empty());
        assert!(policy.withheld_tabs.is_empty());
        assert!(policy.withheld_panes.is_empty());
        // The default's w2 is NOT merged in: the file replaced the policy.
        assert!(policy.matched(Some("w2"), None, None).is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_matched_tab_or_pane_is_reported_with_its_kind_and_id() {
        let root = temp_root("kinds");
        fs::write(
            ContentPolicy::path(&root),
            r#"{"version": 1, "withheld": {
                 "workspaces": ["w2"],
                 "tabs": ["wE:t19"],
                 "panes": ["w17:p7T"]}}"#,
        )
        .unwrap();
        let policy = ContentPolicy::load(&root).unwrap();
        let workspace = policy.matched(Some("w2"), None, None).unwrap();
        assert_eq!((workspace.kind(), workspace.id()), ("workspace", "w2"));
        let tab = policy.matched(Some("wE"), Some("wE:t19"), None).unwrap();
        assert_eq!((tab.kind(), tab.id()), ("tab", "wE:t19"));
        let pane = policy
            .matched(Some("w17"), Some("w17:t1"), Some("w17:p7T"))
            .unwrap();
        assert_eq!((pane.kind(), pane.id()), ("pane", "w17:p7T"));
        assert!(policy
            .matched(Some("w17"), Some("w17:t1"), Some("w17:p7U"))
            .is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_unparsable_file_is_an_error_and_says_the_hold_is_off_until_fixed() {
        let root = temp_root("malformed");
        fs::write(ContentPolicy::path(&root), "{ not json").unwrap();
        let err = ContentPolicy::load(&root).unwrap_err();
        assert!(matches!(err, PolicyError::Malformed { .. }));
        let message = err.to_string();
        assert!(
            message.contains("every content read is refused"),
            "{message}"
        );
        assert!(message.contains("content-policy.json"), "{message}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_future_version_is_refused_rather_than_half_enforced() {
        let root = temp_root("version");
        fs::write(
            ContentPolicy::path(&root),
            r#"{"version": 2, "withheld": {}}"#,
        )
        .unwrap();
        let err = ContentPolicy::load(&root).unwrap_err();
        assert!(matches!(
            err,
            PolicyError::UnsupportedVersion { found: 2, .. }
        ));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_id_that_could_never_match_is_refused_instead_of_ignored() {
        let root = temp_root("invalid-id");
        fs::write(
            ContentPolicy::path(&root),
            r#"{"version": 1, "withheld": {"workspaces": ["2"]}}"#,
        )
        .unwrap();
        let err = ContentPolicy::load(&root).unwrap_err();
        assert!(matches!(
            err,
            PolicyError::InvalidId {
                list: "workspaces",
                ..
            }
        ));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn save_then_load_round_trips() {
        let root = temp_root("round-trip");
        let mut policy = ContentPolicy::load(&root).unwrap();
        assert!(matches!(policy.source, PolicySource::Missing(_)));
        policy.set_withheld("workspace", "w2");
        policy.set_withheld("tab", "wE:t19");
        policy.save(&root).unwrap();

        let reloaded = ContentPolicy::load(&root).unwrap();
        assert_eq!(
            reloaded.source,
            PolicySource::File(ContentPolicy::path(&root))
        );
        assert!(reloaded.matched(Some("w2"), None, None).is_some());
        assert!(reloaded.matched(Some("wE"), Some("wE:t19"), None).is_some());

        // A release writes a file that genuinely omits the entry, and an added
        // entry survives the same trip.
        let mut policy = reloaded;
        assert!(policy.clear_withheld("workspace", "w2"));
        policy.set_withheld("pane", "w17:p7T");
        policy.save(&root).unwrap();
        let reloaded = ContentPolicy::load(&root).unwrap();
        assert!(reloaded.matched(Some("w2"), None, None).is_none());
        assert!(reloaded
            .matched(Some("w17"), Some("w17:t1"), Some("w17:p7T"))
            .is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ids_are_classified_by_their_own_shape() {
        assert_eq!(classify_id("w17"), Some("workspace"));
        assert_eq!(classify_id("wE"), Some("workspace"));
        assert_eq!(classify_id("w17:t81"), Some("tab"));
        assert_eq!(classify_id("wE:t19"), Some("tab"));
        assert_eq!(classify_id("w17:p89"), Some("pane"));
        assert_eq!(classify_id("17"), None);
        assert_eq!(classify_id(""), None);
        assert_eq!(classify_id("w"), None);
        assert_eq!(classify_id("w17:t"), None);
    }

    #[test]
    fn a_trimmed_id_is_written_trimmed() {
        let root = temp_root("trim");
        fs::write(
            ContentPolicy::path(&root),
            r#"{"version": 1, "withheld": {"workspaces": [" w2 "]}}"#,
        )
        .unwrap();
        let policy = ContentPolicy::load(&root).unwrap();
        assert!(policy.withheld_workspaces.contains("w2"));
    }
}
