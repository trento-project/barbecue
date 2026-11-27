// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The cloud metadata endpoint inside the fake host. The agent v3.2.0 cloud discovery asks
//! 169.254.169.254 (azure.go, aws.go) and metadata.google.internal (gcp.go, which compose
//! points at the same address). fakehost forwards each request to the controller,
//! `/v1/hosts/{host}/metadata/<path>`, with its method, query and the headers that the
//! providers use, and answers with the controller's answer.

use crate::ctl::Ctl;
use anyhow::{Context, Result, ensure};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

/// The link-local address of the metadata services of Azure, AWS and GCP.
pub const ADDRESS: &str = "169.254.169.254";

/// The request headers that the providers read: Azure `Metadata`, GCP `Metadata-Flavor`,
/// and the IMDSv2 token headers of AWS.
const FORWARDED_HEADERS: &[&str] = &[
    "metadata",
    "metadata-flavor",
    "x-aws-ec2-metadata-token",
    "x-aws-ec2-metadata-token-ttl-seconds",
];

/// Makes 169.254.169.254 local to the container and serves HTTP on port 80 there.
///
/// A local route (`ip route replace local 169.254.169.254/32 dev lo table local`) delivers
/// the address to this host without adding it to an interface. An address on `lo` would show
/// up in the `ip_addresses` of the host discovery, and as its Prometheus target.
pub async fn start(ctl: Arc<Ctl>) -> Result<()> {
    let route = format!("{ADDRESS}/32");
    let output = std::process::Command::new("ip")
        .args([
            "route", "replace", "local", &route, "dev", "lo", "table", "local",
        ])
        .output()
        .context("cannot run ip")?;
    ensure!(
        output.status.success(),
        "cannot route {ADDRESS} to this host: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let listener = tokio::net::TcpListener::bind((ADDRESS, 80))
        .await
        .with_context(|| format!("cannot listen on {ADDRESS}:80"))?;
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router(ctl)).await {
            eprintln!("fakehost: the metadata endpoint stopped: {e}");
        }
    });
    Ok(())
}

/// Forwards every request, whatever its path, to the controller.
pub fn router(ctl: Arc<Ctl>) -> Router {
    Router::new().fallback(forward).with_state(ctl)
}

async fn forward(
    State(ctl): State<Arc<Ctl>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let mut url = ctl.host_url(&format!("/metadata{}", uri.path()));
    if let Some(query) = uri.query() {
        url.push('?');
        url.push_str(query);
    }
    let method =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut request = ctl.http.request(method, url);
    for name in FORWARDED_HEADERS {
        if let Some(value) = headers.get(*name) {
            request = request.header(*name, value.as_bytes());
        }
    }
    match request.send().await {
        Ok(response) => {
            let status =
                StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("text/plain")
                .to_string();
            match response.bytes().await {
                Ok(body) => (status, [(header::CONTENT_TYPE, content_type)], body).into_response(),
                Err(e) => bad_gateway(&e.to_string()),
            }
        }
        Err(e) => bad_gateway(&e.to_string()),
    }
}

fn bad_gateway(reason: &str) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        format!("barbecue: controller unreachable: {reason}"),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Request, State as AxState};
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Clone)]
    struct Seen {
        method: String,
        uri: String,
        headers: Vec<(String, String)>,
    }

    /// A fake controller: it records each request and answers like the real one.
    async fn fake_controller() -> (String, Arc<Mutex<Vec<Seen>>>) {
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let app = axum::Router::new()
            .fallback(
                |AxState(seen): AxState<Arc<Mutex<Vec<Seen>>>>, request: Request| async move {
                    let headers = request
                        .headers()
                        .iter()
                        .map(|(k, v)| {
                            (
                                k.as_str().to_string(),
                                v.to_str().unwrap_or_default().to_string(),
                            )
                        })
                        .collect();
                    let uri = request.uri().to_string();
                    seen.lock().unwrap().push(Seen {
                        method: request.method().to_string(),
                        uri: uri.clone(),
                        headers,
                    });
                    if uri.contains("/metadata/metadata/instance") {
                        (
                            axum::http::StatusCode::OK,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            "{\"compute\":{}}".to_string(),
                        )
                    } else {
                        (
                            axum::http::StatusCode::NOT_FOUND,
                            [(axum::http::header::CONTENT_TYPE, "text/plain")],
                            "barbecue: no metadata".to_string(),
                        )
                    }
                },
            )
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, seen)
    }

    /// The forwarder on a local port, as fakehost serves it on 169.254.169.254:80.
    async fn forwarder(controller: &str) -> String {
        let ctl = Arc::new(Ctl::for_test(controller, "node01", Some("ctl-token")));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router(ctl)).await.unwrap() });
        base
    }

    fn header<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
        seen.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    #[tokio::test]
    async fn a_request_goes_to_the_controller_with_method_path_query_and_provider_headers() {
        let (controller, seen) = fake_controller().await;
        let base = forwarder(&controller).await;
        let response = reqwest::Client::new()
            .get(format!(
                "{base}/metadata/instance?api-version=2021-02-01&format=json"
            ))
            .header("Metadata", "True")
            .header("Cookie", "not-for-the-controller")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers()["content-type"].to_str().unwrap(),
            "application/json"
        );
        assert_eq!(response.text().await.unwrap(), "{\"compute\":{}}");

        let seen = seen.lock().unwrap()[0].clone();
        assert_eq!(seen.method, "GET");
        assert_eq!(
            seen.uri,
            "/v1/hosts/node01/metadata/metadata/instance?api-version=2021-02-01&format=json"
        );
        assert_eq!(header(&seen, "metadata"), Some("True"));
        assert_eq!(header(&seen, "authorization"), Some("Bearer ctl-token"));
        assert_eq!(header(&seen, "cookie"), None);
    }

    /// The AWS token request is a PUT with its own header (internal/core/cloud/aws.go).
    #[tokio::test]
    async fn the_aws_token_request_stays_a_put() {
        let (controller, seen) = fake_controller().await;
        let base = forwarder(&controller).await;
        let response = reqwest::Client::new()
            .put(format!("{base}/latest/api/token"))
            .header("X-aws-ec2-metadata-token-ttl-seconds", "120")
            .send()
            .await
            .unwrap();
        // The fake controller has no AWS data: its 404 comes back as it is.
        assert_eq!(response.status(), 404);
        assert_eq!(response.text().await.unwrap(), "barbecue: no metadata");
        let seen = seen.lock().unwrap()[0].clone();
        assert_eq!(seen.method, "PUT");
        assert_eq!(seen.uri, "/v1/hosts/node01/metadata/latest/api/token");
        assert_eq!(
            header(&seen, "x-aws-ec2-metadata-token-ttl-seconds"),
            Some("120")
        );
    }

    #[tokio::test]
    async fn gcp_headers_are_forwarded() {
        let (controller, seen) = fake_controller().await;
        let base = forwarder(&controller).await;
        reqwest::Client::new()
            .get(format!("{base}/computeMetadata/v1/?recursive=true"))
            .header("Metadata-Flavor", "Google")
            .send()
            .await
            .unwrap();
        let seen = seen.lock().unwrap()[0].clone();
        assert_eq!(
            seen.uri,
            "/v1/hosts/node01/metadata/computeMetadata/v1/?recursive=true"
        );
        assert_eq!(header(&seen, "metadata-flavor"), Some("Google"));
    }

    #[tokio::test]
    async fn a_controller_that_is_down_is_a_bad_gateway() {
        // Nothing listens on this port.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let base = forwarder(&dead).await;
        let response = reqwest::Client::new()
            .get(format!("{base}/metadata/instance"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 502);
    }
}
