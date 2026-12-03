//! The lane role a launcher recorded for a session, as `pil --role` accepts it.
//!
//! Why this exists (swarm-4d6q, measured 2026-12-03): herdr's restore resumed a
//! pi lane with `pi --session <path>` — a command that carries no role. In a
//! herdr pane `pi` is the operator's shell function `pi() { pil "$@"; }`
//! (`~/.zshrc`), so `pil` ran with no `--role` and had to derive the lane's name
//! from the herdr tab label to find the recorded role. A restored single-tab
//! workspace has a bare-number label ("1"), which `pil` deliberately refuses to
//! use as a name, so the lane started with no `PI_MODE` at all and resolved to
//! `mode:native` while its session still recorded `baseKey: worker`. 17 panes
//! came back that way after one reboot.
//!
//! The fix is to put the role in the resume command itself, the way rez already
//! resumes a lane (`resumeArgv` in `src/apps/rez/agents.go`):
//!
//!     pil --role <role> --session <path>
//!
//! That command is only ever built from a role the launcher *recorded* for that
//! exact session. There is no default: an absent or unrecognised role leaves the
//! command roleless and the restore says so, because inventing one would label a
//! lane with a confident guess — and a leader lane labelled a worker is a worse
//! failure than a lane reported as unmeasured.
//!
//! The record is pil's own, written at launch next to its other state:
//! `$XDG_STATE_HOME/pil/session-roles/<session-file-name>.env`. It is keyed by
//! the session file name because pi session names carry a UUID, so the name
//! identifies the conversation even across directories. pil remains the single
//! writer; this module only reads it and never creates or repairs a record.

use std::fs;
use std::path::{Path, PathBuf};

/// pil's state root, relative to `$HOME`. pil writes
/// `${XDG_STATE_HOME:-$HOME/.local/state}/pil/session-roles`.
const DEFAULT_STATE_RELATIVE: &str = ".local/state/pil/session-roles";

/// The only words `pil --role` accepts. Anything else — an empty value, a mode
/// key, `Manager` — is not a role, and must not be treated as one.
pub fn normalize(value: &str) -> Option<&str> {
    match value.trim() {
        role @ ("leader" | "worker") => Some(role),
        _ => None,
    }
}

/// One recorded role, with the record it came from so a log line can name its
/// provenance instead of asserting a bare word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRole {
    pub role: String,
    pub record: PathBuf,
    pub lane: Option<String>,
}

/// The recorded roles readable at load time, indexed by session file name.
#[derive(Debug, Clone)]
pub struct LaneRoles {
    dir: PathBuf,
}

impl LaneRoles {
    /// Read pil's session-role records from the configured state root. Never
    /// fails: an absent or unreadable root is simply no records.
    pub fn load() -> Self {
        Self {
            dir: session_roles_dir(),
        }
    }

    /// Read records from an explicit directory. Test-only: production always uses
    /// the state root `pil` writes to.
    #[cfg(test)]
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The role recorded for this exact session, or `None` when there is no
    /// record, the record has no usable role, or the role is not one pil accepts.
    pub fn resolve(&self, session_path: &str) -> Option<LaneRole> {
        let key = session_key(session_path)?;
        let record = self.dir.join(format!("{key}.env"));
        let raw = fs::read_to_string(&record).ok()?;
        let (role, lane) = parse_record(&raw)?;
        let role = normalize(&role)?.to_string();
        Some(LaneRole {
            role,
            record,
            lane,
        })
    }
}

fn session_roles_dir() -> PathBuf {
    let pil_root = match std::env::var("XDG_STATE_HOME") {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()).join("pil"),
        _ => match std::env::var("HOME") {
            Ok(home) if !home.trim().is_empty() => PathBuf::from(home).join(".local/state/pil"),
            _ => return PathBuf::from(DEFAULT_STATE_RELATIVE),
        },
    };
    pil_root.join("session-roles")
}

/// The session file name is the key. A path with no file name (`/`, an empty
/// string) has no key and therefore no record.
fn session_key(session_path: &str) -> Option<&str> {
    Path::new(session_path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
}

/// Parse one record: `KEY=VALUE` pairs separated by spaces or newlines, the same
/// shape pil writes for its name-keyed role files. Only `PI_MODE` decides the
/// role; `PI_LANE_NAME` is reported when present.
fn parse_record(raw: &str) -> Option<(String, Option<String>)> {
    let mut mode: Option<String> = None;
    let mut lane: Option<String> = None;
    for pair in raw.split([' ', '\n', '\r', '\t']) {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "PI_MODE" => mode = Some(value.to_string()),
            "PI_LANE_NAME" if !value.trim().is_empty() => lane = Some(value.trim().to_string()),
            _ => {}
        }
    }
    Some((mode?, lane))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "herdr-lane-role-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_record(dir: &Path, session: &str, body: &str) {
        fs::write(dir.join(format!("{session}.env")), body).unwrap();
    }

    const SESSION: &str = "/home/lane/.pi/agent/sessions/--x--/2026-12-01T07-45-55-631Z_01a23091.jsonl";

    #[test]
    fn a_recorded_role_is_resolved_for_its_session() {
        let dir = temp_dir("recorded");
        write_record(
            &dir,
            "2026-12-01T07-45-55-631Z_01a23091.jsonl",
            "PI_MODE=worker PI_PROFILE=worker PI_MODE_CONFIRM_PROJECT=1 PI_LANE_NAME=model-fallback\n",
        );
        let resolved = LaneRoles::with_dir(&dir).resolve(SESSION).unwrap();
        assert_eq!(resolved.role, "worker");
        assert_eq!(resolved.lane.as_deref(), Some("model-fallback"));
        assert_eq!(
            resolved.record,
            dir.join("2026-12-01T07-45-55-631Z_01a23091.jsonl.env")
        );
    }

    #[test]
    fn the_key_is_the_session_file_name_not_its_directory() {
        let dir = temp_dir("key");
        write_record(
            &dir,
            "session-a.jsonl",
            "PI_MODE=leader PI_PROFILE=leader\n",
        );
        let roles = LaneRoles::with_dir(&dir);
        assert_eq!(
            roles.resolve("/somewhere/else/session-a.jsonl").unwrap().role,
            "leader"
        );
        assert!(roles.resolve("/somewhere/else/session-b.jsonl").is_none());
        assert!(roles.resolve("/somewhere/else/").is_none());
    }

    #[test]
    fn a_record_without_a_role_is_no_role() {
        let dir = temp_dir("empty");
        write_record(&dir, "s.jsonl", "PI_PROFILE=worker\n");
        assert!(LaneRoles::with_dir(&dir).resolve("s.jsonl").is_none());

        write_record(&dir, "t.jsonl", "PI_MODE= PI_PROFILE=worker\n");
        assert!(LaneRoles::with_dir(&dir).resolve("t.jsonl").is_none());
    }

    #[test]
    fn an_unrecognised_role_is_never_laundered_into_one() {
        let dir = temp_dir("unknown");
        // `pil --role` accepts two words. A mode key or a capitalised role is
        // not one of them, and guessing would be the defect this guards.
        for word in ["Manager", "WORKER", "native", "reviewer"] {
            write_record(&dir, "s.jsonl", &format!("PI_MODE={word}\n"));
            assert!(
                LaneRoles::with_dir(&dir).resolve("s.jsonl").is_none(),
                "{word}"
            );
        }
        assert_eq!(normalize(" worker "), Some("worker"));
        assert_eq!(normalize("leader"), Some("leader"));
    }

    #[test]
    fn an_absent_directory_is_an_empty_index() {
        let dir = temp_dir("absent");
        let missing = dir.join("does-not-exist");
        assert!(LaneRoles::with_dir(&missing).resolve(SESSION).is_none());
    }
}