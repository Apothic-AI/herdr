//! Parked (hibernated) lanes, as recorded by rez.
//!
//! rez owns hibernation. It writes one record per lane to
//! `<rez state>/lanes/<lane>.json` with `state: "sleeping"`, and a keeper — not
//! an agent — holds the pane. herdr's own session snapshot keeps the last agent
//! session it saw for that pane, because the pane still exists; session restore
//! used to read that as licence to start the agent again. So a deliberate park
//! survived exactly until the next herdr start, and a reboot revived every
//! sleeping lane at once (swarm-zlcz).
//!
//! This module supplies the missing per-pane input: before planning an agent
//! resume, restore asks whether rez says the lane is parked, and if it does the
//! agent is not started. The restored pane replays the screen it was saved
//! with, the rez keeper re-attaches, and the keeper paints its own
//! `state=sleeping` banner with the suspend time.
//!
//! Fail-open by construction: a missing directory, an unreadable or malformed
//! record, or a record whose state is not `sleeping` all mean "not parked",
//! which is exactly the behaviour before this module existed. herdr never
//! writes hibernation state; the rez record is the record.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::agent_resume::AgentSessionRefKind;

/// rez's own state-directory override. When the writer relocates its state the
/// reader follows the same variable rather than guessing a second location.
pub const REZ_STATE_DIR_ENV: &str = "REZ_STATE_DIR";

/// rez's default state root, relative to `$HOME` (see rez `stateRoot`).
pub const DEFAULT_STATE_RELATIVE: &str = ".local/state/rez";

/// Subdirectory holding one JSON record per lane.
pub const LANES_SUBDIR: &str = "lanes";

/// The only state this module treats as parked. `awake` obviously resumes, and
/// `waking` is a wake in flight — the agent is already being started by rez, so
/// herdr must not race it; but it is also not a park to preserve, and treating
/// a transient value as a permanent gate would leave a lane down for good.
const STATE_SLEEPING: &str = "sleeping";

/// One parked lane, reduced to what restore and its log line need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedLane {
    pub lane: String,
    pub state: String,
    /// `suspended_at` from the record: when the operator (or the daemon) parked it.
    pub suspended_at: Option<String>,
    /// The record's own reason, which names what parked the lane and why.
    pub reason: Option<String>,
    pub role: Option<String>,
    /// The record this answer came from, so the log line names its provenance.
    pub record: PathBuf,
    session_path: Option<String>,
    session_id: Option<String>,
}

/// The hibernation records readable at load time, indexed by the keys a
/// restored pane can offer.
#[derive(Debug, Default, Clone)]
pub struct ParkedLanes {
    by_session_path: HashMap<String, ParkedLane>,
    by_session_id: HashMap<String, ParkedLane>,
    by_lane: HashMap<String, ParkedLane>,
}

#[derive(Debug, Deserialize)]
struct LaneRecord {
    #[serde(default)]
    lane: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    suspended_at: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    session_path: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
}

impl ParkedLanes {
    /// Read rez's lane records from the configured state root. Never fails: an
    /// absent or unreadable root is an empty index.
    pub fn load() -> Self {
        Self::load_from(&lanes_dir())
    }

    /// Read lane records from an explicit directory (tests, and callers that
    /// already resolved the root).
    pub fn load_from(dir: &Path) -> Self {
        let Ok(entries) = fs::read_dir(dir) else {
            return Self::default();
        };
        let mut lanes = Self::default();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(parked) = read_record(&path) else {
                continue;
            };
            if let Some(session_path) = parked.session_path.as_deref() {
                lanes
                    .by_session_path
                    .entry(session_path.to_string())
                    .or_insert_with(|| parked.clone());
            }
            if let Some(session_id) = parked.session_id.as_deref() {
                lanes
                    .by_session_id
                    .entry(session_id.to_string())
                    .or_insert_with(|| parked.clone());
            }
            lanes.by_lane.entry(parked.lane.clone()).or_insert(parked);
        }
        lanes
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.by_lane.is_empty()
    }

    /// Is the pane described by `lane_name` and its persisted agent session
    /// parked in rez?
    ///
    /// The session reference is authoritative when the pane has one: a pane
    /// carrying session A is not the same lane as a sleeping record for session
    /// B, however the names happen to line up (an awake twin is a real thing in
    /// this fleet). The lane name is only consulted when the pane has no
    /// comparable reference at all — the reported-resume case — because there
    /// is nothing stricter to compare.
    pub fn parked<'a>(
        &'a self,
        lane_name: Option<&str>,
        session: Option<(AgentSessionRefKind, &str)>,
    ) -> Option<&'a ParkedLane> {
        if let Some((kind, value)) = session {
            let value = value.trim();
            if !value.is_empty() {
                let matched = match kind {
                    AgentSessionRefKind::Path => self.by_session_path.get(value),
                    AgentSessionRefKind::Id => self.by_session_id.get(value),
                };
                if matched.is_some() {
                    return matched;
                }
                self.warn_name_only_match(lane_name, kind, value);
                return None;
            }
        }
        lane_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .and_then(|name| self.by_lane.get(name))
    }

    /// The records and the pane disagree about which session this lane runs.
    /// Restore proceeds (the pane's own record wins), but the mismatch is worth
    /// naming: it is how a partially-revived lane looks after a crash.
    fn warn_name_only_match(
        &self,
        lane_name: Option<&str>,
        kind: AgentSessionRefKind,
        value: &str,
    ) {
        let Some(name) = lane_name.map(str::trim).filter(|name| !name.is_empty()) else {
            return;
        };
        let Some(parked) = self.by_lane.get(name) else {
            return;
        };
        tracing::warn!(
            lane = name,
            resumed_session_kind = ?kind,
            resumed_session = value,
            parked_session = parked.session_path.as_deref().unwrap_or("<none>"),
            record = %parked.record.display(),
            "rez records this lane as sleeping but the pane's saved session is a different one; resuming the agent rather than leaving a pane that rez does not hold"
        );
    }
}

fn lanes_dir() -> PathBuf {
    let root = match std::env::var(REZ_STATE_DIR_ENV) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => match std::env::var("HOME") {
            Ok(home) if !home.trim().is_empty() => PathBuf::from(home).join(DEFAULT_STATE_RELATIVE),
            _ => PathBuf::from(DEFAULT_STATE_RELATIVE),
        },
    };
    root.join(LANES_SUBDIR)
}

fn read_record(path: &Path) -> Option<ParkedLane> {
    let raw = fs::read_to_string(path).ok()?;
    let record: LaneRecord = serde_json::from_str(&raw).ok()?;
    if record.state.as_deref().map(str::trim) != Some(STATE_SLEEPING) {
        return None;
    }
    let lane = record
        .lane
        .as_deref()
        .map(str::trim)
        .filter(|lane| !lane.is_empty())
        .map(str::to_string)
        .or_else(|| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_string)
        })?;
    Some(ParkedLane {
        lane,
        state: STATE_SLEEPING.to_string(),
        suspended_at: record.suspended_at,
        reason: record.reason,
        role: record.role,
        record: path.to_path_buf(),
        session_path: non_empty(record.session_path),
        session_id: non_empty(record.session_id),
    })
}

/// Defaults, whitespace and empty strings all mean "this record does not say".
fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "herdr-hibernation-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_lane(dir: &Path, lane: &str, state: &str, session_path: &str) {
        fs::write(
            dir.join(format!("{lane}.json")),
            format!(
                r#"{{"lane":"{lane}","state":"{state}","pane":"w1:p1","session_path":"{session_path}","suspended_at":"2026-12-01T16:20:35.655Z","reason":"idle 3600s (default)","role":"leader"}}"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_sleeping_lane_matches_its_saved_session_path() {
        let dir = temp_dir("by-session");
        write_lane(&dir, "alpha", STATE_SLEEPING, "/sessions/alpha.jsonl");
        let lanes = ParkedLanes::load_from(&dir);

        let parked = lanes
            .parked(
                Some("alpha"),
                Some((AgentSessionRefKind::Path, "/sessions/alpha.jsonl")),
            )
            .expect("a sleeping record must match the pane's saved session");
        assert_eq!(parked.lane, "alpha");
        assert_eq!(
            parked.suspended_at.as_deref(),
            Some("2026-12-01T16:20:35.655Z")
        );
        assert_eq!(parked.reason.as_deref(), Some("idle 3600s (default)"));
        assert_eq!(parked.role.as_deref(), Some("leader"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_awake_lane_is_not_parked() {
        let dir = temp_dir("awake");
        write_lane(&dir, "alpha", "awake", "/sessions/alpha.jsonl");
        let lanes = ParkedLanes::load_from(&dir);
        assert!(lanes
            .parked(
                Some("alpha"),
                Some((AgentSessionRefKind::Path, "/sessions/alpha.jsonl"))
            )
            .is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_waking_lane_is_not_parked() {
        let dir = temp_dir("waking");
        write_lane(&dir, "alpha", "waking", "/sessions/alpha.jsonl");
        assert!(ParkedLanes::load_from(&dir)
            .parked(
                None,
                Some((AgentSessionRefKind::Path, "/sessions/alpha.jsonl"))
            )
            .is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_different_session_is_not_the_parked_lane_even_with_the_same_name() {
        let dir = temp_dir("twin");
        write_lane(&dir, "alpha", STATE_SLEEPING, "/sessions/parked.jsonl");
        let lanes = ParkedLanes::load_from(&dir);
        assert!(
            lanes
                .parked(
                    Some("alpha"),
                    Some((AgentSessionRefKind::Path, "/sessions/awake-twin.jsonl"))
                )
                .is_none(),
            "a pane running a different session is not the sleeping lane"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_lane_name_matches_only_when_the_pane_has_no_session_reference() {
        let dir = temp_dir("name");
        write_lane(&dir, "alpha", STATE_SLEEPING, "/sessions/alpha.jsonl");
        let lanes = ParkedLanes::load_from(&dir);
        assert_eq!(
            lanes
                .parked(Some("alpha"), None)
                .map(|parked| parked.lane.as_str()),
            Some("alpha"),
            "a reported-resume pane has only its name to match on"
        );
        assert!(lanes.parked(Some("beta"), None).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_session_id_match_is_honoured() {
        let dir = temp_dir("session-id");
        fs::write(
            dir.join("beta.json"),
            r#"{"lane":"beta","state":"sleeping","session_id":"01a23943-9114"}"#,
        )
        .unwrap();
        let lanes = ParkedLanes::load_from(&dir);
        assert_eq!(
            lanes
                .parked(None, Some((AgentSessionRefKind::Id, "01a23943-9114")))
                .map(|parked| parked.lane.as_str()),
            Some("beta")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn absent_unreadable_or_malformed_state_means_not_parked() {
        let missing = std::env::temp_dir().join("herdr-hibernation-definitely-missing");
        assert!(ParkedLanes::load_from(&missing).is_empty());

        let dir = temp_dir("malformed");
        fs::write(dir.join("alpha.json"), "{ not json").unwrap();
        fs::write(dir.join("beta.json"), r#"{"lane":"beta","state":"sleeping"#).unwrap();
        fs::write(
            dir.join("notes.txt"),
            r#"{"lane":"ignored","state":"sleeping"}"#,
        )
        .unwrap();
        assert!(ParkedLanes::load_from(&dir).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_record_without_a_lane_name_uses_its_file_stem() {
        let dir = temp_dir("stem");
        fs::write(
            dir.join("gamma.json"),
            r#"{"state":"sleeping","session_path":"/sessions/gamma.jsonl"}"#,
        )
        .unwrap();
        let lanes = ParkedLanes::load_from(&dir);
        assert_eq!(
            lanes
                .parked(
                    None,
                    Some((AgentSessionRefKind::Path, "/sessions/gamma.jsonl"))
                )
                .map(|parked| parked.lane.as_str()),
            Some("gamma")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
