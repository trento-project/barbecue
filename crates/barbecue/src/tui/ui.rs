// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Drawing. Top bar, hosts, key state, actions, call log, one line of status.

use super::app::{App, Mode};
use barbecue_core::api::{CallKind, CallRecord};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Row, Table};

const HINTS: &str = "↑/↓ select  Enter apply  r reset  u unmatched  ? help  q quit";

pub fn draw(frame: &mut Frame, app: &App) {
    let [top, main, calls, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(8),
        Constraint::Length(10),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let [hosts, state, actions] = Layout::horizontal([
        Constraint::Percentage(46),
        Constraint::Percentage(30),
        Constraint::Percentage(24),
    ])
    .areas(main);

    draw_top(frame, app, top);
    draw_hosts(frame, app, hosts);
    draw_state(frame, app, state);
    draw_actions(frame, app, actions);
    draw_calls(frame, app, calls);
    draw_footer(frame, app, footer);
    match app.mode() {
        Mode::Help => draw_popup(frame, " Help ", &help_lines()),
        Mode::ConfirmReset => draw_popup(
            frame,
            " Reset ",
            &[
                "Reset the scenario to its start?".into(),
                "y to confirm, any other key to cancel".into(),
            ],
        ),
        Mode::Normal => {}
    }
}

fn panel(title: &str) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .title(title.to_string())
}

fn draw_top(frame: &mut Frame, app: &App, area: Rect) {
    let (scenario, salt, generation) = app.state().map_or(("-", "-", 0), |s| {
        (s.scenario.as_str(), s.salt.as_str(), s.generation)
    });
    let trento = app.trento_url().unwrap_or("no Trento");
    let line = format!(
        "scenario {scenario}  salt {salt}  generation {generation}  controller {}  Trento {trento}",
        app.controller_url()
    );
    frame.render_widget(Paragraph::new(line).block(panel(" barbecue ")), area);
}

fn draw_hosts(frame: &mut Frame, app: &App, area: Rect) {
    let rows = app.hosts().iter().map(|h| {
        let age = app.last_call_age(&h.name).map_or("-".to_string(), age_text);
        Row::new(vec![
            h.name.clone(),
            h.ip.clone(),
            h.agent_id.chars().take(8).collect(),
            age,
            app.heartbeat(&h.agent_id).unwrap_or("-").to_string(),
        ])
    });
    let widths = [
        Constraint::Length(8),
        Constraint::Length(15),
        Constraint::Length(8),
        Constraint::Length(5),
        Constraint::Min(8),
    ];
    let header = Row::new(["HOST", "IP", "AGENT", "CALL", "HEARTBEAT"])
        .style(Style::default().add_modifier(Modifier::BOLD));
    frame.render_widget(
        Table::new(rows, widths)
            .header(header)
            .block(panel(" Hosts ")),
        area,
    );
}

fn draw_state(frame: &mut Frame, app: &App, area: Rect) {
    let mut lines: Vec<Line> = app.summary_lines().into_iter().map(Line::from).collect();
    let unmatched = app.unmatched_count();
    let style = if unmatched > 0 {
        Style::default().fg(Color::Red)
    } else {
        Style::default()
    };
    lines.push(Line::from(Span::styled(
        format!("Unmatched calls  {unmatched}"),
        style,
    )));
    frame.render_widget(Paragraph::new(lines).block(panel(" Key state ")), area);
}

fn draw_actions(frame: &mut Frame, app: &App, area: Rect) {
    let items: Vec<ListItem> = app
        .actions()
        .iter()
        .map(|a| ListItem::new(a.as_str()))
        .collect();
    let list = List::new(items)
        .block(panel(" Actions "))
        .highlight_symbol("> ")
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default();
    if !app.actions().is_empty() {
        state.select(Some(app.selected()));
    }
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_calls(frame: &mut Frame, app: &App, area: Rect) {
    let title = if app.only_unmatched() {
        " Calls (unmatched only) "
    } else {
        " Calls "
    };
    let visible = app.visible_calls();
    let height = usize::from(area.height.saturating_sub(2));
    let lines: Vec<Line> = visible[visible.len().saturating_sub(height)..]
        .iter()
        .map(|call| call_line(call))
        .collect();
    frame.render_widget(Paragraph::new(lines).block(panel(title)), area);
}

fn call_line(call: &CallRecord) -> Line<'static> {
    let kind = match call.kind {
        CallKind::Exec => "exec",
        CallKind::Soap => "soap",
        CallKind::Effect => "effect",
    };
    let time = call.at.get(11..19).unwrap_or(&call.at);
    let answer = match (&call.rule, call.exit_code) {
        (Some(rule), _) => rule.clone(),
        (None, Some(code)) => format!("NO RULE ({code})"),
        (None, None) => "NO RULE".into(),
    };
    let text = format!(
        "{:>5} {time} {:<8} {kind} {}  -> {answer}",
        call.seq, call.host, call.summary
    );
    let style = if call.rule.is_none() {
        Style::default().fg(Color::Red)
    } else {
        Style::default()
    };
    Line::from(Span::styled(text, style))
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let line = match (app.error(), app.message()) {
        (Some(error), _) => Span::styled(error.to_string(), Style::default().fg(Color::Red)),
        (None, Some(message)) => Span::raw(message.to_string()),
        (None, None) => Span::styled(HINTS, Style::default().fg(Color::DarkGray)),
    };
    frame.render_widget(Paragraph::new(Line::from(line)), area);
}

fn help_lines() -> Vec<String> {
    [
        "↑/↓    select an action",
        "Enter  apply the selected action",
        "r      reset the scenario (confirm with y)",
        "u      show only the calls no rule answered",
        "?      this help",
        "q      quit",
    ]
    .map(String::from)
    .to_vec()
}

fn draw_popup(frame: &mut Frame, title: &str, lines: &[String]) {
    let width = 56.min(frame.area().width);
    let height = (u16::try_from(lines.len()).unwrap_or(1) + 2).min(frame.area().height);
    let area = Rect {
        x: frame.area().width.saturating_sub(width) / 2,
        y: frame.area().height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, area);
    let text: Vec<Line> = lines.iter().map(|l| Line::from(l.as_str())).collect();
    frame.render_widget(Paragraph::new(text).block(panel(title)), area);
}

fn age_text(seconds: i64) -> String {
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s => format!("{}h", s / 3600),
    }
}
