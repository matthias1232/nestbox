//! A machine the operator already has, reached over SSH (ADR 0072).
//!
//! Most nodes do not come from a cloud API: they are a box in a rack, a VM at a hoster with no
//! API, or a machine someone else runs. This driver needs no account with anyone. It holds an
//! address, a port and a login, reports whether the machine answers, and adopts it as the target
//! of the ordinary join (one-line command, cloud-init, or connect-by-IP).
//!
//! What it deliberately does not do: create a machine (there is no provider to ask), delete one
//! (it is not ours), or price one (nobody publishes a price for a box that already exists).

use std::time::Duration;

use async_trait::async_trait;

use super::{HostDriver, HostError, HostRequest, HostState, HostType};

/// How long a reachability check may take before the machine counts as gone.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// A machine reached only over SSH: no provider API, no account, no token.
pub struct Ssh {
    address: String,
    port: u16,
    user: String,
}

impl Ssh {
    /// Build the driver from an account's config: `{ "address": ..., "port": 22, "user": "root" }`.
    ///
    /// The address is required — without it there is nothing to adopt — and a port outside
    /// 1..=65535 is refused rather than truncated.
    pub fn from_config(config: &serde_json::Value) -> Result<Self, HostError> {
        let address = config
            .get("address")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                HostError::Invalid(
                    "An SSH host account needs an 'address': the machine's IP or host name.".into(),
                )
            })?;
        let port = config.get("port").and_then(|value| value.as_u64()).unwrap_or(22);
        if !(1..=65535).contains(&port) {
            return Err(HostError::Invalid("An SSH port is between 1 and 65535.".into()));
        }
        let user = config
            .get("user")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("root")
            .to_string();
        Ok(Self {
            address: address.to_string(),
            port: port as u16,
            user,
        })
    }

    /// Whether the machine accepts a TCP connection on its SSH port.
    ///
    /// A reachability check, not a login: the control plane has no SSH client (the runner has),
    /// and whether a key works is what `connect` proves a moment later.
    async fn answers(&self) -> bool {
        let target = format!("{}:{}", self.address, self.port);
        matches!(
            tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(&target)).await,
            Ok(Ok(_))
        )
    }
}

#[async_trait]
impl HostDriver for Ssh {
    fn kind(&self) -> &'static str {
        "ssh"
    }

    /// One pseudo type: the machine the account already names.
    ///
    /// `cores`, `memory_mb` and `disk_gb` are zero because nobody measured this machine; the
    /// join reports its hardware. It carries no price for the same reason.
    async fn types(&self) -> Result<Vec<HostType>, HostError> {
        Ok(vec![HostType {
            name: "existing".to_string(),
            cores: 0,
            memory_mb: 0,
            disk_gb: 0,
            hourly_milli: None,
            locations: vec![self.address.clone()],
        }])
    }

    /// Adopt the machine the account names. Nothing is created: it already exists, and the join
    /// command or connect-by-IP then turns it into a node.
    async fn create(&self, request: &HostRequest) -> Result<HostState, HostError> {
        if request.host_type != "existing" && !request.host_type.is_empty() {
            return Err(HostError::Invalid(
                "The SSH driver has one machine, named 'existing'; it has no other types.".into(),
            ));
        }
        Ok(HostState {
            external_id: self.address.clone(),
            // Reachability is reported by `status`; adoption itself succeeded.
            state: "running".to_string(),
            address: Some(self.address.clone()),
        })
    }

    async fn status(&self, external_id: &str) -> Result<HostState, HostError> {
        Ok(HostState {
            external_id: external_id.to_string(),
            state: if self.answers().await { "running" } else { "gone" }.to_string(),
            address: Some(self.address.clone()),
        })
    }

    /// The machine is not this driver's to delete. Removing the account leaves it untouched.
    async fn destroy(&self, _external_id: &str) -> Result<(), HostError> {
        Err(HostError::Invalid(
            "The SSH driver adopted a machine that already existed; it does not delete it. Remove the account instead."
                .into(),
        ))
    }
}

impl Ssh {
    /// The SSH login this driver was configured with, as its tests assert it.
    ///
    /// The account detail does not call this: it reads the stored config, which is
    /// the same value the driver was built from.
    pub fn user(&self) -> &str {
        &self.user
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_account_without_an_address_is_refused() {
        assert!(Ssh::from_config(&json!({})).is_err());
        assert!(Ssh::from_config(&json!({ "address": "  " })).is_err());
        assert!(Ssh::from_config(&json!({ "address": "box.example.net" })).is_ok());
    }

    #[test]
    fn a_port_outside_the_range_is_refused_rather_than_truncated() {
        assert!(Ssh::from_config(&json!({ "address": "box", "port": 0 })).is_err());
        assert!(Ssh::from_config(&json!({ "address": "box", "port": 70000 })).is_err());
        let driver = Ssh::from_config(&json!({ "address": "box", "port": 2222, "user": "ops" }))
            .expect("builds");
        assert_eq!(driver.port, 2222);
        assert_eq!(driver.user(), "ops");
    }

    #[tokio::test]
    async fn create_adopts_the_configured_machine_and_destroy_refuses() {
        let driver = Ssh::from_config(&json!({ "address": "192.0.2.10" })).expect("builds");
        let request = HostRequest {
            name: "box".into(),
            host_type: "existing".into(),
            location: None,
            user_data: String::new(),
            join_command: String::new(),
        };
        let state = driver.create(&request).await.expect("adopts");
        assert_eq!(state.address.as_deref(), Some("192.0.2.10"));
        assert_eq!(state.state, "running");
        assert!(driver.destroy("192.0.2.10").await.is_err());
    }
}
