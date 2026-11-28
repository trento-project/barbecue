// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Specs on a Trento server that look at the SAP systems or databases of an imported
//! scenario keep the fixture identities (`identities: fixed`).
//!
//! Web 3.2.0 finds the database of an application instance by the address of the database
//! host and the tenant, and it takes exactly one match (`Repo.one` in
//! enrich_register_application_instance.ex). Salted identities give every spec new hosts with
//! the same fixture addresses, and web keeps the hosts of the earlier specs. From the second
//! spec on, two databases match, and web registers no application instance.

use barbecue::roundtrip::Ids;
use barbecue::spec::model::{Spec, StackKind, Step, Target};
use barbecue_core::api::Identities;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `*.yaml` below `dir`, without `pending/` folders.
fn spec_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "pending") {
                spec_files(&path, found);
            }
        } else if path.extension().is_some_and(|e| e == "yaml") {
            found.push(path);
        }
    }
}

#[test]
fn server_specs_of_imported_sap_landscapes_keep_the_fixture_identities() {
    let mut files = Vec::new();
    spec_files(&root().join("specs"), &mut files);
    let mut checked = 0;
    for file in files {
        let spec = Spec::load(&file).unwrap_or_else(|e| panic!("{}: {e:#}", file.display()));
        if spec.stack != StackKind::Server {
            continue;
        }
        let ids = root()
            .join("scenarios/photofinish")
            .join(spec.scenario_name())
            .join("ids.yaml");
        if !ids.is_file() {
            continue;
        }
        let ids = Ids::load(&ids).unwrap();
        if !ids.sap_systems.iter().any(|s| s.database.is_some()) {
            continue;
        }
        let sap = |target: &Target| {
            matches!(
                target,
                Target::SapSystem(_) | Target::SapInstance { .. } | Target::Database(_)
            )
        };
        let looks_at_sap = spec
            .given
            .iter()
            .chain(&spec.when)
            .chain(&spec.then)
            .any(|s| match &s.step {
                Step::SapSystem { .. } | Step::Database { .. } => true,
                Step::RequestOperation { target, .. } | Step::Operation { target, .. } => {
                    sap(target)
                }
                _ => false,
            });
        if !looks_at_sap {
            continue;
        }
        assert_eq!(
            spec.identities,
            Identities::Fixed,
            "{}: add `identities: fixed` (see the module docs)",
            file.display()
        );
        checked += 1;
    }
    // The six SAP operations of single-hana-single-app.
    assert!(checked >= 6, "{checked} specs");
}
