//! Data stores: the directories on a node where persistent data lives (ADR 0073).
//!
//! A store is a host path, not a Docker volume: the operator chooses the disk, and the
//! runner does filesystem work on it in a short-lived helper container rather than being
//! recreated with a new bind mount. The path rules are pure so they can be tested without a
//! filesystem, and the runner checks them again for the case where the control plane is
//! wrong or compromised.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// What kind of store this is. Only `local` exists; a new kind is a migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataStoreKind {
    Local,
}

impl DataStoreKind {
    /// The wire spelling stored in `data_stores.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
        }
    }

    /// Parse the stored spelling.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "local" => Some(Self::Local),
            _ => None,
        }
    }
}

/// Whether a store can take new work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataStoreState {
    /// Writable and measured recently enough.
    Ready,
    /// The last probe could not reach it; nothing new is put there.
    Unreachable,
    /// Being emptied before removal; reads continue, writes stop.
    Draining,
}

impl DataStoreState {
    /// The wire spelling stored in `data_stores.state`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Unreachable => "unreachable",
            Self::Draining => "draining",
        }
    }

    /// Parse the stored spelling.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ready" => Some(Self::Ready),
            "unreachable" => Some(Self::Unreachable),
            "draining" => Some(Self::Draining),
            _ => None,
        }
    }

    /// Whether new roots may be created on it.
    pub fn accepts_writes(self) -> bool {
        self == Self::Ready
    }
}

/// A store as stored and returned.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DataStore {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub node_id: Uuid,
    pub name: String,
    pub kind: DataStoreKind,
    /// Absolute host path.
    pub path: String,
    pub is_default: bool,
    /// `None` until the store has been probed.
    pub capacity_bytes: Option<i64>,
    pub free_bytes: Option<i64>,
    pub measured_at: Option<DateTime<Utc>>,
    pub state: DataStoreState,
    pub created_at: DateTime<Utc>,
}

impl DataStore {
    /// Free space as a share of capacity, for a bar. `None` when unmeasured.
    pub fn free_ratio(&self) -> Option<f64> {
        match (self.free_bytes, self.capacity_bytes) {
            (Some(free), Some(capacity)) if capacity > 0 => {
                Some((free as f64 / capacity as f64).clamp(0.0, 1.0))
            }
            _ => None,
        }
    }
}

/// What a caller asks for when creating a store.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct NewDataStore {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub capacity_bytes: Option<i64>,
}

impl NewDataStore {
    /// The store every node starts with: the runner's `NESTBOX_PERSISTENT_BASE`.
    ///
    /// Migration 0095 made one for every node that existed then. A node that joins later gets
    /// the same row here, in the transaction that creates it, so no node is ever stored
    /// without a place for its persistent data.
    pub fn default_for(path: &str) -> Self {
        Self {
            name: "default".into(),
            path: path.to_string(),
            capacity_bytes: None,
        }
    }

    /// Refuse a store that could not work, with a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        validate_name(&self.name)?;
        validate_store_path(&self.path)?;
        if self.capacity_bytes.is_some_and(|value| value < 0) {
            return Err("capacity_bytes cannot be negative.".into());
        }
        Ok(())
    }
}

/// Where a persistent root is in a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RootMoveState {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl RootMoveState {
    /// The wire spelling stored in `root_moves.state`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Parse the stored spelling.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "running" => Some(Self::Running),
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// Whether the move has stopped moving.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// One move of a persistent root between two stores. Its id is the job id.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RootMove {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub root_id: Uuid,
    pub from_store: Uuid,
    pub to_store: Uuid,
    pub state: RootMoveState,
    /// The machine word of the current phase (`copy`, `verify`, `switch`, `restart`).
    pub step: String,
    pub bytes_total: i64,
    pub bytes_done: i64,
    pub started_by: Option<Uuid>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl RootMove {
    /// Percentage complete, or `None` while the total size is still unknown.
    pub fn percent(&self) -> Option<i32> {
        if self.bytes_total <= 0 {
            return None;
        }
        Some(((self.bytes_done.clamp(0, self.bytes_total) as f64 / self.bytes_total as f64) * 100.0).round() as i32)
    }
}

/// What a caller asks for when moving a root.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct NewRootMove {
    pub to_store: Uuid,
    /// Whether attached sandboxes may be stopped. A shared root moves only with all of
    /// them stopped, and refusing is a valid answer.
    #[serde(default)]
    pub stop_attached: bool,
}

/// A store name is a lowercase slug, like a node's or a gateway's.
pub fn validate_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A store name is required.".into());
    }
    if name.len() > 63 {
        return Err("A store name is at most 63 characters.".into());
    }
    let valid = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if !valid {
        return Err("A store name is lowercase letters, digits and hyphens, and starts and ends with a letter or digit.".into());
    }
    Ok(())
}

/// Prefixes a store may never live under.
///
/// The runner checks these again. `/var/lib/docker` is included because a store there would
/// be deleted with Docker's own housekeeping; the others are kernel or configuration
/// surfaces where a stray `rm -rf` is not an operator mistake but an outage.
pub const FORBIDDEN_STORE_PREFIXES: &[&str] = &[
    "/",
    "/etc",
    "/proc",
    "/sys",
    "/var/run",
    "/var/lib/docker",
];

/// Refuse a path that is relative, a forbidden prefix, or contains a `..` segment.
///
/// The path must exist on the host; that half is the runner's, because only the node can
/// see its own filesystem. This function answers what can be refused without I/O.
pub fn validate_store_path(path: &str) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("A path is required.".into());
    }
    if !path.starts_with('/') {
        return Err("A store path must be absolute.".into());
    }
    if path.split('/').any(|segment| segment == "..") {
        return Err("A store path cannot contain '..'.".into());
    }
    let normalised = path.trim_end_matches('/');
    if normalised.is_empty() {
        return Err("A store cannot be the root directory.".into());
    }
    for prefix in FORBIDDEN_STORE_PREFIXES {
        if *prefix == "/" {
            continue;
        }
        if normalised == *prefix || normalised.starts_with(&format!("{prefix}/")) {
            return Err(format!("A store cannot live under {prefix}."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_path_is_absolute_and_outside_the_forbidden_prefixes() {
        assert!(validate_store_path("/var/lib/nestbox/persistent").is_ok());
        assert!(validate_store_path("/mnt/nvme0/nestbox").is_ok());
        assert!(validate_store_path("var/lib/nestbox").is_err());
        assert!(validate_store_path("/").is_err());
        for forbidden in ["/etc/nestbox", "/proc/x", "/sys/x", "/var/run/x", "/var/lib/docker/x"] {
            assert!(validate_store_path(forbidden).is_err(), "{forbidden}");
        }
        assert!(validate_store_path("/mnt/../etc").is_err());
    }

    #[test]
    fn a_store_name_is_a_lowercase_slug() {
        for good in ["default", "scratch", "nvme0"] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in ["", "Default", "-x", "x-", "x_1"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_new_store_is_validated_as_a_whole() {
        let good = NewDataStore {
            name: "scratch".into(),
            path: "/mnt/scratch/nestbox".into(),
            capacity_bytes: Some(1024),
        };
        assert!(good.validate().is_ok());
        let bad = NewDataStore {
            name: "scratch".into(),
            path: "/etc/nestbox".into(),
            capacity_bytes: None,
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn a_node_that_joins_later_starts_with_a_default_store() {
        let store = NewDataStore::default_for("/var/lib/nestbox/persistent");
        assert_eq!(store.name, "default");
        assert_eq!(store.path, "/var/lib/nestbox/persistent");
        assert!(store.validate().is_ok(), "{:?}", store.validate());
    }

    #[test]
    fn states_round_trip_and_terminal_states_are_terminal() {
        for state in [
            DataStoreState::Ready,
            DataStoreState::Unreachable,
            DataStoreState::Draining,
        ] {
            assert_eq!(DataStoreState::parse(state.as_str()), Some(state));
        }
        assert!(DataStoreState::Ready.accepts_writes());
        assert!(!DataStoreState::Unreachable.accepts_writes());
        assert!(!DataStoreState::Draining.accepts_writes());
        assert!(RootMoveState::Succeeded.is_terminal());
        assert!(!RootMoveState::Running.is_terminal());
        assert_eq!(RootMoveState::parse("failed"), Some(RootMoveState::Failed));
    }

    #[test]
    fn a_move_without_a_known_total_has_no_percentage() {
        let now = Utc::now();
        let mut move_row = RootMove {
            id: Uuid::nil(),
            environment_id: Uuid::nil(),
            root_id: Uuid::nil(),
            from_store: Uuid::nil(),
            to_store: Uuid::nil(),
            state: RootMoveState::Running,
            step: "copy".into(),
            bytes_total: 0,
            bytes_done: 0,
            started_by: None,
            error: None,
            created_at: now,
            started_at: Some(now),
            finished_at: None,
        };
        assert_eq!(move_row.percent(), None);
        move_row.bytes_total = 200;
        move_row.bytes_done = 50;
        assert_eq!(move_row.percent(), Some(25));
    }
}
