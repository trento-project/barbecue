// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! `barbecue tui`: hosts, key state, actions and the call log of a running stack in one
//! terminal screen. It reads the controller every second and works without Trento.

pub mod app;
pub mod summary;
pub mod ui;

use crate::cli::ProjectArg;
use crate::stack::StackDir;
use anyhow::{Context, Result};
use app::{App, Settings};
use clap::Args;
use crossterm::event::{self, Event, KeyEventKind};
use ratatui::Terminal;
use ratatui::backend::Backend;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Args, Debug)]
pub struct TuiArgs {
    #[command(flatten)]
    pub project: ProjectArg,
    /// A YAML list of `{label, path}` rows for the key state panel. Defaults to
    /// `tui.yaml` in the scenario folder.
    #[arg(long)]
    pub summary: Option<PathBuf>,
}

pub async fn run(args: TuiArgs) -> Result<()> {
    let stack = StackDir::open(&args.project.project)?;
    let info = stack.read_info()?;
    let scenarios_root = info
        .scenario
        .parent()
        .context("the scenario folder has no parent")?
        .to_path_buf();
    let mut app = App::new(
        stack.controller()?,
        Settings {
            scenarios_root,
            summary_file: args.summary,
            trento_url: info.server_url.clone(),
        },
    );
    // Trento is optional: without it the heartbeat column stays empty.
    if let Ok(trento) = info.trento().await {
        app.set_trento(trento);
    }
    app.refresh().await;

    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app).await;
    ratatui::restore();
    result
}

async fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    // crossterm reads the keyboard with a blocking call: keep it on its own thread.
    let (keys, events) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if keys.send(event).is_err() {
                break;
            }
        }
    });
    run_loop(terminal, app, events, Duration::from_secs(1)).await
}

/// Draws, reads keys and refreshes every `period`.
pub async fn run_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    mut events: mpsc::UnboundedReceiver<Event>,
    period: Duration,
) -> Result<()> {
    let mut tick = tokio::time::interval(period);
    tick.tick().await;
    // The refresh runs in its own task: a slow controller must not hold back a key.
    let (done, mut results) = mpsc::unbounded_channel();
    let mut in_flight = false;
    while !app.should_quit() {
        terminal
            .draw(|frame| ui::draw(frame, app))
            .map_err(|e| anyhow::anyhow!("drawing: {e}"))?;
        tokio::select! {
            _ = tick.tick(), if !in_flight => {
                in_flight = true;
                let request = app.request();
                let done = done.clone();
                tokio::spawn(async move {
                    // The receiver is gone when the TUI quits.
                    let _ = done.send(request.run().await);
                });
            }
            Some(fetched) = results.recv() => {
                in_flight = false;
                app.apply(fetched);
            }
            Some(event) = events.recv() => {
                if let Event::Key(key) = event
                    && key.kind == KeyEventKind::Press
                {
                    app.handle_key(key).await;
                }
            }
        }
    }
    Ok(())
}
