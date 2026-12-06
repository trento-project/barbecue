// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The HTTP API. Handlers only translate; the logic lives in `state`.

use super::soap;
use super::state::{
    ApiError, CallFilter, CollectRequest, Controller, MetadataOutcome, MetadataRequest,
    ResetRequest, SoapOutcome, constant_time_eq,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, RawQuery, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post, put};
use axum::{Json, Router};
use barbecue_core::api::{
    AgentSettings, CallRecord, CollectedPayload, ExecRequest, ExecResponse, GENERATION_HEADER,
    HostFiles, HostInfo, HostNetwork, StateView,
};
use barbecue_core::model::Patch;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

type Shared = State<Arc<Controller>>;
type ApiResult<T> = Result<T, ApiError>;

/// The header with the API key that agent v3.2.0 sends to web.
const API_KEY_HEADER: &str = "x-trento-apikey";
/// A cluster payload of a large CIB can pass the 2 MB default of axum.
const COLLECT_BODY_LIMIT: usize = 16 * 1024 * 1024;

pub fn router(controller: Arc<Controller>, token: Option<String>) -> Router {
    // The endpoints of web that the agent calls. The agent sends the API key of its
    // settings, not the controller token, so they sit outside the token check.
    let agent = Router::new()
        .route(
            "/api/v1/collect",
            post(collect).layer(DefaultBodyLimit::max(COLLECT_BODY_LIMIT)),
        )
        .route("/api/v1/hosts/{agent_id}/heartbeat", post(heartbeat))
        .with_state(controller.clone());
    let api = Router::new()
        .route("/v1/state", get(state))
        .route("/v1/actions/{name}", post(action))
        .route("/v1/patches", post(patches))
        .route("/v1/reset", post(reset))
        .route("/v1/hosts", get(hosts))
        .route("/v1/hosts/{host}", get(host))
        .route("/v1/hosts/{host}/files", get(files))
        .route("/v1/hosts/{host}/exec", post(exec))
        .route("/v1/hosts/{host}/soap/{instance}", post(soap_call))
        .route("/v1/hosts/{host}/agent-config", get(agent_config))
        .route("/v1/hosts/{host}/network", get(network))
        .route("/v1/hosts/{host}/metadata/{*path}", any(metadata))
        .route("/v1/agent-settings", put(agent_settings))
        .route("/v1/calls", get(calls))
        .route("/v1/collected", get(collected))
        .route("/v1/collected/{host}/{discovery_type}", get(collected_one))
        .with_state(controller);
    let api = match token {
        Some(token) => api.layer(middleware::from_fn_with_state(
            Arc::new(token),
            require_token,
        )),
        None => api,
    };
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .merge(agent)
        .merge(api)
}

async fn require_token(State(token): State<Arc<String>>, request: Request, next: Next) -> Response {
    let given = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if given.is_some_and(|g| constant_time_eq(g.as_bytes(), token.as_bytes())) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({ "error": "a valid bearer token is required" })),
        )
            .into_response()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, body) = match self {
            ApiError::NotFound(error) => (StatusCode::NOT_FOUND, json!({ "error": error })),
            ApiError::BadRequest(error) => (StatusCode::BAD_REQUEST, json!({ "error": error })),
            ApiError::Unavailable(error) => {
                (StatusCode::SERVICE_UNAVAILABLE, json!({ "error": error }))
            }
            ApiError::Template { template, error } => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": error, "template": template }),
            ),
            ApiError::Internal(error) => {
                (StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": error }))
            }
        };
        (status, Json(body)).into_response()
    }
}

async fn state(State(c): Shared) -> Json<StateView> {
    Json(c.state().await)
}

async fn action(State(c): Shared, Path(name): Path<String>) -> ApiResult<Json<StateView>> {
    Ok(Json(c.action(&name).await?))
}

async fn patches(State(c): Shared, Json(patches): Json<Vec<Patch>>) -> ApiResult<Json<StateView>> {
    Ok(Json(c.patches(&patches).await?))
}

async fn reset(State(c): Shared, body: Bytes) -> ApiResult<Json<StateView>> {
    let request: ResetRequest = if body.iter().all(u8::is_ascii_whitespace) {
        ResetRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::BadRequest(e.to_string()))?
    };
    Ok(Json(c.reset(request).await?))
}

async fn hosts(State(c): Shared) -> Json<Vec<HostInfo>> {
    Json(c.hosts().await)
}

async fn host(State(c): Shared, Path(host): Path<String>) -> ApiResult<Json<HostInfo>> {
    Ok(Json(c.host(&host).await?))
}

#[derive(Deserialize)]
struct FilesQuery {
    after: Option<u64>,
}

async fn files(
    State(c): Shared,
    Path(host): Path<String>,
    Query(query): Query<FilesQuery>,
) -> ApiResult<Json<HostFiles>> {
    Ok(Json(c.files(&host, query.after.unwrap_or(0)).await?))
}

async fn exec(
    State(c): Shared,
    Path(host): Path<String>,
    Json(request): Json<ExecRequest>,
) -> ApiResult<Json<ExecResponse>> {
    Ok(Json(c.exec(&host, request).await?))
}

async fn soap_call(
    State(c): Shared,
    Path((host, instance)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Response> {
    let xml = String::from_utf8_lossy(&body);
    let xml_type = [(header::CONTENT_TYPE, "text/xml; charset=utf-8")];
    let outcome = match c.soap(&host, &instance, &xml).await {
        // A body that is not a SOAP request gets the fault, as from SAPControl.
        Err(ApiError::BadRequest(error)) => {
            return Ok((
                StatusCode::INTERNAL_SERVER_ERROR,
                xml_type,
                soap::fault(&format!("barbecue: cannot read the SOAP request: {error}")),
            )
                .into_response());
        }
        outcome => outcome?,
    };
    // The generation after the call's effects: fakehost writes the files of that generation
    // before it hands the answer to the agent.
    let generation = [(GENERATION_HEADER, c.generation().await.to_string())];
    Ok(match outcome {
        SoapOutcome::Response(envelope) => (xml_type, generation, envelope).into_response(),
        SoapOutcome::NoRule(operation) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            xml_type,
            generation,
            soap::fault(&format!("barbecue: no rule for SOAP operation {operation}")),
        )
            .into_response(),
        SoapOutcome::Fault(text) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            xml_type,
            soap::fault(&text),
        )
            .into_response(),
    })
}

async fn agent_config(State(c): Shared, Path(host): Path<String>) -> ApiResult<Response> {
    let yaml = c.agent_config(&host).await?;
    Ok(([(header::CONTENT_TYPE, "text/yaml; charset=utf-8")], yaml).into_response())
}

async fn agent_settings(State(c): Shared, Json(settings): Json<AgentSettings>) -> StatusCode {
    c.set_agent_settings(settings).await;
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct CallsQuery {
    after: Option<u64>,
    host: Option<String>,
    kind: Option<String>,
    unmatched: Option<bool>,
}

async fn calls(State(c): Shared, Query(query): Query<CallsQuery>) -> Json<Vec<CallRecord>> {
    Json(
        c.calls(&CallFilter {
            after: query.after,
            host: query.host,
            kind: query.kind,
            unmatched: query.unmatched,
        })
        .await,
    )
}

fn api_key(headers: &HeaderMap) -> Option<&str> {
    headers.get(API_KEY_HEADER).and_then(|v| v.to_str().ok())
}

fn wrong_api_key() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "the API key of the agent settings is required" })),
    )
        .into_response()
}

/// `POST /api/v1/collect`: web answers 202, and the agent expects exactly that. The key is
/// checked before the body is read, so a caller without it learns nothing from the parser.
async fn collect(State(c): Shared, headers: HeaderMap, body: Bytes) -> Response {
    if !c.api_key_matches(api_key(&headers)).await {
        return wrong_api_key();
    }
    let request: CollectRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("not a discovery payload: {e}") })),
            )
                .into_response();
        }
    };
    c.collect(request).await;
    StatusCode::ACCEPTED.into_response()
}

/// `POST /api/v1/hosts/{agent_id}/heartbeat`: web answers 204, and the agent expects it.
async fn heartbeat(State(c): Shared, headers: HeaderMap) -> Response {
    if !c.api_key_matches(api_key(&headers)).await {
        return wrong_api_key();
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn collected(State(c): Shared) -> Json<Vec<CollectedPayload>> {
    Json(c.collected().await)
}

async fn collected_one(
    State(c): Shared,
    Path((host, discovery_type)): Path<(String, String)>,
) -> ApiResult<Json<CollectedPayload>> {
    Ok(Json(c.collected_one(&host, &discovery_type).await?))
}

async fn network(State(c): Shared, Path(host): Path<String>) -> ApiResult<Json<HostNetwork>> {
    Ok(Json(c.network(&host).await?))
}

/// A cloud metadata request that fakehost forwards, with the method, query and headers of
/// the agent's request. The controller token never reaches the templates.
async fn metadata(
    State(c): Shared,
    method: Method,
    Path((host, path)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let request = MetadataRequest {
        method: method.to_string(),
        path: format!("/{path}"),
        query: query.unwrap_or_default(),
        headers: headers
            .iter()
            .filter(|(name, _)| *name != header::AUTHORIZATION)
            .filter_map(|(name, value)| {
                Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))
            })
            .collect(),
    };
    Ok(match c.metadata(&host, &request).await? {
        MetadataOutcome::Answer { content_type, body } => {
            ([(header::CONTENT_TYPE, content_type)], body).into_response()
        }
        MetadataOutcome::NotFound(message) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain".to_string())],
            message,
        )
            .into_response(),
    })
}
