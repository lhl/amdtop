use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{App, CpuSensors, Section};
use crate::cpu::SystemMem;
use crate::gauge::{self, Kind};
use crate::theme::{SectionBox, Theme, UtilKind};

use crate::units::{fmt_bytes, fmt_rate};

use super::{label, render_bar, section_block, stack, temperature, value};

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
                app.mem.load.map_or_else(
                    || "load —  ".into(),
                    |[one, five, fifteen]| format!("load {one:.2} {five:.2} {fifteen:.2}  "),
                ),
                Style::default().fg(app.theme.graph_text()),
            ),
            Span::styled(
                format!(
                    "MEM {}/{}  SWP {}/{}",
                    fmt_gb(app.mem.mem_used_kb(), 1),
                    fmt_gb(app.mem.mem_total_kb, 0),
                    fmt_gb(app.mem.swap_used_kb(), 1),
                    fmt_gb(app.mem.swap_total_kb, 0)
                ),
                Style::default().fg(app.theme.proc_misc()),
            ),
        ]);
        f.render_widget(Paragraph::new(line), inner);
        return;
    }

    let w = inner.width as usize;
    // CPU bar, stats, MEM, SWP, memory activity, per-core grid.
    let cores = inner.height.saturating_sub(5);
    let rl = stack(inner, [1, 1, 1, 1, 1, cores]);

    // CPU aggregate bar (reserve same value field as MEM/SWP so tracks align)
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("CPU", Some(app.cpu.cpu_percent), w, Kind::Cpu)
                .with_value("", CPU_VALUE_WIDTH),
        )),
        rl[0],
    );

    f.render_widget(
        Paragraph::new(Line::from(stats(
            &app.cpu_sensors(),
            &app.mem,
            app.cpu.cores.len(),
            app.system_fan_rpm,
            &app.theme,
        ))),
        rl[1],
    );

    // MEM + SWP bars with absolute numbers (fixed value field => aligned tracks)
    let mem_val = format!(
        "{} / {}",
        fmt_gb(app.mem.mem_used_kb(), 1),
        fmt_gb(app.mem.mem_total_kb, 1)
    );
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("MEM", app.mem.mem_used_pct(), w, Kind::Mem)
                .with_value(&mem_val, CPU_VALUE_WIDTH),
        )),
        rl[2],
    );
    let swp_val = format!(
        "{} / {}",
        fmt_gb(app.mem.swap_used_kb(), 1),
        fmt_gb(app.mem.swap_total_kb, 1)
    );
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("SWP", app.mem.swap_used_pct(), w, Kind::Mem)
                .with_value(&swp_val, CPU_VALUE_WIDTH),
        )),
        rl[3],
    );

    f.render_widget(
        Paragraph::new(Line::from(memory_activity(&app.mem, w, &app.theme))),
        rl[4],
    );

    // per-core grid (btop-style)
    draw_core_grid(f, rl[5], app);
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

fn stats(
    sensors: &CpuSensors,
    mem: &SystemMem,
    cores: usize,
    fan_rpm: Option<u32>,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let clock = sensors
        .frequency_mhz
        .map(|mhz| format!("{:.2} GHz", f64::from(mhz) / 1000.0));
    let power = sensors.power_watts.map(|watts| format!("{watts}W"));
    let mut spans = vec![
        label(" ", theme),
        value(clock, theme.clock(), theme),
        label("  ", theme),
        temperature(sensors.temperature_celsius, theme),
        label("  ", theme),
        value(power, theme.power(), theme),
    ];
    spans.push(label("  load ", theme));
    match mem.load {
        Some(loads) => {
            for (index, load) in loads.into_iter().enumerate() {
                if index > 0 {
                    spans.push(label(" ", theme));
                }
                let color = load_color(load, cores, theme);
                spans.push(value(Some(format!("{load:.2}")), color, theme));
            }
        }
        None => spans.push(label("—", theme)),
    }
    // The package fan lives on the controller, not on the APU's own sensors.
    if let Some(fan) = system_fan_text(fan_rpm) {
        spans.push(label("  fan ", theme));
        spans.push(value(Some(fan), theme.fan(), theme));
    }
    spans
}

/// Highlight more runnable tasks than logical CPUs.
fn load_color(load: f64, cores: usize, theme: &Theme) -> Color {
    let cores = cores as f64;
    if cores == 0.0 || load < cores {
        theme.main_fg()
    } else if load < 2.0 * cores {
        theme.warning()
    } else {
        theme.critical()
    }
}

fn available_color(available: Option<u64>, total: Option<u64>, theme: &Theme) -> Color {
    let (Some(available), Some(total)) = (available, total) else {
        return theme.clock();
    };
    let percent = available as f64 * 100.0 / total.max(1) as f64;
    if percent > 10.0 {
        theme.clock()
    } else if percent > 5.0 {
        theme.warning()
    } else {
        theme.critical()
    }
}

fn pressure_color(percent: f64, theme: &Theme) -> Color {
    if percent < 0.05 {
        theme.label()
    } else if percent < 1.0 {
        theme.main_fg()
    } else if percent < 10.0 {
        theme.warning()
    } else {
        theme.critical()
    }
}

/// The memory row, shortened to fit `width`: first the labels, then without
/// zram.
fn memory_activity(mem: &SystemMem, width: usize, theme: &Theme) -> Vec<Span<'static>> {
    let full = memory_spans(mem, false, true, theme);
    if Line::from(full.clone()).width() <= width {
        return full;
    }
    let short = memory_spans(mem, true, true, theme);
    if Line::from(short.clone()).width() <= width {
        return short;
    }
    memory_spans(mem, true, false, theme)
}

/// Available RAM, highlighted like the clock, then RAM used by zram, stall
/// time, and swap traffic. The rates come last because their width changes
/// most.
fn memory_spans(mem: &SystemMem, short: bool, zram: bool, theme: &Theme) -> Vec<Span<'static>> {
    let activity = &mem.activity;
    let available = mem
        .mem_avail_kb
        .map(|kib| fmt_bytes(kib.saturating_mul(1024)));
    let mut spans = vec![
        label(" avail ", theme),
        value(
            available,
            available_color(mem.mem_avail_kb, mem.mem_total_kb, theme),
            theme,
        ),
    ];
    let swap = mem.swap_total_kb.is_some_and(|total| total > 0);
    if let Some(ram) = activity.zram_bytes.filter(|_| swap && zram) {
        spans.push(label("  zram ", theme));
        spans.push(value(Some(fmt_bytes(ram)), theme.main_fg(), theme));
    }
    let pressure = if short { "  PSI10 " } else { "  pressure " };
    spans.push(label(pressure, theme));
    spans.push(value(
        activity.pressure.map(|percent| format!("{percent:.1}%")),
        pressure_color(activity.pressure.unwrap_or(0.0), theme),
        theme,
    ));
    if swap {
        for (name, rate) in [
            (
                if short { "  in " } else { "  swap in " },
                activity.swap_rate.map(|rate| rate.incoming),
            ),
            (" out ", activity.swap_rate.map(|rate| rate.outgoing)),
        ] {
            let moving = rate.is_some_and(|rate| rate > 0);
            let color = if moving {
                theme.main_fg()
            } else {
                theme.label()
            };
            spans.push(label(name, theme));
            spans.push(value(rate.map(fmt_rate), color, theme));
        }
    }
    spans
}

fn fmt_gb(kib: Option<u64>, decimals: usize) -> String {
    kib.map_or_else(
        || "—".into(),
        |kib| format!("{:.decimals$}G", kib as f64 / 1_048_576.0),
    )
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
    rpm.map(|rpm| format!("{rpm}RPM"))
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
        available_color, fmt_gb, grid_dimensions, load_color, memory_activity, pressure_color,
        short_model, stats, system_fan_text,
    };
    use crate::app::CpuSensors;
    use crate::cpu::SystemMem;
    use crate::memory::{MemoryActivity, SwapRate};
    use crate::theme::Theme;
    use crate::ui::spans::{color, text};

    const GIB: u64 = 1 << 30;

    fn busy_memory() -> SystemMem {
        SystemMem {
            mem_total_kb: Some(125 << 20),
            mem_avail_kb: Some(15 << 20),
            swap_total_kb: Some(1),
            activity: MemoryActivity {
                pressure: Some(1.25),
                swap_rate: Some(SwapRate {
                    incoming: 3 << 20,
                    outgoing: 340 << 10,
                }),
                zram_bytes: Some(19 * GIB),
                ..MemoryActivity::default()
            },
            ..SystemMem::default()
        }
    }

    fn theme() -> Theme {
        Theme::load("tokyo-night")
    }

    #[test]
    fn memory_activity_fits_a_narrow_terminal() {
        let mut memory = busy_memory();
        assert_eq!(
            text(&memory_activity(&memory, 78, &theme())),
            " avail 15.0G  zram 19.0G  pressure 1.2%  swap in 3M/s out 340K/s"
        );

        memory.mem_avail_kb = Some(125 << 20);
        memory.activity.zram_bytes = Some(120 * GIB);
        memory.activity.pressure = Some(100.0);
        memory.activity.swap_rate = Some(SwapRate {
            incoming: 1023 << 10,
            outgoing: 1023 << 10,
        });
        assert!(text(&memory_activity(&memory, 78, &theme())).len() <= 78);
    }

    #[test]
    fn a_narrow_memory_row_keeps_both_swap_rates() {
        let memory = busy_memory();
        assert_eq!(
            text(&memory_activity(&memory, 58, &theme())),
            " avail 15.0G  zram 19.0G  PSI10 1.2%  in 3M/s out 340K/s"
        );
        assert_eq!(
            text(&memory_activity(&memory, 50, &theme())),
            " avail 15.0G  PSI10 1.2%  in 3M/s out 340K/s"
        );
    }

    #[test]
    fn unknown_memory_activity_is_not_zero() {
        let memory = SystemMem {
            swap_total_kb: Some(1),
            ..SystemMem::default()
        };
        assert_eq!(
            text(&memory_activity(&memory, 78, &theme())),
            " avail —  pressure —  swap in — out —"
        );
    }

    #[test]
    fn swap_rates_are_hidden_without_swap() {
        assert_eq!(
            text(&memory_activity(
                &SystemMem {
                    swap_total_kb: Some(0),
                    ..SystemMem::default()
                },
                78,
                &theme()
            )),
            " avail —  pressure —"
        );
    }

    #[test]
    fn memory_values_stand_out_only_when_they_matter() {
        let theme = theme();
        let mut memory = busy_memory();
        memory.activity.pressure = Some(0.0);
        memory.activity.swap_rate = Some(SwapRate {
            incoming: 0,
            outgoing: 3 << 20,
        });
        let idle = memory_activity(&memory, 78, &theme);
        assert_eq!(color(&idle, " avail "), theme.label());
        assert_eq!(color(&idle, "15.0G"), theme.clock());
        assert_eq!(color(&idle, "0.0%"), theme.label());
        assert_eq!(color(&idle, "0K/s"), theme.label());
        assert_eq!(color(&idle, "3M/s"), theme.main_fg());

        memory.mem_avail_kb = Some(5 << 20);
        memory.activity.pressure = Some(25.0);
        let stalled = memory_activity(&memory, 78, &theme);
        assert_eq!(color(&stalled, "5.0G"), theme.critical());
        assert_eq!(color(&stalled, "25.0%"), theme.critical());
    }

    #[test]
    fn stats_dim_labels_and_color_heat() {
        let theme = theme();
        let sensors = CpuSensors {
            frequency_mhz: Some(5030),
            temperature_celsius: Some(100),
            power_watts: None,
        };
        let memory = SystemMem {
            load: Some([40.0, 7.11, 6.69]),
            ..SystemMem::default()
        };
        let spans = stats(&sensors, &memory, 32, Some(1002), &theme);
        assert_eq!(
            text(&spans),
            " 5.03 GHz  100°C  —  load 40.00 7.11 6.69  fan 1002RPM"
        );
        assert_eq!(color(&spans, "  load "), theme.label());
        assert_eq!(color(&spans, "  fan "), theme.label());
        assert_eq!(color(&spans, "—"), theme.label());
        assert_eq!(color(&spans, "100°C"), theme.temp().sample(1.0));
        assert_eq!(color(&spans, "40.00"), theme.warning());
        assert_eq!(color(&spans, "7.11"), theme.main_fg());
    }

    #[test]
    fn warning_levels() {
        let theme = theme();
        for (pressure, expected) in [
            (0.0, theme.label()),
            (0.5, theme.main_fg()),
            (1.0, theme.warning()),
            (9.9, theme.warning()),
            (10.0, theme.critical()),
        ] {
            assert_eq!(pressure_color(pressure, &theme), expected, "{pressure}");
        }
        for (available, expected) in [
            (11, theme.clock()),
            (10, theme.warning()),
            (5, theme.critical()),
        ] {
            assert_eq!(
                available_color(Some(available), Some(100), &theme),
                expected,
                "{available}"
            );
        }
        for (load, expected) in [
            (31.9, theme.main_fg()),
            (32.0, theme.warning()),
            (64.0, theme.critical()),
        ] {
            assert_eq!(load_color(load, 32, &theme), expected, "{load}");
        }
        assert_eq!(load_color(1.0, 0, &theme), theme.main_fg());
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
        assert_eq!(fmt_gb(Some(5 << 18), 1), "1.2G");
        assert_eq!(fmt_gb(None, 1), "—");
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
        assert_eq!(system_fan_text(Some(1225)).as_deref(), Some("1225RPM"));
    }

    #[test]
    fn a_parked_fan_reports_zero_instead_of_disappearing() {
        assert_eq!(system_fan_text(Some(0)).as_deref(), Some("0RPM"));
    }

    #[test]
    fn a_machine_without_a_system_fan_shows_no_fan_field() {
        assert_eq!(system_fan_text(None), None);
    }
}
