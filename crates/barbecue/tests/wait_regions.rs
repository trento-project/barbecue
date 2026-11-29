// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `cli::wait::regions_of`: the regions of web that a change touches, from its patches.

use barbecue::cli::wait::regions_of;
use barbecue_core::model::Patch;
use serde_json::json;

fn set(path: &str) -> Patch {
    Patch::Set {
        path: path.into(),
        value: json!(1),
    }
}

fn regions(paths: &[&str]) -> Vec<String> {
    let model = json!({
        "hosts": [{"name": "a"}, {"name": "b"}, {"name": "c"}],
        "clusters": [{"name": "k", "nodes": ["a", "b"]}]
    });
    let patches: Vec<Patch> = paths.iter().map(|p| set(p)).collect();
    regions_of(&patches, &model)
}

#[test]
fn regions_of_maps_paths_to_discoveries() {
    // The areas that an agent discovery reports.
    for (area, discovery) in [
        ("saptune.solution", "a:saptune_discovery"),
        ("subscription.status", "a:subscription_discovery"),
        ("sap.systems", "a:sap_system_discovery"),
        ("cloud.provider", "a:cloud_discovery"),
        ("network.interfaces", "a:host_discovery"),
        ("os.version", "a:host_discovery"),
        ("packages.list", "a:host_discovery"),
        ("units.sapping", "a:host_discovery"),
    ] {
        assert_eq!(
            regions(&[&format!("hosts[name=a].{area}")]),
            [discovery],
            "{area}"
        );
    }
    // An area that is the whole value, without a deeper key.
    assert_eq!(regions(&["hosts[name=a].saptune"]), ["a:saptune_discovery"]);
    // A cluster: the cluster discovery of every node.
    assert_eq!(
        regions(&["clusters[name=k].resources.0.state"]),
        ["a:ha_cluster_discovery", "b:ha_cluster_discovery"]
    );
    // The agent itself: everything the host sends.
    assert_eq!(regions(&["hosts[name=a].agent.running"]), ["a:*"]);
    // An area that no discovery is known for, and a host as a whole.
    assert_eq!(regions(&["hosts[name=b].mystery.x"]), ["b:*"]);
    assert_eq!(regions(&["hosts[name=b]"]), ["b:*"]);
    // A path without a host: every host.
    assert_eq!(regions(&["settings.x"]), ["a:*", "b:*", "c:*"]);
    // Several patches: sorted, without duplicates.
    assert_eq!(
        regions(&[
            "hosts[name=b].os.x",
            "hosts[name=a].saptune.x",
            "hosts[name=b].network.y",
        ]),
        ["a:saptune_discovery", "b:host_discovery"]
    );
}
