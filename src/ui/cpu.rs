use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{App, Section};
use crate::cpu::SystemMem;
use crate::gauge::{self, Kind};
use crate::theme::{SectionBox, UtilKind};

use super::{fmt_bytes, render_bar, section_block, stack};

const CPU_VALUE_WIDTH: usize = 15;

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let title = format!("CPU  {}", short_model(&app.cpu_model));
    let block = section_block(app, Section::Cpu, &title, SectionBox::Cpu);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.is_collapsed(Section::Cpu) {
        let line = Line::from(vec![
            Span::styled(
                format!(" {:>3.0}% ", app.cpu.cpu_percent.round()),
                Style::default().fg(app.theme.util_color(app.cpu.cpu_percent, UtilKind::Cpu)),
            ),
            Span::styled(
                format!(
                    "load {:.2} {:.2} {:.2}  ",
                    app.mem.load1, app.mem.load5, app.mem.load15
                ),
                Style::default().fg(app.theme.graph_text()),
            ),
            Span::styled(
                format!(
                    "MEM {:.1}G/{:.0}G  SWP {:.1}G/{:.0}G",
                    app.mem.mem_used_gb(),
                    app.mem.mem_total_gb(),
                    app.mem.swap_used_gb(),
                    app.mem.swap_total_gb()
                ),
                Style::default().fg(app.theme.proc_misc()),
            ),
        ]);
        f.render_widget(Paragraph::new(line), inner);
        return;
    }

    let w = inner.width as usize;
    // CPU bar, stats, MEM, SWP, memory activity, memory details, per-core grid.
    // The details need the full height.
    let core_rows = grid_dimensions(app.cpu.cores.len().max(1)).1 as u16;
    let details = u16::from(inner.height >= 6 + core_rows);
    let cores = inner.height.saturating_sub(5 + details);
    let rl = stack(inner, [1, 1, 1, 1, 1, details, cores]);

    // CPU aggregate bar (reserve same value field as MEM/SWP so tracks align)
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("CPU", Some(app.cpu.cpu_percent), w, Kind::Cpu)
                .with_value("", CPU_VALUE_WIDTH),
        )),
        rl[0],
    );

    // libamdgpu_top exposes CPU sensors only through an APU device.
    let cpu_sensors = app
        .active_apps()
        .find(|app| app.device_info.is_apu)
        .and_then(|app| app.stat.sensors.as_ref());
    let tctl = cpu_sensors.and_then(|sensors| sensors.tctl);
    let freq = cpu_sensors
        .and_then(|sensors| {
            sensors
                .all_cpu_core_freq_info
                .iter()
                .map(|core| core.cur)
                .max()
        })
        .filter(|&mhz| mhz > 0);
    let package_power = cpu_sensors
        .and_then(|sensors| sensors.average_power.as_ref())
        .map(|power| power.value);
    let mut spans = vec![
        Span::styled(
            format!(
                " {} ",
                freq.map_or_else(
                    || "—".into(),
                    |mhz| format!("{:.2} GHz", f64::from(mhz) / 1000.0)
                )
            ),
            Style::default().fg(app.theme.clock()),
        ),
        Span::styled(
            format!(
                " {} ",
                tctl.map_or_else(|| "—".into(), |temp| format!("{}°C", temp / 1000))
            ),
            Style::default().fg(app.theme.temp().sample(0.6)),
        ),
        Span::styled(
            format!(
                " {} ",
                package_power.map_or_else(|| "—".into(), |watts| format!("{watts}W"))
            ),
            Style::default().fg(app.theme.power()),
        ),
        Span::styled(
            format!(
                " load {:.2} {:.2} {:.2}",
                app.mem.load1, app.mem.load5, app.mem.load15
            ),
            Style::default().fg(app.theme.graph_text()),
        ),
    ];
    // The package fan lives on the controller, not on the APU's own sensors.
    if let Some(fan) = system_fan_text(app.system_fan_rpm) {
        spans.push(Span::styled(fan, Style::default().fg(app.theme.fan())));
    }
    let stats = Line::from(spans);
    f.render_widget(Paragraph::new(stats), rl[1]);

    // MEM + SWP bars with absolute numbers (fixed value field => aligned tracks)
    let mem_val = format!(
        "{} / {}",
        fmt_gb(app.mem.mem_used_gb()),
        fmt_gb(app.mem.mem_total_gb())
    );
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("MEM", Some(app.mem.mem_used_pct()), w, Kind::Mem)
                .with_value(&mem_val, CPU_VALUE_WIDTH),
        )),
        rl[2],
    );
    let swp_val = format!(
        "{} / {}",
        fmt_gb(app.mem.swap_used_gb()),
        fmt_gb(app.mem.swap_total_gb())
    );
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("SWP", Some(app.mem.swap_used_pct()), w, Kind::Mem)
                .with_value(&swp_val, CPU_VALUE_WIDTH),
        )),
        rl[3],
    );

    // per-core grid (btop-style)
    f.render_widget(
        Paragraph::new(memory_activity_text(&app.mem, w))
            .style(Style::default().fg(app.theme.graph_text())),
        rl[4],
    );
    f.render_widget(
        Paragraph::new(memory_detail_text(&app.mem))
            .style(Style::default().fg(app.theme.graph_text())),
        rl[5],
    );
    draw_core_grid(f, rl[6], app);
}

/// Grid dimensions: aim for <= 8 rows, columns grow with core count.
pub(super) fn grid_dimensions(n: usize) -> (usize, usize) {
    if n == 0 {
        return (1, 1);
    }
    let cols = n.div_ceil(8).max(1);
    let rows = n.div_ceil(cols);
    (cols, rows)
}

fn draw_core_grid(f: &mut Frame, area: Rect, app: &App) {
    let n = app.cpu.cores.len();
    if n == 0 || area.height == 0 {
        return;
    }
    let (cols, rows) = grid_dimensions(n);
    let col_areas = Layout::default()
        .direction(Direction::Horizontal)
        .spacing(2) // gutter between core columns
        .constraints(
            (0..cols)
                .map(|_| Constraint::Ratio(1, cols as u32))
                .collect::<Vec<_>>(),
        )
        .split(area);

    for c in 0..cols {
        let row_areas = Layout::default()
            .direction(Direction::Vertical)
            .constraints((0..rows).map(|_| Constraint::Length(1)).collect::<Vec<_>>())
            .split(col_areas[c]);
        for r in 0..rows {
            let idx = c * rows + r; // column-major like btop
            if idx >= n {
                continue;
            }
            let core = app.cpu.cores[idx];
            let pct = core.percent;
            let label = format!("C{}", core.id);
            let pct_s = format!("{pct:>3.0}%");
            let cell_w = col_areas[c].width as usize;
            // reserved: label field(4) + space + pct(4)
            let graph_w = cell_w.saturating_sub(9).max(1);
            let mut spans: Vec<Span<'static>> = vec![Span::styled(
                format!("{label:<3} "),
                Style::default().fg(app.theme.graph_text()),
            )];
            if let Some(g) = app.hist_cores.get(&core.id).and_then(|history| {
                history
                    .braille_graph(graph_w, 1, app.theme.cpu())
                    .into_iter()
                    .next()
            }) {
                spans.extend(g.spans);
            }
            spans.push(Span::styled(
                format!(" {pct_s}"),
                Style::default().fg(app.theme.util_color(pct, UtilKind::Cpu)),
            ));
            f.render_widget(Paragraph::new(Line::from(spans)), row_areas[r]);
        }
    }
}

/// Available RAM, stall time, and swap traffic, shortened to fit `width`.
fn memory_activity_text(mem: &SystemMem, width: usize) -> String {
    let activity = &mem.activity;
    let available = fmt_bytes(mem.mem_avail_kb.saturating_mul(1024));
    let pressure = activity
        .pressure
        .map_or_else(|| "—".into(), |percent| format!("{percent:.1}%"));
    let (swap, backing) = if mem.swap_total_kb == 0 {
        ("no swap".to_string(), String::new())
    } else {
        let rate = |bytes: Option<u64>| bytes.map_or_else(|| "—".into(), fmt_rate);
        let swap = format!(
            "swap in {} out {}",
            rate(activity.swap_rate.map(|rate| rate.incoming)),
            rate(activity.swap_rate.map(|rate| rate.outgoing))
        );
        let backing = activity.swap_backing.map_or_else(String::new, |backing| {
            activity.zram_bytes.map_or_else(
                || format!(" ({})", backing.label()),
                |ram| format!(" ({}, {} RAM)", backing.label(), fmt_bytes(ram)),
            )
        });
        (swap, backing)
    };
    [
        format!(" avail {available}  pressure 10s {pressure}  {swap}{backing}"),
        format!(" avail {available}  PSI10 {pressure}  {swap}{backing}"),
    ]
    .into_iter()
    .find(|text| text.chars().count() <= width)
    .unwrap_or_else(|| format!(" avail {available}  PSI10 {pressure}  {swap}"))
}

fn memory_detail_text(mem: &SystemMem) -> String {
    let size =
        |kb: Option<u64>| kb.map_or_else(|| "—".into(), |kb| fmt_bytes(kb.saturating_mul(1024)));
    let mut text = format!(
        " shared {}  cached {}  dirty {}",
        size(mem.shared_kb),
        size(mem.cached_kb),
        size(mem.dirty_kb)
    );
    for mount in &mem.activity.tmpfs {
        text.push_str(&format!(
            "  {} {}/{}",
            mount.path,
            fmt_bytes(mount.used_bytes),
            fmt_bytes(mount.total_bytes)
        ));
    }
    text
}

fn fmt_rate(bytes_per_second: u64) -> String {
    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    if bytes_per_second < MIB {
        format!("{}K/s", bytes_per_second / KIB)
    } else {
        format!("{}/s", fmt_bytes(bytes_per_second))
    }
}

fn fmt_gb(gb: f64) -> String {
    format!("{gb:.1}G")
}

/// Fan report for the CPU stats row: the speed the tachometer measures. A
/// machine with no readable system fan gets nothing at all, because a permanent
/// dash would only be noise.
///
/// The controller's `fanN_target` is deliberately not shown. It is the setpoint
/// of a closed-loop mode the host has to opt into, not the automatic policy
/// that is actually driving the fan, so it stays fixed while the measured speed
/// moves (926 here, against a measured range of 0-1422).
fn system_fan_text(rpm: Option<u32>) -> Option<String> {
    rpm.map(|rpm| format!("  fan {rpm}RPM"))
}

fn short_model(s: &str) -> String {
    let s = s.split(" w/").next().unwrap_or(s);
    s.replace("AMD ", "")
        .replace("Processor", "")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        fmt_gb, fmt_rate, grid_dimensions, memory_activity_text, memory_detail_text, short_model,
        system_fan_text,
    };
    use crate::cpu::SystemMem;
    use crate::memory::{MemoryActivity, SwapBacking, SwapRate, Tmpfs};

    const GIB: u64 = 1 << 30;

    fn busy_memory() -> SystemMem {
        SystemMem {
            mem_avail_kb: 15 << 20,
            swap_total_kb: 1,
            shared_kb: Some(2 << 20),
            cached_kb: Some(60 << 20),
            dirty_kb: None,
            activity: MemoryActivity {
                pressure: Some(1.25),
                swap_rate: Some(SwapRate {
                    incoming: 3 << 20,
                    outgoing: 340 << 10,
                }),
                swap_backing: Some(SwapBacking::Both),
                zram_bytes: Some(19 * GIB),
                tmpfs: vec![Tmpfs {
                    path: "/tmp",
                    used_bytes: 6 * GIB,
                    total_bytes: 62 * GIB,
                }],
                ..MemoryActivity::default()
            },
            ..SystemMem::default()
        }
    }

    #[test]
    fn memory_activity_is_shortened_to_fit() {
        let memory = busy_memory();
        assert_eq!(
            memory_activity_text(&memory, 98),
            " avail 15.0G  pressure 10s 1.2%  swap in 3M/s out 340K/s (zram+disk, 19.0G RAM)"
        );
        assert_eq!(
            memory_activity_text(&memory, 78),
            " avail 15.0G  PSI10 1.2%  swap in 3M/s out 340K/s (zram+disk, 19.0G RAM)"
        );
        assert_eq!(
            memory_activity_text(&memory, 58),
            " avail 15.0G  PSI10 1.2%  swap in 3M/s out 340K/s"
        );
    }

    #[test]
    fn unknown_memory_activity_is_not_zero() {
        let memory = SystemMem {
            swap_total_kb: 1,
            ..SystemMem::default()
        };
        assert_eq!(
            memory_activity_text(&memory, 78),
            " avail 0M  pressure 10s —  swap in — out —"
        );
        assert!(memory_activity_text(&SystemMem::default(), 78).ends_with("no swap"));
    }

    #[test]
    fn memory_details_list_only_tmpfs_mounts() {
        assert_eq!(
            memory_detail_text(&busy_memory()),
            " shared 2.0G  cached 60.0G  dirty —  /tmp 6.0G/62.0G"
        );
        assert_eq!(fmt_rate(1023), "0K/s");
    }

    #[test]
    fn core_grid_keeps_at_most_eight_rows() {
        assert_eq!(grid_dimensions(0), (1, 1));
        assert_eq!(grid_dimensions(8), (1, 8));
        assert_eq!(grid_dimensions(9), (2, 5));
        assert_eq!(grid_dimensions(32), (4, 8));
    }

    #[test]
    fn gigabyte_formatting_uses_one_decimal_place() {
        assert_eq!(fmt_gb(1.25), "1.2G");
    }

    #[test]
    fn cpu_names_are_shortened_for_the_layout() {
        assert_eq!(
            short_model("AMD Ryzen AI MAX+ 395 w/ Radeon Graphics"),
            "Ryzen AI MAX+ 395"
        );
    }

    #[test]
    fn fan_report_shows_the_measured_speed() {
        assert_eq!(
            system_fan_text(Some(1225)).as_deref(),
            Some("  fan 1225RPM")
        );
    }

    #[test]
    fn a_parked_fan_reports_zero_instead_of_disappearing() {
        assert_eq!(system_fan_text(Some(0)).as_deref(), Some("  fan 0RPM"));
    }

    #[test]
    fn a_machine_without_a_system_fan_shows_no_fan_field() {
        assert_eq!(system_fan_text(None), None);
    }
}
