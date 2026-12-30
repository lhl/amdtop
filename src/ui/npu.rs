use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table};

use crate::app::{App, NpuFirmware, NpuTelemetry, Section};
use crate::gauge::{self, Kind};
use crate::theme::{SectionBox, UtilKind};

use super::{render_bar, section_block, stack};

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
            Span::styled(" fw ", Style::default().fg(app.theme.graph_text())),
            Span::styled(firmware, Style::default().fg(app.theme.proc_misc())),
        ])),
        left[1],
    );
    let bdf = npu.map_or("unknown", |npu| npu.bdf.as_str());
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" bdf ", Style::default().fg(app.theme.graph_text())),
            Span::styled(bdf, Style::default().fg(app.theme.proc_misc())),
        ])),
        left[2],
    );
    let telemetry = telemetry_label(app.npu_telemetry, fdinfo_supported);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(" {telemetry}"),
            Style::default().fg(app.theme.graph_text()),
        ))),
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
    if let Some(text) = app.npu_firmware.map(firmware_text) {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {text}"),
                Style::default().fg(app.theme.graph_text()),
            ))),
            right[2],
        );
    }

    let engine_counter = npu.is_some_and(|n| n.engine_counter);
    let rows: Vec<Row> = app
        .active_apps()
        .flat_map(|a| a.stat.xdna_fdinfo.proc_usage.iter())
        .map(|pu| {
            Row::new(vec![
                pu.pid.to_string(),
                pu.name.chars().take(24).collect::<String>(),
                pu.ids_count.to_string(),
                if pu.ids_count > 0 {
                    format!("{}K", pu.usage.total_memory)
                } else {
                    "—".into()
                },
                process_npu_text(engine_counter, pu.usage.npu),
            ])
        })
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
            Paragraph::new(Line::from(Span::styled(
                msg,
                Style::default().fg(app.theme.graph_text()),
            ))),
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

/// Per-context NPU share. Without a fdinfo busy-time counter the share is
/// unknown, even when the device-level gauge falls back to gpu_metrics.
fn process_npu_text(engine_counter: bool, npu: i64) -> String {
    if engine_counter {
        npu.max(0).to_string()
    } else {
        "N/A".to_string()
    }
}

fn firmware_text(firmware: NpuFirmware) -> String {
    [
        firmware.clock_mhz.map(|clock| format!("{clock} MHz")),
        firmware.power_w.map(|power| format!("{power:.2} W")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("  ")
}

pub(super) fn process_count(app: &App) -> usize {
    app.active_apps()
        .map(|a| a.stat.xdna_fdinfo.proc_usage.len())
        .sum()
}

fn context_text(count: usize) -> String {
    format!("{count} context{}", if count == 1 { "" } else { "s" })
}

fn npu_ctx_count(app: &App) -> usize {
    app.active_apps()
        .flat_map(|a| &a.stat.xdna_fdinfo.proc_usage)
        .map(|process| process.ids_count)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::{context_text, firmware_text, process_npu_text, telemetry_label};
    use crate::app::{NpuFirmware, NpuTelemetry};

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
    fn process_npu_share_is_unknown_without_an_engine_counter() {
        assert_eq!(process_npu_text(true, 37), "37");
        assert_eq!(process_npu_text(true, -1), "0");
        // Memory-only fdinfo cannot attribute NPU time to a context.
        assert_eq!(process_npu_text(false, 0), "N/A");
    }

    #[test]
    fn context_count_is_singular_for_one() {
        assert_eq!(context_text(0), "0 contexts");
        assert_eq!(context_text(1), "1 context");
        assert_eq!(context_text(2), "2 contexts");
    }

    #[test]
    fn firmware_text_shows_clock_and_power() {
        let fw = NpuFirmware {
            clock_mhz: Some(1802),
            power_w: Some(1.604),
        };
        assert_eq!(firmware_text(fw), "1802 MHz  1.60 W");
        let fw = NpuFirmware {
            power_w: None,
            ..fw
        };
        assert_eq!(firmware_text(fw), "1802 MHz");
    }
}
