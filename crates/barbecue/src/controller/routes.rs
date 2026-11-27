// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The HTTP API. Handlers only translate; the logic lives in `state`.

use super::soap;
use super::state::{ApiError, CallFilter, Controller, ResetRequest, SoapOutcome};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use barbecue_core::api::{
    AgentSettings, CallRecord, ExecRequest, ExecResponse, HostFiles, HostInfo, StateView,
};
use barbecue_core::model::Patch;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

type Shared = State<Arc<Controller>>;
type ApiResult<T> = Result<T, ApiError>;

pub fn router(controller: Arc<Controller>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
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
        .route("/v1/agent-settings", put(agent_settings))
        .route("/v1/calls", get(calls))
        .with_state(controller)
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
    Ok(match c.soap(&host, &instance, &xml).await? {
        SoapOutcome::Response(envelope) => (xml_type, envelope).into_response(),
        SoapOutcome::NoRule(operation) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            xml_type,
            soap::fault(&format!("barbecue: no rule for SOAP operation {operation}")),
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
