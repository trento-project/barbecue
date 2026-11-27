// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The shipped metadata rules answer the requests of the agent v3.2.0 cloud discovery
//! (internal/core/cloud/{azure,aws,gcp}.go) from `cloud.metadata` of a host.

use barbecue::controller::{self, Config};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::time::Duration;

async fn start() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = Config {
        scenario: root.join("scenarios/hana-scale-up"),
        templates: root.join("templates"),
        salt: None,
        listen: addr,
        long_poll: Duration::from_millis(100),
        scenarios_root: None,
        token: None,
        subnet: None,
    };
    tokio::spawn(async move { controller::serve(config, listener).await.unwrap() });
    format!("http://{addr}")
}

/// The Azure metadata of a web 3.2.0 fixture.
fn azure_metadata() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "tests/fixtures/photofinish/hana-scale-up-angi/4b67842f-ccf7-46a4-a344-9e918648b117_cloud_discovery.json",
    );
    let fixture: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    fixture["payload"]["Metadata"].clone()
}

async fn set_cloud(base: &str, metadata: Value) {
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/patches"))
        .json(&json!([{ "set": { "path": "hosts.0.cloud", "value": { "metadata": metadata } } }]))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", response.status());
}

async fn request(
    base: &str,
    method: reqwest::Method,
    host: &str,
    path_and_query: &str,
    headers: &[(&str, &str)],
) -> (u16, String) {
    let mut request = reqwest::Client::new().request(
        method,
        format!("{base}/v1/hosts/{host}/metadata{path_and_query}"),
    );
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request.send().await.unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

#[tokio::test]
async fn azure_gets_its_instance_document() {
    let base = start().await;
    set_cloud(&base, json!({ "/metadata/instance": azure_metadata() })).await;
    // azure.go: GET http://169.254.169.254/metadata/instance, header Metadata: True, query
    // api-version and format (Go sorts the query keys).
    let (status, body) = request(
        &base,
        reqwest::Method::GET,
        "node01",
        "/metadata/instance?api-version=2021-02-01&format=json",
        &[("Metadata", "True")],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        azure_metadata()
    );

    let (status, _) = request(
        &base,
        reqwest::Method::GET,
        "node01",
        "/metadata/instance?api-version=2021-02-01&format=json",
        &[],
    )
    .await;
    assert_eq!(status, 404, "Azure needs the Metadata header");
    let (status, _) = request(
        &base,
        reqwest::Method::GET,
        "node02",
        "/metadata/instance",
        &[("Metadata", "True")],
    )
    .await;
    assert_eq!(status, 404, "node02 has no cloud metadata");
}

#[tokio::test]
async fn aws_walks_the_meta_data_tree_with_a_token() {
    let base = start().await;
    set_cloud(
        &base,
        json!({
            "/latest/meta-data/": "ami-id\nplacement/",
            "/latest/meta-data/ami-id": "ami-0b9a3e4b2b5d7c1a0",
            "/latest/meta-data/placement/": "region",
            "/latest/meta-data/placement/region": "eu-central-1",
        }),
    )
    .await;
    // aws.go: PUT /latest/api/token (IMDSv2), then each GET carries the token.
    let (status, token) = request(
        &base,
        reqwest::Method::PUT,
        "node01",
        "/latest/api/token",
        &[("X-aws-ec2-metadata-token-ttl-seconds", "120")],
    )
    .await;
    assert_eq!(status, 200);
    assert!(!token.is_empty());
    let with_token = [("X-aws-ec2-metadata-token", token.as_str())];
    let (status, listing) = request(
        &base,
        reqwest::Method::GET,
        "node01",
        "/latest/meta-data/",
        &with_token,
    )
    .await;
    assert_eq!((status, listing.as_str()), (200, "ami-id\nplacement/"));
    let (status, region) = request(
        &base,
        reqwest::Method::GET,
        "node01",
        "/latest/meta-data/placement/region",
        &with_token,
    )
    .await;
    assert_eq!((status, region.as_str()), (200, "eu-central-1"));
    let (status, _) = request(
        &base,
        reqwest::Method::GET,
        "node01",
        "/latest/meta-data/ami-id",
        &[],
    )
    .await;
    assert_eq!(status, 404, "IMDSv2 needs the token");
}

#[tokio::test]
async fn gcp_gets_the_recursive_document() {
    let base = start().await;
    let document = json!({
        "instance": { "name": "vmhana01", "zone": "projects/123/zones/europe-west1-b" },
        "project": { "projectId": "trento" },
    });
    set_cloud(&base, json!({ "/computeMetadata/v1/": document })).await;
    // gcp.go: GET http://metadata.google.internal/computeMetadata/v1/?recursive=true,
    // header Metadata-Flavor: Google.
    let (status, body) = request(
        &base,
        reqwest::Method::GET,
        "node01",
        "/computeMetadata/v1/?recursive=true",
        &[("Metadata-Flavor", "Google")],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), document);
}
