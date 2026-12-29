//! Consumer for the Behold liveness snapshot.
//!
//! The contract is
//! `/home/bitnom/.local/state/yellowstone/behold-liveness/design.md`: one
//! derivation (the Behold daemon) publishes `liveness.json`; herdr consumes it
//! for agent status and never derives liveness itself. When the snapshot is
//! absent, stale, unreadable or says `unknown`, herdr keeps the screen-derived
//! detection it has always used, so a machine without the daemon behaves
//! exactly as it did before.
//!
//! Only two verdicts are authoritative here, and only while fresh:
//!
//! * `stuck` — the lane is alive but has been quiet past the daemon's stall
//!   threshold. Screen chrome cannot veto this: a visible spinner is the chrome
//!   that lied in the first place.
//! * `dead` — the lane's foreground process is gone.
//!
//! `working`, `idle` and `unknown` deliberately do not override the screen
//! verdict. The fallback fills gaps; it does not veto.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

/// Snapshot location relative to `$HOME`, as published by the design contract.
pub const DEFAULT_SNAPSHOT_RELATIVE_PATH: &str = ".local/state/behold/liveness.json";

/// Explicit snapshot path override (deployment config and tests).
pub const SNAPSHOT_PATH_ENV: &str = "HERDR_LIVENESS_SNAPSHOT";

/// A lane entry is authoritative only while it is no older than this.
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(90);

/// Smallest interval between two reads of the snapshot file.
pub const DEFAULT_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// The only published schema this build understands.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

/// Liveness state published for one lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaneState {
    Working,
    Stuck,
    Idle,
    Dead,
    /// Published but not measurable, an unrecognized value, or absent.
    #[default]
    Unknown,
}

impl LaneState {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "working" => Self::Working,
            "stuck" => Self::Stuck,
            "idle" => Self::Idle,
            "dead" => Self::Dead,
            _ => Self::Unknown,
        }
    }
}

/// One lane entry from the snapshot, in the shape herdr needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaneLiveness {
    pub state: LaneState,
    /// The pane the daemon observed, e.g. `w89:p1`. The lane key is a label;
    /// this is the unambiguous identity when both are present.
    pub pane: Option<String>,
    pub observed_at: Option<SystemTime>,
    /// Quiet bound published by the daemon as evidence.quietSeconds; preferred
    /// over deriving one from the individual ages.
    pub quiet_seconds: Option<u64>,
    pub session_age_seconds: Option<u64>,
    pub worktree_age_seconds: Option<u64>,
}

impl LaneLiveness {
    /// How long the lane has been demonstrably quiet, as a conservative bound.
    ///
    /// The daemon publishes evidence.quietSeconds for exactly this; when it is
    /// absent the same bound is derived from the quiet ages it did publish: the
    /// minimum of them.
    /// the *minimum* of the quiet ages the daemon reported. A worktree write or
    /// a session write inside the window would mean the lane is not stalled, so
    /// the shortest quiet age is the part of the stall that is certain.
    pub fn stalled_seconds(&self) -> Option<u64> {
        if self.quiet_seconds.is_some() {
            return self.quiet_seconds;
        }
        match (self.session_age_seconds, self.worktree_age_seconds) {
            (Some(session), Some(worktree)) => Some(session.min(worktree)),
            (Some(age), None) | (None, Some(age)) => Some(age),
            (None, None) => None,
        }
    }
}

/// What the snapshot says about a lane that must override the screen verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneVerdict {
    /// Alive, but quiet past the daemon's stall threshold.
    Stalled { seconds: Option<u64> },
    /// The lane's foreground process is gone.
    Dead,
    /// Alive and not working: the daemon measured no session progress past its
    /// idle window, so a `working` claim is stale.
    Idle,
}

/// Parsed `liveness.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LivenessSnapshot {
    pub observed_at: Option<SystemTime>,
    pub lanes: BTreeMap<String, LaneLiveness>,
}

impl LivenessSnapshot {
    /// Parse the published document. Returns `None` only when it cannot be
    /// understood at all; an entry with a bad timestamp or state degrades to
    /// "not authoritative", never to a guess.
    pub fn parse(json: &str) -> Option<Self> {
        let raw: RawSnapshot = serde_json::from_str(json).ok()?;
        if let Some(version) = raw.schema_version {
            if version != SUPPORTED_SCHEMA_VERSION {
                return None;
            }
        }
        let observed_at = raw.observed_at.as_deref().and_then(parse_timestamp);
        let lanes = raw
            .lanes
            .into_iter()
            .map(|(key, lane)| {
                let evidence = lane.evidence.unwrap_or_default();
                let entry = LaneLiveness {
                    state: lane
                        .state
                        .as_deref()
                        .map(LaneState::parse)
                        .unwrap_or_default(),
                    pane: evidence.pane.filter(|pane| !pane.trim().is_empty()),
                    observed_at: lane.observed_at.as_deref().and_then(parse_timestamp),
                    quiet_seconds: evidence.quiet_seconds.map(seconds_from_f64),
                    session_age_seconds: evidence.session_age_seconds.map(seconds_from_f64),
                    worktree_age_seconds: evidence.worktree_age_seconds.map(seconds_from_f64),
                };
                (key, entry)
            })
            .collect();
        Some(Self { observed_at, lanes })
    }

    /// Read and parse the snapshot, tolerating a missing or unreadable file.
    pub fn load(path: &Path) -> Option<Self> {
        let contents = std::fs::read_to_string(path).ok()?;
        Self::parse(&contents)
    }

    /// Find the entry for a pane.
    ///
    /// The published snapshot keys lanes by pane id (`w89:p1`) because one
    /// workspace can hold several agent panes; an entry also repeats
    /// `evidence.pane`. Lookup order is: the pane-id key, then an entry that
    /// names this pane, then a workspace-keyed entry that names no pane at all
    /// (the design document's sample shape). An entry that names a *different*
    /// pane is never used, whichever key it sits under.
    pub fn lane_for_pane(&self, lane_key: &str, pane_id: &str) -> Option<&LaneLiveness> {
        if let Some(lane) = self.lanes.get(pane_id) {
            if lane.pane.as_deref().is_none_or(|pane| pane == pane_id) {
                return Some(lane);
            }
        }
        if let Some(lane) = self.lanes.get(lane_key) {
            if lane.pane.as_deref().is_none_or(|pane| pane == pane_id) {
                return Some(lane);
            }
        }
        self.lanes
            .values()
            .find(|lane| lane.pane.as_deref().is_some_and(|pane| pane == pane_id))
    }

    /// Verdict for a pane, or `None` when the snapshot must not override the
    /// screen: no entry, a stale entry, no usable timestamp, or a state that is
    /// not `stuck`/`dead`/`idle`.
    pub fn verdict_for_pane(
        &self,
        lane_key: &str,
        pane_id: &str,
        now: SystemTime,
        max_age: Duration,
    ) -> Option<LaneVerdict> {
        let lane = self.lane_for_pane(lane_key, pane_id)?;
        let observed = lane.observed_at.or(self.observed_at)?;
        let age = match now.duration_since(observed) {
            Ok(age) => age,
            // A timestamp from the future is clock skew, not a stale verdict.
            Err(_) => Duration::ZERO,
        };
        if age > max_age {
            return None;
        }
        match lane.state {
            LaneState::Stuck => Some(LaneVerdict::Stalled {
                seconds: lane.stalled_seconds(),
            }),
            LaneState::Dead => Some(LaneVerdict::Dead),
            // The daemon publishes `idle` for a lane that is alive and not
            // working. It reaches the screen verdict only when the screen
            // claims work, so a lane that already reads idle, blocked or done
            // is untouched by it.
            LaneState::Idle => Some(LaneVerdict::Idle),
            LaneState::Working | LaneState::Unknown => None,
        }
    }
}

/// Path of the snapshot: the explicit override when set, otherwise the
/// published default under `$HOME`.
pub fn default_snapshot_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(SNAPSHOT_PATH_ENV) {
        let path = PathBuf::from(path);
        if !path.as_os_str().is_empty() {
            return Some(path);
        }
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(DEFAULT_SNAPSHOT_RELATIVE_PATH))
}

/// Cached reader for the snapshot.
///
/// The file is read at most once per [`DEFAULT_REFRESH_INTERVAL`]; a missing or
/// unreadable file is a cache miss, not an error, and the screen fallback
/// applies until the daemon publishes again.
#[derive(Debug)]
pub struct LivenessCache {
    path: Option<PathBuf>,
    max_age: Duration,
    refresh_interval: Duration,
    inner: Mutex<CacheInner>,
}

#[derive(Debug, Default)]
struct CacheInner {
    read_at: Option<SystemTime>,
    snapshot: Option<Arc<LivenessSnapshot>>,
    /// Set when the snapshot was injected rather than read from disk; the cache
    /// then never touches the filesystem.
    pinned: bool,
}

impl Default for LivenessCache {
    fn default() -> Self {
        Self::new(default_snapshot_path(), DEFAULT_MAX_AGE)
    }
}

impl LivenessCache {
    pub fn new(path: Option<PathBuf>, max_age: Duration) -> Self {
        Self {
            path,
            max_age,
            refresh_interval: DEFAULT_REFRESH_INTERVAL,
            inner: Mutex::new(CacheInner::default()),
        }
    }

    /// Cache pinned to already-parsed content (tests and injection points).
    #[cfg(test)]
    pub fn pinned(json: &str, max_age: Duration, refresh_interval: Duration) -> Self {
        Self {
            path: None,
            max_age,
            refresh_interval,
            inner: Mutex::new(CacheInner {
                read_at: None,
                snapshot: LivenessSnapshot::parse(json).map(Arc::new),
                pinned: true,
            }),
        }
    }

    /// Current snapshot, if the file exists and parses. Cached reads are
    /// refreshed at most once per refresh interval.
    pub fn snapshot(&self) -> Option<Arc<LivenessSnapshot>> {
        let now = SystemTime::now();
        let mut inner = match self.inner.lock() {
            Ok(inner) => inner,
            Err(poisoned) => poisoned.into_inner(),
        };
        if inner.pinned {
            return inner.snapshot.clone();
        }
        let due = match inner.read_at {
            None => true,
            Some(read_at) => now
                .duration_since(read_at)
                .map(|elapsed| elapsed >= self.refresh_interval)
                .unwrap_or(true),
        };
        if due {
            inner.read_at = Some(now);
            inner.snapshot = self
                .path
                .as_deref()
                .and_then(LivenessSnapshot::load)
                .map(Arc::new);
        }
        inner.snapshot.clone()
    }

    /// Verdict for a pane using the current snapshot, or `None` when the screen
    /// verdict stands.
    pub fn verdict_for(&self, lane_key: &str, pane_id: &str) -> Option<LaneVerdict> {
        let snapshot = self.snapshot()?;
        snapshot.verdict_for_pane(lane_key, pane_id, SystemTime::now(), self.max_age)
    }
}

// ---------------------------------------------------------------------------
// Wire shape
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawSnapshot {
    schema_version: Option<u32>,
    observed_at: Option<String>,
    lanes: BTreeMap<String, RawLane>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawLane {
    state: Option<String>,
    observed_at: Option<String>,
    evidence: Option<RawEvidence>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawEvidence {
    pane: Option<String>,
    quiet_seconds: Option<f64>,
    session_age_seconds: Option<f64>,
    worktree_age_seconds: Option<f64>,
}

fn seconds_from_f64(value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    value.min(u64::MAX as f64) as u64
}

fn parse_timestamp(value: &str) -> Option<SystemTime> {
    let parsed =
        time::OffsetDateTime::parse(value.trim(), &time::format_description::well_known::Rfc3339)
            .ok()?;
    let seconds = u64::try_from(parsed.unix_timestamp()).ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW_SECS: u64 = 1_800_000_000;

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(NOW_SECS)
    }

    fn rfc3339(offset_secs: i64) -> String {
        let unix = NOW_SECS as i64 + offset_secs;
        time::OffsetDateTime::from_unix_timestamp(unix)
            .expect("test timestamp")
            .format(&time::format_description::well_known::Rfc3339)
            .expect("format test timestamp")
    }

    fn snapshot(state: &str, observed_offset: i64, evidence: &str) -> String {
        format!(
            r#"{{"schemaVersion":1,"observedAt":"{}","source":"behold-daemon","lanes":{{"w89":{{"state":"{}","observedAt":"{}","evidence":{}}}}}}}"#,
            rfc3339(observed_offset),
            state,
            rfc3339(observed_offset),
            evidence
        )
    }

    fn stuck_snapshot(observed_offset: i64) -> String {
        snapshot(
            "stuck",
            observed_offset,
            r#"{"pane":"w89:p1","pid":36217,"pidAlive":true,"sessionAgeSeconds":7200,"worktreeAgeSeconds":7210,"treeCpuDeltaSeconds":0.4,"windowSeconds":60}"#,
        )
    }

    #[test]
    fn fresh_stuck_entry_yields_a_stall_with_the_quiet_age() {
        let parsed = LivenessSnapshot::parse(&stuck_snapshot(0)).expect("snapshot parses");
        let verdict = parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE);
        assert_eq!(
            verdict,
            Some(LaneVerdict::Stalled {
                seconds: Some(7200)
            })
        );
    }

    #[test]
    fn stall_age_is_the_conservative_minimum_of_the_quiet_ages() {
        let json = snapshot(
            "stuck",
            0,
            r#"{"pane":"w89:p1","sessionAgeSeconds":900,"worktreeAgeSeconds":7200}"#,
        );
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            Some(LaneVerdict::Stalled { seconds: Some(900) })
        );

        let json = snapshot("stuck", 0, r#"{"pane":"w89:p1"}"#);
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            Some(LaneVerdict::Stalled { seconds: None }),
            "a stall without evidence is still a stall, with no age claimed"
        );
    }

    #[test]
    fn published_quiet_bound_is_preferred_over_the_derived_minimum() {
        let json = snapshot(
            "stuck",
            0,
            r#"{"pane":"w89:p1","quietSeconds":1200,"sessionAgeSeconds":7200,"worktreeAgeSeconds":7210}"#,
        );
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            Some(LaneVerdict::Stalled {
                seconds: Some(1200)
            })
        );
    }
    #[test]
    fn stale_entry_falls_back_so_an_old_verdict_never_freezes() {
        let parsed =
            LivenessSnapshot::parse(&stuck_snapshot(-(DEFAULT_MAX_AGE.as_secs() as i64 + 1)))
                .expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            None
        );
    }

    #[test]
    fn entry_at_the_max_age_boundary_is_still_fresh() {
        let parsed = LivenessSnapshot::parse(&stuck_snapshot(-(DEFAULT_MAX_AGE.as_secs() as i64)))
            .expect("snapshot parses");
        assert!(parsed
            .verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE)
            .is_some());
    }

    #[test]
    fn working_and_unknown_do_not_override_the_screen() {
        for state in ["working", "unknown", "not-a-state"] {
            let parsed = LivenessSnapshot::parse(
                &stuck_snapshot(0).replace("\"stuck\"", &format!("\"{state}\"")),
            )
            .expect("snapshot parses");
            assert_eq!(
                parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
                None,
                "state `{state}` must leave the screen verdict in charge"
            );
        }
    }

    #[test]
    fn a_fresh_idle_entry_yields_an_idle_verdict() {
        let json = snapshot("idle", 0, r#"{"pane":"w89:p1","pidAlive":true}"#);
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            Some(LaneVerdict::Idle)
        );
    }

    #[test]
    fn a_stale_idle_entry_leaves_the_screen_verdict_in_charge() {
        let json = snapshot("idle", -600, r#"{"pane":"w89:p1","pidAlive":true}"#);
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            None,
            "an old verdict must never freeze the reported status"
        );
    }

    #[test]
    fn fresh_dead_entry_yields_a_dead_verdict() {
        let json = snapshot(
            "dead",
            0,
            r#"{"pane":"w89:p1","pid":36217,"pidAlive":false}"#,
        );
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            Some(LaneVerdict::Dead)
        );
    }

    #[test]
    fn a_missing_timestamp_is_never_treated_as_fresh() {
        let json = r#"{"schemaVersion":1,"lanes":{"w89":{"state":"stuck"}}}"#;
        let parsed = LivenessSnapshot::parse(json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            None
        );
    }

    #[test]
    fn the_snapshot_level_timestamp_covers_entries_that_omit_their_own() {
        let json = format!(
            r#"{{"schemaVersion":1,"observedAt":"{}","lanes":{{"w89":{{"state":"stuck","evidence":{{"pane":"w89:p1"}}}}}}}}"#,
            rfc3339(0)
        );
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert!(parsed
            .verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE)
            .is_some());
    }

    #[test]
    fn pane_id_keyed_entries_resolve_and_do_not_leak_to_sibling_panes() {
        let json = format!(
            r#"{{"schemaVersion":1,"lanes":{{"w89:p1":{{"state":"stuck","observedAt":"{}","evidence":{{"pane":"w89:p1","workspaceId":"w89","sessionAgeSeconds":300}}}},"w89:p2":{{"state":"working","observedAt":"{}","evidence":{{"pane":"w89:p2","workspaceId":"w89"}}}}}}}}"#,
            rfc3339(0),
            rfc3339(0)
        );
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            Some(LaneVerdict::Stalled { seconds: Some(300) }),
            "the pane-id key is the published identity"
        );
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p2", now(), DEFAULT_MAX_AGE),
            None,
            "a sibling pane in the same workspace keeps its own state"
        );
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p3", now(), DEFAULT_MAX_AGE),
            None
        );
    }

    #[test]
    fn pane_identity_wins_over_a_lane_label_that_names_a_different_pane() {
        let json = format!(
            r#"{{"schemaVersion":1,"lanes":{{"w89":{{"state":"working","observedAt":"{}","evidence":{{"pane":"w89:p2"}}}},"reviewer-1":{{"state":"stuck","observedAt":"{}","evidence":{{"pane":"w89:p1","sessionAgeSeconds":300}}}}}}}}"#,
            rfc3339(0),
            rfc3339(0)
        );
        let parsed = LivenessSnapshot::parse(&json).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w89", "w89:p1", now(), DEFAULT_MAX_AGE),
            Some(LaneVerdict::Stalled { seconds: Some(300) }),
            "an entry that names another pane must not speak for this one"
        );
    }

    #[test]
    fn malformed_or_future_schema_documents_degrade_to_no_verdict() {
        for json in [
            "",
            "not json",
            r#"{"schemaVersion":2,"lanes":{"w89":{"state":"stuck"}}}"#,
            r#"{"schemaVersion":1,"lanes":"nope"}"#,
        ] {
            let parsed = LivenessSnapshot::parse(json);
            assert!(
                parsed
                    .as_ref()
                    .and_then(|snapshot| snapshot.verdict_for_pane(
                        "w89",
                        "w89:p1",
                        now(),
                        DEFAULT_MAX_AGE
                    ))
                    .is_none(),
                "document {json:?} must not produce a verdict"
            );
        }
    }

    #[test]
    fn a_pane_with_no_entry_keeps_the_screen_verdict() {
        let parsed = LivenessSnapshot::parse(&stuck_snapshot(0)).expect("snapshot parses");
        assert_eq!(
            parsed.verdict_for_pane("w90", "w90:p1", now(), DEFAULT_MAX_AGE),
            None
        );
    }

    #[test]
    fn cache_without_a_file_reports_nothing() {
        let cache = LivenessCache::new(
            Some(PathBuf::from("/nonexistent/behold/liveness.json")),
            DEFAULT_MAX_AGE,
        );
        assert!(cache.snapshot().is_none());
        assert!(cache.verdict_for("w89", "w89:p1").is_none());
    }

    #[test]
    fn pinned_cache_never_touches_the_filesystem() {
        let cache = LivenessCache::pinned(&stuck_snapshot(0), DEFAULT_MAX_AGE, Duration::ZERO);
        assert_eq!(
            cache.verdict_for("w89", "w89:p1"),
            Some(LaneVerdict::Stalled {
                seconds: Some(7200)
            })
        );
    }
}
