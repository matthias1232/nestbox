//! Architecture checks.
//!
//! These read the source tree and fail on a violation. The point is that the
//! layer rules survive contact with a deadline: a convention that only lives in
//! a document is a convention until the first urgent change.

use std::fs;
use std::path::{Path, PathBuf};

fn src_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Collect every `.rs` file under a directory.
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(rust_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    out
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Every folder under `src/` has an `AGENTS.md`.
///
/// This is the mechanical half of "documentation is written during
/// implementation" (ADR 0003): a new folder without its document fails the build
/// before anyone can forget.
#[test]
fn every_source_folder_documents_itself() {
    let root = src_root();
    let mut missing = Vec::new();

    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        if !dir.is_dir() {
            continue;
        }
        let has_rust = rust_files(&dir)
            .iter()
            .any(|path| path.parent() == Some(dir.as_path()));
        if has_rust && !dir.join("AGENTS.md").exists() {
            missing.push(dir.clone());
        }
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                stack.push(entry.path());
            }
        }
    }

    assert!(
        missing.is_empty(),
        "these source folders have no AGENTS.md: {missing:#?}"
    );
}

/// The domain layer performs no I/O.
#[test]
fn domain_has_no_io() {
    for file in rust_files(&src_root().join("domain")) {
        let text = read(&file);
        for forbidden in ["sqlx::", "axum::", "reqwest::", "async fn"] {
            assert!(
                !text.contains(forbidden),
                "{} contains '{forbidden}', which does not belong in the domain layer",
                file.display()
            );
        }
    }
}

/// The store layer knows nothing about HTTP.
#[test]
fn store_has_no_http() {
    for file in rust_files(&src_root().join("store")) {
        let text = read(&file);
        for forbidden in ["axum::", "IntoResponse", "StatusCode"] {
            assert!(
                !text.contains(forbidden),
                "{} contains '{forbidden}', which does not belong in the store layer",
                file.display()
            );
        }
    }
}

/// The API layer contains no SQL.
#[test]
fn api_has_no_sql() {
    for file in rust_files(&src_root().join("api")) {
        let text = read(&file);
        for forbidden in ["sqlx::query", "sqlx::query_as", "sqlx::query_scalar"] {
            assert!(
                !text.contains(forbidden),
                "{} contains '{forbidden}'; a handler must call a service",
                file.display()
            );
        }
    }
}

/// The services layer has no HTTP types.
#[test]
fn services_have_no_http_types() {
    for file in rust_files(&src_root().join("services")) {
        let text = read(&file);
        for forbidden in ["axum::Json", "axum::extract", "IntoResponse"] {
            assert!(
                !text.contains(forbidden),
                "{} contains '{forbidden}', which does not belong in a service",
                file.display()
            );
        }
    }
}

/// Production code does not panic on a recoverable path.
///
/// A panic in a handler aborts the task and produces a 500 with no context, which
/// is strictly worse than returning a typed error.
#[test]
fn production_code_does_not_unwrap() {
    let mut offenders = Vec::new();
    for file in rust_files(&src_root()) {
        let text = read(&file);
        // Tests inside modules are allowed to unwrap; the check is on the file
        // before the test module begins.
        let body = text.split("#[cfg(test)]").next().unwrap_or("").to_string();
        for (index, line) in body.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.contains(".unwrap()") || trimmed.contains(".expect(") {
                offenders.push(format!("{}:{} {}", file.display(), index + 1, trimmed));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "unwrap/expect outside tests:\n{}",
        offenders.join("\n")
    );
}

/// Every ADR referenced from the index exists.
/// The agent files of a sandbox are written from that sandbox's own runtime.
///
/// `egress_proxy_url()` answers what a *new* sandbox on this node would get. Using it for
/// a running sandbox hands a container in `transparent` the gateway address
/// `host.openshell.internal:18087`, which does not resolve on the runtime network: the
/// browser reports a proxy error, no request reaches the proxy, and nothing is logged, so
/// no policy and no alert is ever involved. Exactly that shipped once (ADR 0069).
#[test]
fn agent_files_take_the_proxy_from_the_sandbox_runtime() {
    let source = read(&src_root().join("services/sandbox_service.rs"));
    let start = source
        .find("pub async fn write_agent_files")
        .expect("write_agent_files is where a sandbox's agent files are written");
    let rest = &source[start..];
    // The body ends at the next item, so the assert cannot pick up a later function
    // that legitimately names the deploy default.
    let end = rest[1..]
        .find("\npub async fn ")
        .map(|offset| offset + 1)
        .unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        !body.contains("egress_proxy_url()"),
        "write_agent_files must derive the proxy from the sandbox's runtime \
         (sandbox_proxy_url), not from the deploy-wide default"
    );
    assert!(
        body.contains("sandbox_proxy_url("),
        "write_agent_files must name the proxy through sandbox_proxy_url"
    );
}

/// A provisioning side effect is a POST, never a GET.
///
/// `GET /nodes/{id}/access?map=` used to create a public port map. A GET carries no CSRF token
/// and is issued by browsers, proxies and link previews without anyone asking, so the write was
/// reachable without the session's consent. The read and the write share a path but not a
/// method, and the read takes no parameter that can provision.
#[test]
fn a_side_effect_is_never_a_get() {
    let router = read(&src_root().join("api/mod.rs"));
    let start = router
        .find("\"/api/v1/nodes/{id}/access\"")
        .expect("the access route is registered");
    let rest = &router[start..];
    let route = &rest[..rest.len().min(240)];
    assert!(
        route.contains(".post(node_access::provision)"),
        "the access write must be a POST: {route}"
    );

    let handler = read(&src_root().join("api/node_access.rs"));
    let start = handler
        .find("pub async fn get(")
        .expect("the access read handler exists");
    let rest = &handler[start..];
    let end = rest[1..]
        .find("\npub async fn ")
        .map(|offset| offset + 1)
        .unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        !body.contains("Query<"),
        "the access read must not take a provisioning parameter"
    );
    assert!(
        !body.contains("ensure_port_map"),
        "the access read must not provision a port"
    );
}

#[test]
fn adr_index_matches_the_files() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let adr_dir = manifest.join("../../docs/adr");
    if !adr_dir.exists() {
        return;
    }
    let index = read(&adr_dir.join("README.md"));
    for entry in fs::read_dir(&adr_dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "README.md" || !name.ends_with(".md") {
            continue;
        }
        assert!(
            index.contains(&name),
            "ADR {name} exists but is not listed in docs/adr/README.md"
        );
    }
}

/// No script under `deploy/scripts/` carries a password value.
///
/// The acceptance scripts ask the person running them for the operator password through
/// `NESTBOX_PASSWORD` (Z4): a value that arrives from the environment leaves nothing in the
/// repository. A literal after `PASSWORD=` is that password in the source tree and in every
/// clone, so it fails here rather than in a review nobody ran.
#[test]
fn deploy_scripts_never_carry_a_password() {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/scripts");
    let mut offenders = Vec::new();
    let mut stack = vec![scripts];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            for (number, line) in read(&path).lines().enumerate() {
                if let Some(reason) = literal_password(line) {
                    offenders.push(format!("{}:{}: {reason}", path.display(), number + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a password is written into a deploy script:\n{}",
        offenders.join("\n")
    );
}

/// Why a line carries a password value, or `None` when it takes one from the environment.
///
/// `NESTBOX_PASSWORD="${NESTBOX_PASSWORD:?set it}"`, `PASSWORD=$(cat /run/pw)` and
/// `PASSWORD=` are not values; `NESTBOX_PASSWORD=hunter2` is.
fn literal_password(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return None;
    }
    let (_, value) = trimmed.split_once("PASSWORD=")?;
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let unquoted = value
        .strip_prefix('"')
        .or_else(|| value.strip_prefix('\''))
        .unwrap_or(value);
    let dynamic = unquoted.starts_with('$')
        || unquoted.starts_with('`')
        || unquoted.starts_with("os.environ")
        || unquoted.starts_with("getenv(");
    (!dynamic).then(|| format!("`{trimmed}` writes the password into the script"))
}

/// The scanner above is only worth having if it catches what it says it catches.
#[test]
fn a_literal_password_is_caught_and_an_environment_read_is_not() {
    assert!(literal_password(r#"NESTBOX_PASSWORD=hunter2"#).is_some());
    assert!(literal_password(r#"POSTGRES_PASSWORD="correct horse""#).is_some());
    assert!(literal_password(r#"PASSWORD=abc123 ./run.sh"#).is_some());
    assert!(literal_password(r#": "${NESTBOX_PASSWORD:?set it}""#).is_none());
    assert!(literal_password(r#"PASSWORD="${NESTBOX_PASSWORD}""#).is_none());
    assert!(literal_password("PASSWORD=$(cat /run/secrets/pw)").is_none());
    assert!(literal_password("PASSWORD=os.environ['PW']").is_none());
    assert!(literal_password("# PASSWORD=hunter2 in prose").is_none());
}
