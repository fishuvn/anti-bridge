use axum::http::{HeaderMap, StatusCode};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("{1}")]
    Http(StatusCode, String),
}

impl ApiError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::Http(StatusCode::BAD_REQUEST, msg.into())
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::Http(StatusCode::UNAUTHORIZED, msg.into())
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::Http(StatusCode::FORBIDDEN, msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::Http(StatusCode::NOT_FOUND, msg.into())
    }
    pub fn too_many_requests(msg: impl Into<String>) -> Self {
        Self::Http(StatusCode::TOO_MANY_REQUESTS, msg.into())
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Http(StatusCode::INTERNAL_SERVER_ERROR, msg.into())
    }
}

pub fn constant_time_token_equal(expected: &str, candidate: Option<&str>) -> bool {
    let Some(cand) = candidate else {
        return false;
    };
    let a = expected.as_bytes();
    let b = cand.as_bytes();
    if a.is_empty() || a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

pub fn extract_bearer_token(headers: &HeaderMap, query_token: Option<&str>) -> Option<String> {
    if let Some(val) = headers.get(axum::http::header::AUTHORIZATION) {
        if let Ok(s) = val.to_str() {
            let trimmed = s.trim();
            if trimmed.len() > 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
                let tok = trimmed[7..].trim();
                if !tok.is_empty() {
                    return Some(tok.to_string());
                }
            }
        }
    }
    if let Some(qt) = query_token {
        let trimmed = qt.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

struct Bucket {
    count: usize,
    reset_at: Instant,
}

pub struct RateLimiter {
    max_attempts: usize,
    window: Duration,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl RateLimiter {
    pub fn new(max_attempts: usize, window: Duration) -> Self {
        Self {
            max_attempts,
            window,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn check(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut guard = self.buckets.lock().expect("rate limiter mutex poisoned");
        match guard.get_mut(key) {
            Some(bucket) if now < bucket.reset_at => {
                if bucket.count >= self.max_attempts {
                    false
                } else {
                    bucket.count += 1;
                    true
                }
            }
            _ => {
                guard.insert(
                    key.to_string(),
                    Bucket {
                        count: 1,
                        reset_at: now + self.window,
                    },
                );
                true
            }
        }
    }
}

pub struct JailedPath {
    pub canonical_root: PathBuf,
    pub canonical_target: PathBuf,
    pub relative_path: String,
}

/// Cross-platform canonical workspace jail resolver.
/// Blocks NUL bytes, Windows drive prefixes (`C:\...`), UNC (`\\server\share`),
/// absolute paths, `..` traversal, and symlink escapes.
pub fn resolve_jailed_path(workspace_root: &str, relative_path: &str) -> Result<JailedPath, ApiError> {
    if relative_path.contains('\0') {
        return Err(ApiError::bad_request("Invalid path parameter"));
    }

    // Reject Windows drive letters and UNC paths on all platforms
    let bytes = relative_path.as_bytes();
    if (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || relative_path.starts_with("\\\\")
    {
        return Err(ApiError::bad_request("Path must be relative to workspace root"));
    }

    let normalized = relative_path.replace('\\', "/");
    if normalized.starts_with('/') && normalized != "/" {
        return Err(ApiError::bad_request("Path must be relative to workspace root"));
    }

    let cleaned = normalized.trim_start_matches('/');
    let mut safe_rel = PathBuf::new();
    for comp in Path::new(cleaned).components() {
        match comp {
            Component::Normal(part) => safe_rel.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(ApiError::forbidden("Path escapes workspace boundary"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ApiError::bad_request("Path must be relative to workspace root"));
            }
        }
    }

    let canonical_root = std::fs::canonicalize(workspace_root)
        .map_err(|_| ApiError::internal("Configured workspace root unavailable"))?;
    let candidate = canonical_root.join(&safe_rel);
    let canonical_target = match std::fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError::not_found("Path not found"));
        }
        Err(_) => return Err(ApiError::bad_request("Cannot access requested path")),
    };

    if !canonical_target.starts_with(&canonical_root) {
        return Err(ApiError::forbidden("Symlink escapes workspace boundary"));
    }

    let rel = canonical_target
        .strip_prefix(&canonical_root)
        .unwrap_or_else(|_| Path::new(""))
        .to_string_lossy()
        .replace('\\', "/");

    Ok(JailedPath {
        canonical_root,
        canonical_target,
        relative_path: rel,
    })
}
