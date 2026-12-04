//! The events browser and one event.

use super::*;

/// The Events browser: every event, filterable by severity.
pub(in crate::ui) fn draw_events_popup(frame: &mut Frame, view: EventsView, dimmed: bool) {
    let EventsView { events, filter, scope, search, editing, state, sort } = view;
    let full = centered_rect(94, 88, frame.area());
    frame.render_widget(Clear, full);
    crate::ui::selection::screen_pane(full);
    let (area, strip) = events_areas(full);

    let filtered = crate::k8s::filter_events(events, filter, scope, search, sort.spec());
    // A long object name must not squeeze MESSAGE: keep its ends and cap its width.
    let object_cap = usize::from(area.width / 4).clamp(16, 30);
    let object_text = |e: &EventEntry| middle_ellipsis(&e.object, object_cap);

    const HEADERS: [&str; 6] = ["TYPE", "REASON", "OBJECT", "KIND", "MESSAGE", "AGE"];
    // MESSAGE takes whatever room the other columns leave.
    let window = layout_popup(
        &HEADERS,
        filtered.iter().map(|e| vec![cell_width("Warning"), cell_width(&e.reason), cell_width(&object_text(e)), cell_width(&e.kind), cell_width(&e.message), cell_width(&e.age)]),
        area.width.saturating_sub(2),
        Some(4),
    );
    let header = header_row(&HEADERS, sort, dimmed, &window);
    let cell_style = theme_row(dimmed);
    let rows = filtered.iter().map(|e| {
        let color = if dimmed {
            theme().dim
        } else {
            match (e.severity, e.kind.as_str()) {
                (crate::k8s::EventSeverity::Warning, "Node") => theme().bad,
                (crate::k8s::EventSeverity::Warning, _) => theme().warn,
                (crate::k8s::EventSeverity::Normal, _) => theme().ok,
            }
        };
        let type_text = match e.severity {
            crate::k8s::EventSeverity::Normal => "Normal",
            crate::k8s::EventSeverity::Warning => "Warning",
        };
        Row::new(window.slice(vec![
            Cell::from(type_text).style(Style::default().fg(color)),
            Cell::from(Line::from(highlight_matches(&e.reason, search, cell_style))),
            Cell::from(Line::from(highlight_matches(&object_text(e), search, cell_style))),
            Cell::from(Line::from(highlight_matches(&e.kind, search, cell_style))),
            Cell::from(Line::from(highlight_matches(&e.message, search, cell_style))),
            Cell::from(e.age.clone()).style(cell_style),
        ]))
    });

    // The counts and severity filters, the active one highlighted, and the search.
    let active = if dimmed { dim_style() } else { Style::default().fg(theme().warm).add_modifier(Modifier::BOLD) };
    let idle = if dimmed { dim_style() } else { Style::default().fg(theme().muted) };
    let key_style = |this: EventFilter| if filter == this { active } else { idle };
    let mut title_spans = pill_title(&match scope {
        Some(s) => format!("Events for {}/{} ({})", s.kind, s.name, filtered.len()),
        None => format!("Events ({}/{})", filtered.len(), events.len()),
    }, dimmed, theme_border(dimmed)).spans;
    title_spans.extend([
        Span::styled("  (a) all", key_style(EventFilter::All)),
        Span::styled("  (w) warnings", key_style(EventFilter::Warnings)),
        Span::styled("  (n) normal", key_style(EventFilter::Normal)),
    ]);
    let title = Line::from(title_spans);

    let border_style = theme_border(dimmed);
    let table = Table::new(mark_rows(rows, &[], dimmed), window.constraints.clone())
        .column_spacing(COLUMN_GAP)
        .style(theme_row(dimmed))
        .header(header)
        .block(with_search(Block::default().borders(Borders::ALL).border_set(border_set()).border_style(border_style).title(title), search, editing, dimmed))
        .highlight_symbol("")
        .row_highlight_style(selection_style(crate::k8s::describe::Tone::Plain, dimmed));

    if let Some(selected) = state.selected() {
        state.select(Some(selected.min(filtered.len().saturating_sub(1))));
    }
    frame.render_stateful_widget(table, area, state);
    if let (Some(strip), Some(event)) = (strip, state.selected().and_then(|i| filtered.get(i))) {
        let color = match event.severity {
            crate::k8s::EventSeverity::Warning => theme().warn,
            crate::k8s::EventSeverity::Normal => theme().ok,
        };
        let head = Line::from(vec![
            Span::styled(event.reason.clone(), Style::default().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  {}/{}  {}", event.kind, event.object, event.age), Style::default().fg(theme().muted)),
        ]);
        let body = vec![head, Line::raw(event.message.clone())];
        let block = Block::default().borders(Borders::ALL).border_set(border_set()).border_style(theme_border(dimmed)).title(pill_title("Message", dimmed, theme_border(dimmed)));
        frame.render_widget(Paragraph::new(body).style(theme_row(dimmed)).wrap(Wrap { trim: false }).block(block), strip);
    }
}

/// Height of the strip under the Events table that shows the selected message in full.
const STRIP_HEIGHT: u16 = 5;

/// The table's area and, when the popup is tall enough, the message strip below it.
fn events_areas(full: Rect) -> (Rect, Option<Rect>) {
    if full.height < 16 {
        return (full, None);
    }
    let table = Rect { height: full.height - STRIP_HEIGHT, ..full };
    (table, Some(Rect { y: full.y + table.height, height: STRIP_HEIGHT, ..full }))
}

/// Everything that needs a look, worst first, in the Events browser's frame so
/// `event_row_at` hit-tests it too. Broken rows are red, degraded ones orange.
pub(in crate::ui) fn draw_problems(frame: &mut Frame, view: ProblemsView) {
    let ProblemsView { problems, total, search, editing, state } = view;
    let area = centered_rect(94, 88, frame.area());
    frame.render_widget(Clear, area);
    crate::ui::selection::screen_pane(area);
    const HEADERS: [&str; 6] = ["", "KIND", "OBJECT", "PROBLEM", "DETAIL", "AGE"];
    let kind_of = |p: &crate::k8s::problems::Problem| p.kind.label().trim_end_matches('s').to_string();
    // DETAIL takes whatever room the other columns leave.
    let window = layout_popup(
        &HEADERS,
        problems.iter().map(|p| vec![1, cell_width(&kind_of(p)), cell_width(&p.place()), cell_width(&p.reason), cell_width(&p.detail), cell_width(&p.age)]),
        area.width.saturating_sub(2),
        Some(4),
    );
    let header = header_row(&HEADERS, SortState::default(), false, &window);
    let plain = theme_row(false);
    let muted = Style::default().fg(theme().muted);
    let rows = problems.iter().map(|p| {
        let color = if p.tone == crate::k8s::describe::Tone::Bad { theme().bad } else { theme().warn };
        Row::new(window.slice(vec![
            Cell::from("●").style(Style::default().fg(color)),
            Cell::from(kind_of(p)).style(muted),
            Cell::from(Line::from(highlight_matches(&p.place(), search, plain))),
            Cell::from(Line::from(highlight_matches(&p.reason, search, Style::default().fg(color)))),
            Cell::from(Line::from(highlight_matches(&p.detail, search, plain))),
            Cell::from(p.age.clone()).style(muted),
        ]))
    });
    let title = pill_title(&if problems.len() == total { format!("Problems ({total})") } else { format!("Problems ({}/{total})", problems.len()) }, false, theme_border(false));
    let block = with_search(Block::default().borders(Borders::ALL).border_set(border_set()).border_style(theme_border(false)).title(title), search, editing, false)
        .title_bottom(hint_strip(&[("↑↓", "move"), ("enter", "open"), ("y", "copy"), ("/", "search"), ("esc", "back")]).right_aligned());
    if problems.is_empty() {
        let message = if total == 0 { "Nothing needs a look" } else { "No problem matches" };
        frame.render_widget(Paragraph::new(Line::styled(message, muted)).alignment(Alignment::Center).block(block), area);
        return;
    }
    let table = Table::new(rows, window.constraints.clone())
        .column_spacing(COLUMN_GAP)
        .style(plain)
        .header(header)
        .block(block)
        .highlight_symbol("")
        .row_highlight_style(selection_style(crate::k8s::describe::Tone::Plain, false));
    if let Some(selected) = state.selected() {
        state.select(Some(selected.min(problems.len() - 1)));
    }
    frame.render_stateful_widget(table, area, state);
}

/// The Events table row under a terminal position. `offset` is the table's scroll
/// offset, valid once it has been drawn.
pub fn event_row_at(frame_area: Rect, filtered_len: usize, offset: usize, row: u16) -> Option<usize> {
    let area = centered_rect(94, 88, frame_area);
    let top = area.y + 2; // top border + header row
    let bottom = area.y + area.height.saturating_sub(1); // bottom border
    if row < top || row >= bottom {
        return None;
    }
    let index = offset + usize::from(row - top);
    (index < filtered_len).then_some(index)
}

/// `event_row_at` for the Events browser, whose table stops above the message strip.
pub fn events_row_at(frame_area: Rect, filtered_len: usize, offset: usize, row: u16) -> Option<usize> {
    let (table, _) = events_areas(centered_rect(94, 88, frame_area));
    let top = table.y + 2;
    if row < top || row >= table.y + table.height.saturating_sub(1) {
        return None;
    }
    let index = offset + usize::from(row - top);
    (index < filtered_len).then_some(index)
}

/// One event in full, wrapped, since the browser's MESSAGE column clips it.
pub(in crate::ui) fn draw_event_detail_popup(frame: &mut Frame, entry: &EventEntry) {
    let area = body_area(frame.area(), true);
    frame.render_widget(Clear, area);
    crate::ui::selection::screen_pane(area);

    let color = match (entry.severity, entry.kind.as_str()) {
        (crate::k8s::EventSeverity::Warning, "Node") => theme().bad,
        (crate::k8s::EventSeverity::Warning, _) => theme().warn,
        (crate::k8s::EventSeverity::Normal, _) => theme().ok,
    };
    let type_text = match entry.severity {
        crate::k8s::EventSeverity::Normal => "Normal",
        crate::k8s::EventSeverity::Warning => "Warning",
    };
    let label = Style::default().fg(theme().muted);
    let bold = Style::default().add_modifier(Modifier::BOLD);

    let lines = vec![
        Line::from(vec![Span::styled("Type:   ", label), Span::styled(type_text, Style::default().fg(color).add_modifier(Modifier::BOLD))]),
        Line::from(vec![Span::styled("Reason: ", label), Span::styled(entry.reason.clone(), bold)]),
        Line::from(vec![Span::styled("Object: ", label), Span::raw(format!("{} ({})", entry.object, entry.kind))]),
        Line::from(vec![Span::styled("Age:    ", label), Span::raw(entry.age.clone())]),
        Line::raw(""),
        Line::styled("Message:", bold),
        Line::raw(entry.message.clone()),
    ];

    let block = Block::default().borders(Borders::ALL).border_set(border_set()).title(pill_title("Event detail", false, Style::default()));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_object_name_leaves_room_for_the_message_and_the_strip_shows_it_whole() {
        let message = "Readiness probe failed: Get http://10.0.0.1:8080/ready: connection refused";
        let events = vec![EventEntry {
            message: message.into(),
            reason: "Unhealthy".into(),
            object: "47a79537-db1b-4dab-bfba-354f95935ad0-7d9f8b6c5d-abcde".into(),
            namespace: "ns".into(),
            kind: "Pod".into(),
            age: "5m".into(),
            age_secs: 300,
            severity: crate::k8s::EventSeverity::Warning,
        }];
        let mut state = TableState::default().with_selected(0);
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        let view = EventsView { events: &events, filter: EventFilter::All, scope: None, search: "", editing: false, state: &mut state, sort: SortState::default() };
        terminal.draw(|frame| draw_events_popup(frame, view, false)).unwrap();
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = (0..40).map(|y| (0..120).map(|x| buffer[(x, y)].symbol().to_string()).collect()).collect();
        let table_row = rows.iter().find(|r| r.contains("Unhealthy") && r.contains("Pod")).expect("the event row");
        assert!(table_row.contains("Readiness probe failed"), "the message is readable in the row: {table_row}");
        assert!(rows.iter().any(|r| r.contains("Message")) && rows.iter().filter(|r| r.contains("connection refused")).count() >= 1, "{rows:#?}");
    }

    #[test]
    fn rows_below_the_table_are_not_event_rows() {
        let frame_area = Rect::new(0, 0, 120, 40);
        let (table, strip) = events_areas(centered_rect(94, 88, frame_area));
        let strip = strip.expect("tall enough for the strip");
        assert_eq!(events_row_at(frame_area, 50, 0, table.y + 2), Some(0));
        assert_eq!(events_row_at(frame_area, 50, 0, strip.y + 1), None);
    }
}
