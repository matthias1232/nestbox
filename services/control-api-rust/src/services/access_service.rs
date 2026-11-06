//! Reaching a sandbox from outside: SSH keys, published ports, sessions.
//!
//! The SSH key pair is generated here, written as a 0600 file under the node's
//! secret directory, and recorded as a locator (ADR 0005). The private half
//! leaves the server exactly once, through the one type built for it
//! (`domain::access::SshKeyDownload`); a second download answers 410 until the
//! key is rotated, and rotation deletes the old file before writing the new one.
//!
//! A published port is claimed from the node's pool with the unique constraint
//! doing the arbitration, and released when the forward is withdrawn. The
//! runner is told to publish `-p <node-address>:<port>:<target>`, so what the
//! Access tab shows is what `docker ps` shows.
//!
//! Three rules are worth stating because they are easy to get wrong:
//!
//! * **The fingerprint, not the key, is the identifier.** Logs, audit events and
//!   responses carry the fingerprint; only the one download carries material.
//! * **The file and the row are written in one order, and a failure is undone.**
//!   A file without a row is deleted on the next attempt; a row without a file
//!   is a broken state the operator fixes by rotating.
//! * **The port is claimed by the database.** A prescan of occupied ports only
//!   makes the search short; `ON CONFLICT DO NOTHING` is what decides.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ssh_key::{Algorithm, LineEnding, PrivateKey};
use std::io::Write;
use uuid::Uuid;

use super::{require, ServiceContext};
use crate::domain::access::{
    self, ForwardPurpose, NodePortPool, PublishedPort, SandboxSession, SshKey, SshKeyDownload,
};
use crate::domain::auth::{Permission, Principal};
use crate::domain::pack_access::{self, ForwardState, PackAccess};
use crate::domain::runtime::ForwardRequest;
use crate::domain::sandbox::Sandbox;
use crate::error::{ApiError, ErrorCode, StoreError};
use crate::security::secrets;
use crate::store::TenantScope;
use crate::store::postgres::access as store;
use crate::store::postgres::audit;
use crate::store::postgres::network_gateways as network_gateway_store;
use crate::store::postgres::sandboxes as sandbox_store;

/// The container port `sshd` listens on. Every sandbox gets it published.
const SSH_TARGET_PORT: i32 = 22;

/// How many times the claim loop re-reads the occupied ports before it declares
/// the pool exhausted. Each round retries only the ports that are confirmed
/// free, so two rounds is already generous; more would spin on a busy node.
const CLAIM_ROUNDS: usize = 3;

/// The sessions a listing returns at most.
const SESSION_LIMIT: i64 = 100;

/// Where the private keys live inside the secret directory.
const SSH_SUBDIR: &str = "ssh";

/// What provisioning a sandbox produced.
pub struct Provisioned {
    pub key: SshKey,
    pub ports: Vec<PublishedPort>,
}

/// Key material, held just long enough to write one file.
///
/// Deliberately not `Serialize`, not `Clone`, and not returned: the only path
/// out of this module for the private half is `SshKeyDownload`.
struct KeyMaterial {
    public_key: String,
    private_pem: String,
    fingerprint: String,
}

/// Why writing the private key file failed.
enum KeyFileError {
    /// A file with that name is already there. The caller decides whether that
    /// is a stale leftover or a pair it should reuse.
    AlreadyExists,
    Other,
}

impl KeyFileError {
    fn to_api(self, sandbox_id: Uuid) -> ApiError {
        match self {
            Self::AlreadyExists => ApiError::internal(
                "A private key file is in the way and no key row refers to it.",
            )
            .with_details(serde_json::json!({ "sandbox_id": sandbox_id })),
            Self::Other => ApiError::internal(
                "The SSH key pair could not be written to the node's secret directory.",
            )
            .with_details(serde_json::json!({ "sandbox_id": sandbox_id })),
        }
    }
}

/// Generate an Ed25519 pair. Synchronous: it is a few hundred microseconds of
/// CPU with no I/O, and it never touches the database.
fn generate(comment: &str) -> Result<KeyMaterial, ApiError> {
    let mut rng = rand::rngs::OsRng;
    let mut key = PrivateKey::random(&mut rng, Algorithm::Ed25519).map_err(|error| {
        ApiError::internal("The SSH key pair could not be generated.")
            .with_internal(error.to_string())
    })?;
    // The comment names the sandbox, so `ssh -v` and `authorized_keys` say what
    // a key is for. It is not a secret.
    key.set_comment(comment);

    let public_key = key.public_key().to_openssh().map_err(|error| {
        ApiError::internal("The SSH key pair could not be generated.")
            .with_internal(error.to_string())
    })?;
    let private_pem = key.to_openssh(LineEnding::LF).map_err(|error| {
        ApiError::internal("The SSH key pair could not be generated.")
            .with_internal(error.to_string())
    })?;
    let private_pem = private_pem.to_string();
    let fingerprint = key
        .public_key()
        .fingerprint(ssh_key::HashAlg::Sha256)
        .to_string();

    Ok(KeyMaterial {
        public_key,
        private_pem,
        fingerprint,
    })
}

/// Generate an Ed25519 pair for a caller outside this module.
///
/// A joined node's admin key is the same kind of key as a sandbox's, so it is made by the same
/// function rather than by a second copy of the OpenSSH rendering (ADR 0072, section 3). The
/// caller gets the public half, the private half and the fingerprint; where the private half is
/// kept is the caller's decision.
pub(crate) fn generate_pair(comment: &str) -> Result<(String, String, String), ApiError> {
    let material = generate(comment)?;
    Ok((material.public_key, material.private_pem, material.fingerprint))
}

/// The file a sandbox's private key lives in.
fn key_path(secret_dir: &Path, sandbox_id: Uuid) -> PathBuf {
    secret_dir.join(SSH_SUBDIR).join(format!("{sandbox_id}.key"))
}

/// The locator stored in the database. A locator, never material (ADR 0005).
fn locator(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// Write the private key as a 0600 file under the secret directory.
///
/// `create_new` is what makes two concurrent provisions harmless: the second
/// writer fails instead of truncating the first writer's key. The mode is set
/// at creation so the file is never briefly world-readable, and set again
/// afterwards so a file that somehow existed with wider permissions is fixed.
///
/// Synchronous: a few hundred bytes next to a key generation that is already
/// CPU-bound, and `security::secrets` reads the same files the same way.
fn write_key_file(
    secret_dir: &Path,
    sandbox_id: Uuid,
    pem: &str,
) -> Result<PathBuf, KeyFileError> {
    let dir = secret_dir.join(SSH_SUBDIR);
    std::fs::create_dir_all(&dir).map_err(|_| KeyFileError::Other)?;
    set_mode(&dir, 0o700).map_err(|_| KeyFileError::Other)?;

    let path = key_path(secret_dir, sandbox_id);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(KeyFileError::AlreadyExists);
        }
        Err(_) => return Err(KeyFileError::Other),
    };
    if file.write_all(pem.as_bytes()).is_err() || file.flush().is_err() {
        // A half-written key file is worse than none: it would be served as if
        // it were a key. Remove it.
        let _ = std::fs::remove_file(&path);
        return Err(KeyFileError::Other);
    }
    drop(file);
    if set_mode(&path, 0o600).is_err() {
        let _ = std::fs::remove_file(&path);
        return Err(KeyFileError::Other);
    }
    Ok(path)
}

/// Set a path's mode. Separate so the `cfg(unix)` is in one place.
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Remove a key file, ignoring "it was already gone".
fn remove_key_file(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            // The path is a secret path, the error is not a secret. Log it so a
            // rotation that cannot delete is visible rather than silent.
            tracing::warn!(error = %error, "could not remove an SSH key file");
        }
    }
}

/// Write the pair, replacing a stale file from a crashed earlier attempt.
fn write_key_file_fresh(
    secret_dir: &Path,
    sandbox_id: Uuid,
    pem: &str,
) -> Result<PathBuf, ApiError> {
    match write_key_file(secret_dir, sandbox_id, pem) {
        Ok(path) => Ok(path),
        Err(KeyFileError::AlreadyExists) => {
            // No key row refers to this file (the caller checked), so it is a
            // leftover. Deleting it is safe: without a row it was never
            // downloadable.
            remove_key_file(&key_path(secret_dir, sandbox_id));
            write_key_file(secret_dir, sandbox_id, pem).map_err(|error| error.to_api(sandbox_id))
        }
        Err(error) => Err(error.to_api(sandbox_id)),
    }
}

fn map_sandbox_missing(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound => ApiError::not_found(
            ErrorCode::SANDBOX_NOT_FOUND,
            "No such sandbox in this environment.",
        ),
        other => ApiError::from(other),
    }
}

fn map_key_missing(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound => ApiError::not_found(
            ErrorCode::SSH_KEY_NOT_FOUND,
            "This sandbox has no SSH key pair yet.",
        ),
        other => ApiError::from(other),
    }
}

/// Look a sandbox up inside the caller's tenant, so a foreign id is a 404.
async fn load_sandbox(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<Sandbox, ApiError> {
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let sandbox = sandbox_store::get(&mut scope, sandbox_id)
        .await
        .map_err(map_sandbox_missing)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(sandbox)
}

/// The stored key pair, never the material.
pub async fn key(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<SshKey, ApiError> {
    require(principal, Permission::SandboxRead)?;
    load_sandbox(ctx, principal, sandbox_id).await?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let key = store::get_key(&mut scope, sandbox_id)
        .await
        .map_err(map_key_missing)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(key)
}

/// The one-time private key download.
///
/// The material is read before the download is stamped, so an unreadable file
/// does not burn the operator's single chance. The stamp itself is a conditional
/// `UPDATE`: exactly one caller wins, and the loser gets 410.
pub async fn download(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<SshKeyDownload, ApiError> {
    let (sandbox, key, material) = take_download(ctx, principal, sandbox_id).await?;
    Ok(SshKeyDownload {
        sandbox_id,
        fingerprint: key.fingerprint,
        private_key_pem: material,
        filename: format!("nestbox-{}.key", sandbox.name),
    })
}

/// The one-time download as a PuTTY key file (format v3, unencrypted).
///
/// Same key, same single chance: the PuTTY file is derived from the PEM on the
/// way out and never written anywhere, so the database still holds only a
/// locator (ADR 0024). Asking twice is the same 410 as the PEM download.
#[derive(Debug, serde::Serialize)]
pub struct PuttyKeyDownload {
    pub sandbox_id: Uuid,
    pub fingerprint: String,
    /// The whole `.ppk` file, ready to be saved.
    pub putty_key: String,
    pub filename: String,
}

pub async fn download_putty(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<PuttyKeyDownload, ApiError> {
    let (sandbox, key, material) = take_download(ctx, principal, sandbox_id).await?;
    let comment = format!("nestbox:{}", sandbox.name);
    let putty_key = putty_key_file(&material, &comment)?;
    Ok(PuttyKeyDownload {
        sandbox_id,
        fingerprint: key.fingerprint,
        putty_key,
        filename: format!("nestbox-{}.ppk", sandbox.name),
    })
}

/// Read the private key once and spend the single download on it.
///
/// Both formats go through here, so the permission check, the stamp and the
/// audit event exist once and cannot drift apart.
async fn take_download(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<(Sandbox, SshKey, String), ApiError> {
    // A key is a shell. Reading one out is the same privilege as running a
    // command inside the sandbox, so that is the permission it needs.
    require(principal, Permission::SandboxExec)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let key = store::get_key(&mut scope, sandbox_id)
        .await
        .map_err(map_key_missing)?;
    scope.commit().await.map_err(ApiError::from)?;

    let material = secrets::resolve_verbatim(&key.private_key_ref, &ctx.secret_dir).map_err(
        |error| {
            // The message names the problem without naming the path or the key.
            ApiError::unprocessable(ErrorCode::SSH_KEY_UNREADABLE, error.message())
        },
    )?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let won = store::stamp_download(&mut scope, sandbox_id, principal.user_id)
        .await
        .map_err(ApiError::from)?;
    if !won {
        return Err(ApiError::gone(
            ErrorCode::SSH_KEY_ALREADY_DOWNLOADED,
            "This key was already downloaded. Rotate it to get a new one.",
        ));
    }
    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ssh_key_downloaded",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            // The fingerprint identifies the key without being the key.
            detail: &serde_json::json!({
                "fingerprint": key.fingerprint,
                "public_key": key.public_key,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok((sandbox, key, material))
}

/// Encode an OpenSSH Ed25519 private key as a PuTTY key file, format v3.
///
/// The file is unencrypted and its `Private-MAC` is HMAC-SHA256 under a
/// zero-length key, which is what the format prescribes for `Encryption: none`
/// (PuTTY Appendix C). Nothing here is stored: the text exists for the length of
/// one response.
pub fn putty_key_file(private_pem: &str, comment: &str) -> Result<String, ApiError> {
    let key = PrivateKey::from_openssh(private_pem).map_err(|error| {
        ApiError::unprocessable(
            ErrorCode::SSH_KEY_UNREADABLE,
            "The private key could not be read.",
        )
        .with_internal(error.to_string())
    })?;
    let ssh_key::private::KeypairData::Ed25519(pair) = key.key_data() else {
        return Err(ApiError::unprocessable(
            ErrorCode::SSH_KEY_UNREADABLE,
            "Only an Ed25519 key can be offered as a PuTTY key file.",
        ));
    };
    let public = key.public_key().to_bytes().map_err(|error| {
        ApiError::internal("The public key could not be encoded for PuTTY.")
            .with_internal(error.to_string())
    })?;
    // PuTTY stores the 32-byte Ed25519 seed as one SSH string, not the 64-byte
    // OpenSSH pair: it recomputes the public half from the seed.
    let mut private = Vec::with_capacity(4 + pair.private.as_ref().len());
    private.extend_from_slice(&(pair.private.as_ref().len() as u32).to_be_bytes());
    private.extend_from_slice(pair.private.as_ref());

    let algorithm = b"ssh-ed25519";
    let encryption = b"none";
    let comment = comment.replace(['\r', '\n'], " ");
    let mac_input = [
        ssh_string(algorithm),
        ssh_string(encryption),
        ssh_string(comment.as_bytes()),
        ssh_string(&public),
        ssh_string(&private),
    ]
    .concat();
    let mac = hmac_sha256(b"", &mac_input);

    Ok(format!(
        "PuTTY-User-Key-File-3: ssh-ed25519\n\
         Encryption: none\n\
         Comment: {comment}\n\
         Public-Lines: {public_lines}\n\
         {public_body}\n\
         Private-Lines: {private_lines}\n\
         {private_body}\n\
         Private-MAC: {mac}\n",
        public_lines = base64_lines(&public).len(),
        public_body = base64_lines(&public).join("\n"),
        private_lines = base64_lines(&private).len(),
        private_body = base64_lines(&private).join("\n"),
        mac = hex(&mac),
    ))
}

/// One SSH `string`: a big-endian length and the bytes (RFC 4251 section 5).
fn ssh_string(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

/// Base64 in lines of 64 characters, the width the format uses.
fn base64_lines(bytes: &[u8]) -> Vec<String> {
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    encoded
        .as_bytes()
        .chunks(64)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect()
}

/// Lowercase hex, for the key file's MAC line.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// HMAC-SHA256 (RFC 2104) over one message.
///
/// Written out because the crate tree carries `sha2` for the key fingerprints
/// and nothing that wraps it; the alternative would be a dependency for fifteen
/// lines. Tested against the RFC 4231 test vectors.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut padded = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        padded[..digest.len()].copy_from_slice(&digest);
    } else {
        padded[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(padded.map(|byte| byte ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(padded.map(|byte| byte ^ 0x5c));
    outer.update(inner);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// Replace the key pair: delete the old file, write the new one, reset the
/// download mark.
pub async fn rotate(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<SshKey, ApiError> {
    require(principal, Permission::SandboxExec)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;

    // Deleting first matters: a crash between the two steps must not leave two
    // usable keys (ADR 0024).
    remove_key_file(&key_path(&ctx.secret_dir, sandbox_id));

    let material = generate(&format!("nestbox:{}", sandbox.name))?;
    let path = write_key_file_fresh(&ctx.secret_dir, sandbox_id, &material.private_pem)?;
    let reference = locator(&path);

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;

    let stored = match store::replace_key(
        &mut scope,
        sandbox_id,
        &material.public_key,
        &reference,
        &material.fingerprint,
    )
    .await
    {
        Ok(key) => key,
        Err(StoreError::NotFound) => store::insert_key(
            &mut scope,
            store::NewSshKey {
                sandbox_id,
                public_key: &material.public_key,
                private_key_ref: &reference,
                fingerprint: &material.fingerprint,
            },
        )
        .await
        .map_err(ApiError::from)?,
        Err(other) => {
            // The row still describes the old key while the file on disk is the
            // new one. Remove the new file so the state is "no usable key",
            // which the next rotation fixes, instead of a key that does not
            // match its fingerprint.
            remove_key_file(&path);
            return Err(ApiError::from(other));
        }
    };

    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ssh_key_rotated",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            detail: &serde_json::json!({ "fingerprint": stored.fingerprint }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    // The new public key must reach the runner, or the old one keeps working
    // and the new one is refused until something else pushes the set.
    push_forwards_logged(ctx, principal, &sandbox).await;
    Ok(stored)
}

/// Create the key pair and the published ports for a sandbox that was just
/// created.
///
/// Called once, from the create path, so a sandbox never exists without a way
/// in. It is idempotent: an existing key is kept, and existing forwards are
/// returned instead of claiming more ports.
pub async fn provision(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox: &Sandbox,
) -> Result<Provisioned, ApiError> {
    require(principal, Permission::SandboxWrite)?;
    let key = ensure_key(ctx, principal, sandbox).await?;
    let ports = claim_sandbox_ports(ctx, principal, sandbox).await?;
    // Reserving a port is bookkeeping; the runner is what opens it. Done here so
    // a sandbox is reachable the moment it exists, with no second step.
    push_forwards_logged(ctx, principal, sandbox).await;
    Ok(Provisioned { key, ports })
}

/// Hand the runner the sandbox's complete set of ports and its public key, and
/// record what it opened in the `forwards` rows.
///
/// Called whenever the set or the key changes (create, publish, withdraw,
/// rotate) and when a read finds the runner out of step with the database. It
/// is the same call each time, so none of those paths needs its own recovery.
/// No permission check: it only pushes what the database already says, and the
/// callers have checked what they need to.
pub async fn push_forwards(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox: &Sandbox,
) -> Result<Vec<ForwardState>, ApiError> {
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let ports = store::list_forwards(&mut scope, sandbox.id)
        .await
        .map_err(ApiError::from)?;
    let public_key = match store::get_key(&mut scope, sandbox.id).await {
        Ok(key) => Some(key.public_key),
        Err(StoreError::NotFound) => None,
        Err(error) => return Err(ApiError::from(error)),
    };
    let user_keys = store::list_user_keys(&mut scope, sandbox.id)
        .await
        .map_err(ApiError::from)?;
    let credential_rows = store::list_credentials(&mut scope, sandbox.id)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;

    // Only logins that are still good are sent; the runner checks the expiry again
    // on every attempt, so a clock skew here cannot extend one.
    let credentials: Vec<crate::domain::runtime::SshCredential> = credential_rows
        .iter()
        .filter(|row| row.credential.state == "active")
        .map(|row| crate::domain::runtime::SshCredential {
            username: row.credential.username.clone(),
            salt: row.salt.clone(),
            hash: row.hash.clone(),
            expires_at: row.credential.expires_at.timestamp(),
        })
        .collect();

    let requests: Vec<ForwardRequest> = ports
        .iter()
        .map(|port| ForwardRequest {
            port: port.public_port,
            target_port: port.target_port,
            purpose: port.purpose.as_str().to_string(),
        })
        .collect();
    let keys: Vec<String> = public_key
        .into_iter()
        .chain(user_keys.into_iter().map(|key| key.public_key))
        .collect();

    let states = ctx
        .runtime
        .set_forwards(&sandbox.name, &requests, &keys, &credentials)
        .await
        .map_err(|error| {
            ApiError::internal("The runner did not open the published ports.")
                .with_internal(error.to_string())
        })?;

    let updates: Vec<(i32, &str)> = ports
        .iter()
        .map(|port| {
            let open = states
                .iter()
                .any(|state| state.port == port.public_port && state.listening);
            (port.public_port, if open { "active" } else { "failed" })
        })
        .collect();
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    store::set_forward_states(&mut scope, sandbox.id, &updates)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(states)
}

/// `push_forwards` for a path that must not fail because the runner did: the
/// forwards stay `pending` and the next read of the Access panel pushes again.
pub async fn push_forwards_logged(ctx: &ServiceContext, principal: &Principal, sandbox: &Sandbox) {
    if let Err(error) = push_forwards(ctx, principal, sandbox).await {
        tracing::warn!(
            sandbox = %sandbox.name,
            code = error.code.0,
            "published ports could not be pushed to the runner; they stay pending"
        );
    }
}

/// What the runner reports for a sandbox's ports, repaired when it is behind.
///
/// A runner that was recreated without its state volume has no listeners; the
/// database still has every forward. Pushing them again on read means an
/// operator never has to know the runner restarted.
async fn live_forward_states(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox: &Sandbox,
    ports: &[PublishedPort],
) -> Option<Vec<ForwardState>> {
    if ports.is_empty() {
        return Some(Vec::new());
    }
    let asked = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        ctx.runtime.forward_states(&sandbox.name),
    )
    .await;
    let states = match asked {
        Ok(Ok(states)) => states,
        _ => return None,
    };
    let complete = ports
        .iter()
        .all(|port| states.iter().any(|state| state.port == port.public_port));
    if complete {
        return Some(states);
    }
    push_forwards(ctx, principal, sandbox).await.ok()
}

/// The key pair of a sandbox, created on first use.
async fn ensure_key(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox: &Sandbox,
) -> Result<SshKey, ApiError> {
    let existing = {
        let mut scope = TenantScope::begin_for(&ctx.pool, principal)
            .await
            .map_err(ApiError::from)?;
        let found = match store::get_key(&mut scope, sandbox.id).await {
            Ok(key) => Some(key),
            Err(StoreError::NotFound) => None,
            Err(error) => return Err(ApiError::from(error)),
        };
        scope.commit().await.map_err(ApiError::from)?;
        found
    };
    if let Some(key) = existing {
        return Ok(key);
    }

    let material = generate(&format!("nestbox:{}", sandbox.name))?;
    let path = write_key_file_fresh(&ctx.secret_dir, sandbox.id, &material.private_pem)?;
    let reference = locator(&path);

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let key = match store::insert_key(
        &mut scope,
        store::NewSshKey {
            sandbox_id: sandbox.id,
            public_key: &material.public_key,
            private_key_ref: &reference,
            fingerprint: &material.fingerprint,
        },
    )
    .await
    {
        Ok(key) => key,
        Err(error) => {
            // Keep the disk and the row consistent: no row, no file.
            remove_key_file(&path);
            return Err(ApiError::from(error));
        }
    };
    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ssh_key_created",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox.id),
            detail: &serde_json::json!({
                "fingerprint": key.fingerprint,
                "public_key": key.public_key,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(key)
}

/// Claim the SSH port and one port per pack port.
async fn claim_sandbox_ports(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox: &Sandbox,
) -> Result<Vec<PublishedPort>, ApiError> {
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;

    // A retried create must not claim a second set of ports.
    let existing = store::list_forwards(&mut scope, sandbox.id)
        .await
        .map_err(ApiError::from)?;
    if !existing.is_empty() {
        scope.commit().await.map_err(ApiError::from)?;
        return Ok(existing);
    }

    let pool = store::port_pool(&mut scope, sandbox.node_id)
        .await
        .map_err(ApiError::from)?;

    let mut wanted: Vec<(ForwardPurpose, i32, String)> = vec![(
        ForwardPurpose::Ssh,
        SSH_TARGET_PORT,
        "ssh".to_string(),
    )];
    let pack_ports = store::pack_ports(&mut scope, &sandbox.pack_key)
        .await
        .map_err(ApiError::from)?;
    for port in pack_ports {
        // Port 22 is already published for every sandbox; a pack that lists it
        // would otherwise try to claim a second forward for the same listener.
        if port == SSH_TARGET_PORT {
            continue;
        }
        wanted.push((ForwardPurpose::Agent, port, sandbox.pack_key.clone()));
    }

    let mut claimed = Vec::with_capacity(wanted.len());
    for (purpose, target_port, label) in wanted {
        let port = claim_port(&mut scope, &pool, sandbox.id, purpose, target_port).await?;
        let forward_id = store::insert_forward(
            &mut scope,
            store::NewForward {
                sandbox_id: sandbox.id,
                local_port: port,
                bind_address: pool.public_address.as_deref().unwrap_or("127.0.0.1"),
                target_port,
                purpose,
                label: Some(&label),
            },
        )
        .await
        .map_err(ApiError::from)?;
        store::link_forward(&mut scope, pool.node_id, port, sandbox.id, forward_id)
            .await
            .map_err(ApiError::from)?;

        claimed.push(PublishedPort {
            forward_id,
            sandbox_id: sandbox.id,
            node_id: pool.node_id,
            public_address: pool.public_address.clone(),
            public_port: port,
            target_port,
            purpose,
            label: Some(label),
            state: "pending".to_string(),
        });
    }

    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ports_published",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox.id),
            detail: &serde_json::json!({
                "ports": claimed
                    .iter()
                    .map(|port| serde_json::json!({
                        "forward_id": port.forward_id,
                        "public_port": port.public_port,
                        "target_port": port.target_port,
                        "purpose": port.purpose.as_str(),
                    }))
                    .collect::<Vec<_>>(),
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(claimed)
}

/// Claim one free port from the node's range.
///
/// The prescan shortens the search; the insert decides. Candidates start at a
/// sandbox-dependent offset so parallel creates do not all probe the bottom of
/// the range first.
async fn claim_port(
    scope: &mut TenantScope<'_>,
    pool: &NodePortPool,
    sandbox_id: Uuid,
    purpose: ForwardPurpose,
    target_port: i32,
) -> Result<i32, ApiError> {
    for _ in 0..CLAIM_ROUNDS {
        let taken: HashSet<i32> = store::claimed_ports(scope, pool.node_id)
            .await
            .map_err(ApiError::from)?
            .into_iter()
            .collect();
        let mut candidates: Vec<i32> = (pool.start..=pool.end)
            .filter(|port| !taken.contains(port))
            .collect();
        if candidates.is_empty() {
            break;
        }
        let offset = offset_for(sandbox_id, candidates.len());
        candidates.rotate_left(offset);

        for port in candidates {
            let won = store::claim_port(scope, pool.node_id, port, sandbox_id, purpose, target_port)
                .await
                .map_err(ApiError::from)?;
            if won {
                return Ok(port);
            }
        }
    }

    Err(ApiError::conflict(
        ErrorCode::PORT_POOL_EXHAUSTED,
        format!(
            "Node has no free port in {}-{}.",
            pool.start, pool.end
        ),
    ))
}

/// A candidate index derived from the sandbox id.
///
/// Deterministic (a retry probes the same order) and spread over the range, so
/// two sandboxes created at the same moment rarely start on the same port.
fn offset_for(sandbox_id: Uuid, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let bytes = sandbox_id.as_bytes();
    let mut seed: u64 = 0;
    for byte in &bytes[..8] {
        seed = seed.wrapping_mul(31).wrapping_add(u64::from(*byte));
    }
    (seed % len as u64) as usize
}

/// Every port published for a sandbox.
pub async fn ports(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<Vec<PublishedPort>, ApiError> {
    require(principal, Permission::SandboxRead)?;
    load_sandbox(ctx, principal, sandbox_id).await?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let ports = store::list_forwards(&mut scope, sandbox_id)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(ports)
}

/// Everything needed to reach one sandbox from outside: the node's address and
/// hostname, every published port, and the SSH key's state.
///
/// One read instead of three on the client, so the panel cannot show ports from
/// one moment and an address from another.
pub async fn connect(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<crate::domain::access::ConnectInfo, ApiError> {
    require(principal, Permission::SandboxRead)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;

    // A sandbox created before ports were published has no key and no forwards.
    // "A sandbox never exists without a way in" is a promise of `provision`, so a
    // reader who is allowed to write gives it one here, once; a viewer only sees
    // that nothing is published yet. Best effort: the panel must still render.
    if require(principal, Permission::SandboxWrite).is_ok() {
        let mut scope = TenantScope::begin_for(&ctx.pool, principal)
            .await
            .map_err(ApiError::from)?;
        let none_yet = store::list_forwards(&mut scope, sandbox.id)
            .await
            .map_err(ApiError::from)?
            .is_empty();
        scope.commit().await.map_err(ApiError::from)?;
        if none_yet {
            if let Err(error) = provision(ctx, principal, &sandbox).await {
                tracing::warn!(sandbox = %sandbox.name, code = error.code.0, "late provisioning failed");
            }
        }
    }

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let endpoint = store::node_endpoint(&mut scope, sandbox.node_id)
        .await
        .map_err(ApiError::from)?;
    let ports = store::list_forwards(&mut scope, sandbox.id)
        .await
        .map_err(ApiError::from)?;
    let key = match store::get_key(&mut scope, sandbox.id).await {
        Ok(key) => Some(crate::domain::access::ConnectKey {
            downloadable: key.downloadable(),
            fingerprint: key.fingerprint,
        }),
        Err(StoreError::NotFound) => None,
        Err(error) => return Err(ApiError::from(error)),
    };
    let pack = PackAccess::from_value(
        &store::pack_access(&mut scope, &sandbox.pack_key)
            .await
            .map_err(ApiError::from)?,
    );
    scope.commit().await.map_err(ApiError::from)?;

    let live = live_forward_states(ctx, principal, &sandbox, &ports).await;

    let info = crate::domain::access::build_connect(
        crate::domain::access::ConnectInput {
            sandbox_id: sandbox.id,
            sandbox_name: &sandbox.name,
            node_id: sandbox.node_id,
            node_name: &endpoint.name,
            address: endpoint.address.as_deref(),
            hostname: endpoint.hostname.as_deref(),
            ports: &ports,
            key,
        },
    );
    Ok(pack_access::enrich(info, &sandbox.pack_key, &pack, live.as_deref()))
}

/// Set the address and hostname clients use for a node.
///
/// The address is where ports are bound, so it must be an IP literal; the
/// hostname is a label and must look like a DNS name. Ports already published
/// keep the binding they were made with: changing this does not move them.
pub async fn set_node_endpoint(
    ctx: &ServiceContext,
    principal: &Principal,
    node_id: Uuid,
    address: Option<&str>,
    hostname: Option<&str>,
) -> Result<(), ApiError> {
    require(principal, Permission::NodeManage)?;
    let address = address.map(str::trim).filter(|text| !text.is_empty());
    let hostname = hostname
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_ascii_lowercase);
    if let Some(address) = address {
        if address.parse::<std::net::IpAddr>().is_err() {
            return Err(ApiError::validation(
                "The address is an IP address such as 192.168.1.20.",
            ));
        }
    }
    if let Some(name) = hostname.as_deref() {
        let label_ok = |label: &str| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        if name.len() > 253 || !name.split('.').all(label_ok) {
            return Err(ApiError::validation(
                "The hostname is a DNS name such as box.example.net.",
            ));
        }
    }

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    store::set_node_endpoint(&mut scope, node_id, address, hostname.as_deref())
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(())
}

/// Publish one more container port from the node's pool.
pub async fn publish_port(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
    target_port: i32,
    label: Option<String>,
) -> Result<PublishedPort, ApiError> {
    require(principal, Permission::SandboxWrite)?;
    if !access::is_publishable_port(target_port) {
        return Err(ApiError::validation(
            "The target port must be between 1 and 65535.",
        ));
    }
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;

    let existing = store::list_forwards(&mut scope, sandbox_id)
        .await
        .map_err(ApiError::from)?;
    if let Some(port) = existing
        .iter()
        .find(|port| port.target_port == target_port)
    {
        // One forward per container port: a second would compete for the same
        // listener and make "which URL is mine" ambiguous.
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            format!(
                "Port {target_port} is already published on {}.",
                port.public_port
            ),
        ));
    }

    let pool = store::port_pool(&mut scope, sandbox.node_id)
        .await
        .map_err(ApiError::from)?;
    let purpose = ForwardPurpose::Custom;
    let port = claim_port(&mut scope, &pool, sandbox.id, purpose, target_port).await?;
    let forward_id = store::insert_forward(
        &mut scope,
        store::NewForward {
            sandbox_id,
            local_port: port,
            bind_address: pool.public_address.as_deref().unwrap_or("127.0.0.1"),
            target_port,
            purpose,
            label: label.as_deref(),
        },
    )
    .await
    .map_err(ApiError::from)?;
    store::link_forward(&mut scope, pool.node_id, port, sandbox_id, forward_id)
        .await
        .map_err(ApiError::from)?;

    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.port_published",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            detail: &serde_json::json!({
                "forward_id": forward_id,
                "public_port": port,
                "target_port": target_port,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    push_forwards_logged(ctx, principal, &sandbox).await;

    Ok(PublishedPort {
        forward_id,
        sandbox_id,
        node_id: pool.node_id,
        public_address: pool.public_address,
        public_port: port,
        target_port,
        purpose,
        label,
        state: "pending".to_string(),
    })
}

/// Withdraw a published port and give it back to the pool.
pub async fn withdraw_port(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
    forward_id: Uuid,
) -> Result<(), ApiError> {
    require(principal, Permission::SandboxWrite)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let released = store::delete_forward(&mut scope, sandbox_id, forward_id).await;
    match released {
        Ok(()) => {}
        Err(StoreError::NotFound) => {
            return Err(ApiError::not_found(
                ErrorCode::FORWARD_NOT_FOUND,
                "No such published port on this sandbox.",
            ));
        }
        Err(error) => return Err(ApiError::from(error)),
    }
    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.port_withdrawn",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            detail: &serde_json::json!({ "forward_id": forward_id }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    push_forwards_logged(ctx, principal, &sandbox).await;
    Ok(())
}

/// Terminal and SSH sessions of one sandbox: who, when, how long, how many
/// bytes. Never the content.
pub async fn sessions(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<Vec<SandboxSession>, ApiError> {
    require(principal, Permission::SandboxRead)?;
    load_sandbox(ctx, principal, sandbox_id).await?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let sessions = store::list_sessions(&mut scope, sandbox_id, SESSION_LIMIT)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(sessions)
}

/// The ways an operator can reach one node (ADR 0072, section 3).
///
/// The answer is assembled from the node's own fields, the gateway it belongs to and the
/// port maps on that gateway. Every way carries commands with the user already filled in,
/// so a caller can run them verbatim; the UI never builds a command of its own.
pub async fn node_access(
    ctx: &ServiceContext,
    config: &crate::config::Config,
    principal: &Principal,
    node_id: Uuid,
) -> Result<crate::domain::node_tunnel::NodeAccess, ApiError> {
    require(principal, Permission::NodeRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let facts = network_gateway_store::node_access_facts(&mut scope, node_id)
        .await
        .map_err(|error| match error {
            StoreError::NotFound => ApiError::not_found(
                ErrorCode::NODE_NOT_FOUND,
                "No such node in this data center.",
            ),
            other => ApiError::from(other),
        })?;
    let gateway = match facts.network_gateway_id {
        Some(id) => Some(
            network_gateway_store::get(&mut scope, id)
                .await
                .map_err(ApiError::from)?,
        ),
        None => match network_gateway_store::hub(&mut scope).await {
            Ok(hub) => Some(hub),
            Err(StoreError::NotFound) => None,
            Err(error) => return Err(ApiError::from(error)),
        },
    };
    let maps = network_gateway_store::port_maps_for_node(&mut scope, node_id)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    let endpoint = gateway.as_ref().and_then(|gateway| {
        if gateway.name == "hub" {
            config
                .overlay
                .endpoint
                .split(':')
                .next()
                .map(str::trim)
                .filter(|host| !host.is_empty())
                .map(str::to_string)
        } else {
            gateway.public_endpoint.clone()
        }
    });
    Ok(build_node_access(NodeAccessInput {
        node_id: facts.id,
        node_name: facts.display_name,
        overlay_ip: facts.overlay_ip,
        lan_address: facts.lan_address,
        public_address: facts.public_address,
        attach: facts.attach,
        gateway: gateway.as_ref(),
        endpoint,
        maps: &maps,
    }))
}

/// What [`build_node_access`] needs; a struct so a test names each fact.
pub struct NodeAccessInput<'a> {
    pub node_id: Uuid,
    pub node_name: String,
    pub overlay_ip: Option<String>,
    pub lan_address: Option<String>,
    /// The address an operator set for the node itself, when it is dialled directly.
    pub public_address: Option<String>,
    pub attach: String,
    pub gateway: Option<&'a crate::domain::network_gateway::NetworkGateway>,
    /// The host an operator dials for the gateway, without a port.
    pub endpoint: Option<String>,
    pub maps: &'a [crate::domain::network_gateway::PortMap],
}

/// Assemble the three ways and their literal commands. Pure, so the wording is unit tested.
pub fn build_node_access(input: NodeAccessInput<'_>) -> crate::domain::node_tunnel::NodeAccess {
    use crate::domain::node_tunnel::{
        AccessGateway, AccessPortMap, AccessWay, NodeAccess, NODE_ADMIN_USER,
    };

    let user = NODE_ADMIN_USER;
    let mut ways = Vec::new();
    let gateway_name = input
        .gateway
        .map(|gateway| gateway.name.clone())
        .unwrap_or_else(|| "hub".to_string());
    let gateway_endpoint = input.endpoint.as_deref();
    let destination = if input.attach == "lan" {
        input.lan_address.as_deref()
    } else {
        input.overlay_ip.as_deref()
    };
    let ssh_map = input.maps.iter().find(|map| map.purpose == "ssh");

    // 1. Through the gateway: a mapped port when one exists, otherwise an SSH jump host.
    if let Some(map) = ssh_map {
        if let Some(endpoint) = gateway_endpoint {
            ways.push(AccessWay {
                kind: "via_gateway".into(),
                address: Some(format!("{endpoint}:{}", map.public_port)),
                commands: vec![format!("ssh -p {} {user}@{endpoint}", map.public_port)],
                note: Some(format!(
                    "The gateway forwards port {} to {gateway_name}. No WireGuard client is needed.",
                    map.public_port
                )),
            });
        }
    } else if let (Some(endpoint), Some(destination)) = (gateway_endpoint, destination) {
        ways.push(AccessWay {
            kind: "via_gateway".into(),
            address: Some(endpoint.to_string()),
            commands: vec![format!("ssh -J {user}@{endpoint} {user}@{destination}")],
            note: Some(format!(
                "The jump host is {gateway_name}; it reaches the node over its own network."
            )),
        });
    } else if let Some(address) = input.public_address.as_deref() {
        // A node with its own reachable address needs no jump host; the kind stays
        // `via_gateway` because the answer has exactly three kinds (ADR 0072).
        ways.push(AccessWay {
            kind: "via_gateway".into(),
            address: Some(address.to_string()),
            commands: vec![format!("ssh {user}@{address}")],
            note: Some(
                "The node has its own reachable address; no jump host is needed.".into(),
            ),
        });
    }

    // 2. Over the overlay, with the personal WireGuard profile the Access tab issues.
    if input.attach != "lan" {
        if let Some(overlay) = input.overlay_ip.as_deref() {
            ways.push(AccessWay {
                kind: "overlay".into(),
                address: Some(overlay.to_string()),
                commands: vec![
                    format!("wg-quick up ./nestbox-{gateway_name}.conf"),
                    format!("ssh {user}@{overlay}"),
                ],
                note: Some(format!(
                    "Needs your WireGuard profile for {gateway_name}, saved as ./nestbox-{gateway_name}.conf. Create it under WireGuard profiles below."
                )),
            });
        }
    }

    // 3. On the node's LAN, when it has an address there. A LAN-attached node is reached at this
    // address by the gateway, by the appliance (when it is the gateway and shares the LAN) and by
    // anyone the operator routes into the segment; sandbox ports bind to it too (G04).
    if let Some(lan) = input.lan_address.as_deref() {
        ways.push(AccessWay {
            kind: "lan".into(),
            address: Some(lan.to_string()),
            commands: vec![format!("ssh {user}@{lan}")],
            note: Some(format!(
                "Only from {gateway_name}'s LAN or a machine routed into it; this is the trusted segment."
            )),
        });
    }

    let gateway = input.gateway.map(|gateway| AccessGateway {
        id: gateway.id,
        name: gateway.name.clone(),
        is_hub: gateway.name == "hub",
        endpoint: gateway_endpoint.map(str::to_string),
        overlay_ip: gateway.overlay_ip.clone(),
        overlay_cidr: gateway.overlay_cidr.clone(),
    });
    let port_maps = input
        .maps
        .iter()
        .map(|map| AccessPortMap {
            public_port: map.public_port,
            target_port: map.target_port,
            protocol: map.protocol.clone(),
            purpose: map.purpose.clone(),
            label: map.label.clone(),
            dial: gateway_endpoint.map(|host| format!("{host}:{}", map.public_port)),
        })
        .collect();
    NodeAccess {
        node_id: input.node_id,
        node_name: input.node_name,
        ssh_user: user.to_string(),
        gateway,
        ways,
        port_maps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_pair_is_a_matching_ed25519_pair() {
        let material = generate("nestbox:unit").expect("generates");
        assert!(material.public_key.starts_with("ssh-ed25519 "));
        assert!(material.public_key.contains("nestbox:unit"));
        assert!(material.private_pem.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
        assert!(material.private_pem.trim_end().ends_with("-----END OPENSSH PRIVATE KEY-----"));
        assert!(material.fingerprint.starts_with("SHA256:"));
        // The public half inside the private file is the half we advertise.
        let parsed = PrivateKey::from_openssh(&material.private_pem).expect("parses");
        assert_eq!(
            parsed.public_key().to_openssh().expect("public"),
            material.public_key
        );
    }

    #[test]
    fn two_generated_pairs_differ() {
        let first = generate("a").expect("generates");
        let second = generate("a").expect("generates");
        assert_ne!(first.public_key, second.public_key);
        assert_ne!(first.fingerprint, second.fingerprint);
    }

    #[test]
    fn the_putty_file_is_v3_with_the_mac_the_format_prescribes() {
        use base64::Engine as _;
        let material = generate("nestbox:unit").expect("generates");
        let text = putty_key_file(&material.private_pem, "nestbox:unit").expect("writes a ppk");
        // Opt-in: `NESTBOX_PPK_OUT=/tmp/x.ppk` drops the file so a real PuTTY can
        // be pointed at it. Without the variable the test touches no disk.
        if let Ok(path) = std::env::var("NESTBOX_PPK_OUT") {
            std::fs::write(path, &text).expect("writes the dump");
        }
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "PuTTY-User-Key-File-3: ssh-ed25519");
        assert_eq!(lines[1], "Encryption: none");
        assert_eq!(lines[2], "Comment: nestbox:unit");

        // Read the sections back the way a client does, then check the MAC over
        // exactly the strings that came out of the file.
        let section = |name: &str| -> Vec<u8> {
            let header = lines
                .iter()
                .position(|line| line.starts_with(&format!("{name}-Lines: ")))
                .expect("header");
            let count: usize = lines[header]
                .split(": ")
                .nth(1)
                .and_then(|value| value.parse().ok())
                .expect("count");
            let body: String = lines[header + 1..header + 1 + count].concat();
            base64::engine::general_purpose::STANDARD
                .decode(body)
                .expect("base64")
        };
        let public = section("Public");
        let private = section("Private");
        let mac_line = lines
            .iter()
            .find(|line| line.starts_with("Private-MAC: "))
            .expect("mac line");
        let mac = mac_line.trim_start_matches("Private-MAC: ");
        assert_eq!(mac.len(), 64);

        let input = [
            ssh_string(b"ssh-ed25519"),
            ssh_string(b"none"),
            ssh_string(b"nestbox:unit"),
            ssh_string(&public),
            ssh_string(&private),
        ]
        .concat();
        assert_eq!(hex(&hmac_sha256(b"", &input)), mac);

        // The public half is the key we advertise, and the private half is one
        // SSH string holding the 32-byte seed PuTTY expects.
        let parsed = PrivateKey::from_openssh(&material.private_pem).expect("parses");
        assert_eq!(public, parsed.public_key().to_bytes().expect("public"));
        assert_eq!(private.len(), 4 + 32);
        assert_eq!(&private[..4], &32u32.to_be_bytes());
    }

    #[test]
    fn the_putty_file_refuses_a_key_it_cannot_encode() {
        let error = putty_key_file("not a key", "nestbox:unit").expect_err("refuses");
        assert_eq!(error.code.0, ErrorCode::SSH_KEY_UNREADABLE.0);
    }

    #[test]
    fn hmac_sha256_matches_the_rfc_4231_test_vectors() {
        // Vector 1 and 2 of RFC 4231: the key lengths that need padding and the
        // short message that exercises the block split.
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn the_locator_names_the_sandbox_and_keeps_the_file_inside_the_directory() {
        let id = Uuid::nil();
        let path = key_path(Path::new("/secrets"), id);
        assert_eq!(path, PathBuf::from("/secrets/ssh/00000000-0000-0000-0000-000000000000.key"));
        assert_eq!(
            locator(&path),
            "file:///secrets/ssh/00000000-0000-0000-0000-000000000000.key"
        );
    }

    #[test]
    fn the_candidate_offset_is_stable_and_inside_the_range() {
        let id = Uuid::parse_str("6f9619ff-8b86-d011-b42d-00c04fc964ff").expect("uuid");
        let first = offset_for(id, 1000);
        assert_eq!(first, offset_for(id, 1000));
        assert!(first < 1000);
        assert_eq!(offset_for(id, 0), 0);
        assert_eq!(offset_for(id, 1), 0);
    }

    #[test]
    fn the_key_file_is_created_private_and_a_second_write_refuses_to_overwrite() {
        let dir = std::env::temp_dir().join(format!("nestbox-access-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = Uuid::nil();

        let path = write_key_file(&dir, id, "material-one").ok().expect("writes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the private key must be 0600");
        }
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "material-one");

        // A second write must not truncate the first writer's key.
        assert!(matches!(
            write_key_file(&dir, id, "material-two"),
            Err(KeyFileError::AlreadyExists)
        ));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "material-one");

        // The recovery path replaces a stale file with a fresh one.
        let replaced = write_key_file_fresh(&dir, id, "material-three").expect("replaces");
        assert_eq!(std::fs::read_to_string(&replaced).expect("read"), "material-three");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn gateway(name: &str, endpoint: Option<&str>) -> crate::domain::network_gateway::NetworkGateway {
        crate::domain::network_gateway::NetworkGateway {
            id: Uuid::nil(),
            environment_id: Uuid::nil(),
            site_id: None,
            node_id: Some(Uuid::nil()),
            name: name.into(),
            overlay_cidr: "10.77.7.0/24".into(),
            overlay_ip: "10.77.7.1".into(),
            wg_public_key: None,
            wg_listen_port: 51821,
            public_endpoint: endpoint.map(str::to_string),
            lan_cidrs: Vec::new(),
            status: crate::domain::network_gateway::NetworkGatewayStatus::Online,
            last_seen_at: None,
            created_at: chrono::Utc::now(),
        }
    }

    fn map(public_port: i32, purpose: &str) -> crate::domain::network_gateway::PortMap {
        crate::domain::network_gateway::PortMap {
            id: Uuid::nil(),
            environment_id: Uuid::nil(),
            network_gateway_id: Uuid::nil(),
            node_id: Uuid::nil(),
            sandbox_id: None,
            public_port,
            target_port: 22,
            protocol: "tcp".into(),
            purpose: purpose.into(),
            label: None,
            created_at: chrono::Utc::now(),
        }
    }

    fn access(
        attach: &str,
        overlay: Option<&str>,
        lan: Option<&str>,
        gateway: Option<&crate::domain::network_gateway::NetworkGateway>,
        endpoint: Option<&str>,
        maps: &[crate::domain::network_gateway::PortMap],
    ) -> crate::domain::node_tunnel::NodeAccess {
        build_node_access(NodeAccessInput {
            node_id: Uuid::nil(),
            node_name: "gpu-07".into(),
            overlay_ip: overlay.map(str::to_string),
            lan_address: lan.map(str::to_string),
            public_address: None,
            attach: attach.into(),
            gateway,
            endpoint: endpoint.map(str::to_string),
            maps,
        })
    }

    #[test]
    fn a_node_behind_a_gateway_gets_the_jump_host_command() {
        let gateway = gateway("berlin", Some("gw.example.com"));
        let answer = access("wireguard", Some("10.77.7.9"), None, Some(&gateway), Some("gw.example.com"), &[]);
        let way = &answer.ways[0];
        assert_eq!(way.kind, "via_gateway");
        assert_eq!(
            way.commands,
            vec!["ssh -J nestbox-admin@gw.example.com nestbox-admin@10.77.7.9"]
        );
        assert_eq!(way.address.as_deref(), Some("gw.example.com"));
        assert_eq!(answer.ssh_user, "nestbox-admin");
        assert_eq!(answer.gateway.as_ref().map(|gateway| gateway.is_hub), Some(false));
    }

    #[test]
    fn a_mapped_ssh_port_replaces_the_jump_command() {
        let gateway = gateway("berlin", Some("gw.example.com"));
        let maps = [map(23000, "ssh")];
        let answer = access("wireguard", Some("10.77.7.9"), None, Some(&gateway), Some("gw.example.com"), &maps);
        assert_eq!(answer.ways[0].kind, "via_gateway");
        assert_eq!(
            answer.ways[0].commands,
            vec!["ssh -p 23000 nestbox-admin@gw.example.com"]
        );
        assert_eq!(answer.ways[0].address.as_deref(), Some("gw.example.com:23000"));
        assert_eq!(answer.port_maps.len(), 1);
        assert_eq!(answer.port_maps[0].dial.as_deref(), Some("gw.example.com:23000"));
    }

    #[test]
    fn the_overlay_way_names_the_profile_file_and_the_ssh_line() {
        let gateway = gateway("berlin", Some("gw.example.com"));
        let answer = access("wireguard", Some("10.77.7.9"), None, Some(&gateway), Some("gw.example.com"), &[]);
        let overlay = answer.ways.iter().find(|way| way.kind == "overlay").expect("overlay way");
        assert_eq!(
            overlay.commands,
            vec![
                "wg-quick up ./nestbox-berlin.conf",
                "ssh nestbox-admin@10.77.7.9"
            ]
        );
        assert!(overlay.note.as_deref().unwrap_or_default().contains("nestbox-berlin.conf"));
    }

    #[test]
    fn a_lan_node_has_no_overlay_way_but_a_lan_command() {
        let answer = access("lan", Some("10.77.7.9"), Some("192.168.10.9"), None, None, &[]);
        assert!(answer.ways.iter().all(|way| way.kind != "overlay"));
        let lan = answer.ways.iter().find(|way| way.kind == "lan").expect("lan way");
        assert_eq!(lan.commands, vec!["ssh nestbox-admin@192.168.10.9"]);
        // A LAN node behind a gateway is reachable through it, and the jump goes to the LAN
        // address rather than to an overlay address it does not have.
        let gateway = gateway("berlin", Some("gw.example.com"));
        let through = access(
            "lan",
            Some("10.77.7.9"),
            Some("192.168.10.9"),
            Some(&gateway),
            Some("gw.example.com"),
            &[],
        );
        assert_eq!(
            through.ways[0].commands,
            vec!["ssh -J nestbox-admin@gw.example.com nestbox-admin@192.168.10.9"]
        );
    }

    #[test]
    fn the_hub_needs_its_public_endpoint_for_a_jump_command() {
        let mut hub = gateway("hub", None);
        hub.node_id = None;
        // No endpoint and no map: there is no way in from outside, and the answer says so by
        // having no `via_gateway` way rather than by inventing one.
        let answer = access("wireguard", Some("10.77.7.9"), None, Some(&hub), None, &[]);
        assert!(answer.ways.iter().all(|way| way.kind != "via_gateway"));
        assert!(answer.gateway.as_ref().expect("gateway").is_hub);
        let reachable = access("wireguard", Some("10.77.7.9"), None, Some(&hub), Some("hub.example.com"), &[]);
        assert_eq!(
            reachable.ways[0].commands,
            vec!["ssh -J nestbox-admin@hub.example.com nestbox-admin@10.77.7.9"]
        );
    }
}


// ---------------------------------------------------------------------------
// Operator keys and temporary logins
// ---------------------------------------------------------------------------

/// What may open this sandbox's SSH door besides the generated key.
#[derive(Debug, serde::Serialize)]
pub struct SshAccessView {
    pub generated_key_fingerprint: Option<String>,
    pub keys: Vec<crate::domain::ssh_access::UserKey>,
    pub credentials: Vec<crate::domain::ssh_access::TempCredential>,
    /// The key the door presents, so the first PuTTY prompt can be checked. Only
    /// known while the runner on the sandbox's node answers; `None` means "not
    /// read", never "no key".
    pub host_key_fingerprint: Option<String>,
}

pub async fn ssh_access(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<SshAccessView, ApiError> {
    require(principal, Permission::SandboxRead)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let generated = match store::get_key(&mut scope, sandbox_id).await {
        Ok(key) => Some(key.fingerprint),
        Err(StoreError::NotFound) => None,
        Err(error) => return Err(ApiError::from(error)),
    };
    let keys = store::list_user_keys(&mut scope, sandbox_id).await.map_err(ApiError::from)?;
    let credentials = store::list_credentials(&mut scope, sandbox_id)
        .await
        .map_err(ApiError::from)?
        .into_iter()
        .map(|row| row.credential)
        .collect();
    scope.commit().await.map_err(ApiError::from)?;
    let host_key_fingerprint = door_fingerprint(ctx, &sandbox).await;
    Ok(SshAccessView {
        generated_key_fingerprint: generated,
        keys,
        credentials,
        host_key_fingerprint,
    })
}

/// The host key the SSH door presents on this sandbox's node.
///
/// Best effort by design: the door lives on the runner, and a panel that cannot
/// reach it must still render the rest of the tab. The value comes with the SSH
/// forward's live state, the same report the port table already reads.
async fn door_fingerprint(ctx: &ServiceContext, sandbox: &Sandbox) -> Option<String> {
    let runtime = ctx.runtime_for(sandbox.node_id);
    match runtime.forward_states(&sandbox.name).await {
        Ok(states) => states
            .into_iter()
            .find(|state| state.purpose == ForwardPurpose::Ssh.as_str())
            .and_then(|state| state.host_key_fingerprint),
        Err(error) => {
            tracing::debug!(sandbox = %sandbox.name, %error, "the door's host key fingerprint was not read");
            None
        }
    }
}

pub async fn add_user_key(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
    label: &str,
    public_key: &str,
) -> Result<crate::domain::ssh_access::UserKey, ApiError> {
    require(principal, Permission::SandboxExec)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;
    let label = label.trim();
    if label.is_empty() || label.len() > 80 {
        return Err(ApiError::validation("Give the key a label of 1 to 80 characters, e.g. the machine it belongs to."));
    }
    let (normalised, fingerprint) =
        crate::domain::ssh_access::parse_public_key(public_key).map_err(ApiError::validation)?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let existing = store::list_user_keys(&mut scope, sandbox_id).await.map_err(ApiError::from)?;
    if existing.len() as i64 >= crate::domain::ssh_access::MAX_USER_KEYS_PER_SANDBOX {
        return Err(ApiError::conflict(ErrorCode::CONFLICT, "This sandbox already has the most keys it may have; remove one first."));
    }
    let Some(id) = store::insert_user_key(&mut scope, sandbox_id, label, &normalised, &fingerprint, principal.user_id)
        .await
        .map_err(ApiError::from)?
    else {
        return Err(ApiError::conflict(ErrorCode::CONFLICT, "That key is already added to this sandbox."));
    };
    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ssh_user_key_added",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            detail: &serde_json::json!({ "fingerprint": fingerprint, "label": label }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    push_forwards_logged(ctx, principal, &sandbox).await;
    Ok(crate::domain::ssh_access::UserKey {
        id,
        label: label.to_string(),
        public_key: normalised,
        fingerprint,
        created_at: chrono::Utc::now(),
    })
}

pub async fn remove_user_key(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
    key_id: Uuid,
) -> Result<(), ApiError> {
    require(principal, Permission::SandboxExec)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    store::delete_user_key(&mut scope, sandbox_id, key_id).await.map_err(|error| match error {
        StoreError::NotFound => ApiError::not_found(ErrorCode::FORWARD_NOT_FOUND, "No such key on this sandbox."),
        other => ApiError::from(other),
    })?;
    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ssh_user_key_removed",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            detail: &serde_json::json!({ "key_id": key_id }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    push_forwards_logged(ctx, principal, &sandbox).await;
    Ok(())
}

fn random_token(length: usize) -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rngs::OsRng;
    (0..length).map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char).collect()
}

/// Make a temporary user name and password for this sandbox. The password is in
/// the answer once and nowhere else: only a salted hash is stored.
pub async fn issue_credential(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
    minutes: Option<i64>,
) -> Result<crate::domain::ssh_access::IssuedCredential, ApiError> {
    require(principal, Permission::SandboxExec)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;
    let now = chrono::Utc::now();
    let expires_at = crate::domain::ssh_access::expiry(now, crate::domain::ssh_access::clamp_minutes(minutes));

    let username = crate::domain::ssh_access::username_from(rand::RngCore::next_u32(&mut rand::rngs::OsRng));
    let password = random_token(20);
    let salt = random_token(16);
    let hash = crate::domain::ssh_access::hash_password(&salt, &password);

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let active = store::list_credentials(&mut scope, sandbox_id)
        .await
        .map_err(ApiError::from)?
        .iter()
        .filter(|row| row.credential.state == "active")
        .count() as i64;
    if active >= crate::domain::ssh_access::MAX_ACTIVE_CREDENTIALS_PER_SANDBOX {
        return Err(ApiError::conflict(ErrorCode::CONFLICT, "This sandbox already has the most temporary logins it may have; revoke one first."));
    }
    let id = store::insert_credential(&mut scope, sandbox_id, &username, &salt, &hash, expires_at, principal.user_id)
        .await
        .map_err(ApiError::from)?;
    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ssh_credential_issued",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            // The user name and expiry are evidence; the password is not recorded.
            detail: &serde_json::json!({ "username": username, "expires_at": expires_at }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    push_forwards_logged(ctx, principal, &sandbox).await;
    Ok(crate::domain::ssh_access::IssuedCredential { id, username, password, expires_at })
}

pub async fn revoke_credential(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
    credential_id: Uuid,
) -> Result<(), ApiError> {
    require(principal, Permission::SandboxExec)?;
    let sandbox = load_sandbox(ctx, principal, sandbox_id).await?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    store::revoke_credential(&mut scope, sandbox_id, credential_id).await.map_err(|error| match error {
        StoreError::NotFound => ApiError::not_found(ErrorCode::FORWARD_NOT_FOUND, "No active login with that id on this sandbox."),
        other => ApiError::from(other),
    })?;
    audit::record(
        &mut scope,
        audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "sandbox.ssh_credential_revoked",
            subject_type: Some("sandbox"),
            subject_id: Some(sandbox_id),
            detail: &serde_json::json!({ "credential_id": credential_id }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    push_forwards_logged(ctx, principal, &sandbox).await;
    Ok(())
}
