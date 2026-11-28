// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The client of the Trento web API and of wanda. Web paths come from web 3.2.0
//! `lib/trento_web/router.ex`, wanda paths from wanda 2.2.0 `lib/wanda_web/router.ex`.
//! Wanda accepts the web access token (`AUTH_SERVER_URL` points at web).

use crate::stack::checked;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

pub struct Trento {
    base: String,
    /// The wanda URL, set with `with_wanda`.
    wanda: Option<String>,
    http: reqwest::Client,
    access_token: Mutex<Option<String>>,
    /// Kept in memory to log in again: web access tokens expire after 180 s.
    credentials: Option<(String, String)>,
}

#[derive(Deserialize)]
struct Session {
    access_token: String,
}

#[derive(Deserialize)]
struct ApiKeySettings {
    generated_api_key: String,
}

impl Trento {
    pub fn new(base: &str) -> Result<Trento> {
        Trento::with_ca(base, None)
    }

    /// A client that also trusts the CA certificates in `ca_file` (`up --ca-file`), on top
    /// of the system ones.
    pub fn with_ca(base: &str, ca_file: Option<&Path>) -> Result<Trento> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30));
        if let Some(file) = ca_file {
            builder = trust(builder, file)?;
        }
        let http = builder.build()?;
        Ok(Trento {
            base: base.trim_end_matches('/').to_string(),
            wanda: None,
            http,
            access_token: Mutex::new(None),
            credentials: None,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Sets the wanda URL for the checks and operations calls.
    #[must_use]
    pub fn with_wanda(mut self, url: &str) -> Trento {
        self.wanda = Some(url.trim_end_matches('/').to_string());
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// `GET /api/readyz` answers 200.
    pub async fn ready(&self) -> bool {
        self.http
            .get(self.url("/api/readyz"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    }

    /// `GET /api/readyz` answers 200, or the reason why not, such as a certificate error.
    pub async fn readiness(&self) -> Result<()> {
        let response = self
            .http
            .get(self.url("/api/readyz"))
            .send()
            .await
            .with_context(|| format!("GET {}", self.url("/api/readyz")))?;
        checked(response, "GET /api/readyz").await?;
        Ok(())
    }

    /// `POST /api/session` with the user name and password.
    pub async fn login(&mut self, user: &str, password: &str) -> Result<()> {
        let token = self.session(user, password).await?;
        self.set_token(token);
        self.credentials = Some((user.to_string(), password.to_string()));
        Ok(())
    }

    async fn session(&self, user: &str, password: &str) -> Result<String> {
        let response = self
            .http
            .post(self.url("/api/session"))
            .json(&json!({ "username": user, "password": password }))
            .send()
            .await
            .with_context(|| format!("logging in to {}", self.base))?;
        let session: Session = checked(response, "POST /api/session").await?.json().await?;
        Ok(session.access_token)
    }

    fn token(&self) -> Option<String> {
        self.access_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_token(&self, token: String) {
        *self
            .access_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(token);
    }

    fn url_for(&self, api: Api, path: &str) -> Result<String> {
        match api {
            Api::Web => Ok(self.url(path)),
            Api::Wanda => {
                let wanda = self.wanda.as_deref().context("the wanda URL is not set")?;
                Ok(format!("{wanda}{path}"))
            }
        }
    }

    async fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
        token: &str,
    ) -> Result<reqwest::Response> {
        let mut request = self.http.request(method.clone(), url).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(body);
        }
        request
            .send()
            .await
            .with_context(|| format!("{method} {url}"))
    }

    /// A call with the access token. On 401 it logs in again once and retries.
    async fn call(
        &self,
        method: reqwest::Method,
        api: Api,
        path: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response> {
        let url = self.url_for(api, path)?;
        let token = self.token().context("log in to Trento first")?;
        let mut response = self.send(method.clone(), &url, body, &token).await?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED
            && let Some((user, password)) = &self.credentials
        {
            let fresh = self.session(user, password).await?;
            self.set_token(fresh.clone());
            response = self.send(method, &url, body, &fresh).await?;
        }
        Ok(response)
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let response = self
            .call(reqwest::Method::GET, Api::Web, path, None)
            .await?;
        Ok(checked(response, &format!("GET {path}"))
            .await?
            .json()
            .await?)
    }

    /// A GET that answers `None` on 404.
    async fn get_opt(&self, api: Api, path: &str) -> Result<Option<Value>> {
        let response = self.call(reqwest::Method::GET, api, path, None).await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(
            checked(response, &format!("GET {path}"))
                .await?
                .json()
                .await?,
        ))
    }

    /// A POST that returns the JSON body, or `Null` when the body is empty.
    async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let response = self
            .call(reqwest::Method::POST, Api::Web, path, Some(body))
            .await?;
        let text = checked(response, &format!("POST {path}"))
            .await?
            .text()
            .await?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).with_context(|| format!("POST {path}: reading the answer"))
    }

    /// A GET of any web API path that answers JSON, with the access token.
    pub async fn get_json(&self, path: &str) -> Result<Value> {
        self.get(path).await
    }

    /// The key agents send: `GET /api/v1/settings/api_key`, field `generated_api_key`.
    pub async fn api_key(&self) -> Result<String> {
        let settings: ApiKeySettings =
            serde_json::from_value(self.get("/api/v1/settings/api_key").await?)
                .context("reading the API key settings")?;
        Ok(settings.generated_api_key)
    }

    /// `DELETE /api/v1/hosts/:id` (web 3.2.0 `HostController.delete`).
    pub async fn deregister_host(&self, id: &str) -> Result<Deregistration> {
        let path = format!("/api/v1/hosts/{id}");
        let response = self
            .call(reqwest::Method::DELETE, Api::Web, &path, None)
            .await?;
        match response.status() {
            reqwest::StatusCode::NOT_FOUND => Ok(Deregistration::Gone),
            reqwest::StatusCode::UNPROCESSABLE_ENTITY => Ok(Deregistration::Alive),
            _ => {
                checked(response, &format!("DELETE {path}")).await?;
                Ok(Deregistration::Removed)
            }
        }
    }

    /// `GET /api/v1/hosts`
    pub async fn hosts(&self) -> Result<Vec<Value>> {
        list(self.get("/api/v1/hosts").await?)
    }

    /// `GET /api/v2/clusters`
    pub async fn clusters(&self) -> Result<Vec<Value>> {
        list(self.get("/api/v2/clusters").await?)
    }

    /// `GET /api/v1/databases`
    pub async fn databases(&self) -> Result<Vec<Value>> {
        list(self.get("/api/v1/databases").await?)
    }

    /// `GET /api/v1/sap_systems`
    pub async fn sap_systems(&self) -> Result<Vec<Value>> {
        list(self.get("/api/v1/sap_systems").await?)
    }
}

/// The answer to a host deregistration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deregistration {
    /// 204: web removed the host.
    Removed,
    /// 404: web does not know the host, or it is gone already.
    Gone,
    /// 422: the heartbeat of the host is too recent.
    Alive,
}

/// What an operation runs on, with the web IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationTarget {
    Cluster(String),
    Host(String),
    /// One host of a cluster.
    ClusterHost {
        cluster: String,
        host: String,
    },
    SapSystem(String),
    /// One instance of a SAP system on a host.
    SapInstance {
        sap_system: String,
        host: String,
        instance_number: String,
    },
    Database(String),
}

impl OperationTarget {
    /// The path below `/api/v1` that the operations of the target hang from.
    fn path(&self) -> String {
        match self {
            OperationTarget::Cluster(id) => format!("clusters/{id}"),
            OperationTarget::Host(id) => format!("hosts/{id}"),
            OperationTarget::ClusterHost { cluster, host } => {
                format!("clusters/{cluster}/hosts/{host}")
            }
            OperationTarget::SapSystem(id) => format!("sap_systems/{id}"),
            OperationTarget::SapInstance {
                sap_system,
                host,
                instance_number,
            } => format!("sap_systems/{sap_system}/hosts/{host}/instances/{instance_number}"),
            OperationTarget::Database(id) => format!("databases/{id}"),
        }
    }
}

impl Trento {
    /// Selects the checks of a cluster: `POST /api/v1/clusters/:cluster_id/checks` with
    /// `{"checks": [...]}` (web 3.2.0 `ClusterController.select_checks`, answers 202).
    pub async fn select_checks(&self, cluster_id: &str, checks: &[String]) -> Result<()> {
        self.post(
            &format!("/api/v1/clusters/{cluster_id}/checks"),
            &json!({ "checks": checks }),
        )
        .await?;
        Ok(())
    }

    /// Starts the selected checks: `POST /api/v1/clusters/:cluster_id/checks/request_execution`
    /// (web 3.2.0 `ClusterController.request_checks_execution`, answers 202).
    pub async fn request_checks_execution(&self, cluster_id: &str) -> Result<()> {
        self.post(
            &format!("/api/v1/clusters/{cluster_id}/checks/request_execution"),
            &json!({}),
        )
        .await?;
        Ok(())
    }

    /// The last execution of a group, from wanda:
    /// `GET /api/v2/checks/groups/:id/executions/last` (wanda 2.2.0 `V2.ExecutionController.last`).
    /// `None` when the group never ran (404).
    pub async fn last_execution(&self, group_id: &str) -> Result<Option<Value>> {
        self.get_opt(
            Api::Wanda,
            &format!("/api/v2/checks/groups/{group_id}/executions/last"),
        )
        .await
    }

    /// Requests an operation and returns its `operation_id`:
    /// `POST /api/v1/clusters/:id/operations/<operation>`,
    /// `POST /api/v1/hosts/:id/operations/<operation>`,
    /// `POST /api/v1/clusters/:id/hosts/:host_id/operations/<operation>`,
    /// `POST /api/v1/sap_systems/:id/operations/<operation>`,
    /// `POST /api/v1/sap_systems/:id/hosts/:host_id/instances/:instance_number/operations/<operation>`
    /// or `POST /api/v1/databases/:id/operations/<operation>` (web 3.2.0 router, one route per
    /// value of the `*Operations` enums; the body holds the parameters, the answer is 202).
    pub async fn request_operation(
        &self,
        target: &OperationTarget,
        operation: &str,
        params: &Value,
    ) -> Result<String> {
        let answer = self
            .post(
                &format!("/api/v1/{}/operations/{operation}", target.path()),
                params,
            )
            .await?;
        answer
            .get("operation_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .with_context(|| format!("the answer to {operation} has no operation_id: {answer}"))
    }

    /// An operation execution from wanda: `GET /api/v1/operations/executions/:id`
    /// (wanda 2.2.0 `V1.OperationController.show`). `None` on 404.
    pub async fn operation(&self, operation_id: &str) -> Result<Option<Value>> {
        self.get_opt(
            Api::Wanda,
            &format!("/api/v1/operations/executions/{operation_id}"),
        )
        .await
    }
}

/// Adds the CA certificates of a PEM file to the roots of the client.
#[cfg(feature = "tls")]
fn trust(builder: reqwest::ClientBuilder, file: &Path) -> Result<reqwest::ClientBuilder> {
    let pem = std::fs::read(file).with_context(|| format!("reading the CA {}", file.display()))?;
    let certs = reqwest::Certificate::from_pem_bundle(&pem)
        .ok()
        .filter(|certs| !certs.is_empty())
        .with_context(|| format!("{} holds no PEM certificate", file.display()))?;
    Ok(builder.tls_certs_merge(certs))
}

#[cfg(not(feature = "tls"))]
fn trust(_: reqwest::ClientBuilder, file: &Path) -> Result<reqwest::ClientBuilder> {
    anyhow::bail!(
        "the CA {} needs HTTPS, and this barbecue is built without the tls feature",
        file.display()
    )
}

#[derive(Clone, Copy)]
enum Api {
    Web,
    Wanda,
}

fn list(value: Value) -> Result<Vec<Value>> {
    match value {
        Value::Array(items) => Ok(items),
        other => anyhow::bail!("expected a list, got {}", other),
    }
}
