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

/// Writes every file that changed, then gives each file its owner and group. The names
/// resolve through the `/etc/passwd` and `/etc/group` under `root` after the whole batch is
/// written, so a batch can bring its own accounts. A failing file is reported and the rest
/// still get written. The messages are also the return value.
///
/// `created` holds the paths that fakehost created: they did not exist before their first
/// write. Such a file goes away when `files` no longer lists it, as a scheduled shutdown does
/// after the reboot. A file that was there before, such as the image's `/etc/passwd`, stays.
/// A file that cannot be removed, for example a bind mount, is reported and stays.
pub fn write_all(
    root: &Path,
    files: &[RenderedFile],
    created: &mut BTreeSet<String>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let listed: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    created.retain(|path| {
        if listed.contains(path.as_str()) {
            return true;
        }
        match fs::remove_file(under(root, path)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => errors.push(format!("cannot remove {path}: {e}")),
        }
        false
    });
    for file in files {
        let new =
            !created.contains(&file.path) && fs::symlink_metadata(under(root, &file.path)).is_err();
        match write_rendered(root, file) {
            Ok(()) if new => {
                created.insert(file.path.clone());
            }
            Ok(()) => {}
            Err(e) => errors.push(format!("cannot write {}: {e:#}", file.path)),
        }
    }
    for file in files {
        if file.owner.is_none() && file.group.is_none() {
            continue;
        }
        if let Err(e) = own(root, file) {
            errors.push(format!("cannot own {}: {e:#}", file.path));
        }
    }
    for error in &errors {
        eprintln!("fakehost: {error}");
    }
    errors
}

#[derive(Debug, Clone, Copy)]
enum Account {
    User,
    Group,
}

/// The uid or gid of `name`: a number as it is, or the third field of the matching line of
/// `/etc/passwd` or `/etc/group` under `root`.
fn account_id(root: &Path, kind: Account, name: &str) -> Result<u32> {
    if let Ok(id) = name.parse() {
        return Ok(id);
    }
    let file = match kind {
        Account::User => "/etc/passwd",
        Account::Group => "/etc/group",
    };
    let text = fs::read_to_string(under(root, file)).with_context(|| format!("reading {file}"))?;
    text.lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .find(|fields| fields.first() == Some(&name))
        .and_then(|fields| fields.get(2)?.parse().ok())
        .with_context(|| format!("{file} has no {name:?} with a numeric id"))
}

fn own(root: &Path, file: &RenderedFile) -> Result<()> {
    let id = |kind, name: &Option<String>| {
        name.as_deref()
            .map(|name| account_id(root, kind, name))
            .transpose()
    };
    let uid = id(Account::User, &file.owner)?;
    let gid = id(Account::Group, &file.group)?;
    std::os::unix::fs::chown(under(root, &file.path), uid, gid)?;
    Ok(())
}

/// The image build keeps a copy of its account files here (images/fakehost/Dockerfile).
const IMAGE_ACCOUNTS: &str = "/usr/lib/barbecue/accounts";
const ACCOUNT_FILES: [&str; 3] = ["/etc/passwd", "/etc/group", "/etc/shadow"];

fn write_rendered(root: &Path, file: &RenderedFile) -> Result<()> {
    let mut content = base64::engine::general_purpose::STANDARD
        .decode(&file.content_b64)
        .context("content is not base64")?;
    if let Some(image) = image_accounts(root, &file.path)
        && let Ok(model) = std::str::from_utf8(&content)
    {
        content = merge_accounts(&image, model).into_bytes();
    }
    let content = crate::docker_hosts::amend(root, &file.path, content);
    write_file(&under(root, &file.path), &content, file.mode)
}

/// The image's copy of an account file, or `None` for another file or without a copy.
fn image_accounts(root: &Path, path: &str) -> Option<String> {
    if !ACCOUNT_FILES.contains(&path) {
        return None;
    }
    let name = Path::new(path).file_name()?;
    fs::read_to_string(under(root, IMAGE_ACCOUNTS).join(name)).ok()
}

/// The image lines, each replaced in place by the model line with the same name (the text
/// before the first `:`), then the model lines with new names. The image keeps its system
/// accounts (dbus-daemon runs as messagebus), and the model wins for a name it has.
fn merge_accounts(image: &str, model: &str) -> String {
    let name = |line: &str| line.split_once(':').map(|(name, _)| name.to_string());
    let model_lines: Vec<&str> = model.lines().collect();
    let by_name: std::collections::BTreeMap<String, &str> = model_lines
        .iter()
        .filter_map(|line| Some((name(line)?, *line)))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut out = String::new();
    for line in image.lines() {
        let merged = match name(line) {
            Some(n) => {
                seen.insert(n.clone());
                by_name.get(&n).copied().unwrap_or(line)
            }
            None => line,
        };
        out.push_str(merged);
        out.push('\n');
    }
    for line in model_lines {
        if name(line).is_some_and(|n| !seen.contains(&n)) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn file(path: &str, owner: Option<&str>, group: Option<&str>) -> RenderedFile {
        RenderedFile {
            path: path.into(),
            content_b64: base64::engine::general_purpose::STANDARD.encode("x\n"),
            mode: 0o640,
            owner: owner.map(str::to_string),
            group: group.map(str::to_string),
        }
    }

    #[test]
    fn owner_and_group_names_resolve_through_the_etc_files_under_the_root() {
        let root = tempfile::tempdir().unwrap();
        write_file(
            &root.path().join("etc/passwd"),
            b"root:x:0:0:root:/root:/bin/bash\nprdadm:x:1001:79:SAP System Administrator:/home/prdadm:/bin/sh\n",
            0o644,
        )
        .unwrap();
        write_file(
            &root.path().join("etc/group"),
            b"root:x:0:\nsapsys:x:79:\n",
            0o644,
        )
        .unwrap();
        assert_eq!(
            account_id(root.path(), Account::User, "prdadm").unwrap(),
            1001
        );
        assert_eq!(
            account_id(root.path(), Account::Group, "sapsys").unwrap(),
            79
        );
        assert_eq!(account_id(root.path(), Account::User, "42").unwrap(), 42);
        let error = account_id(root.path(), Account::Group, "ghosts").unwrap_err();
        assert!(format!("{error:#}").contains("ghosts"), "{error:#}");
    }

    /// The image's accounts stay: a model account replaces the image line with its name in
    /// place, and new model accounts follow. Other files are written as rendered, and so are
    /// the account files when the image left no copy.
    #[test]
    fn account_files_keep_the_image_accounts_under_the_model_accounts() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("usr/lib/barbecue/accounts");
        fs::create_dir_all(&image).unwrap();
        fs::write(
            image.join("passwd"),
            "root:x:0:0:root:/root:/bin/bash\nmessagebus:x:481:481:User for D-Bus:/run/dbus:/usr/sbin/nologin\nnobody:x:65534:65534:nobody:/var/lib/nobody:/bin/bash\n",
        )
        .unwrap();
        fs::write(image.join("group"), "root:x:0:\nmessagebus:x:481:\n").unwrap();
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let rendered = |path: &str, text: &str| RenderedFile {
            path: path.into(),
            content_b64: b64(text),
            mode: 0o644,
            owner: None,
            group: None,
        };
        let errors = write_all(
            root.path(),
            &[
                rendered(
                    "/etc/passwd",
                    "nobody:x:65534:65534:changed:/:/bin/false\nhacluster:x:90:90:heartbeat processes:/var/lib/heartbeat/cores/hacluster:/bin/bash\n",
                ),
                rendered("/etc/group", "haclient:x:90:hacluster\n"),
                rendered("/etc/shadow", "hacluster:!:20000:0:99999:7:::\n"),
                rendered("/etc/hosts", "127.0.0.1\tlocalhost\n"),
            ],
            &mut BTreeSet::new(),
        );
        assert!(errors.is_empty(), "{errors:?}");
        let read = |path: &str| fs::read_to_string(root.path().join(path)).unwrap();
        assert_eq!(
            read("etc/passwd"),
            "root:x:0:0:root:/root:/bin/bash\nmessagebus:x:481:481:User for D-Bus:/run/dbus:/usr/sbin/nologin\nnobody:x:65534:65534:changed:/:/bin/false\nhacluster:x:90:90:heartbeat processes:/var/lib/heartbeat/cores/hacluster:/bin/bash\n"
        );
        assert_eq!(
            read("etc/group"),
            "root:x:0:\nmessagebus:x:481:\nhaclient:x:90:hacluster\n"
        );
        // No image copy of shadow: the rendered file as it is.
        assert_eq!(read("etc/shadow"), "hacluster:!:20000:0:99999:7:::\n");
        assert_eq!(read("etc/hosts"), "127.0.0.1\tlocalhost\n");
    }

    /// A test does not run as root, so it can only give a file to its own user. The names come
    /// from the `/etc/passwd` and `/etc/group` of the same batch.
    #[test]
    fn write_all_owns_the_files_after_writing_the_batch_and_reports_unknown_names() {
        let root = tempfile::tempdir().unwrap();
        let probe = root.path().join("probe");
        fs::write(&probe, "").unwrap();
        let me = fs::metadata(&probe).unwrap();
        let passwd = format!("me:x:{}:{}::/:/bin/sh\n", me.uid(), me.gid());
        let group = format!("mine:x:{}:\n", me.gid());
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let batch = [
            file("/owned", Some("me"), Some("mine")),
            file("/ghost", Some("ghost"), None),
            RenderedFile {
                path: "/etc/passwd".into(),
                content_b64: b64(&passwd),
                mode: 0o644,
                owner: None,
                group: None,
            },
            RenderedFile {
                path: "/etc/group".into(),
                content_b64: b64(&group),
                mode: 0o644,
                owner: None,
                group: None,
            },
        ];
        let errors = write_all(root.path(), &batch, &mut BTreeSet::new());
        let owned = fs::metadata(root.path().join("owned")).unwrap();
        assert_eq!((owned.uid(), owned.gid()), (me.uid(), me.gid()));
        assert_eq!(owned.mode() & 0o7777, 0o640);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].contains("/ghost") && errors[0].contains("ghost"),
            "{errors:?}"
        );
        assert!(
            root.path().join("ghost").exists(),
            "the content is written all the same"
        );
    }

    /// A file that the controller stops listing goes away when fakehost created it, such as a
    /// scheduled shutdown. A file that was there before its first write, such as the image's
    /// /etc/passwd, stays: removing it would break the host.
    #[test]
    fn write_all_removes_only_the_unlisted_files_that_it_created() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("etc")).unwrap();
        fs::write(
            root.path().join("etc/passwd"),
            "root:x:0:0::/root:/bin/sh\n",
        )
        .unwrap();
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let rendered = |path: &str| RenderedFile {
            path: path.into(),
            content_b64: b64("x:x:1:1::/:/bin/sh\n"),
            mode: 0o644,
            owner: None,
            group: None,
        };
        let mut created = BTreeSet::new();
        let batch = [
            rendered("/run/systemd/shutdown/scheduled"),
            rendered("/etc/passwd"),
        ];
        assert!(write_all(root.path(), &batch, &mut created).is_empty());
        let scheduled = root.path().join("run/systemd/shutdown/scheduled");
        assert!(scheduled.exists());
        assert!(write_all(root.path(), &batch, &mut created).is_empty());
        assert!(write_all(root.path(), &[], &mut created).is_empty());
        assert!(!scheduled.exists());
        assert!(root.path().join("etc/passwd").exists());
    }
}
