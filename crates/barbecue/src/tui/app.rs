// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The state of the TUI and what the keys do. Drawing lives in `ui`.

use super::summary::{self, SummaryRow};
use crate::stack::{CallQuery, ControllerClient};
use crate::trento::Trento;
use barbecue_core::api::{CallRecord, HostInfo, StateView};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The newest calls the TUI keeps.
const CALL_LIMIT: usize = 2000;
/// Trento is asked on every Nth refresh: its API is slower than the controller.
const TRENTO_EVERY: u64 = 5;
/// How long one refresh may take.
const BUDGET: Duration = Duration::from_secs(5);

pub struct Settings {
    /// The folder that holds the scenario folders.
    pub scenarios_root: PathBuf,
    /// Overrides `tui.yaml` of the scenario.
    pub summary_file: Option<PathBuf>,
    pub trento_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    ConfirmReset,
    Help,
}

pub struct App {
    client: Arc<ControllerClient>,
    settings: Settings,
    trento: Option<Arc<Trento>>,
    state: Option<StateView>,
    hosts: Vec<HostInfo>,
    calls: Vec<CallRecord>,
    heartbeats: BTreeMap<String, String>,
    actions: Vec<String>,
    summary_rows: Option<Vec<SummaryRow>>,
    /// The scenario that `actions` and `summary_rows` were read for.
    loaded_for: Option<String>,
    selected: usize,
    only_unmatched: bool,
    mode: Mode,
    message: Option<String>,
    error: Option<String>,
    refreshes: u64,
    quit: bool,
    /// The time the ages are measured against. Set on every refresh.
    pub now: OffsetDateTime,
}

impl App {
    pub fn new(client: ControllerClient, settings: Settings) -> App {
        App {
            client: Arc::new(client),
            settings,
            trento: None,
            state: None,
            hosts: Vec::new(),
            calls: Vec::new(),
            heartbeats: BTreeMap::new(),
            actions: Vec::new(),
            summary_rows: None,
            loaded_for: None,
            selected: 0,
            only_unmatched: false,
            mode: Mode::Normal,
            message: None,
            error: None,
            refreshes: 0,
            quit: false,
            now: OffsetDateTime::now_utc(),
        }
    }

    pub fn set_trento(&mut self, trento: Trento) {
        self.trento = Some(Arc::new(trento));
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn state(&self) -> Option<&StateView> {
        self.state.as_ref()
    }

    pub fn hosts(&self) -> &[HostInfo] {
        &self.hosts
    }

    pub fn calls(&self) -> &[CallRecord] {
        &self.calls
    }

    pub fn actions(&self) -> &[String] {
        &self.actions
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn only_unmatched(&self) -> bool {
        self.only_unmatched
    }

    pub fn controller_url(&self) -> &str {
        self.client.base()
    }

    pub fn trento_url(&self) -> Option<&str> {
        self.settings.trento_url.as_deref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn heartbeat(&self, agent_id: &str) -> Option<&str> {
        self.heartbeats.get(agent_id).map(String::as_str)
    }

    pub fn set_heartbeat(&mut self, agent_id: &str, heartbeat: &str) {
        self.heartbeats
            .insert(agent_id.to_string(), heartbeat.to_string());
    }

    pub fn unmatched_count(&self) -> usize {
        self.calls.iter().filter(|c| c.rule.is_none()).count()
    }

    /// The lines of the key state panel, without the unmatched row.
    pub fn summary_lines(&self) -> Vec<String> {
        match &self.state {
            Some(state) => summary::lines(&state.model, self.summary_rows.as_deref()),
            None => Vec::new(),
        }
    }

    /// The calls the log shows: all of them, or the unmatched ones.
    pub fn visible_calls(&self) -> Vec<&CallRecord> {
        self.calls
            .iter()
            .filter(|c| !self.only_unmatched || c.rule.is_none())
            .collect()
    }

    /// How long ago the host made its last call, in seconds.
    pub fn last_call_age(&self, host: &str) -> Option<i64> {
        let call = self.calls.iter().rev().find(|c| c.host == host)?;
        let at = OffsetDateTime::parse(&call.at, &Rfc3339).ok()?;
        Some((self.now - at).whole_seconds().max(0))
    }

    /// What a refresh needs, owned, so it can run in a task while the keys stay live.
    pub fn request(&self) -> Request {
        Request {
            client: Arc::clone(&self.client),
            trento: self
                .trento
                .clone()
                .filter(|_| self.refreshes.is_multiple_of(TRENTO_EVERY)),
            after: self.calls.last().map(|c| c.seq),
        }
    }

    /// Takes in the result of a `Request`. A failure becomes the error line and the last
    /// good data stays on screen.
    pub fn apply(&mut self, fetched: anyhow::Result<Fetched>) {
        self.now = OffsetDateTime::now_utc();
        self.refreshes += 1;
        let fetched = match fetched {
            Ok(fetched) => fetched,
            Err(e) => {
                self.error = Some(format!("controller: {e:#}"));
                return;
            }
        };
        self.error = None;
        let last = self.calls.last().map(|c| c.seq);
        self.calls
            .extend(fetched.calls.into_iter().filter(|c| Some(c.seq) > last));
        if self.calls.len() > CALL_LIMIT {
            self.calls.drain(..self.calls.len() - CALL_LIMIT);
        }
        self.hosts = fetched.hosts;
        if let Some(heartbeats) = fetched.heartbeats {
            self.heartbeats = heartbeats;
        }
        self.load_scenario_files(&fetched.state.scenario);
        self.state = Some(fetched.state);
    }

    /// Reads the controller, and Trento now and then, and waits for it. The event loop uses
    /// `request` and `apply` instead, so a slow controller never blocks a key.
    pub async fn refresh(&mut self) {
        let fetched = self.request().run().await;
        self.apply(fetched);
    }

    /// Reads `actions.yaml` and the summary rows once per scenario.
    fn load_scenario_files(&mut self, scenario: &str) {
        if self.loaded_for.as_deref() == Some(scenario) {
            return;
        }
        let dir = self.settings.scenarios_root.join(scenario);
        self.actions = read_action_names(&dir.join("actions.yaml")).unwrap_or_default();
        self.selected = 0;
        let file = self
            .settings
            .summary_file
            .clone()
            .unwrap_or_else(|| dir.join("tui.yaml"));
        self.summary_rows = match summary::load(&file) {
            Ok(rows) => Some(rows),
            Err(e) => {
                // A missing default file is normal: the panel falls back to the leaves.
                if self.settings.summary_file.is_some() {
                    self.message = Some(format!("{e:#}"));
                }
                None
            }
        };
        self.loaded_for = Some(scenario.to_string());
    }

    pub async fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        match self.mode {
            Mode::Help => self.mode = Mode::Normal,
            Mode::ConfirmReset => {
                self.mode = Mode::Normal;
                if key.code == KeyCode::Char('y') {
                    self.reset().await;
                } else {
                    self.message = Some("Reset cancelled".into());
                }
            }
            Mode::Normal => match key.code {
                KeyCode::Char('q') => self.quit = true,
                KeyCode::Char('?') => self.mode = Mode::Help,
                KeyCode::Char('u') => self.only_unmatched = !self.only_unmatched,
                KeyCode::Char('r') => self.mode = Mode::ConfirmReset,
                KeyCode::Up => self.selected = self.selected.saturating_sub(1),
                KeyCode::Down => {
                    self.selected = (self.selected + 1).min(self.actions.len().saturating_sub(1));
                }
                KeyCode::Enter => self.apply_selected().await,
                _ => {}
            },
        }
    }

    async fn apply_selected(&mut self) {
        let Some(name) = self.actions.get(self.selected).cloned() else {
            return;
        };
        match self.client.action(&name).await {
            Ok(state) => {
                self.message = Some(format!("Applied {name}: generation {}", state.generation));
                self.refresh().await;
            }
            Err(e) => self.message = Some(format!("{name} failed: {e:#}")),
        }
    }

    /// Loads the scenario again with the same salt: the model goes back to its start and the
    /// fake hosts keep their identities.
    async fn reset(&mut self) {
        let Some(state) = &self.state else { return };
        match self.client.reset(&state.scenario, &state.salt).await {
            Ok(state) => {
                self.message = Some(format!(
                    "Reset {}: generation {}",
                    state.scenario, state.generation
                ));
                self.refresh().await;
            }
            Err(e) => self.message = Some(format!("reset failed: {e:#}")),
        }
    }
}

/// The action names in file order.
fn read_action_names(file: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(file).ok()?;
    let actions: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(&text).ok()?;
    Some(
        actions
            .keys()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect(),
    )
}

/// One read of the controller, and of Trento when it is due.
pub struct Request {
    client: Arc<ControllerClient>,
    trento: Option<Arc<Trento>>,
    after: Option<u64>,
}

pub struct Fetched {
    state: StateView,
    hosts: Vec<HostInfo>,
    calls: Vec<CallRecord>,
    heartbeats: Option<BTreeMap<String, String>>,
}

impl Request {
    /// Gives up after `BUDGET`: the client's own timeouts are much longer.
    pub async fn run(self) -> anyhow::Result<Fetched> {
        tokio::time::timeout(BUDGET, self.read())
            .await
            .map_err(|_| anyhow::anyhow!("no answer within {}s", BUDGET.as_secs()))?
    }

    async fn read(self) -> anyhow::Result<Fetched> {
        let state = self.client.state().await?;
        let hosts = self.client.hosts().await?;
        let query = CallQuery {
            after: self.after,
            ..CallQuery::default()
        };
        let calls = self.client.calls(&query).await?;
        let heartbeats = match &self.trento {
            Some(trento) => trento.hosts().await.ok().map(|hosts| {
                hosts
                    .iter()
                    .filter_map(|h| {
                        let id = h.get("id").and_then(Value::as_str)?;
                        let beat = h.get("heartbeat").and_then(Value::as_str)?;
                        Some((id.to_string(), beat.to_string()))
                    })
                    .collect()
            }),
            None => None,
        };
        Ok(Fetched {
            state,
            hosts,
            calls,
            heartbeats,
        })
    }
}
