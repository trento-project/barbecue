// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A reset with `identities: salted` gives an imported scenario (a folder with `ids.yaml`)
//! the identities of the salt, as a hand-made scenario has them. Without it, and with
//! `identities: fixed`, the pinned fixture identities stay.

use barbecue::controller::{Controller, LONG_POLL, ResetRequest};
use barbecue_core::api::Identities;
use barbecue_core::identity::{agent_id, machine_id};
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const JAVA_AGENT: &str = "a18a203d-4f2f-4d21-b9a5-e300a9c5eeee";

fn controller(scenario: &Path) -> Controller {
    Controller::load(
        scenario,
        &repo_root().join("templates"),
        None,
        None,
        LONG_POLL,
    )
    .unwrap()
}

fn reset(salt: &str, identities: Option<Identities>) -> ResetRequest {
    ResetRequest {
        salt: Some(salt.into()),
        identities,
        ..ResetRequest::default()
    }
}

async fn agent_of(c: &Controller, host: &str) -> String {
    c.host(host).await.unwrap().agent_id
}

#[tokio::test]
async fn salted_identities_replace_the_pinned_ones_of_an_imported_scenario() {
    let c = controller(&repo_root().join("scenarios/photofinish/sap-system-java"));
    let host = c.hosts().await[0].name.clone();
    assert_eq!(agent_of(&c, &host).await, JAVA_AGENT);

    c.reset(reset("spec-1", Some(Identities::Salted)))
        .await
        .unwrap();
    assert_eq!(
        agent_of(&c, &host).await,
        agent_id(&machine_id("spec-1", &host))
    );

    c.reset(reset("spec-1", Some(Identities::Fixed)))
        .await
        .unwrap();
    assert_eq!(agent_of(&c, &host).await, JAVA_AGENT);

    c.reset(reset("spec-2", None)).await.unwrap();
    assert_eq!(agent_of(&c, &host).await, JAVA_AGENT);
}

/// A hand-made scenario has no ids.yaml: its pins (a landscape id, for one database per
/// spec) stay what the scenario says.
#[tokio::test]
async fn salted_identities_leave_a_hand_made_scenario_as_it_is() {
    let c = controller(&repo_root().join("scenarios/hana-scale-up"));
    c.reset(reset("spec-1", None)).await.unwrap();
    let plain = c.state().await.model;
    c.reset(reset("spec-1", Some(Identities::Salted)))
        .await
        .unwrap();
    assert_eq!(c.state().await.model, plain);
}
