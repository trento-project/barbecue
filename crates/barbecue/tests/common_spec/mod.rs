// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A mock controller and a mock Trento (web and wanda) on one axum server, and a helper
//! that runs spec texts against it.

#![allow(dead_code)]

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use barbecue::spec::model::Spec;
use barbecue::spec::report::Report;
use barbecue::spec::run::{Options, Runner};
use barbecue::stack::ControllerClient;
use barbecue::trento::Trento;
use barbecue_core::api::{CallKind, CallRecord, HostInfo, StateView};
use barbecue_core::identity::{agent_id, authkey, machine_id, web_cluster_id};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "mock-access-token";

#[derive(Default)]
struct Inner {
    resets: Vec<Value>,
    /// Answer every reset with the 400 of a scenario folder the controller cannot find.
    reset_unknown_scenario: bool,
    /// (salt, cluster health) of every spec the server knows, stale ones included.
    known: Vec<(String, String)>,
    register: bool,
    acts: Vec<String>,
    cluster_polls: u32,
    /// The first N cluster reads answer with this health.
    health_before: Option<(u32, String)>,
    last_execution: Option<Value>,
    /// Becomes the last execution when the runner requests a checks execution.
    execution_after_start: Option<Value>,
    /// Calls an agent makes once the runner applies an action.
    pending_act_calls: Vec<CallRecord>,
    fail_clusters: bool,
    operation_result: String,
    web_posts: Vec<(String, Value)>,
    calls: Vec<CallRecord>,
    /// Calls an agent "makes" once the runner first asks for the hosts after a reset.
    pending_calls: Vec<CallRecord>,
    operations: HashMap<String, String>,
    /// Replaces the synced generation of a host. The default is far ahead of any generation.
    synced: HashMap<String, Option<u64>>,
    /// Answers 500 to a select of an empty check list.
    fail_deselect: bool,
    /// The check selection web reports per cluster id in `GET /api/v2/clusters`.
    selected: HashMap<String, Vec<String>>,
    /// A selection that web stored but does not report yet: (cluster id, checks, cluster
    /// reads left before it shows). Web 3.2.0 projects the selection after it answers.
    pending_selection: Option<(String, Vec<String>, u32)>,
    /// How many cluster reads after a select still show the old selection.
    selection_lag: u32,
    /// `request_execution` answers 422 "No checks were selected" this many times first.
    start_rejections: u32,
    /// `request_execution` answers 422 with this message this many times first.
    start_other_422: Option<(u32, String)>,
    /// Like web 3.2.0: `request_execution` answers 422 "No checks were selected" while the
    /// cluster reports no selection.
    start_needs_selection: bool,
    /// The agent of node02 starts paused (`agent.running: false` in the model after a reset),
    /// so web never sees node02.
    paused_node02: bool,
    /// The host IDs that `DELETE /api/v1/hosts/<id>` deregistered: web lists them no more.
    deregistered: Vec<String>,
    /// The reset answers for an imported scenario (`imported` in the state).
    imported: bool,
    /// The hosts of the salts before the last reset have a critical heartbeat: their agents
    /// took the new identities.
    stale_critical: bool,
    /// The reset model lists `clusters` with their nodes, and web hosts report `cluster_id`.
    clusters_in_model: bool,
    /// A host that web lists without `cluster_id` for this many more host reads: web has not
    /// handled its cluster payload yet.
    member_lag: Option<(String, u32)>,
    /// Checks executions requested while a node was not a member yet.
    starts_before_members: u32,
    /// Cluster operations answered 404, like web 3.2.0 OperationsPolicyPlug while the
    /// cluster does not hold the host yet.
    operation_404s: u32,
    /// Cluster operations still to answer 404 although every node is a member.
    operation_404s_left: u32,
    /// The cluster is an `ascs_ers` cluster, and web lists the SAP system of its nodes (with
    /// ENSA version `ensa2`) only after this many reads of `/api/v1/sap_systems`.
    app_instance_lag: Option<u32>,
    /// Checks executions requested while web still did not list the SAP system.
    starts_before_app_instances: u32,
}

#[derive(Clone)]
pub struct Mock {
    pub url: String,
    inner: Arc<Mutex<Inner>>,
}

type Shared = State<Arc<Mutex<Inner>>>;

fn hosts_of(salt: &str) -> Vec<HostInfo> {
    ["node01", "node02"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let id = machine_id(salt, name);
            HostInfo {
                name: (*name).to_string(),
                ip: format!("10.0.0.{}", i + 1),
                agent_id: agent_id(&id),
                machine_id: id,
                sap_instances: vec!["00".into()],
                synced_generation: Some(1000),
                agent: Default::default(),
            }
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Mock {
    pub async fn start() -> Mock {
        let inner = Arc::new(Mutex::new(Inner {
            register: true,
            operation_result: "updated".into(),
            ..Inner::default()
        }));
        let app = Router::new()
            .route("/api/session", post(session))
            .route("/api/v1/hosts", get(web_hosts))
            .route("/api/v1/hosts/{id}", axum::routing::delete(web_deregister))
            .route("/api/v2/clusters", get(web_clusters))
            .route("/api/v1/databases", get(web_databases))
            .route("/api/v1/sap_systems", get(web_sap_systems))
            .route(
                "/api/v1/sap_systems/{id}/operations/{op}",
                post(web_operation),
            )
            .route(
                "/api/v1/sap_systems/{id}/hosts/{host}/instances/{nr}/operations/{op}",
                post(web_operation),
            )
            .route(
                "/api/v1/databases/{id}/operations/{op}",
                post(web_operation),
            )
            .route("/api/v1/clusters/{id}/checks", post(web_post))
            .route(
                "/api/v1/clusters/{id}/checks/request_execution",
                post(web_post),
            )
            .route("/api/v1/clusters/{id}/operations/{op}", post(web_operation))
            .route("/api/v1/hosts/{id}/operations/{op}", post(web_operation))
            .route(
                "/api/v1/clusters/{id}/hosts/{host}/operations/{op}",
                post(web_operation),
            )
            .route(
                "/api/v2/checks/groups/{id}/executions/last",
                get(last_execution),
            )
            .route("/api/v1/operations/executions/{id}", get(operation))
            .route("/v1/reset", post(reset))
            .route("/v1/hosts", get(controller_hosts))
            .route("/v1/actions/{name}", post(act))
            .route("/v1/patches", post(patches))
            .route("/v1/calls", get(calls))
            .with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Mock { url, inner }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.inner.lock().unwrap())
    }

    pub fn reject_resets_as_unknown_scenario(&self) {
        self.with(|i| i.reset_unknown_scenario = true);
    }

    pub fn set_register(&self, on: bool) {
        self.with(|i| i.register = on);
    }
    pub fn pause_node02(&self) {
        self.with(|i| i.paused_node02 = true);
    }
    pub fn deregistered(&self) -> Vec<String> {
        self.with(|i| i.deregistered.clone())
    }
    /// The scenario is imported, and the hosts of earlier salts turn critical.
    pub fn imported_with_stale_critical(&self, stale_critical: bool) {
        self.with(|i| {
            i.imported = true;
            i.stale_critical = stale_critical;
        });
    }
    pub fn add_stale(&self, salt: &str, health: &str) {
        self.with(|i| i.known.push((salt.into(), health.into())));
    }
    pub fn cluster_health_after(&self, reads: u32, before: &str) {
        self.with(|i| i.health_before = Some((reads, before.into())));
    }
    pub fn cluster_polls(&self) -> u32 {
        self.with(|i| i.cluster_polls)
    }
    pub fn acts(&self) -> Vec<String> {
        self.with(|i| i.acts.clone())
    }
    pub fn resets(&self) -> Vec<Value> {
        self.with(|i| i.resets.clone())
    }
    pub fn set_last_execution(&self, value: Value) {
        self.with(|i| i.last_execution = Some(value));
    }
    pub fn set_execution_after_start(&self, value: Value) {
        self.with(|i| i.execution_after_start = Some(value));
    }
    pub fn fail_clusters(&self, on: bool) {
        self.with(|i| i.fail_clusters = on);
    }
    pub fn add_call_on_act(&self, host: &str, summary: &str) {
        self.with(|i| {
            i.pending_act_calls.push(CallRecord {
                seq: 0,
                at: String::new(),
                host: host.into(),
                kind: CallKind::Exec,
                summary: summary.into(),
                rule: Some("rule".into()),
                exit_code: None,
            });
        });
    }
    pub fn fail_deselect(&self, on: bool) {
        self.with(|i| i.fail_deselect = on);
    }
    pub fn set_synced(&self, host: &str, generation: Option<u64>) {
        self.with(|i| i.synced.insert(host.into(), generation));
    }
    pub fn set_operation_result(&self, result: &str) {
        self.with(|i| i.operation_result = result.into());
    }
    /// Cluster reads after a select that still show the old selection (`u32::MAX`: never).
    pub fn set_selection_lag(&self, reads: u32) {
        self.with(|i| i.selection_lag = reads);
    }
    pub fn start_needs_selection(&self, on: bool) {
        self.with(|i| i.start_needs_selection = on);
    }
    pub fn reject_starts(&self, times: u32) {
        self.with(|i| i.start_rejections = times);
    }
    pub fn reject_starts_with(&self, times: u32, detail: &str) {
        self.with(|i| i.start_other_422 = Some((times, detail.into())));
    }
    /// Web lists `host` without `cluster_id` for the next `reads` host reads. The reset model
    /// then lists the cluster with its nodes.
    pub fn set_membership_lag(&self, host: &str, reads: u32) {
        self.with(|i| {
            i.clusters_in_model = true;
            i.member_lag = Some((host.to_string(), reads));
        })
    }
    /// The cluster is of type `ascs_ers`, and web omits its SAP system from the next `reads`
    /// reads of `/api/v1/sap_systems`. Like wanda 2.2.0, `request_execution` stores no
    /// execution while the SAP system is missing (the ENSA version is `unknown`).
    pub fn set_app_instance_lag(&self, reads: u32) {
        self.with(|i| i.app_instance_lag = Some(reads))
    }
    /// The `request_execution` posts made while web did not list the SAP system yet.
    pub fn starts_before_app_instances(&self) -> u32 {
        self.with(|i| i.starts_before_app_instances)
    }
    /// The `request_execution` posts made while a node was not a member of the cluster yet.
    pub fn starts_before_members(&self) -> u32 {
        self.with(|i| i.starts_before_members)
    }
    /// The next `times` cluster operations answer 404 Not Found.
    pub fn reject_cluster_operations(&self, times: u32) {
        self.with(|i| i.operation_404s_left = times)
    }
    /// The cluster operations that answered 404.
    pub fn operation_404s(&self) -> u32 {
        self.with(|i| i.operation_404s)
    }
    /// The `request_execution` posts the runner made.
    pub fn starts(&self) -> usize {
        self.with(|i| {
            i.web_posts
                .iter()
                .filter(|(path, _)| path.ends_with("/request_execution"))
                .count()
        })
    }
    pub fn web_posts(&self) -> Vec<(String, Value)> {
        self.with(|i| i.web_posts.clone())
    }
    pub fn add_call(&self, host: &str, summary: &str, rule: Option<&str>) {
        self.add_call_of_kind(host, CallKind::Exec, summary, rule);
    }
    /// A SOAP call, summarized as the controller does: `<instance> <operation>`.
    pub fn add_soap_call(&self, host: &str, summary: &str, rule: Option<&str>) {
        self.add_call_of_kind(host, CallKind::Soap, summary, rule);
    }
    fn add_call_of_kind(&self, host: &str, kind: CallKind, summary: &str, rule: Option<&str>) {
        self.with(|i| {
            i.pending_calls.push(CallRecord {
                seq: 0,
                at: String::new(),
                host: host.into(),
                kind,
                summary: summary.into(),
                rule: rule.map(str::to_string),
                exit_code: None,
            });
        });
    }
}

pub async fn run_specs(mock: &Mock, texts: &[&str]) -> Report {
    run_specs_with(mock, texts, false, None).await
}

pub async fn run_specs_with(
    mock: &Mock,
    texts: &[&str],
    fail_fast: bool,
    filter: Option<&str>,
) -> Report {
    run_specs_full(mock, texts, fail_fast, filter, Duration::from_secs(1)).await
}

/// Like `run_specs`, with a short wait for the hosts to sync files after `act` and `patch`.
pub async fn run_specs_sync_timeout(mock: &Mock, texts: &[&str], sync_timeout: Duration) -> Report {
    run_specs_full(mock, texts, false, None, sync_timeout).await
}

async fn run_specs_full(
    mock: &Mock,
    texts: &[&str],
    fail_fast: bool,
    filter: Option<&str>,
    sync_timeout: Duration,
) -> Report {
    let controller = ControllerClient::new(&mock.url, Some("controller-token".into())).unwrap();
    let mut trento = Trento::new(&mock.url).unwrap().with_wanda(&mock.url);
    trento.login("admin", "secret").await.unwrap();
    let specs: Vec<(String, Spec)> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| (format!("spec{i}.yaml"), Spec::parse(t).unwrap()))
        .collect();
    let options = Options {
        setup_timeout: Duration::from_secs(1),
        setup_every: Duration::from_millis(20),
        sync_timeout,
        sync_every: Duration::from_millis(10),
        checks_timeout: Duration::from_millis(300),
        checks_every: Duration::from_millis(10),
        ensa_timeout: Duration::from_millis(300),
        fail_fast,
        filter: filter.map(str::to_string),
        progress: false,
    };
    Runner::new(&controller, &trento, options).run(specs).await
}

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {TOKEN}"))
}

fn unauthorized() -> Response {
    StatusCode::UNAUTHORIZED.into_response()
}

async fn session(Json(body): Json<Value>) -> Response {
    if body["username"] == "admin" && body["password"] == "secret" {
        Json(json!({ "access_token": TOKEN })).into_response()
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

/// Every salt the server knows: the stale ones and the ones registered by a reset.
fn known(i: &Inner) -> Vec<(String, String)> {
    i.known.clone()
}

async fn web_hosts(State(i): Shared, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let mut i = i.lock().unwrap();
    for mut call in std::mem::take(&mut i.pending_calls) {
        call.seq = i.calls.len() as u64 + 1;
        i.calls.push(call);
    }
    let paused = i.paused_node02;
    let deregistered = i.deregistered.clone();
    let latest = i
        .resets
        .last()
        .and_then(|r| r["salt"].as_str())
        .map(str::to_string);
    let stale_critical = i.stale_critical;
    let lagging = match i.member_lag.as_mut() {
        Some((host, left)) if *left > 0 => {
            *left -= 1;
            Some(host.clone())
        }
        _ => None,
    };
    let hosts: Vec<Value> = known(&i)
        .iter()
        .flat_map(|(salt, health)| {
            let cluster = web_cluster_id(&authkey(salt, "hana_cluster"));
            let lagging = lagging.clone();
            let deregistered = deregistered.clone();
            let stale = stale_critical && latest.as_deref() != Some(salt.as_str());
            hosts_of(salt)
                .into_iter()
                .filter(move |h| !(paused && h.name == "node02"))
                .filter(move |h| !deregistered.contains(&h.agent_id))
                .map(move |h| {
                let member = lagging.as_deref() != Some(h.name.as_str());
                json!({
                    "id": h.agent_id,
                    "hostname": h.name,
                    "cluster_id": if member { json!(cluster) } else { Value::Null },
                    "heartbeat": if stale || (health == "critical" && salt.starts_with("earlier")) { "critical" } else { "passing" },
                    "health": "passing",
                    "agent_version": "3.2.0",
                })
            })
        })
        .collect();
    Json(hosts).into_response()
}

async fn web_deregister(State(i): Shared, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    i.lock().unwrap().deregistered.push(id);
    axum::http::StatusCode::NO_CONTENT.into_response()
}

async fn web_clusters(State(i): Shared, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let mut i = i.lock().unwrap();
    if i.fail_clusters {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    i.cluster_polls += 1;
    let polls = i.cluster_polls;
    if let Some((id, checks, left)) = i.pending_selection.take() {
        if left == 0 {
            i.selected.insert(id, checks);
        } else {
            i.pending_selection = Some((id, checks, left - 1));
        }
    }
    let early = i
        .health_before
        .clone()
        .filter(|(reads, _)| polls <= *reads)
        .map(|(_, health)| health);
    let clusters: Vec<Value> = known(&i)
        .iter()
        .map(|(salt, health)| {
            let id = web_cluster_id(&authkey(salt, "hana_cluster"));
            let mut cluster = json!({
                "selected_checks": i.selected.get(&id).cloned().unwrap_or_default(),
                "id": id,
                "name": "hana_cluster",
                "health": early.clone().unwrap_or_else(|| health.clone()),
                "details": {
                    "sr_health_state": "4",
                    "nodes": [{ "name": "node01" }, { "name": "node02" }],
                },
            });
            if i.app_instance_lag.is_some() {
                cluster["type"] = json!("ascs_ers");
                cluster["additional_sids"] = json!(["HA1"]);
                cluster["sap_instances"] = json!([{ "instance_number": "00" }]);
            }
            cluster
        })
        .collect();
    Json(clusters).into_response()
}

async fn web_databases(State(i): Shared, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let i = i.lock().unwrap();
    let dbs: Vec<Value> = known(&i)
        .iter()
        .map(|(salt, health)| {
            json!({
                "id": format!("db-{salt}"),
                "sid": "PRD",
                "health": if health == "critical" { "critical" } else { "passing" },
                "database_instances": hosts_of(salt)
                    .iter()
                    .map(|h| json!({ "host_id": h.agent_id, "instance_number": "00" }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    Json(dbs).into_response()
}

/// One SAP system HA1 per known salt, with an instance 00 on each host of the spec.
async fn web_sap_systems(State(i): Shared, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let mut i = i.lock().unwrap();
    let with_ensa = match i.app_instance_lag.as_mut() {
        Some(left) if *left > 0 => {
            *left -= 1;
            return Json(Vec::<Value>::new()).into_response();
        }
        Some(_) => true,
        None => false,
    };
    let systems: Vec<Value> = known(&i)
        .iter()
        .map(|(salt, _)| {
            json!({
                "id": format!("sys-{salt}"),
                "sid": "HA1",
                "health": "passing",
                "ensa_version": with_ensa.then_some("ensa2"),
                "application_instances": hosts_of(salt)
                    .iter()
                    .map(|h| json!({ "host_id": h.agent_id, "sid": "HA1", "instance_number": "00", "status": "green" }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    Json(systems).into_response()
}

async fn web_post(
    State(i): Shared,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    body: Option<Json<Value>>,
) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let mut i = i.lock().unwrap();
    let body = body.map_or(json!({}), |b| b.0);
    i.web_posts.push((uri.path().to_string(), body.clone()));
    if i.fail_deselect && body["checks"].as_array().is_some_and(Vec::is_empty) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let path = uri.path().to_string();
    if path.ends_with("/request_execution") {
        let id = path
            .trim_start_matches("/api/v1/clusters/")
            .trim_end_matches("/checks/request_execution");
        let unselected = i.selected.get(id).is_none_or(Vec::is_empty);
        let rejected = if i.start_needs_selection && unselected {
            Some("No checks were selected for the target.".to_string())
        } else if i.start_rejections > 0 {
            i.start_rejections -= 1;
            Some("No checks were selected for the target.".to_string())
        } else if let Some((times, detail)) = i.start_other_422.as_mut()
            && *times > 0
        {
            *times -= 1;
            Some(detail.clone())
        } else {
            None
        };
        if let Some(detail) = rejected {
            let body = json!({"errors": [{"title": "Unprocessable Entity", "detail": detail}]});
            return (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response();
        }
        if i.member_lag.as_ref().is_some_and(|(_, left)| *left > 0) {
            i.starts_before_members += 1;
        }
        if i.app_instance_lag.is_some_and(|left| left > 0) {
            i.starts_before_app_instances += 1;
        } else if let Some(next) = i.execution_after_start.take() {
            i.last_execution = Some(next);
        }
    } else if let Some(checks) = body["checks"].as_array() {
        let id = path
            .trim_start_matches("/api/v1/clusters/")
            .trim_end_matches("/checks")
            .to_string();
        let checks: Vec<String> = checks
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if i.selection_lag == 0 {
            i.selected.insert(id, checks);
        } else {
            let lag = i.selection_lag;
            i.pending_selection = Some((id, checks, lag));
        }
    }
    (StatusCode::ACCEPTED, Json(json!({}))).into_response()
}

async fn web_operation(
    State(i): Shared,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    body: Option<Json<Value>>,
) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let mut i = i.lock().unwrap();
    i.web_posts
        .push((uri.path().to_string(), body.map_or(json!({}), |b| b.0)));
    // Web 3.2.0 OperationsPolicyPlug: a cluster that does not hold the host is not found.
    if uri.path().starts_with("/api/v1/clusters/") {
        let lagging = i.member_lag.as_ref().is_some_and(|(_, left)| *left > 0);
        let rejected = i.operation_404s_left > 0;
        if lagging || rejected {
            if rejected {
                i.operation_404s_left -= 1;
            }
            i.operation_404s += 1;
            let body = json!({"errors": [{"title": "Not Found", "detail": "The requested resource cannot be found."}]});
            return (StatusCode::NOT_FOUND, Json(body)).into_response();
        }
    }
    let id = format!("operation-{}", i.web_posts.len());
    let result = i.operation_result.clone();
    i.operations.insert(id.clone(), result);
    (StatusCode::ACCEPTED, Json(json!({ "operation_id": id }))).into_response()
}

async fn last_execution(State(i): Shared, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    match i.lock().unwrap().last_execution.clone() {
        Some(execution) => Json(execution).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn operation(State(i): Shared, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let i = i.lock().unwrap();
    // The result is read when the test asks, so a test can change it after the request.
    match i.operations.get(&id) {
        Some(_) => Json(json!({
            "operation_id": id,
            "status": "completed",
            "result": i.operation_result,
        }))
        .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn reset(State(i): Shared, Json(body): Json<Value>) -> Response {
    let salt = body["salt"].as_str().unwrap().to_string();
    let mut i = i.lock().unwrap();
    if i.reset_unknown_scenario {
        let scenario = body["scenario"].as_str().unwrap_or_default();
        return (
            StatusCode::BAD_REQUEST,
            Json(json!(format!(
                "scenario {scenario}: No such file or directory (os error 2)"
            ))),
        )
            .into_response();
    }
    i.resets.push(body.clone());
    if i.register && !i.known.iter().any(|(s, _)| *s == salt) {
        i.known.push((salt.clone(), "passing".into()));
    }
    let node02 = if i.paused_node02 {
        json!({ "name": "node02", "agent": { "running": false } })
    } else {
        json!({ "name": "node02" })
    };
    let mut model = json!({
        "hosts": [{ "name": "node01" }, node02],
        "cluster": {
            "name": "hana_cluster",
            "authkey_hex": hex(&authkey(&salt, "hana_cluster")),
        },
    });
    if i.clusters_in_model {
        model["clusters"] = json!([{
            "name": "hana_cluster",
            "nodes": ["node01", "node02"],
            "authkey_hex": hex(&authkey(&salt, "hana_cluster")),
        }]);
    }
    Json(StateView {
        scenario: "hana-scale-up".into(),
        salt: salt.clone(),
        generation: i.resets.len() as u64,
        model,
        pending: Vec::new(),
        effect_failures: Vec::new(),
        imported: i.imported,
    })
    .into_response()
}

async fn controller_hosts(State(i): Shared) -> Json<Vec<HostInfo>> {
    let i = i.lock().unwrap();
    let salt = i.resets.last().map_or("none".to_string(), |r| {
        r["salt"].as_str().unwrap().to_string()
    });
    let mut hosts = hosts_of(&salt);
    for host in &mut hosts {
        if let Some(generation) = i.synced.get(&host.name) {
            host.synced_generation = *generation;
        }
    }
    Json(hosts)
}

async fn act(State(i): Shared, Path(name): Path<String>) -> Json<StateView> {
    let mut i = i.lock().unwrap();
    i.acts.push(name);
    for mut call in std::mem::take(&mut i.pending_act_calls) {
        call.seq = i.calls.len() as u64 + 1;
        i.calls.push(call);
    }
    Json(StateView {
        scenario: "hana-scale-up".into(),
        salt: String::new(),
        generation: 9,
        model: json!({}),
        pending: Vec::new(),
        effect_failures: Vec::new(),
        imported: false,
    })
}

async fn patches(State(i): Shared, Json(_): Json<Value>) -> Json<StateView> {
    let _ = i;
    Json(StateView {
        scenario: "hana-scale-up".into(),
        salt: String::new(),
        generation: 9,
        model: json!({}),
        pending: Vec::new(),
        effect_failures: Vec::new(),
        imported: false,
    })
}

async fn calls(
    State(i): Shared,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Vec<CallRecord>> {
    let i = i.lock().unwrap();
    let after: u64 = query.get("after").and_then(|a| a.parse().ok()).unwrap_or(0);
    Json(
        i.calls
            .iter()
            .filter(|c| c.seq > after)
            .filter(|c| query.get("host").is_none_or(|h| &c.host == h))
            .filter(|c| {
                query
                    .get("unmatched")
                    .is_none_or(|u| u != "true" || c.rule.is_none())
            })
            .cloned()
            .collect(),
    )
}
