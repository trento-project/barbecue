// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `fakehost install-shims`: symlink `fakehost` at every path the agent calls.

use crate::ctl::under;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::Path;

/// Paths that get a shim. Sources in agent v3.2.0:
/// - `/usr/sbin/dmidecode`: internal/core/cloud/metadata.go:53
/// - `/usr/bin/systemd-detect-virt`: internal/core/cloud/metadata.go:124
/// - `/usr/sbin/cibadmin`, `/usr/sbin/crm_mon`: internal/core/cluster/cluster.go:25-26
/// - `/usr/sbin/crmadmin`, `/usr/sbin/crm`: internal/core/cluster/cmdclient.go:20-21
/// - `/usr/sbin/sbd`: internal/core/cluster/sbd.go:20
/// - `/usr/bin/su`: internal/core/sapsystem/sapinstance.go:122 and sapsystem.go:528
/// - `/usr/sap/hostctrl/exe/saphostctrl`: internal/factsengine/gatherers/saphostctrl.go:139
/// - `corosync-cmapctl` (gatherers/corosynccmapctl.go:100), `SUSEConnect`
///   (core/subscription/subscription.go:33) and `saptune` (core/saptune/saptune.go:148) run by
///   name, so both `/usr/bin` and `/usr/sbin` get a shim.
/// - `/usr/bin/rpm`: internal/factsengine/gatherers/packageversion.go:180, and by name in
///   core/saptune/saptune.go:74. The image moves the real rpm to
///   `/usr/lib/barbecue/rpm.real` after its last package install.
/// - `/usr/sap/hostctrl/exe/sapcontrol`: the agent only talks to the SAPControl socket, but SAP
///   tools and people call this path.
/// - `shutdown`: internal/operations/operator/hostreboot_v1.go:127 and :133, by name. A real
///   `shutdown` would reboot nothing in a container, and the rules keep the schedule in the
///   model. `pgrep` and `test` in the same operator stay real: no shutdown process runs, and
///   `test -f /run/systemd/shutdown/scheduled` reads the file that the rules write.
/// - `/usr/bin/sudo`: gatherers/sudoers.go:171 (`sudo -l -U <user>`).
/// - `/sbin/sysctl`: gatherers/sysctl.go:59 (`sysctl -a`). On a merged /usr this is
///   `/usr/sbin/sysctl`.
/// - `/usr/bin/df`: gatherers/fs_usage.go:185 and :200 (`df -k -P -- [path]`).
pub const SHIM_PATHS: &[&str] = &[
    "/usr/sbin/crm_mon",
    "/usr/sbin/cibadmin",
    "/usr/sbin/crmadmin",
    "/usr/sbin/crm",
    "/usr/sbin/sbd",
    "/usr/sbin/dmidecode",
    "/usr/bin/systemd-detect-virt",
    "/usr/sbin/corosync-cmapctl",
    "/usr/bin/corosync-cmapctl",
    "/usr/bin/SUSEConnect",
    "/usr/sbin/SUSEConnect",
    "/usr/sbin/saptune",
    "/usr/bin/saptune",
    "/usr/bin/su",
    "/usr/bin/rpm",
    "/usr/sap/hostctrl/exe/saphostctrl",
    "/usr/sap/hostctrl/exe/sapcontrol",
    "/usr/sbin/shutdown",
    "/usr/bin/shutdown",
    "/usr/bin/sudo",
    "/sbin/sysctl",
    "/usr/bin/df",
];

const LIBEXEC: &str = "/usr/libexec/barbecue";

/// Returns true when every shim is in place.
pub fn install(root: &Path) -> bool {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("fakehost: cannot find myself: {e}");
            return false;
        }
    };
    let mut ok = true;
    for path in SHIM_PATHS {
        if let Err(e) = install_one(root, &exe, path) {
            eprintln!("fakehost: {path}: {e}");
            ok = false;
        }
    }
    ok
}

fn install_one(root: &Path, exe: &Path, path: &str) -> std::io::Result<()> {
    let dest = under(root, path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::symlink_metadata(&dest) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(_) if fs::read_link(&dest).is_ok_and(|target| target == exe) => return Ok(()),
        Ok(_) => keep_real(root, &dest)?,
    }
    symlink(exe, &dest)
}

/// Moves a real file out of the way, never over another kept file.
fn keep_real(root: &Path, dest: &Path) -> std::io::Result<()> {
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let kept = under(root, LIBEXEC).join(format!("{name}.real"));
    if fs::symlink_metadata(&kept).is_ok() {
        return Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            format!("{} exists, not replacing it", kept.display()),
        ));
    }
    fs::create_dir_all(kept.parent().unwrap_or(root))?;
    fs::rename(dest, &kept)
}
