use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table};

use crate::app::{App, NpuClient, NpuFirmware, NpuTelemetry, Section};
use crate::gauge::{self, Kind};
use crate::theme::{SectionBox, Theme, UtilKind};

use super::{label, render_bar, section_block, stack, value};

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let block = section_block(app, Section::Npu, "NPU", SectionBox::Npu);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let npu = app.npu_info.as_ref();
    let fdinfo_supported = npu.is_some_and(|n| n.fdinfo_supported);
    let has_busy = app.npu_telemetry != NpuTelemetry::Unavailable;

    if app.is_collapsed(Section::Npu) {
        let pct_span = if has_busy {
            let npu_pct = app.hist_npu.latest() as f64;
            Span::styled(
                format!(" {:>3}% ", npu_pct.round()),
                Style::default().fg(app.theme.util_color(npu_pct, UtilKind::Npu)),
            )
        } else {
            Span::styled(" N/A ", Style::default().fg(app.theme.inactive_fg()))
        };
        let status = if fdinfo_supported && app.npu_sampled() {
            format!("{}  ", context_text(npu_ctx_count(app)))
        } else if has_busy {
            format!("{}  ", telemetry_label(app.npu_telemetry, fdinfo_supported))
        } else {
            "telemetry unavailable  ".to_string()
        };
        let line = Line::from(vec![
            pct_span,
            Span::styled(status, Style::default().fg(app.theme.graph_text())),
        ]);
        f.render_widget(Paragraph::new(line), inner);
        return;
    }

    let top_table = stack(inner, [4, inner.height.saturating_sub(4)]);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(38), Constraint::Min(20)])
        .split(top_table[0]);
    let left = stack(cols[0], [1; 4]);

    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " NPU ",
                Style::default()
                    .fg(app.theme.hi_fg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                npu.map_or("XDNA", |npu| {
                    npu.name.strip_prefix("NPU ").unwrap_or(&npu.name)
                }),
                Style::default().fg(app.theme.title()),
            ),
        ])),
        left[0],
    );
    let firmware = npu
        .and_then(|npu| npu.fw_version.as_deref())
        .unwrap_or("unknown");
    f.render_widget(
        Paragraph::new(Line::from(vec![
            label(" fw ", &app.theme),
            value(Some(firmware.into()), app.theme.main_fg(), &app.theme),
        ])),
        left[1],
    );
    let bdf = npu.map_or("unknown", |npu| npu.bdf.as_str());
    f.render_widget(
        Paragraph::new(Line::from(vec![
            label(" bdf ", &app.theme),
            value(Some(bdf.into()), app.theme.main_fg(), &app.theme),
        ])),
        left[2],
    );
    let telemetry = telemetry_label(app.npu_telemetry, fdinfo_supported);
    f.render_widget(
        Paragraph::new(Line::from(label(&format!(" {telemetry}"), &app.theme))),
        left[3],
    );

    let npu_pct = has_busy.then(|| app.hist_npu.latest() as f64);
    let right = stack(cols[1], [1, 2, 1]);
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("NPU", npu_pct, cols[1].width as usize, Kind::Npu),
        )),
        right[0],
    );
    if has_busy {
        let graph = app.hist_npu.braille_graph(
            right[1].width as usize,
            right[1].height as usize,
            app.theme.npu(),
        );
        for (line, row) in graph.into_iter().zip(right[1].rows()) {
            f.render_widget(Paragraph::new(line), row);
        }
    } else {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " telemetry N/A",
                Style::default().fg(app.theme.inactive_fg()),
            ))),
            right[1],
        );
    }
    if let Some(firmware) = app.npu_firmware {
        f.render_widget(
            Paragraph::new(Line::from(firmware_spans(firmware, &app.theme))),
            right[2],
        );
    }

    let rows: Vec<Row> = app
        .npu_clients()
        .map(|client| Row::new(client_cells(&client)))
        .collect();

    if rows.is_empty() {
        let msg = if fdinfo_supported && app.npu_sampled() {
            " no active NPU contexts "
        } else if fdinfo_supported {
            " NPU contexts unavailable "
        } else {
            " NPU present; amdxdna fdinfo telemetry unavailable "
        };
        f.render_widget(
            Paragraph::new(Line::from(label(msg, &app.theme))),
            top_table[1],
        );
        return;
    }

    let header = Row::new(vec!["PID", "NAME", "CTX", "MEM", "NPU%"]).style(
        Style::default()
            .fg(app.theme.proc_misc())
            .add_modifier(Modifier::BOLD),
    );
    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Fill(1),
            Constraint::Length(5),
            Constraint::Length(10),
            Constraint::Length(6),
        ],
    )
    .header(header);
    f.render_widget(table, top_table[1]);
}

fn telemetry_label(telemetry: NpuTelemetry, fdinfo_supported: bool) -> &'static str {
    match telemetry {
        NpuTelemetry::Fdinfo => "fdinfo telemetry",
        NpuTelemetry::Firmware => "firmware gpu_metrics",
        NpuTelemetry::Unavailable if fdinfo_supported => "fdinfo utilization unavailable",
        NpuTelemetry::Unavailable => "detected; fdinfo unavailable",
    }
}

fn client_cells(client: &NpuClient) -> [String; 5] {
    let known = |text: Option<String>| text.unwrap_or_else(|| "—".into());
    [
        client.pid.to_string(),
        client.name.chars().take(24).collect(),
        known(client.contexts.map(|count| count.to_string())),
        known(client.memory_kib.map(|kib| format!("{kib}K"))),
        // Unknown even when the gauge falls back to gpu_metrics.
        client
            .busy_percent
            .map_or_else(|| "N/A".into(), |percent| percent.to_string()),
    ]
}

/// Dim when idle, like other readings of zero.
fn firmware_spans(firmware: NpuFirmware, theme: &Theme) -> Vec<Span<'static>> {
    let color = |active: bool, color| if active { color } else { theme.label() };
    let mut spans = Vec::new();
    if let Some(clock) = firmware.clock_mhz {
        spans.push(label(" ", theme));
        let color = color(clock > 0, theme.clock());
        spans.push(value(Some(format!("{clock} MHz")), color, theme));
    }
    if let Some(power) = firmware.power_w {
        spans.push(label(if spans.is_empty() { " " } else { "  " }, theme));
        let color = color(power >= 0.005, theme.power());
        spans.push(value(Some(format!("{power:.2} W")), color, theme));
    }
    spans
}

pub(super) fn process_count(app: &App) -> usize {
    app.npu_clients().count()
}

fn context_text(count: Option<usize>) -> String {
    match count {
        Some(1) => "1 context".into(),
        Some(count) => format!("{count} contexts"),
        None => "— contexts".into(),
    }
}

/// `None` if any client cannot be read.
fn npu_ctx_count(app: &App) -> Option<usize> {
    app.npu_clients().map(|client| client.contexts).sum()
}

#[cfg(test)]
mod tests {
    use super::{client_cells, context_text, firmware_spans, telemetry_label};
    use crate::app::{NpuClient, NpuFirmware, NpuTelemetry};
    use crate::theme::{DEFAULT_THEME, Theme};
    use crate::ui::spans::{color, text};

    #[test]
    fn telemetry_label_names_the_utilization_source() {
        assert_eq!(
            telemetry_label(NpuTelemetry::Fdinfo, true),
            "fdinfo telemetry"
        );
        assert_eq!(
            telemetry_label(NpuTelemetry::Firmware, true),
            "firmware gpu_metrics"
        );
        // fdinfo exists but carries no busy-time counter (in-tree amdxdna).
        assert_eq!(
            telemetry_label(NpuTelemetry::Unavailable, true),
            "fdinfo utilization unavailable"
        );
        assert_eq!(
            telemetry_label(NpuTelemetry::Unavailable, false),
            "detected; fdinfo unavailable"
        );
    }

    #[test]
    fn unknown_client_readings_are_not_zero() {
        let mut client = NpuClient {
            pid: 10,
            name: "npu-app".into(),
            contexts: Some(1),
            memory_kib: Some(64),
            busy_percent: Some(37),
        };
        assert_eq!(client_cells(&client), ["10", "npu-app", "1", "64K", "37"]);
        client.contexts = None;
        client.memory_kib = None;
        client.busy_percent = None;
        assert_eq!(client_cells(&client), ["10", "npu-app", "—", "—", "N/A"]);
    }

    #[test]
    fn context_count_is_singular_for_one() {
        assert_eq!(context_text(Some(0)), "0 contexts");
        assert_eq!(context_text(Some(1)), "1 context");
        assert_eq!(context_text(Some(2)), "2 contexts");
        assert_eq!(context_text(None), "— contexts");
    }

    #[test]
    fn firmware_shows_clock_and_power_and_dims_zero() {
        let theme = Theme::load(DEFAULT_THEME);
        let busy = NpuFirmware {
            clock_mhz: Some(1802),
            power_w: Some(1.604),
        };
        let spans = firmware_spans(busy, &theme);
        assert_eq!(text(&spans), " 1802 MHz  1.60 W");
        assert_eq!(color(&spans, "1802 MHz"), theme.clock());
        let idle = NpuFirmware {
            clock_mhz: None,
            power_w: Some(0.0),
        };
        let spans = firmware_spans(idle, &theme);
        assert_eq!(text(&spans), " 0.00 W");
        assert_eq!(color(&spans, "0.00 W"), theme.label());
    }
}
