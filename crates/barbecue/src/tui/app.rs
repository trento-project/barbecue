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
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The newest calls the TUI keeps.
const CALL_LIMIT: usize = 2000;
/// Trento is asked on every Nth refresh: its API is slower than the controller.
const TRENTO_EVERY: u64 = 5;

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
    client: ControllerClient,
    settings: Settings,
    trento: Option<Trento>,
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
            client,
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
        self.trento = Some(trento);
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

    /// Reads the controller, and Trento now and then. A failure becomes the error line and
    /// the last good data stays on screen.
    pub async fn refresh(&mut self) {
        self.now = OffsetDateTime::now_utc();
        match self.read_controller().await {
            Ok(()) => self.error = None,
            Err(e) => self.error = Some(format!("controller: {e:#}")),
        }
        if self.refreshes.is_multiple_of(TRENTO_EVERY) {
            self.read_trento().await;
        }
        self.refreshes += 1;
    }

    async fn read_controller(&mut self) -> anyhow::Result<()> {
        let state = self.client.state().await?;
        self.hosts = self.client.hosts().await?;
        let query = CallQuery {
            after: self.calls.last().map(|c| c.seq),
            ..CallQuery::default()
        };
        self.calls.extend(self.client.calls(&query).await?);
        if self.calls.len() > CALL_LIMIT {
            self.calls.drain(..self.calls.len() - CALL_LIMIT);
        }
        self.load_scenario_files(&state.scenario);
        self.state = Some(state);
        Ok(())
    }

    async fn read_trento(&mut self) {
        let Some(trento) = &self.trento else { return };
        if let Ok(hosts) = trento.hosts().await {
            self.heartbeats = hosts
                .iter()
                .filter_map(|h| {
                    let id = h.get("id").and_then(Value::as_str)?;
                    let beat = h.get("heartbeat").and_then(Value::as_str)?;
                    Some((id.to_string(), beat.to_string()))
                })
                .collect();
        }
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
