use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table};

use crate::app::{App, Section};
use crate::theme::SectionBox;

use super::section_block;

pub(super) fn draw(f: &mut Frame, area: Rect, app: &mut App) {
    let total: usize = app
        .active_apps()
        .map(|a| a.stat.fdinfo.proc_usage.len())
        .sum();
    // Borders and the header take three rows.
    let page = usize::from(area.height.saturating_sub(3));
    let first = app.process_scroll.fit(total, page);
    let app = &*app;

    let title = if app.is_collapsed(Section::Processes) {
        "PROCESSES".to_string()
    } else {
        process_title(first, page, total)
    };
    let block = section_block(app, Section::Processes, &title, SectionBox::Proc);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.is_collapsed(Section::Processes) {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {total} processes "),
                Style::default().fg(app.theme.graph_text()),
            ))),
            inner,
        );
        return;
    }

    let header = Row::new(vec![
        "GPU", "PID", "NAME", "MEM", "VRAM", "GTT", "GFX%", "COMP%", "DMA%", "CPU%",
    ])
    .style(
        Style::default()
            .fg(app.theme.proc_misc())
            .add_modifier(Modifier::BOLD),
    );
    let rows: Vec<Row> = app
        .gpus
        .iter()
        .enumerate()
        .filter_map(|(gi, gpu)| gpu.app.as_ref().map(|gpu_app| (gi, gpu_app)))
        .flat_map(|(gi, a)| {
            a.stat.fdinfo.proc_usage.iter().map(move |pu| {
                let gpu_activity = [pu.usage.gfx, pu.usage.compute, pu.usage.dma]
                    .into_iter()
                    .max()
                    .unwrap_or(0)
                    .clamp(0, 100) as f64;
                Row::new(vec![
                    gi.to_string(),
                    pu.pid.to_string(),
                    pu.name.chars().take(24).collect::<String>(),
                    fmt_kib(app.process_rss_kb(pu.pid)),
                    fmt_kib(Some(pu.usage.vram_usage)),
                    fmt_kib(Some(pu.usage.gtt_usage)),
                    pu.usage.gfx.to_string(),
                    pu.usage.compute.to_string(),
                    pu.usage.dma.to_string(),
                    pu.usage.cpu.to_string(),
                ])
                .style(Style::default().fg(app.theme.process().sample(gpu_activity / 100.0)))
            })
        })
        .skip(first)
        .take(page)
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(4),
            Constraint::Length(7),
            Constraint::Min(20),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(6),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(6),
        ],
    )
    .header(header);
    f.render_widget(table, inner);
}

fn process_title(first: usize, page: usize, total: usize) -> String {
    if total <= page {
        return "PROCESSES".to_string();
    }
    let last = (first + page).min(total);
    format!("PROCESSES {}-{last}/{total}", first + 1)
}

fn fmt_kib(kib: Option<u64>) -> String {
    const KIB_PER_MIB: u64 = 1 << 10;
    const KIB_PER_GIB: u64 = 1 << 20;

    let Some(kib) = kib else {
        return "-".to_string();
    };
    if kib >= KIB_PER_GIB {
        format!("{:.1}G", kib as f64 / KIB_PER_GIB as f64)
    } else {
        format!("{}M", kib / KIB_PER_MIB)
    }
}

#[cfg(test)]
mod tests {
    use super::{fmt_kib, process_title};

    #[test]
    fn title_shows_the_visible_range_only_when_rows_are_hidden() {
        assert_eq!(process_title(0, 10, 10), "PROCESSES");
        assert_eq!(process_title(0, 10, 30), "PROCESSES 1-10/30");
        assert_eq!(process_title(25, 10, 30), "PROCESSES 26-30/30");
    }

    #[test]
    fn memory_columns_use_compact_binary_units() {
        assert_eq!(fmt_kib(Some(512 << 10)), "512M");
        assert_eq!(fmt_kib(Some(3 << 20)), "3.0G");
        assert_eq!(fmt_kib(None), "-");
    }
}
