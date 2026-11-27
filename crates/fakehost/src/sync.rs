// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Writing the files that the controller renders.

use crate::ctl::{Ctl, under};
use anyhow::{Context, Result};
use barbecue_core::api::{HostFiles, RenderedFile};
use base64::Engine;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

/// Long-polls the file list. The controller answers at once when `after` is not its generation.
pub async fn fetch(ctl: &Ctl, after: u64) -> Result<HostFiles> {
    let response = ctl
        .http
        .get(ctl.host_url(&format!("/files?after={after}")))
        .timeout(Duration::from_secs(40))
        .send()
        .await?;
    let status = response.status();
    anyhow::ensure!(status.is_success(), "files answered {status}");
    Ok(response.json().await?)
}

/// Writes every file that changed, and removes the files of `listed` that `files` no longer
/// has. Then `listed` holds the paths of `files`. Files that the controller never listed stay.
/// A failing file is reported and the rest still get written. A file that cannot be removed,
/// for example a bind mount, is reported and stays.
pub fn write_all(root: &Path, files: &[RenderedFile], listed: &mut BTreeSet<String>) {
    let now: BTreeSet<String> = files.iter().map(|f| f.path.clone()).collect();
    for gone in listed.difference(&now) {
        match fs::remove_file(under(root, gone)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("fakehost: cannot remove {gone}: {e}"),
        }
    }
    for file in files {
        if let Err(e) = write_rendered(root, file) {
            eprintln!("fakehost: cannot write {}: {e:#}", file.path);
        }
    }
    *listed = now;
}

fn write_rendered(root: &Path, file: &RenderedFile) -> Result<()> {
    let content = base64::engine::general_purpose::STANDARD
        .decode(&file.content_b64)
        .context("content is not base64")?;
    write_file(&under(root, &file.path), &content, file.mode)
}

/// Writes `content` with `mode`, replacing the file in one step so the agent never reads half a file.
pub fn write_file(path: &Path, content: &[u8], mode: u32) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mode = mode & 0o7777;
    if fs::read(path).is_ok_and(|current| current == content) {
        if fs::metadata(path)?.permissions().mode() & 0o7777 != mode {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
        return Ok(());
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".barbecue-tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let replaced = write_new(&tmp, content, mode).and_then(|()| fs::rename(&tmp, path));
    if replaced.is_ok() {
        return Ok(());
    }
    // A bind-mounted file cannot be replaced, so write it in place.
    let _ = fs::remove_file(&tmp);
    fs::write(path, content)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn write_new(path: &Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    let _ = fs::remove_file(path);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    f.write_all(content)?;
    // The umask can strip bits from the mode above.
    f.set_permissions(fs::Permissions::from_mode(mode))
}
