use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::prelude::Stylize;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Padding, Paragraph, Row, Table, TableState, Tabs, Wrap,
};
use ratatui::Frame;

use crate::api::PortfolioSummary;
use crate::app::{App, FormState, RowState, Tab};
use crate::issues::{self, ApplicationState};

const ACCENT: Color = Color::Cyan;
const MUTED: Color = Color::DarkGray;
const GOOD: Color = Color::Green;
const BAD: Color = Color::Red;
const WARN: Color = Color::Yellow;
// const HEADER_BG: Color = Color::Rgb(74, 60, 150);
const HEADER_BG: Color = Color::Rgb(150, 110, 45);
const TOTAL_BG: Color = Color::Rgb(150, 110, 45);

const MASK: &str = "••••";

fn money(app: &App, v: f64) -> String {
    if app.hide_amounts {
        MASK.to_string()
    } else {
        fmt_money(v)
    }
}

fn fmt_money(v: f64) -> String {
    let s = format!("{:.2}", v);
    let (int, frac) = s.split_once('.').unwrap();
    let neg = int.starts_with('-');
    let digits = int.trim_start_matches('-');
    let mut grouped = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!("{}{}.{}", if neg { "-" } else { "" }, grouped, frac)
}

fn fmt_qty(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{:.0}", v)
    } else {
        fmt_money(v)
    }
}

fn pl_span(app: &App, v: f64) -> Span<'static> {
    if app.hide_amounts {
        return Span::styled(MASK, Style::default().fg(MUTED));
    }
    let (color, sign) = if v >= 0.0 { (GOOD, "+") } else { (BAD, "") };
    Span::styled(
        format!("{}{}", sign, fmt_money(v)),
        Style::default().fg(color),
    )
}

fn title_block<'a>(title: &'a str) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .title(Line::from(Span::styled(
            title,
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .title_alignment(Alignment::Left)
}

fn make_row(lines: Vec<Line<'static>>) -> Row<'static> {
    Row::new(padded_cells(lines)).height(3)
}

fn padded_cells(lines: Vec<Line<'static>>) -> Vec<Cell<'static>> {
    lines
        .into_iter()
        .map(|l| Cell::from(vec![Line::from(""), l, Line::from("")]))
        .collect()
}

fn make_header(lines: Vec<Line<'static>>) -> Row<'static> {
    Row::new(padded_cells(lines))
        .height(3)
        .style(Style::default().bg(HEADER_BG).fg(Color::White))
}

fn make_footer_row(lines: Vec<Line<'static>>) -> Row<'static> {
    Row::new(padded_cells(lines))
        .height(3)
        .style(Style::default().bg(TOTAL_BG).add_modifier(Modifier::BOLD))
}

fn render_selectable_table(
    f: &mut Frame,
    area: Rect,
    title: &str,
    rows: Vec<Row>,
    header: Row,
    widths: Vec<Constraint>,
    selected: usize,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .padding(Padding::horizontal(1))
        .title(Line::from(Span::styled(
            title,
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .title_alignment(Alignment::Left);

    let inner = block.inner(area);

    let has_rows = !rows.is_empty();
    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .column_spacing(2);

    let mut state = TableState::new();
    state.select(Some(selected));
    f.render_stateful_widget(table, area, &mut state);

    if !has_rows || inner.height <= 3 {
        return;
    }
    let offset = state.offset();
    let y = inner.y + 3 + (selected.saturating_sub(offset)) as u16 * 3;
    let sel_area = Rect::new(
        inner.x.saturating_sub(1),
        y,
        inner.width.saturating_add(2),
        3,
    )
    .intersection(area);
    let sel_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT));
    f.render_widget(sel_block, sel_area);
}

pub fn render(f: &mut Frame, app: &App) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Min(0),
        Constraint::Length(5),
    ])
    .areas(f.area());

    render_header(f, app, header);
    match app.tab {
        Tab::Dashboard => render_dashboard(f, app, body),
        Tab::Accounts => render_accounts(f, app, body),
        Tab::Issues => render_issues(f, app, body),
    }
    render_footer(f, app, footer);

    if app.issue_open {
        render_issue_detail(f, app);
    } else if let Some(state) = &app.form {
        render_form(f, state);
    } else if let Some(idx) = app.detail {
        render_detail(f, app, idx);
    } else if let Some(idx) = app.confirm_delete {
        render_confirm(f, app, idx);
    }
    if app.apply_dialog {
        render_apply_dialog(f, app);
    }
}

fn render_header(f: &mut Frame, app: &App, area: Rect) {
    let tabs = Tabs::new(vec![
        Line::from("  Dashboard  "),
        Line::from("  Issues  "),
        Line::from("  Accounts  "),
    ])
    .select(match app.tab {
        Tab::Dashboard => 0,
        Tab::Issues => 1,
        Tab::Accounts => 2,
    })
    .highlight_style(
        Style::default()
            .fg(Color::Black)
            .bg(ACCENT)
            .add_modifier(Modifier::BOLD),
    )
    .divider(Span::raw(""));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .padding(Padding::new(1, 1, 1, 1))
        .title(Line::from(Span::styled(
            " MeroShare TUI ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .title_alignment(Alignment::Left);

    f.render_widget(tabs.block(block), area);
}

fn render_footer(f: &mut Frame, app: &App, area: Rect) {
    let (left, right) = if app.tab == Tab::Accounts
        && app.form.is_none()
        && app.confirm_delete.is_none()
    {
        (
            " q quit  |  (Shift+)Tab switch  |  a add  |  e edit / CRN / MPIN  |  d delete  |  r refresh  ",
            (if app.loading {
                format!("{} fetching...", app.spinner())
            } else {
                app.message.clone()
            })
            .to_string(),
        )
    } else if app.tab == Tab::Issues {
        (
            " q quit  |  (Shift+)Tab switch  |  Enter details / apply  |  j/k move  |  r refresh  ",
            if app.issue_loading || app.preparing || app.applying {
                format!(
                    "{} {}",
                    app.spinner(),
                    if app.applying {
                        "applying…"
                    } else {
                        "checking accounts…"
                    }
                )
            } else {
                app.message.clone()
            },
        )
    } else {
        (
            " q quit  |  (Shift+)Tab switch  |  s hide  |  r refresh  |  h/j/k/l move  ",
            (if app.loading {
                format!("{} fetching...", app.spinner())
            } else {
                app.message.clone()
            })
            .to_string(),
        )
    };

    let line = Line::from(vec![
        Span::raw(left),
        Span::styled(right, Style::default().fg(MUTED)),
    ]);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .padding(Padding::new(1, 1, 1, 1));
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(
        Paragraph::new(line).alignment(Alignment::Left),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
}

fn render_dashboard(f: &mut Frame, app: &App, area: Rect) {
    let [summary, _gap, _table_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);

    let ok_rows: Vec<&PortfolioSummary> = app
        .rows
        .iter()
        .filter_map(|r| match r {
            RowState::Ok(p) => Some(p),
            _ => None,
        })
        .collect();

    let total_shares: f64 = ok_rows.iter().map(|p| p.total_shares).sum();
    let total_prev: f64 = ok_rows.iter().map(|p| p.prev_close).sum();
    let total_last: f64 = ok_rows.iter().map(|p| p.last_traded).sum();
    let total_pl: f64 = ok_rows.iter().map(|p| p.profit_loss).sum();

    let pl_color = if total_pl >= 0.0 { GOOD } else { BAD };
    let pl_text = if app.hide_amounts {
        MASK.to_string()
    } else {
        format!(
            "{}{}",
            if total_pl >= 0.0 { "+" } else { "" },
            fmt_money(total_pl)
        )
    };
    let stats = Line::from(vec![
        Span::styled("Quantity: ", Style::default().fg(MUTED)),
        Span::styled(
            fmt_qty(total_shares),
            Style::default().fg(WARN).add_modifier(Modifier::BOLD),
        ),
        Span::raw("    "),
        Span::styled("Prev Close: ", Style::default().fg(MUTED)),
        Span::styled(
            money(app, total_prev),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("    "),
        Span::styled("Last Traded: ", Style::default().fg(MUTED)),
        Span::styled(
            money(app, total_last),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("    "),
        Span::styled("Total P/L: ", Style::default().fg(MUTED)),
        Span::styled(
            pl_text,
            Style::default().fg(pl_color).add_modifier(Modifier::BOLD),
        ),
    ]);
    f.render_widget(Paragraph::new(stats), summary);

    let mut widths = vec![
        Constraint::Length(8),
        Constraint::Length(20),
        Constraint::Length(16),
        Constraint::Length(36),
        Constraint::Length(16),
        Constraint::Length(16),
        Constraint::Length(16),
        Constraint::Length(14),
    ];
    if app.accounts.len() > 20 {
        widths = widths
            .into_iter()
            .map(|c| match c {
                Constraint::Length(l) => Constraint::Min(l),
                other => other,
            })
            .collect();
    }

    let mut rows: Vec<Row> = Vec::new();
    for (i, state) in app.rows.iter().enumerate() {
        let lines = match state {
            RowState::Loading => vec![
                Line::from((i + 1).to_string()).style(Style::default().fg(MUTED)),
                Line::from(
                    app.accounts
                        .get(i)
                        .map(|a| a.name.as_str())
                        .unwrap_or("...")
                        .to_string(),
                )
                .style(Style::default().fg(MUTED)),
                Line::from("...").style(Style::default().fg(MUTED)),
                Line::from("...").style(Style::default().fg(MUTED)),
                Line::from(format!("{}", app.spinner())).style(Style::default().fg(ACCENT)),
                Line::from(""),
                Line::from(""),
                Line::from(""),
            ],
            RowState::Err(e) => vec![
                Line::from((i + 1).to_string()).style(Style::default().fg(MUTED)),
                Line::from(
                    app.accounts
                        .get(i)
                        .map(|a| a.name.as_str())
                        .unwrap_or("?")
                        .to_string(),
                ),
                Line::from("ERR").style(Style::default().fg(BAD).add_modifier(Modifier::BOLD)),
                Line::from(""),
                Line::from(""),
                Line::from(""),
                Line::from(""),
                Line::from(format!("{:.0}", e.chars().take(14).collect::<String>()))
                    .style(Style::default().fg(BAD)),
            ],
            RowState::Ok(p) => vec![
                Line::from((i + 1).to_string())
                    .style(Style::default().fg(MUTED))
                    .alignment(Alignment::Center),
                Line::from(p.name.clone()).add_modifier(Modifier::BOLD),
                Line::from(p.username.clone())
                    .style(Style::default().fg(MUTED))
                    .alignment(Alignment::Center),
                Line::from(p.email.clone()).style(Style::default().fg(MUTED)),
                Line::from(fmt_qty(p.total_shares))
                    .style(Style::default().fg(WARN).add_modifier(Modifier::BOLD))
                    .alignment(Alignment::Center),
                Line::from(money(app, p.prev_close)).add_modifier(Modifier::BOLD),
                Line::from(money(app, p.last_traded)).add_modifier(Modifier::BOLD),
                Line::from(pl_span(app, p.profit_loss)).add_modifier(Modifier::BOLD),
            ],
        };
        rows.push(make_row(lines));
    }

    // rows.push(make_footer_row(vec![
    //     Line::from("—").alignment(Alignment::Center),
    //     Line::from("TOTAL").style(
    //         Style::default()
    //             .fg(Color::Black)
    //             .add_modifier(Modifier::BOLD),
    //     ),
    //     Line::from(""),
    //     Line::from(""),
    //     Line::from(fmt_qty(total_shares)).style(
    //         Style::default()
    //             .fg(Color::Black)
    //             .add_modifier(Modifier::BOLD),
    //     ),
    //     Line::from(fmt_money(total_prev)).add_modifier(Modifier::BOLD),
    //     Line::from(fmt_money(total_last)).add_modifier(Modifier::BOLD),
    //     Line::from(pl_span(total_pl)).add_modifier(Modifier::BOLD),
    // ]));
    //
    let header = make_header(vec![
        Line::from("SN")
            .add_modifier(Modifier::BOLD)
            .alignment(Alignment::Center),
        Line::from("Name").add_modifier(Modifier::BOLD),
        Line::from("Username")
            .add_modifier(Modifier::BOLD)
            .alignment(Alignment::Center),
        Line::from("Email").add_modifier(Modifier::BOLD),
        Line::from("Qty")
            .add_modifier(Modifier::BOLD)
            .alignment(Alignment::Center),
        Line::from("Prev Close").add_modifier(Modifier::BOLD),
        Line::from("Last Traded").add_modifier(Modifier::BOLD),
        Line::from("P/L").add_modifier(Modifier::BOLD),
    ]);

    render_selectable_table(
        f,
        _table_area,
        " Portfolio Overview ",
        rows,
        header,
        widths,
        app.selected,
    );
}

fn render_accounts(f: &mut Frame, app: &App, area: Rect) {
    if app.accounts.is_empty() {
        let text = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No accounts yet  ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "  Press a to add your first account",
                Style::default().fg(MUTED),
            )),
        ];
        f.render_widget(
            Paragraph::new(text)
                .block(title_block(" Accounts "))
                .alignment(Alignment::Center),
            area,
        );
        return;
    }

    let [table_area, details_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(6)]).areas(area);
    let rows = app
        .accounts
        .iter()
        .enumerate()
        .map(|(i, acc)| {
            let (asba, color) = match (acc.crn.is_empty(), acc.transaction_pin.is_empty()) {
                (true, true) => ("CRN / MPIN missing", WARN),
                (true, false) => ("CRN missing", WARN),
                (false, true) => ("MPIN missing", WARN),
                (false, false) => ("Ready to apply", GOOD),
            };
            make_row(vec![
                Line::from((i + 1).to_string())
                    .fg(MUTED)
                    .alignment(Alignment::Center),
                Line::from(acc.name.clone()).bold(),
                Line::from(acc.username.clone()).fg(MUTED),
                Line::from(acc.demat.clone()).fg(MUTED),
                Line::from(acc.email.clone()).fg(MUTED),
                Line::from(asba).fg(color),
            ])
        })
        .collect();
    render_selectable_table(
        f,
        table_area,
        " Accounts ",
        rows,
        make_header(vec![
            Line::from("SN"),
            Line::from("Name"),
            Line::from("Username"),
            Line::from("Demat"),
            Line::from("Email"),
            Line::from("ASBA"),
        ]),
        vec![
            Constraint::Length(4),
            Constraint::Fill(2),
            Constraint::Length(12),
            Constraint::Length(18),
            Constraint::Fill(3),
            Constraint::Length(19),
        ],
        app.accounts_selected,
    );
    if let Some(acc) = app.accounts.get(app.accounts_selected) {
        let status = match app.rows.get(app.accounts_selected) {
            Some(RowState::Ok(_)) => "Portfolio loaded".to_string(),
            Some(RowState::Loading) => "Loading portfolio…".to_string(),
            Some(RowState::Err(e)) => e.clone(),
            None => String::new(),
        };
        let value = |s: &str| {
            if s.is_empty() {
                "—".to_string()
            } else {
                s.to_string()
            }
        };
        let lines = vec![
            Line::from(format!(
                "Client ID: {} | Client code: {} | Contact: {}",
                acc.client_id,
                acc.client_code,
                value(&acc.contact)
            )),
            Line::from(format!(
                "MeroShare expires: {} | Demat expires: {}",
                value(&acc.expires_at),
                value(&acc.demat_expires_at)
            )),
            Line::from(format!(
                "Password expires: {}",
                value(&acc.password_expires_at)
            )),
            Line::from(status).fg(MUTED),
        ];
        f.render_widget(
            Paragraph::new(lines)
                .block(title_block(" Selected Account ").padding(Padding::horizontal(1))),
            details_area,
        );
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::vertical([
        Constraint::Percentage((100 - percent_y) / 2),
        Constraint::Percentage(percent_y),
        Constraint::Percentage((100 - percent_y) / 2),
    ])
    .split(area);
    Layout::horizontal([
        Constraint::Percentage((100 - percent_x) / 2),
        Constraint::Percentage(percent_x),
        Constraint::Percentage((100 - percent_x) / 2),
    ])
    .split(vertical[1])[1]
}

fn render_form(f: &mut Frame, form: &FormState) {
    let area = f.area();
    let popup = centered_rect(72, 70, area);
    let inner = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .padding(Padding::horizontal(2))
        .title(Span::styled(
            if form.account_id == 0 {
                " Add Account "
            } else {
                " Edit Account "
            },
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner_area = inner.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(inner, popup);

    let mut lines: Vec<Line> = Vec::new();
    for (i, field) in form.fields.iter().enumerate() {
        let value = if field.secret {
            if field.value.is_empty() {
                String::new()
            } else {
                MASK.to_string()
            }
        } else {
            field.value.clone()
        };
        let label = Span::styled(format!("{:<13}", field.label), Style::default().fg(MUTED));
        let styled_value = if i == form.focus {
            Span::styled(
                value,
                Style::default()
                    .fg(ACCENT)
                    .add_modifier(Modifier::BOLD)
                    .bg(Color::Rgb(30, 40, 60)),
            )
        } else {
            Span::styled(value, Style::default().fg(Color::White))
        };
        let arrow = if i == form.focus {
            Span::styled("▎ ", Style::default().fg(ACCENT))
        } else {
            Span::raw("  ")
        };
        lines.push(Line::from(vec![arrow, label, styled_value]));
    }

    if let Some(err) = &form.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(err, Style::default().fg(BAD))));
    }

    lines.push(Line::from(
        "CRN and MPIN are optional; both are needed to apply.",
    ));
    lines.push(Line::from("Name, Demat and client code are fetched automatically.").fg(MUTED));
    lines.push(Line::from(Span::styled(
        if form.saving {
            " Verifying login and fetching account details…  Esc: cancel"
        } else {
            " Tab: next  Enter: verify and save  Esc: cancel"
        },
        Style::default().fg(MUTED),
    )));

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner_area);
}

fn render_detail(f: &mut Frame, app: &App, idx: usize) {
    let area = f.area();
    let popup = centered_rect(78, 85, area);

    let name = app.accounts.get(idx).map(|a| a.name.as_str()).unwrap_or("");
    let title = format!(" Holdings: {} ", name);
    f.render_widget(Clear, popup);

    let summary = match app.rows.get(idx) {
        Some(RowState::Ok(p)) => p.clone(),
        _ => return,
    };

    let mut rows: Vec<Row> = Vec::new();
    for (i, h) in summary.holdings.iter().enumerate() {
        let pl = (h.ltp - h.prev_close) * h.qty;
        rows.push(make_row(vec![
            Line::from((i + 1).to_string())
                .style(Style::default().fg(MUTED))
                .alignment(Alignment::Center),
            Line::from(h.script.clone())
                .style(Style::default().fg(WARN).add_modifier(Modifier::BOLD)),
            Line::from(h.company.clone()),
            Line::from(fmt_qty(h.qty)).alignment(Alignment::Center),
            Line::from(money(app, h.prev_close)),
            Line::from(money(app, h.val_prev_close)),
            Line::from(money(app, h.ltp)),
            Line::from(money(app, h.val_ltp)),
            Line::from(pl_span(app, pl)),
        ]));
    }

    let total_value_ltp: f64 = summary.last_traded;
    let total_value_lcp: f64 = summary.prev_close;
    let total_pl: f64 = summary.profit_loss;

    rows.push(make_footer_row(vec![
        Line::from(""),
        Line::from("TOTAL").style(
            Style::default()
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ),
        Line::from(""),
        Line::from(fmt_qty(summary.total_shares))
            .style(
                Style::default()
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD),
            )
            .alignment(Alignment::Center),
        Line::from(""),
        Line::from(money(app, total_value_lcp)).style(
            Style::default()
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ),
        Line::from(""),
        Line::from(money(app, total_value_ltp)).style(
            Style::default()
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ),
        Line::from(pl_span(app, total_pl)).add_modifier(Modifier::BOLD),
    ]));

    let header = make_header(vec![
        Line::from("SN")
            .add_modifier(Modifier::BOLD)
            .alignment(Alignment::Center),
        Line::from("Scrip").add_modifier(Modifier::BOLD),
        Line::from("Company").add_modifier(Modifier::BOLD),
        Line::from("Qty")
            .add_modifier(Modifier::BOLD)
            .alignment(Alignment::Center),
        Line::from("LCP").add_modifier(Modifier::BOLD),
        Line::from("Value of LCP").add_modifier(Modifier::BOLD),
        Line::from("LTP").add_modifier(Modifier::BOLD),
        Line::from("Value of LTP").add_modifier(Modifier::BOLD),
        Line::from("P/L").add_modifier(Modifier::BOLD),
    ]);

    let widths = vec![
        Constraint::Length(8),
        Constraint::Length(8),
        Constraint::Min(18),
        Constraint::Length(10),
        Constraint::Length(10),
        Constraint::Length(14),
        Constraint::Length(10),
        Constraint::Length(14),
        Constraint::Length(10),
    ];

    render_selectable_table(f, popup, &title, rows, header, widths, app.detail_selected);
}

fn render_confirm(f: &mut Frame, app: &App, idx: usize) {
    let area = f.area();
    let popup = centered_rect(44, 25, area);
    let name = app
        .accounts
        .get(idx)
        .map(|a| a.name.as_str())
        .unwrap_or("?");
    let inner = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BAD))
        .title(Span::styled(
            " Delete Account ",
            Style::default().fg(BAD).add_modifier(Modifier::BOLD),
        ));
    let inner_area = inner.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(inner, popup);

    let lines = vec![
        Line::from(Span::styled(
            format!("Delete {}?", name),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            " y: yes   n: cancel ",
            Style::default().fg(MUTED),
        )),
    ];
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Center),
        inner_area,
    );
}

fn render_issues(f: &mut Frame, app: &App, area: Rect) {
    let error_height = if app.issue_errors.is_empty() {
        0
    } else {
        (app.issue_errors.len() as u16 + 1).min(area.height / 3)
    };
    let [list, errors] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(error_height)]).areas(area);
    if app.issues.is_empty() {
        let message = if app.issue_loading {
            format!("{} Loading issues for all accounts…", app.spinner())
        } else if app.accounts.is_empty() {
            "Add an account in Accounts first.".into()
        } else if !app.issue_errors.is_empty() {
            "Could not load issues. See account errors below; r retries.".into()
        } else {
            "No applicable issues found. Press r to refresh.".into()
        };
        f.render_widget(
            Paragraph::new(message)
                .block(title_block(" Applicable Issues "))
                .wrap(Wrap { trim: false }),
            list,
        );
    } else {
        let account_count = app
            .accounts
            .iter()
            .map(|a| &a.demat)
            .collect::<std::collections::HashSet<_>>()
            .len();
        let rows = app
            .issues
            .iter()
            .map(|i| {
                make_row(vec![
                    Line::from(i.scrip.clone()).fg(WARN).bold(),
                    Line::from(i.company.clone()),
                    Line::from(format!("{} / {}", i.kind, i.group)),
                    Line::from(i.closes.clone()),
                    Line::from(format!(
                        "{}/{}{}",
                        i.applied_accounts.len(),
                        account_count,
                        if app.issue_errors.is_empty() { "" } else { "?" }
                    ))
                    .alignment(Alignment::Center),
                ])
            })
            .collect();
        let header = make_header(vec![
            Line::from("Scrip"),
            Line::from("Company"),
            Line::from("Issue / Group"),
            Line::from("Closes"),
            Line::from("Applied").alignment(Alignment::Center),
        ]);
        render_selectable_table(
            f,
            list,
            " Applicable Issues — Enter to expand ",
            rows,
            header,
            vec![
                Constraint::Length(12),
                Constraint::Fill(2),
                Constraint::Fill(1),
                Constraint::Length(25),
                Constraint::Length(9),
            ],
            app.issues_selected,
        );
    }
    f.render_widget(
        Paragraph::new(
            app.issue_errors
                .iter()
                .map(|e| Line::from(e.clone()).fg(BAD))
                .chain(
                    (!app.issue_errors.is_empty())
                        .then(|| Line::from("? Applied count may be incomplete.").fg(WARN)),
                )
                .collect::<Vec<_>>(),
        )
        .wrap(Wrap { trim: false }),
        errors,
    );
}

fn render_issue_detail(f: &mut Frame, app: &App) {
    let Some(issue) = app.issues.get(app.issues_selected) else {
        return;
    };
    let popup = centered_rect(96, 94, f.area());
    f.render_widget(Clear, popup);
    let block = title_block(" Issue Details / Apply to All Accounts ");
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    let [details, action, accounts, message] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Length(3),
        Constraint::Min(0),
        Constraint::Length(2),
    ])
    .areas(inner);
    let d = app.applicants.iter().find_map(|a| a.details.as_ref());
    let mut lines = vec![
        Line::from(format!("{} — {}", issue.scrip, issue.company))
            .fg(ACCENT)
            .bold(),
        Line::from(format!(
            "{} | {} | Opens: {} | Closes: {}",
            issue.kind, issue.group, issue.opens, issue.closes
        )),
    ];
    if let Some(d) = d {
        lines.push(Line::from(format!(
            "Manager: {} | {}",
            issues::text(&d.raw, "clientName"),
            issues::text(&d.raw, "shareGroupName")
        )));
        lines.push(Line::from(format!(
            "Per unit: Rs {} | Min: {} | Max: {} | Multiple: {}",
            money(app, d.price),
            d.min,
            d.max,
            d.multiple
        )));
        lines.push(Line::from(format!(
            "Company code: {} | Share value: {}",
            issues::text(&d.raw, "companyCode"),
            d.raw["shareValue"]
        )));
    } else if app.preparing {
        lines.push(
            Line::from(format!(
                "{} Checking eligibility and loading bank details for each account…",
                app.spinner()
            ))
            .fg(WARN),
        );
    }
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), details);
    let ready = app
        .applicants
        .iter()
        .filter(|a| a.ready())
        .collect::<Vec<_>>();
    let action_lines = vec![
        Line::from(format!(
            "Ready: {}/{} accounts",
            ready.len(),
            app.applicants.len()
        ))
        .fg(WARN)
        .bold(),
        Line::from(if app.applying {
            "Submitting… Repeated input is blocked.".to_string()
        } else {
            format!(
                "a: Apply to {} ready accounts | j/k: account | b: select bank | Esc: close",
                ready.len()
            )
        }),
        Line::from("Bank must match the stored CRN. Skipped accounts are excluded.").fg(MUTED),
    ];
    f.render_widget(Paragraph::new(action_lines), action);
    let rows = app
        .applicants
        .iter()
        .map(|a| {
            let bank = a
                .bank_selected
                .and_then(|n| a.banks.get(n))
                .or_else(|| a.banks.first())
                .map(|b| {
                    if a.bank_selected.is_some() {
                        b.label.clone()
                    } else {
                        format!("{} (b: select)", b.label)
                    }
                })
                .unwrap_or_else(|| "—".into());
            let color = match a.state {
                ApplicationState::Applied => GOOD,
                ApplicationState::Failed(_) | ApplicationState::Unknown => BAD,
                ApplicationState::Ready if a.bank_selected.is_some() => GOOD,
                _ => WARN,
            };
            make_row(vec![
                Line::from(a.account.name.clone()).bold(),
                Line::from(bank),
                Line::from(a.state.label().to_string()).fg(color),
            ])
        })
        .collect();
    render_selectable_table(
        f,
        accounts,
        " Account Eligibility / Results ",
        rows,
        make_header(vec![
            Line::from("Account"),
            Line::from("Bank account"),
            Line::from("Status"),
        ]),
        vec![
            Constraint::Percentage(19),
            Constraint::Percentage(45),
            Constraint::Percentage(36),
        ],
        app.applicant_selected,
    );
    let selected_status = app
        .applicants
        .get(app.applicant_selected)
        .map(|a| format!("{}: {}", a.account.name, a.state.label()))
        .unwrap_or_default();
    f.render_widget(
        Paragraph::new(vec![
            Line::from(app.message.clone()).fg(WARN),
            Line::from(selected_status),
        ])
        .wrap(Wrap { trim: false }),
        message,
    );
}

fn render_apply_dialog(f: &mut Frame, app: &App) {
    let popup = centered_rect(72, 50, f.area());
    let block = title_block(" Apply — Units per Account ").padding(Padding::horizontal(2));
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    let ready = app
        .applicants
        .iter()
        .filter(|a| a.ready())
        .collect::<Vec<_>>();
    let quantity = app.quantity.parse::<u64>().unwrap_or(0);
    let total: f64 = ready
        .iter()
        .filter_map(|a| a.details.as_ref())
        .map(|d| d.price * quantity as f64)
        .sum();
    let lines = vec![
        Line::from(format!("Units per account: [{}]", app.quantity))
            .fg(ACCENT)
            .bold(),
        Line::from(format!(
            "{} ready accounts | Total: Rs {}",
            ready.len(),
            money(app, total)
        )),
        Line::from(""),
        Line::from("Digits / Backspace: edit units"),
        Line::from("Enter: submit applications  Esc: cancel").fg(WARN),
        Line::from(app.message.clone()).fg(BAD),
    ];
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}
