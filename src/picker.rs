use crate::deck::{Deck, Msg, state_text};
use crate::service::{Account, Service, State};
use anyhow::Result;
use ratatui::crossterm::cursor::MoveToColumn;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListState, Paragraph};
use ratatui::{Frame, TerminalOptions, Viewport};
use std::io::stdout;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

const DIM: Style = Style::new().fg(Color::DarkGray);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MIN_ROWS: usize = 12;

pub fn pick(deck: &mut Deck, rx: &Receiver<Msg>) -> Result<Option<(Service, Account)>> {
    let (_, screen) = ratatui::crossterm::terminal::size()?;
    let wanted = deck.visible().len().max(MIN_ROWS) + 1;
    let height = wanted.min(usize::from(screen.saturating_sub(1)).max(2)) as u16;
    let mut terminal = ratatui::try_init_with_options(TerminalOptions {
        viewport: Viewport::Inline(height),
    })?;
    let result = execute!(stdout(), EnableMouseCapture)
        .map_err(Into::into)
        .and_then(|()| run(&mut terminal, deck, rx));
    let _ = execute!(stdout(), DisableMouseCapture);
    let _ = terminal.clear();
    let _ = execute!(stdout(), MoveToColumn(0));
    ratatui::restore();
    result
}

fn run(
    terminal: &mut ratatui::DefaultTerminal,
    deck: &mut Deck,
    rx: &Receiver<Msg>,
) -> Result<Option<(Service, Account)>> {
    let start = Instant::now();
    let mut list = ListState::default();
    let mut area = Rect::default();
    loop {
        while let Ok(msg) = rx.try_recv() {
            deck.apply(msg);
        }
        let tick = start.elapsed().as_millis() as usize / 80;
        terminal.draw(|f| area = draw(f, deck, &mut list, SPINNER[tick % SPINNER.len()]))?;
        if !event::poll(Duration::from_millis(40))? {
            continue;
        }
        let accept = match event::read()? {
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                match k.code {
                    KeyCode::Esc => return Ok(None),
                    KeyCode::Char('c' | 'g' | 'd') if ctrl => return Ok(None),
                    KeyCode::Enter => true,
                    KeyCode::Down | KeyCode::Tab => {
                        deck.move_by(1);
                        false
                    }
                    KeyCode::Up | KeyCode::BackTab => {
                        deck.move_by(-1);
                        false
                    }
                    KeyCode::Char('n' | 'j') if ctrl => {
                        deck.move_by(1);
                        false
                    }
                    KeyCode::Char('p' | 'k') if ctrl => {
                        deck.move_by(-1);
                        false
                    }
                    KeyCode::Char('u') if ctrl => {
                        deck.filter.clear();
                        deck.clamp();
                        false
                    }
                    KeyCode::Backspace => {
                        deck.filter.pop();
                        deck.clamp();
                        false
                    }
                    KeyCode::Char(c) if !ctrl => {
                        deck.filter.push(c);
                        (deck.cursor, deck.moved) = (0, false);
                        false
                    }
                    _ => false,
                }
            }
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollDown => {
                    deck.move_by(1);
                    false
                }
                MouseEventKind::ScrollUp => {
                    deck.move_by(-1);
                    false
                }
                MouseEventKind::Down(MouseButton::Left)
                    if area.contains(Position::new(m.column, m.row)) =>
                {
                    let row = list.offset() + usize::from(m.row - area.y);
                    let hit = row < deck.visible().len();
                    if hit {
                        (deck.cursor, deck.moved) = (row, true);
                    }
                    hit
                }
                _ => false,
            },
            _ => false,
        };
        if accept && let Some((g, r)) = deck.visible().get(deck.cursor) {
            return Ok(Some((g.service.clone(), r.account.clone())));
        }
    }
}

fn draw(f: &mut Frame, deck: &Deck, state: &mut ListState, spinner: &'static str) -> Rect {
    let [prompt, body] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(f.area());
    let mark = if deck.pending() { spinner } else { "›" };
    let line = Line::from(vec![
        Span::styled(format!("{mark} "), Style::new().fg(Color::Cyan)),
        Span::raw(deck.filter.as_str()),
    ]);
    f.render_widget(Paragraph::new(line), prompt);
    let x = prompt.x + 2 + deck.filter.width() as u16;
    f.set_cursor_position((x.min(prompt.right().saturating_sub(1)), prompt.y));

    let rows = deck.visible();
    let width = |cell: fn(&Account) -> &str, max: usize| {
        let widest = rows.iter().map(|(_, r)| cell(&r.account).width()).max();
        widest.unwrap_or(0).clamp(1, max)
    };
    let (names, details) = (width(|a| &a.name, 36), width(|a| &a.detail, 40));
    let services = rows.iter().map(|(g, _)| g.service.name.width()).max();
    let services = services.unwrap_or(0);
    let lines: Vec<Line> = rows
        .iter()
        .map(|(g, r)| {
            let a = &r.account;
            let color = match a.state {
                State::Unknown => Color::DarkGray,
                State::LoginRequired => Color::Yellow,
                State::LoggedIn | State::Active => Color::Green,
            };
            let state = match (r.pending, a.state) {
                (true, State::Unknown) => Span::styled(spinner, DIM),
                (true, s) => Span::styled(format!("{} {spinner}", state_text(s)), DIM),
                (false, s) => Span::styled(state_text(s), Style::new().fg(color)),
            };
            let name = if a.name.is_empty() { "-" } else { &a.name };
            Line::from(vec![
                Span::styled(pad(&g.service.name, services), Style::new().fg(Color::Cyan)),
                Span::raw(pad(name, names)),
                Span::styled(pad(&a.detail, details), DIM),
                state,
            ])
        })
        .collect();
    state.select((!lines.is_empty()).then_some(deck.cursor));
    let highlight = Style::new().add_modifier(Modifier::REVERSED);
    f.render_stateful_widget(List::new(lines).highlight_style(highlight), body, state);
    body
}

pub fn pad(text: &str, width: usize) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        out.push(c);
        if out.width() > width {
            out.pop();
            while out.width() >= width && out.pop().is_some() {}
            out.push('…');
            break;
        }
    }
    let gap = width.saturating_sub(out.width()) + 2;
    out + &" ".repeat(gap)
}

#[cfg(test)]
mod tests {
    use super::pad;

    #[test]
    fn cells_are_padded_or_cut_to_the_column() {
        assert_eq!(pad("ab", 4), "ab    ");
        assert_eq!(pad("abcdef", 4), "abc…  ");
        assert_eq!(pad("abcd", 4), "abcd  ");
    }
}
