// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `cloud_discovery` (agent v3.2.0 internal/core/cloud) back to `cloud.provider` and the
//! answers of the metadata service, `cloud.metadata`: a map from the request path to the
//! answer (templates/rules/cloud.yaml).

use super::{Mapped, Note};
use anyhow::Result;
use serde_json::{Map, Value, json};

/// The provider for a host where no probe matches. Agent 3.2.0 then reports `Provider: ""`
/// (metadata.go IdentifyCloudProvider): dmidecode names Xen, and systemd-detect-virt prints
/// `xen` with exit code 0. A non-zero exit code would fail the whole cloud discovery.
pub const NO_PROVIDER: &str = "xen";

/// The provider for a host whose folder has no cloud payload. A real agent 3.2.0 sends none
/// when provider identification fails, as on bare metal: dmidecode names no cloud, and
/// systemd-detect-virt prints `none` and exits 1, which the agent counts as an error
/// (metadata.go IdentifyCloudProvider).
pub const NO_CLOUD: &str = "bare-metal";

/// The one MAC of the AWS tree. The DTO takes the VPC of the first MAC of a Go map
/// (aws_dto.go getVpcID), so the tree serves exactly one.
const AWS_MAC: &str = "0a:00:00:00:00:01";

fn note(path: &str, reason: &str) -> Note {
    Note {
        path: path.into(),
        reason: reason.into(),
    }
}

/// The cloud section of one cloud payload `{Provider, Metadata}`.
pub fn cloud_discovery(payload: &Value) -> Result<Mapped> {
    let provider = payload
        .get("Provider")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let metadata = payload.get("Metadata").filter(|m| !m.is_null());
    let mut notes = Vec::new();
    let mut cloud = Map::new();
    let answers = match (provider, metadata) {
        ("azure", Some(m)) if m.get("compute").is_some() => {
            // azure.go: the IMDS document, unmarshalled into a struct whose fields carry the
            // IMDS names; the fixture subtree is that document.
            Some(json!({ "/metadata/instance": m }))
        }
        ("aws", Some(m)) => Some(aws_tree(m)),
        // aws.go: a failed token request leaves Metadata null and keeps the provider. The
        // token rule needs `cloud.metadata`, so without it the request gets a 404.
        ("aws", None) => None,
        ("gcp", Some(m)) => Some(gcp_document(m)),
        ("azure" | "gcp", None) => {
            notes.push(note(
                "$.Metadata",
                "agent 3.2.0 sends no cloud payload at all when the metadata request of azure \
                 or gcp fails (metadata.go NewCloudInstance), so null metadata cannot come back",
            ));
            None
        }
        ("azure", Some(_)) => {
            notes.push(note(
                "$.Metadata",
                "azure metadata without `compute` is not the IMDS document that agent 3.2.0 \
                 sends (azure.go)",
            ));
            None
        }
        ("kvm" | "vmware" | "nutanix", m) => {
            if m.is_some() {
                notes.push(note(
                    "$.Metadata",
                    "agent 3.2.0 reads no metadata on kvm, vmware or nutanix (metadata.go)",
                ));
            }
            None
        }
        (other, _) => {
            if !other.is_empty() {
                notes.push(note(
                    "$.Provider",
                    &format!(
                        "agent 3.2.0 reports Provider \"\" when no probe matches \
                         (metadata.go IdentifyCloudProvider), never {other:?}"
                    ),
                ));
            }
            cloud.insert("provider".into(), json!(NO_PROVIDER));
            return Ok(Mapped {
                host: Map::from_iter([("cloud".to_string(), Value::Object(cloud))]),
                notes,
            });
        }
    };
    cloud.insert("provider".into(), json!(provider));
    if let Some(answers) = answers {
        cloud.insert("metadata".into(), answers);
    }
    Ok(Mapped {
        host: Map::from_iter([("cloud".to_string(), Value::Object(cloud))]),
        notes,
    })
}

fn text<'a>(m: &'a Value, key: &str) -> &'a str {
    m.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A leaf of the AWS tree. aws.go parses a body that is valid JSON as JSON, and the DTO
/// fields are strings, so a value like `123456` goes out as the JSON string `"123456"`.
fn aws_leaf(value: &str) -> Value {
    if serde_json::from_str::<Value>(value).is_ok() {
        json!(serde_json::to_string(value).unwrap_or_default())
    } else {
        json!(value)
    }
}

/// The IMDS tree that aws.go walks from `/latest/meta-data/`, for the DTO of aws_dto.go.
fn aws_tree(m: &Value) -> Value {
    let base = "/latest/meta-data/";
    let disks = m
        .get("data_disk_number")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut tree = Map::new();
    let mut put = |path: String, value: Value| {
        tree.insert(path, value);
    };
    put(
        base.into(),
        json!(
            "ami-id\nblock-device-mapping/\nidentity-credentials/\ninstance-id\ninstance-type\nnetwork/\nplacement/"
        ),
    );
    put(format!("{base}ami-id"), aws_leaf(text(m, "ami_id")));
    // data_disk_number counts the devices other than `ami` and `root`.
    let devices: Vec<String> = ["ami".to_string(), "root".to_string()]
        .into_iter()
        .chain((1..=disks).map(|i| format!("ebs{i}")))
        .collect();
    put(
        format!("{base}block-device-mapping/"),
        json!(devices.join("\n")),
    );
    for (i, device) in devices.iter().enumerate() {
        let target = match device.as_str() {
            "ami" | "root" => "/dev/sda1".to_string(),
            _ => format!("sd{}", char::from(b'a' + u8::try_from(i % 26).unwrap_or(0))),
        };
        put(
            format!("{base}block-device-mapping/{device}"),
            json!(target),
        );
    }
    put(format!("{base}identity-credentials/"), json!("ec2/"));
    put(format!("{base}identity-credentials/ec2/"), json!("info"));
    put(
        format!("{base}identity-credentials/ec2/info"),
        json!({ "AccountId": text(m, "account_id") }),
    );
    put(
        format!("{base}instance-id"),
        aws_leaf(text(m, "instance_id")),
    );
    put(
        format!("{base}instance-type"),
        aws_leaf(text(m, "instance_type")),
    );
    put(format!("{base}network/"), json!("interfaces/"));
    put(format!("{base}network/interfaces/"), json!("macs/"));
    put(
        format!("{base}network/interfaces/macs/"),
        json!(format!("{AWS_MAC}/")),
    );
    put(
        format!("{base}network/interfaces/macs/{AWS_MAC}/"),
        json!("vpc-id"),
    );
    put(
        format!("{base}network/interfaces/macs/{AWS_MAC}/vpc-id"),
        aws_leaf(text(m, "vpc_id")),
    );
    put(
        format!("{base}placement/"),
        json!("availability-zone\nregion"),
    );
    put(
        format!("{base}placement/availability-zone"),
        aws_leaf(text(m, "availability_zone")),
    );
    put(
        format!("{base}placement/region"),
        aws_leaf(text(m, "region")),
    );
    Value::Object(tree)
}

/// A GCP resource path whose last segment is `value`. gcp_dto.go keeps only the last segment,
/// so any prefix gives the same payload.
fn gcp_path(prefix: &str, value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        format!("{prefix}{value}")
    }
}

/// The recursive document of `/computeMetadata/v1/` (gcp.go), for the DTO of gcp_dto.go.
fn gcp_document(m: &Value) -> Value {
    let project = text(m, "project_id");
    let disks = m.get("disk_number").and_then(Value::as_u64).unwrap_or(0);
    let disks: Vec<Value> = (0..disks)
        .map(|i| json!({ "deviceName": format!("disk-{i}"), "index": i }))
        .collect();
    json!({
        "/computeMetadata/v1/": {
            "instance": {
                "disks": disks,
                "image": gcp_path(&format!("projects/{project}/global/images/"), text(m, "image")),
                "machineType": gcp_path(&format!("projects/{project}/machineTypes/"), text(m, "machine_type")),
                "name": text(m, "instance_name"),
                "networkInterfaces": [
                    { "network": gcp_path(&format!("projects/{project}/networks/"), text(m, "network")) }
                ],
                "zone": gcp_path(&format!("projects/{project}/zones/"), text(m, "zone")),
            },
            "project": { "projectId": project },
        }
    })
}
