use crate::deck::{Deck, Msg, Scope, state_text};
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

const HIGHLIGHT: Style = Style::new().add_modifier(Modifier::REVERSED);
const DIM: Style = Style::new().fg(Color::DarkGray);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MIN_ROWS: usize = 12;

const MANAGE: &str = "+ Add / rename / remove";

pub enum Choice {
    Account(Box<Service>, Account),
    Manage,
}

enum Key {
    Cancel,
    Accept,
    Move(isize),
    Click(Position),
    Type(char),
    Backspace,
    Clear,
    Other,
}

fn next_key() -> Result<Key> {
    if !event::poll(Duration::from_millis(40))? {
        return Ok(Key::Other);
    }
    Ok(match event::read()? {
        Event::Key(k) if k.kind == KeyEventKind::Press => {
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            match k.code {
                KeyCode::Esc => Key::Cancel,
                KeyCode::Char('c' | 'g' | 'd') if ctrl => Key::Cancel,
                KeyCode::Enter => Key::Accept,
                KeyCode::Down | KeyCode::Tab => Key::Move(1),
                KeyCode::Up | KeyCode::BackTab => Key::Move(-1),
                KeyCode::Char('n' | 'j') if ctrl => Key::Move(1),
                KeyCode::Char('p' | 'k') if ctrl => Key::Move(-1),
                KeyCode::Char('u') if ctrl => Key::Clear,
                KeyCode::Backspace => Key::Backspace,
                KeyCode::Char(c) if !ctrl => Key::Type(c),
                _ => Key::Other,
            }
        }
        Event::Mouse(m) => match m.kind {
            MouseEventKind::ScrollDown => Key::Move(1),
            MouseEventKind::ScrollUp => Key::Move(-1),
            MouseEventKind::Down(MouseButton::Left) => Key::Click(Position::new(m.column, m.row)),
            _ => Key::Other,
        },
        _ => Key::Other,
    })
}

fn clicked(at: Position, area: Rect, list: &ListState, len: usize) -> Option<usize> {
    let row = list.offset() + usize::from(at.y.checked_sub(area.y)?);
    (area.contains(at) && row < len).then_some(row)
}

pub struct Screen {
    terminal: ratatui::DefaultTerminal,
    start: Instant,
}

impl Screen {
    pub fn open(rows: usize) -> Result<Self> {
        let (_, screen) = ratatui::crossterm::terminal::size()?;
        let height = (rows.max(MIN_ROWS) + 1).min(usize::from(screen.saturating_sub(1)).max(2));
        let terminal = ratatui::try_init_with_options(TerminalOptions {
            viewport: Viewport::Inline(height as u16),
        })?;
        let screen = Screen {
            terminal,
            start: Instant::now(),
        };
        execute!(stdout(), EnableMouseCapture)?;
        Ok(screen)
    }

    pub fn accounts(
        &mut self,
        title: &str,
        deck: &mut Deck,
        rx: &Receiver<Msg>,
    ) -> Result<Option<Choice>> {
        let mut list = ListState::default();
        let mut area = Rect::default();
        loop {
            while let Ok(msg) = rx.try_recv() {
                deck.apply(msg);
            }
            let tick = self.start.elapsed().as_millis() as usize / 80;
            let spinner = SPINNER[tick % SPINNER.len()];
            self.terminal
                .draw(|f| area = draw(f, title, deck, &mut list, spinner))?;
            let accept = match next_key()? {
                Key::Cancel => return Ok(None),
                Key::Accept => true,
                Key::Move(n) => {
                    deck.move_by(n);
                    false
                }
                Key::Click(at) => match clicked(at, area, &list, deck.len()) {
                    Some(row) => {
                        (deck.cursor, deck.moved) = (row, true);
                        true
                    }
                    None => false,
                },
                Key::Type(c) => {
                    deck.filter.push(c);
                    (deck.cursor, deck.moved) = (0, false);
                    false
                }
                Key::Backspace => {
                    deck.filter.pop();
                    deck.clamp();
                    false
                }
                Key::Clear => {
                    deck.filter.clear();
                    deck.clamp();
                    false
                }
                Key::Other => false,
            };
            if !accept {
                continue;
            }
            if let Some((g, r)) = deck.visible().get(deck.cursor) {
                let service = Box::new(g.service.clone());
                return Ok(Some(Choice::Account(service, r.account.clone())));
            }
            if deck.scope == Scope::All {
                return Ok(Some(Choice::Manage));
            }
        }
    }

    pub fn choose(&mut self, title: &str, items: &[&str]) -> Result<Option<usize>> {
        let mut list = ListState::default().with_selected(Some(0));
        let mut area = Rect::default();
        loop {
            self.terminal.draw(|f| {
                let [prompt, body] = split(f);
                area = body;
                f.render_widget(Line::from(vec![mark("›"), Span::raw(title)]), prompt);
                let lines = items.iter().map(|i| Line::from(*i));
                let widget = List::new(lines).highlight_style(HIGHLIGHT);
                f.render_stateful_widget(widget, body, &mut list);
            })?;
            let at = list.selected().unwrap_or(0);
            match next_key()? {
                Key::Cancel => return Ok(None),
                Key::Accept => return Ok(Some(at)),
                Key::Move(n) => {
                    let last = items.len().saturating_sub(1);
                    list.select(Some(at.saturating_add_signed(n).min(last)));
                }
                Key::Click(p) => {
                    if let Some(row) = clicked(p, area, &list, items.len()) {
                        return Ok(Some(row));
                    }
                }
                _ => {}
            }
        }
    }

    pub fn ask(
        &mut self,
        title: &str,
        check: impl Fn(&str) -> Result<(), String>,
    ) -> Result<Option<String>> {
        let (mut text, mut error) = (String::new(), String::new());
        loop {
            self.terminal.draw(|f| {
                let [prompt, body] = split(f);
                input(f, prompt, "›", &format!("{title}: "), &text);
                let style = Style::new().fg(Color::Red);
                f.render_widget(Paragraph::new(error.as_str()).style(style), body);
            })?;
            match next_key()? {
                Key::Cancel => return Ok(None),
                Key::Accept => match check(text.trim()) {
                    Ok(()) => return Ok(Some(text.trim().into())),
                    Err(e) => error = e,
                },
                Key::Type(c) => {
                    text.push(c);
                    error.clear();
                }
                Key::Backspace => {
                    text.pop();
                    error.clear();
                }
                Key::Clear => text.clear(),
                _ => {}
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(stdout(), DisableMouseCapture);
        let _ = self.terminal.clear();
        let _ = execute!(stdout(), MoveToColumn(0));
        ratatui::restore();
    }
}

fn split(f: &Frame) -> [Rect; 2] {
    Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(f.area())
}

fn mark(symbol: &str) -> Span<'static> {
    Span::styled(format!("{symbol} "), Style::new().fg(Color::Cyan))
}

fn input(f: &mut Frame, area: Rect, symbol: &str, title: &str, text: &str) {
    let line = Line::from(vec![
        mark(symbol),
        Span::styled(title, DIM),
        Span::raw(text),
    ]);
    let x = area.x + line.width() as u16;
    f.render_widget(line, area);
    f.set_cursor_position((x.min(area.right().saturating_sub(1)), area.y));
}

fn draw(
    f: &mut Frame,
    title: &str,
    deck: &Deck,
    state: &mut ListState,
    spinner: &'static str,
) -> Rect {
    let [prompt, body] = split(f);
    let symbol = if deck.pending() { spinner } else { "›" };
    input(f, prompt, symbol, title, &deck.filter);

    let rows = deck.visible();
    let titles: Vec<String> = rows
        .iter()
        .map(|(g, r)| deck.title(&g.service.name, &r.account))
        .collect();
    let names = titles.iter().map(|t| t.width()).max();
    let names = names.unwrap_or(0).clamp(1, 44);
    let details = rows.iter().map(|(_, r)| r.account.detail.width()).max();
    let details = details.unwrap_or(0).clamp(1, 40);
    let methods = rows
        .iter()
        .map(|(g, r)| g.service.method(&r.account).width());
    let methods = methods.max().unwrap_or(0).clamp(1, 20);
    let services = rows.iter().map(|(g, _)| g.service.name.width()).max();
    let services = services.unwrap_or(0);
    let mut lines: Vec<Line> = rows
        .iter()
        .zip(&titles)
        .map(|((g, r), title)| {
            let a = &r.account;
            let color = match a.state {
                State::Unknown => Color::DarkGray,
                State::LoginRequired => Color::Yellow,
                State::LoggedIn => Color::LightBlue,
                State::Active => Color::Green,
            };
            let state = match (r.pending, a.state) {
                (true, State::Unknown) => Span::styled(spinner, DIM),
                (true, s) => Span::styled(format!("{} {spinner}", state_text(s)), DIM),
                (false, s) => Span::styled(state_text(s), Style::new().fg(color)),
            };
            Line::from(vec![
                Span::styled(pad(&g.service.name, services), Style::new().fg(Color::Cyan)),
                Span::raw(pad(title, names)),
                Span::styled(pad(&a.detail, details), DIM),
                Span::raw(pad(g.service.method(a), methods)),
                state,
            ])
        })
        .collect();
    if deck.scope == Scope::All {
        lines.push(Line::styled(MANAGE, DIM));
    }
    state.select((!lines.is_empty()).then_some(deck.cursor));
    f.render_stateful_widget(List::new(lines).highlight_style(HIGHLIGHT), body, state);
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
