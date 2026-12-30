use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Padding, Paragraph};

use crate::theme::Theme;

const KEYS: &[(&str, &str)] = &[
    ("q / Esc / Ctrl+C", "quit"),
    ("Tab / Shift+Tab", "move between sections"),
    ("Space / Enter", "collapse / expand"),
    ("Up / Down, k / j", "scroll processes"),
    ("PgUp / PgDn", "scroll by page"),
    ("Home / End", "first / last process"),
    ("s / S", "change sort column"),
    ("d", "reverse sort"),
    ("a", "GPU / all processes"),
    ("m", "engine / memory view"),
    ("t / T", "change theme"),
    ("b / B", "change block style"),
    ("g", "toggle background"),
    ("r", "rediscover devices"),
    ("?", "toggle this help"),
];
const KEY_WIDTH: usize = 17;
const COLUMN_WIDTH: usize = 39;

pub(super) fn draw(f: &mut Frame, theme: &Theme) {
    let screen = f.area();
    // Borders, the version, and blank lines around it and above the keys.
    let spaced = |rows: usize| rows + 6 <= usize::from(screen.height);
    let columns = if spaced(KEYS.len()) || screen.width < 80 {
        1
    } else {
        2
    };
    let rows = KEYS.len().div_ceil(columns);
    let blank = usize::from(spaced(rows));
    // Two columns need all 80 columns, so only one gets side margins.
    let margin = if columns == 1 { 1 } else { 0 };
    let area = centered(
        screen,
        (COLUMN_WIDTH * columns + 3 * margin + 2) as u16,
        (rows + 3 * blank + 3) as u16,
    );
    let mut style = Style::default().fg(theme.main_fg());
    if let Some(bg) = theme.main_bg() {
        style = style.bg(bg);
    }
    let key_style = Style::default()
        .fg(theme.hi_fg())
        .add_modifier(Modifier::BOLD);
    let action_width = COLUMN_WIDTH - KEY_WIDTH - 1;
    let keys = (0..rows).map(|row| {
        KEYS.iter()
            .skip(row)
            .step_by(rows)
            .flat_map(|(key, action)| {
                [
                    Span::styled(format!(" {key:<KEY_WIDTH$}"), key_style),
                    Span::raw(format!("{action:<action_width$}")),
                ]
            })
            .collect::<Line>()
    });
    let version = Line::styled(
        concat!(
            " v",
            env!("CARGO_PKG_VERSION"),
            "  ",
            env!("CARGO_PKG_REPOSITORY")
        ),
        Style::default().fg(theme.inactive_fg()),
    );
    let spacer = || std::iter::repeat_n(Line::default(), blank);
    let lines: Vec<_> = spacer()
        .chain(keys)
        .chain(spacer())
        .chain([version])
        .collect();
    f.render_widget(Clear, area);
    f.render_widget(
        Paragraph::new(lines).style(style).block(
            Block::default()
                .borders(Borders::ALL)
                .padding(Padding::left(margin as u16))
                .border_set(border::ROUNDED)
                .border_style(Style::default().fg(theme.hi_fg()))
                .title(" Keys ")
                .title_bottom(Line::from(" Esc to close ").right_aligned()),
        ),
        area,
    );
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;

    use super::{KEYS, centered, draw};
    use crate::theme::{DEFAULT_THEME, Theme};

    #[test]
    fn help_lists_every_key_in_full() {
        for (width, height) in [(80, 24), (80, 12), (44, 24)] {
            check_help(width, height);
        }
    }

    fn check_help(width: u16, height: u16) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        let theme = Theme::load(DEFAULT_THEME);
        terminal.draw(|f| draw(f, &theme)).expect("draw help");
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        assert!(text.contains(" Esc to close "));
        assert!(text.contains(concat!("v", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains("https://github.com/lhl/amdtop"));
        for (key, action) in KEYS {
            assert!(text.contains(key), "{key}");
            assert!(text.contains(action), "{action}");
        }
    }

    #[test]
    fn overlay_is_centered_and_fits_small_terminals() {
        assert_eq!(
            centered(Rect::new(0, 0, 80, 24), 60, 10),
            Rect::new(10, 7, 60, 10)
        );
        assert_eq!(
            centered(Rect::new(0, 0, 20, 5), 60, 10),
            Rect::new(0, 0, 20, 5)
        );
    }
}
