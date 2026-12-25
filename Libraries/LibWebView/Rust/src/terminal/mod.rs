/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A view of a page in the terminal that the browser was started from: frames as Kitty graphics, the terminal's mouse
//! and keyboard reports as input, and a status line with a prompt for a URL.
//!
//! What the terminal sends goes in, and what the view is to do comes out as actions, one by one, as doing one can
//! change what the next input means.

pub mod ffi;
mod frames;
mod input;
mod keys;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io::{ErrorKind, Write};
use std::time::{Duration, Instant};

pub use frames::{Bitmap, Rect};
use frames::{DELETE_ALL_IMAGES, FrameTransmitter};
pub use input::{Input, KeyPhase, KeyReport, MouseButtons, Point, Size};
use input::{InputParser, MouseAction, MouseReport, is_typed_character};
pub use keys::{KeyCode, Modifiers};

const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_DISTANCE_IN_DEVICE_PIXELS: f64 = 4.0;

// The Kitty keyboard protocol's flags.
const KEYBOARD_PROTOCOL_DISAMBIGUATES_ESCAPE_CODES: u32 = 1;
const KEYBOARD_PROTOCOL_REPORTS_EVENT_TYPES: u32 = 2;
const KEYBOARD_PROTOCOL_REPORTS_ALL_KEYS_AS_ESCAPE_CODES: u32 = 8;
const KEYBOARD_PROTOCOL_REPORTS_ASSOCIATED_TEXT: u32 = 16;
const REQUESTED_KEYBOARD_PROTOCOL_FLAGS: u32 = KEYBOARD_PROTOCOL_DISAMBIGUATES_ESCAPE_CODES
    | KEYBOARD_PROTOCOL_REPORTS_EVENT_TYPES
    | KEYBOARD_PROTOCOL_REPORTS_ALL_KEYS_AS_ESCAPE_CODES
    | KEYBOARD_PROTOCOL_REPORTS_ASSOCIATED_TEXT;

const QUERY_PANE_PIXEL_SIZE: &str = "\x1b[14t";

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PaneGeometry {
    pub rows: i32,
    pub columns: i32,
    /// Empty if the terminal does not say.
    pub pixel_size: Size,
}

impl PaneGeometry {
    fn page_pixel_size(&self, has_status_line: bool) -> Size {
        let page_rows = self.rows - i32::from(has_status_line);
        Size {
            width: self.columns * self.pixel_size.width.checked_div(self.columns).unwrap_or(0),
            height: page_rows * self.pixel_size.height.checked_div(self.rows).unwrap_or(0),
        }
    }
}

/// The page that the view shows, as the status line tells of it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub is_loading: bool,
}

/// The viewport of the page, in device pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    pub size: Size,
    pub device_pixel_ratio: f64,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseEventKind {
    Down,
    Up,
    Move,
    Wheel,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MouseEvent {
    pub kind: MouseEventKind,
    pub position: Point,
    /// A Web::UIEvents::MouseButton, as are the held buttons.
    pub button: u8,
    pub held_buttons: u8,
    pub modifiers: Modifiers,
    pub click_count: i32,
    /// How many lines a wheel scrolls by on each axis.
    pub wheel_lines: Point,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyEvent {
    pub is_down: bool,
    pub key: KeyCode,
    pub modifiers: Modifiers,
    pub code_point: u32,
    pub is_repeat: bool,
    pub inserts_text: bool,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FromUrlPrompt {
    No,
    Yes,
}

/// What the view is to do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    SendMouseEvent(MouseEvent),
    SendKeyEvent(KeyEvent),
    CommitText(String),
    SetFocus(bool),
    /// If the text is not a URL, the view shows a notice that says so.
    OpenUrl(String, FromUrlPrompt),
    Reload,
    TraverseHistory(i32),
    SetViewportSize(Size),
    ScheduleFrame,
    /// Has `dismiss_notice()` called in a while, unless this asks for that again before.
    StartNoticeTimer,
    StopNoticeTimer,
    Quit,
}

enum Step {
    Act(Action),
    Handle(Input),
    ShowUrlPromptIsGone,
}

struct Click {
    button: MouseButtons,
    position: Point,
    time: Instant,
    count: i32,
}

pub struct Terminal {
    output: Box<dyn Write>,
    /// Whether the terminal is in the modes that the view needs.
    is_active: bool,
    input_parser: InputParser,
    steps: VecDeque<Step>,
    pane: PaneGeometry,
    page: Page,
    frames: FrameTransmitter,

    reports_key_releases: bool,
    /// By key code.
    key_is_down_in_page: [bool; 256],
    held_mouse_buttons: MouseButtons,
    last_click: Option<Click>,

    always_shows_status_line: bool,
    url_prompt: Option<String>,
    notice: String,
    drawn_status_line: String,
}

/// Writes all of the text. The terminal can be gone, which the input then tells.
fn write_to_terminal(output: &mut dyn Write, text: &str) {
    let mut bytes = text.as_bytes();
    while !bytes.is_empty() {
        match output.write(bytes) {
            Ok(length) => bytes = &bytes[length..],
            Err(error) if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {}
            Err(_) => return,
        }
    }
}

/// Pages choose some of the text in the status line. A terminal acts on a control character rather than showing it, a
/// line or paragraph separator doesn't belong in a single row, and a bidirectional embedding, override, or isolate can
/// reorder what follows it, such as the URL after a title.
fn can_disrupt_status_line(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

impl KeyReport {
    /// The code point a key event carries, as the Qt UI takes it from the text a key types.
    fn typed_code_point(&self) -> u32 {
        if let Some(code_point) = self.text_code_point {
            return code_point;
        }
        if self.modifiers.has_any(Modifiers::SHIFT) && is_typed_character(self.code_point) {
            return self.shifted_code_point.unwrap_or_else(|| {
                u8::try_from(self.code_point).map_or(self.code_point, |byte| byte.to_ascii_uppercase().into())
            });
        }
        self.code_point
    }

    fn has_shortcut_modifier(&self) -> bool {
        self.modifiers.has_any(Modifiers::CONTROL.with(Modifiers::SUPER))
    }
}

impl Terminal {
    /// Puts the terminal that the output goes to in the modes that the view needs.
    pub fn new(output: Box<dyn Write>, pane: PaneGeometry, always_shows_status_line: bool) -> Self {
        let mut terminal = Self {
            output,
            is_active: true,
            input_parser: InputParser::default(),
            steps: VecDeque::new(),
            pane,
            page: Page::default(),
            frames: FrameTransmitter::default(),
            reports_key_releases: false,
            key_is_down_in_page: [false; 256],
            held_mouse_buttons: MouseButtons::NONE,
            last_click: None,
            always_shows_status_line,
            url_prompt: None,
            notice: String::new(),
            drawn_status_line: String::new(),
        };
        // Alternate screen, hidden cursor, mouse reports for every motion with SGR pixel coordinates, focus reports,
        // bracketed paste and the keyboard protocol; then ask which keyboard flags took.
        terminal.write(&format!(
            "\x1b[?1049h\x1b[?25l\x1b[2J\
             \x1b[?1003h\x1b[?1006h\x1b[?1016h\x1b[?1004h\x1b[?2004h\
             \x1b[>{REQUESTED_KEYBOARD_PROTOCOL_FLAGS}u\x1b[?u"
        ));
        terminal.ask_for_unknown_pixel_size();
        terminal
    }

    /// Puts the terminal back in the modes that it had.
    pub fn leave(&mut self) {
        if !std::mem::replace(&mut self.is_active, false) {
            return;
        }
        self.write("\x1b[<u\x1b[?2004l\x1b[?1004l\x1b[?1016l\x1b[?1006l\x1b[?1003l");
        self.write(DELETE_ALL_IMAGES);
        self.write("\x1b[?25h\x1b[?1049l");
        self.frames.remove_files();
    }

    fn write(&mut self, text: &str) {
        write_to_terminal(&mut *self.output, text);
    }

    fn act(&mut self, action: Action) {
        self.steps.push_back(Step::Act(action));
    }

    /// Takes in bytes that the terminal sent, for `next_action()`.
    pub fn receive(&mut self, bytes: &[u8]) {
        self.steps
            .extend(self.input_parser.parse(bytes).into_iter().map(Step::Handle));
    }

    /// What the view is to do next, once it did what this returned before.
    pub fn next_action(&mut self, viewport: Viewport) -> Option<Action> {
        loop {
            match self.steps.pop_front()? {
                Step::Act(action) => return Some(action),
                Step::Handle(input) => self.before_later_steps(|this| this.handle_input(input, viewport)),
                Step::ShowUrlPromptIsGone => self.before_later_steps(Self::redraw_or_resize),
            }
        }
    }

    /// Has what the callback leads to come before what there is to do already.
    fn before_later_steps(&mut self, callback: impl FnOnce(&mut Self)) {
        let mut steps = std::mem::take(&mut self.steps);
        callback(self);
        // NB: One read can leave many steps, so only the new ones move.
        for step in self.steps.drain(..).rev() {
            steps.push_front(step);
        }
        self.steps = steps;
    }

    pub fn set_page(&mut self, page: Page) {
        self.page = page;
        self.draw_status_line();
    }

    pub fn set_pane_geometry(&mut self, pane: PaneGeometry) {
        self.pane = pane;
        self.ask_for_unknown_pixel_size();
        self.apply_pane_geometry();
    }

    fn ask_for_unknown_pixel_size(&mut self) {
        if self.pane.pixel_size.is_empty() {
            self.write(QUERY_PANE_PIXEL_SIZE);
        }
    }

    fn apply_pane_geometry(&mut self) {
        self.drawn_status_line.clear();
        self.frames.forget_displayed_image();
        self.write(DELETE_ALL_IMAGES);
        self.write("\x1b[2J");
        self.draw_status_line();

        let page_pixel_size = self.pane.page_pixel_size(self.shows_status_line());
        if !page_pixel_size.is_empty() {
            self.act(Action::SetViewportSize(page_pixel_size));
        }
        self.act(Action::ScheduleFrame);
    }

    pub fn add_damage(&mut self, rect: Rect) {
        self.frames.add_damage(rect);
    }

    pub fn draw_frame(&mut self, bitmap: &Bitmap<'_>) {
        if !self.is_active {
            return;
        }
        // NB: The status line takes the only row there is.
        let result = if self.pane.rows == 1 && self.shows_status_line() {
            Ok(())
        } else {
            let page_pixel_size = self.pane.page_pixel_size(self.shows_status_line());
            self.frames.transmit(&mut *self.output, bitmap, page_pixel_size)
        };
        if let Err(error) = result {
            self.show_notice_now(format!("cannot draw frame: {error}"), FromUrlPrompt::No);
        }
        self.frames.did_draw();
    }

    fn handle_input(&mut self, input: Input, viewport: Viewport) {
        match input {
            Input::Mouse(report) => self.handle_mouse_report(report, viewport, Instant::now()),
            Input::Key(report) => self.handle_key_report(report),
            Input::Paste(text) => match &mut self.url_prompt {
                Some(url_prompt) => {
                    url_prompt.push_str(&text);
                    self.draw_status_line();
                }
                None => self.act(Action::CommitText(text)),
            },
            Input::FocusChange { has_focus } => self.act(Action::SetFocus(has_focus)),
            Input::Command { name, argument } => self.handle_command(&name, argument),
            Input::GraphicsReply(reply) if reply.ends_with(";OK") => {}
            Input::GraphicsReply(reply) => {
                // A terminal on another machine cannot read this machine's files.
                if self.frames.send_inline() {
                    self.show_notice_now("sending frames inline".to_owned(), FromUrlPrompt::No);
                    self.act(Action::ScheduleFrame);
                } else {
                    self.show_notice_now(format!("graphics: {reply}"), FromUrlPrompt::No);
                }
            }
            Input::KeyboardProtocolFlags(flags) => {
                self.reports_key_releases = flags & KEYBOARD_PROTOCOL_REPORTS_EVENT_TYPES != 0;
            }
            Input::PixelSizeReport(size) => {
                if self.pane.pixel_size.is_empty() {
                    self.pane.pixel_size = size;
                    self.apply_pane_geometry();
                }
            }
        }
    }

    fn handle_mouse_report(&mut self, report: MouseReport, viewport: Viewport, now: Instant) {
        let has_pixel_size = !self.pane.pixel_size.is_empty();
        let status_line_top = if has_pixel_size {
            self.pane.page_pixel_size(true).height
        } else {
            viewport.size.height
        };
        // Until the terminal reports its pixel size, nothing tells which reports are over a row the page gave up.
        let knows_status_line_position = self.always_shows_status_line || self.pane.rows == 1 || has_pixel_size;
        let is_in_status_line = self.shows_status_line()
            && (self.pane.rows == 1 || !knows_status_line_position || report.position.y >= status_line_top);
        let mut event = MouseEvent {
            kind: MouseEventKind::Move,
            position: Point {
                x: report.position.x.clamp(0, (viewport.size.width - 1).max(0)),
                y: report.position.y.clamp(0, (viewport.size.height - 1).max(0)),
            },
            button: MouseButtons::NONE.0,
            held_buttons: MouseButtons::NONE.0,
            modifiers: report.modifiers,
            click_count: 0,
            wheel_lines: Point::default(),
        };

        match report.action {
            MouseAction::Wheel(steps) => {
                if is_in_status_line {
                    return;
                }
                event.kind = MouseEventKind::Wheel;
                event.wheel_lines = if report.modifiers.has_any(Modifiers::SHIFT) && steps.x == 0 {
                    Point { x: steps.y, y: 0 }
                } else {
                    steps
                };
            }
            MouseAction::Motion => {
                // A drag that leaves the page keeps going at its edge.
                if is_in_status_line && self.held_mouse_buttons == MouseButtons::NONE {
                    return;
                }
            }
            MouseAction::Release(button) => {
                if self.held_mouse_buttons.0 & button.0 == 0 {
                    return;
                }
                self.held_mouse_buttons.0 &= !button.0;
                event.kind = MouseEventKind::Up;
                event.button = button.0;
                event.click_count = self.last_click.as_ref().map_or(0, |click| click.count);
            }
            MouseAction::Press(button) => {
                if is_in_status_line {
                    if knows_status_line_position {
                        self.open_url_prompt();
                    }
                    return;
                }
                let allowed_distance = DOUBLE_CLICK_DISTANCE_IN_DEVICE_PIXELS * viewport.device_pixel_ratio;
                let earlier_clicks = self.last_click.as_ref().map_or(0, |click| {
                    let distance_x = (event.position.x - click.position.x).abs();
                    let distance_y = (event.position.y - click.position.y).abs();
                    let follows_click = click.button == button
                        && now.duration_since(click.time) < DOUBLE_CLICK_INTERVAL
                        && f64::from(distance_x.max(distance_y)) <= allowed_distance;
                    if follows_click { click.count } else { 0 }
                });
                let count = earlier_clicks.saturating_add(1);
                self.last_click = Some(Click {
                    button,
                    position: event.position,
                    time: now,
                    count,
                });
                self.held_mouse_buttons.0 |= button.0;
                event.kind = MouseEventKind::Down;
                event.button = button.0;
                event.click_count = count;
            }
        }
        event.held_buttons = self.held_mouse_buttons.0;
        self.act(Action::SendMouseEvent(event));
    }

    fn handle_key_report(&mut self, report: KeyReport) {
        if self.url_prompt.is_some() {
            self.handle_url_prompt_key(&report);
            return;
        }

        if report.phase != KeyPhase::Release {
            if !self.always_shows_status_line && !self.notice.is_empty() {
                self.dismiss_notice();
            }
            if self.handle_browser_shortcut(&report) {
                return;
            }
        }

        let code_point = report.typed_code_point();
        let types_text = code_point != 0 && (report.text_code_point.is_some() || !report.has_shortcut_modifier());
        let event = |is_down| {
            Action::SendKeyEvent(KeyEvent {
                is_down,
                key: report.key,
                modifiers: report.modifiers,
                code_point,
                is_repeat: report.phase == KeyPhase::Repeat,
                inserts_text: is_down && types_text,
            })
        };

        // A release goes to the page only after its press did, which a shortcut, the URL prompt, or a terminal that
        // turns the press into another key keeps from it.
        let is_down_in_page = &mut self.key_is_down_in_page[usize::from(report.key.0)];
        match report.phase {
            KeyPhase::Press => {
                let gets_release = self.reports_key_releases && !report.is_legacy_encoding;
                *is_down_in_page |= gets_release;
                self.act(event(true));
                if !gets_release {
                    self.act(event(false));
                }
            }
            KeyPhase::Repeat => self.act(event(true)),
            KeyPhase::Release => {
                if std::mem::replace(is_down_in_page, false) {
                    self.act(event(false));
                }
            }
        }
    }

    fn handle_browser_shortcut(&mut self, report: &KeyReport) -> bool {
        const Q: KeyCode = KeyCode(b'Q');
        const L: KeyCode = KeyCode(b'L');
        const R: KeyCode = KeyCode(b'R');
        const F5: KeyCode = KeyCode::function(5);
        const B: KeyCode = KeyCode(b'B');
        const F: KeyCode = KeyCode(b'F');

        let action = match (report.modifiers, report.key) {
            (Modifiers::CONTROL, Q) => Action::Quit,
            (Modifiers::CONTROL, L) => {
                self.open_url_prompt();
                return true;
            }
            (Modifiers::CONTROL, R) | (Modifiers::NONE, F5) => Action::Reload,
            // Terminals that follow the macOS convention send Option+Left and Option+Right as Alt+B and Alt+F, the keys
            // that move a shell's cursor by words.
            (Modifiers::ALT, KeyCode::LEFT | B) => Action::TraverseHistory(-1),
            (Modifiers::ALT, KeyCode::RIGHT | F) => Action::TraverseHistory(1),
            _ => return false,
        };
        self.act(action);
        true
    }

    fn handle_url_prompt_key(&mut self, report: &KeyReport) {
        let Some(url_prompt) = self.url_prompt.as_mut().filter(|_| report.phase != KeyPhase::Release) else {
            return;
        };
        match report.key {
            KeyCode::ESCAPE => self.url_prompt = None,
            KeyCode::RETURN => {
                // NB: The pane keeps its geometry if there is a notice about the URL in place of the prompt.
                let url = std::mem::take(url_prompt);
                self.url_prompt = None;
                self.act(Action::OpenUrl(url, FromUrlPrompt::Yes));
                self.steps.push_back(Step::ShowUrlPromptIsGone);
                return;
            }
            KeyCode::BACKSPACE => {
                url_prompt.pop();
            }
            _ => {
                let code_point = report.typed_code_point();
                if !report.has_shortcut_modifier() && is_typed_character(code_point) {
                    url_prompt.push(char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER));
                }
            }
        }
        self.redraw_or_resize();
    }

    fn handle_command(&mut self, name: &str, argument: String) {
        match name {
            "open" => self.act(Action::OpenUrl(argument, FromUrlPrompt::No)),
            "back" => self.act(Action::TraverseHistory(-1)),
            "forward" => self.act(Action::TraverseHistory(1)),
            "reload" => self.act(Action::Reload),
            "quit" => self.act(Action::Quit),
            "frames" => {
                let sends_damage = argument == "damage";
                self.frames.set_sends_damage(sends_damage);
                self.act(Action::ScheduleFrame);
                let notice = if sends_damage {
                    "sending damaged rectangles"
                } else {
                    "sending whole frames"
                };
                self.show_notice_now(notice.to_owned(), FromUrlPrompt::No);
            }
            _ => self.show_notice_now(format!("unknown command: {name}"), FromUrlPrompt::No),
        }
    }

    fn open_url_prompt(&mut self) {
        let was_visible = self.shows_status_line();
        self.url_prompt = Some(self.page.url.clone());
        if !self.always_shows_status_line && !self.notice.is_empty() {
            self.dismiss_notice();
        } else if was_visible {
            self.draw_status_line();
        } else {
            self.apply_pane_geometry();
        }
    }

    pub fn show_notice(&mut self, notice: String, from_prompt: FromUrlPrompt) {
        self.before_later_steps(|this| this.show_notice_now(notice, from_prompt));
    }

    fn show_notice_now(&mut self, notice: String, from_prompt: FromUrlPrompt) {
        if !self.always_shows_status_line && from_prompt == FromUrlPrompt::No {
            // NB: eprintln!() panics if it cannot write.
            writeln!(std::io::stderr(), "{notice}").ok();
            return;
        }
        self.notice = notice;
        self.draw_status_line();
        self.act(Action::StartNoticeTimer);
    }

    pub fn dismiss_notice(&mut self) {
        self.act(Action::StopNoticeTimer);
        self.notice.clear();
        self.redraw_or_resize();
    }

    fn shows_status_line(&self) -> bool {
        self.always_shows_status_line || self.url_prompt.is_some() || !self.notice.is_empty()
    }

    /// After a change of what the status line has, or whether there is one.
    fn redraw_or_resize(&mut self) {
        if self.shows_status_line() {
            self.draw_status_line();
        } else {
            self.apply_pane_geometry();
        }
    }

    fn draw_status_line(&mut self) {
        if !self.shows_status_line() || !self.is_active || self.pane.rows <= 0 || self.pane.columns <= 0 {
            return;
        }

        let Page { url, title, is_loading } = &self.page;
        let text = if let Some(url_prompt) = &self.url_prompt {
            format!(" Go to: {url_prompt}█")
        } else if !self.always_shows_status_line {
            format!(" {}", self.notice)
        } else {
            let heading = if title.is_empty() { url } else { title };
            let separator = if self.notice.is_empty() { "" } else { " · " };
            format!(
                " {heading} — {url}   ctrl-l url · ctrl-r reload · alt-←/→ history · ctrl-q quit{separator}{}",
                self.notice
            )
        };
        let visible_text: String = text
            .chars()
            .take(usize::try_from(self.pane.columns - 2).unwrap_or(0))
            .map(|character| {
                if can_disrupt_status_line(character) {
                    char::REPLACEMENT_CHARACTER
                } else {
                    character
                }
            })
            .collect();
        let indicator = match (&self.url_prompt, is_loading) {
            (Some(_), _) => "",
            (None, true) => "\x1b[33m●\x1b[0m",
            (None, false) => "\x1b[32m●\x1b[0m",
        };
        let status_line = format!(
            "\x1b[{};1H\x1b[2K{indicator}\x1b[2m{visible_text}\x1b[0m",
            self.pane.rows
        );
        if status_line != self.drawn_status_line {
            self.write(&status_line);
            self.drawn_status_line = status_line;
        }
    }
}
