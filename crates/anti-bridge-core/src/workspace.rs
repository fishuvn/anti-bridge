use std::io::Read;
use tokio::process::Command;

use crate::models::{DirectoryListing, FileEntry, FilePreview, GitChangedFile, GitDetail};
use crate::security::{resolve_jailed_path, ApiError};

const MAX_FILE_PREVIEW_BYTES: usize = 256 * 1024;
const MAX_DIFF_CHARS: usize = 128 * 1024;
const IGNORED_NAMES: &[&str] = &[".git", "node_modules", "target", "DerivedData", ".DS_Store"];

fn git_cmd(workspace_path: &str, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(workspace_path);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

pub async fn inspect_git_summary(workspace_path: &str) -> (bool, Option<String>, usize) {
    let branch_out = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        git_cmd(workspace_path, &["rev-parse", "--abbrev-ref", "HEAD"]).output(),
    )
    .await;

    let Ok(Ok(bo)) = branch_out else {
        return (false, None, 0);
    };
    if !bo.status.success() {
        return (false, None, 0);
    }
    let branch = String::from_utf8_lossy(&bo.stdout).trim().to_string();
    let branch = if branch.is_empty() { "HEAD".to_string() } else { branch };

    let dirty_count = match tokio::time::timeout(
        std::time::Duration::from_secs(3),
        git_cmd(workspace_path, &["status", "--porcelain"]).output(),
    )
    .await
    {
        Ok(Ok(so)) if so.status.success() => String::from_utf8_lossy(&so.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count(),
        _ => 0,
    };

    (true, Some(branch), dirty_count)
}

pub fn list_workspace_files(workspace_path: &str, relative_path: &str) -> Result<DirectoryListing, ApiError> {
    let jailed = resolve_jailed_path(workspace_path, relative_path)?;
    if !jailed.canonical_target.is_dir() {
        return Err(ApiError::bad_request("Requested path is not a directory"));
    }

    let read_dir = std::fs::read_dir(&jailed.canonical_target)
        .map_err(|_| ApiError::bad_request("Cannot read directory"))?;

    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if IGNORED_NAMES.contains(&name.as_str()) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(item.path()) else {
            continue;
        };
        let entry_rel = if jailed.relative_path.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", jailed.relative_path, name)
        };

        let (is_directory, size, modified) = if meta.file_type().is_symlink() {
            let Ok(resolved) = resolve_jailed_path(workspace_path, &entry_rel) else {
                continue;
            };
            let Ok(target_meta) = std::fs::metadata(&resolved.canonical_target) else {
                continue;
            };
            (
                target_meta.is_dir(),
                if target_meta.is_dir() { 0 } else { target_meta.len() },
                target_meta.modified().ok(),
            )
        } else {
            (
                meta.is_dir(),
                if meta.is_dir() { 0 } else { meta.len() },
                meta.modified().ok(),
            )
        };

        let modified_at = modified
            .map(chrono::DateTime::<chrono::Utc>::from)
            .unwrap_or_else(chrono::Utc::now)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        entries.push(FileEntry {
            name,
            path: entry_rel,
            is_directory,
            size,
            modified_at,
        });
    }

    entries.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(DirectoryListing {
        path: jailed.relative_path,
        entries,
    })
}

pub fn read_workspace_file(workspace_path: &str, relative_path: &str) -> Result<FilePreview, ApiError> {
    if relative_path.is_empty() {
        return Err(ApiError::bad_request("Missing file path"));
    }
    let jailed = resolve_jailed_path(workspace_path, relative_path)?;
    let meta = std::fs::metadata(&jailed.canonical_target)
        .map_err(|_| ApiError::bad_request("Cannot stat requested file"))?;
    if !meta.is_file() {
        return Err(ApiError::bad_request("Requested path is not a file"));
    }

    let total_size = meta.len();
    let mut file = std::fs::File::open(&jailed.canonical_target)
        .map_err(|_| ApiError::bad_request("Cannot open requested file"))?;

    let read_cap = std::cmp::min(total_size as usize, MAX_FILE_PREVIEW_BYTES);
    let mut buf = vec![0u8; read_cap];
    let mut read_so_far = 0;
    while read_so_far < read_cap {
        let n = file
            .read(&mut buf[read_so_far..])
            .map_err(|_| ApiError::bad_request("Failed to read file"))?;
        if n == 0 {
            break;
        }
        read_so_far += n;
    }
    buf.truncate(read_so_far);

    let sample_len = std::cmp::min(buf.len(), 4096);
    if buf[..sample_len].contains(&0) {
        return Ok(FilePreview {
            path: jailed.relative_path,
            size: total_size,
            truncated: false,
            is_binary: true,
            content: String::new(),
        });
    }

    Ok(FilePreview {
        path: jailed.relative_path,
        size: total_size,
        truncated: total_size > MAX_FILE_PREVIEW_BYTES as u64,
        is_binary: false,
        content: String::from_utf8_lossy(&buf).into_owned(),
    })
}

pub async fn inspect_git_detail(workspace_path: &str) -> GitDetail {
    let (is_repo, branch, _) = inspect_git_summary(workspace_path).await;
    if !is_repo {
        return GitDetail {
            is_git_repo: false,
            branch: None,
            changed_files: Vec::new(),
            diff: String::new(),
        };
    }

    let status_out = match tokio::time::timeout(
        std::time::Duration::from_secs(4),
        git_cmd(workspace_path, &["status", "--porcelain"]).output(),
    )
    .await
    {
        Ok(Ok(o)) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => String::new(),
    };

    let changed_files: Vec<GitChangedFile> = status_out
        .lines()
        .filter(|line| line.len() >= 4)
        .map(|line| {
            let status = line[..2].trim();
            GitChangedFile {
                status: if status.is_empty() { "M".to_string() } else { status.to_string() },
                path: line[3..].trim().to_string(),
            }
        })
        .collect();

    let mut diff_out = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        git_cmd(workspace_path, &["diff", "HEAD", "--no-color"]).output(),
    )
    .await
    {
        Ok(Ok(o)) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => String::new(),
    };

    if diff_out.is_empty() {
        if let Ok(Ok(o)) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            git_cmd(workspace_path, &["diff", "--no-color"]).output(),
        )
        .await
        {
            if o.status.success() {
                diff_out = String::from_utf8_lossy(&o.stdout).into_owned();
            }
        }
    }

    if diff_out.len() > MAX_DIFF_CHARS {
        let mut end = MAX_DIFF_CHARS;
        while !diff_out.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        diff_out.truncate(end);
        diff_out.push_str("\n\n... [diff truncated]");
    }

    GitDetail {
        is_git_repo: true,
        branch,
        changed_files,
        diff: diff_out,
    }
}
