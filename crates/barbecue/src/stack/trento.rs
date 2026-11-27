// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! A small client for the Trento web API. Paths come from web 3.2.0
//! `lib/trento_web/router.ex`.

use super::checked;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;

pub struct Trento {
    base: String,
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
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Trento {
            base: base.trim_end_matches('/').to_string(),
            http,
            access_token: Mutex::new(None),
            credentials: None,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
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

    async fn send_get(&self, path: &str, token: &str) -> Result<reqwest::Response> {
        self.http
            .get(self.url(path))
            .bearer_auth(token)
            .send()
            .await
            .with_context(|| format!("GET {}{path}", self.base))
    }

    /// A GET with the access token. On 401 it logs in again once and retries.
    async fn get(&self, path: &str) -> Result<Value> {
        let token = self.token().context("log in to Trento first")?;
        let mut response = self.send_get(path, &token).await?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED
            && let Some((user, password)) = &self.credentials
        {
            let fresh = self.session(user, password).await?;
            self.set_token(fresh.clone());
            response = self.send_get(path, &fresh).await?;
        }
        Ok(checked(response, &format!("GET {path}"))
            .await?
            .json()
            .await?)
    }

    /// The key agents send: `GET /api/v1/settings/api_key`, field `generated_api_key`.
    pub async fn api_key(&self) -> Result<String> {
        let settings: ApiKeySettings =
            serde_json::from_value(self.get("/api/v1/settings/api_key").await?)
                .context("reading the API key settings")?;
        Ok(settings.generated_api_key)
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
}

fn list(value: Value) -> Result<Vec<Value>> {
    match value {
        Value::Array(items) => Ok(items),
        other => anyhow::bail!("expected a list, got {}", other),
    }
}
