use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::theme::Theme;

const KEYS: &[(&str, &str)] = &[
    ("q / Esc / Ctrl+C", "quit"),
    ("Tab / Shift+Tab", "move between sections"),
    ("Space / Enter", "collapse / expand section"),
    ("Up / Down, k / j", "scroll processes"),
    ("PgUp / PgDn", "scroll processes by page"),
    ("Home / End", "first / last process"),
    ("s / S", "next / previous sort column"),
    ("d", "reverse sort"),
    ("t / T", "next / previous theme"),
    ("b / B", "next / previous block style"),
    ("g", "toggle theme / terminal background"),
    ("r", "rediscover devices"),
    ("?", "toggle this help"),
];
const KEY_WIDTH: usize = 18;
const WIDTH: u16 = 58;

pub(super) fn draw(f: &mut Frame, theme: &Theme) {
    let area = centered(f.area(), WIDTH, KEYS.len() as u16 + 2);
    let mut style = Style::default().fg(theme.main_fg());
    if let Some(bg) = theme.main_bg() {
        style = style.bg(bg);
    }
    let lines = KEYS
        .iter()
        .map(|(key, action)| {
            Line::from(vec![
                Span::styled(
                    format!(" {key:<KEY_WIDTH$}"),
                    Style::default()
                        .fg(theme.hi_fg())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(*action),
            ])
        })
        .collect::<Vec<_>>();
    f.render_widget(Clear, area);
    f.render_widget(
        Paragraph::new(lines).style(style).block(
            Block::default()
                .borders(Borders::ALL)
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
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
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
