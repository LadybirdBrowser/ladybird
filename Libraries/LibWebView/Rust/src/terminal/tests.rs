/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use ak::{Base64Alphabet, encode_base64};

use super::*;

const VIEWPORT: Viewport = Viewport {
    size: Size {
        width: 640,
        height: 368,
    },
    device_pixel_ratio: 1.0,
};

const PANE: PaneGeometry = PaneGeometry {
    rows: 24,
    columns: 80,
    pixel_size: Size {
        width: 640,
        height: 384,
    },
};

#[derive(Clone, Default)]
struct Output(Rc<RefCell<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Output {
    fn take(&self) -> String {
        String::from_utf8(self.0.take()).unwrap()
    }
}

fn terminal(always_shows_status_line: bool) -> (Terminal, Output) {
    let output = Output::default();
    let mut terminal = Terminal::new(Box::new(output.clone()), PANE, always_shows_status_line);
    terminal.set_page(Page {
        url: "https://example.com/".to_owned(),
        title: "Example".to_owned(),
        is_loading: false,
    });
    output.take();
    (terminal, output)
}

fn actions(terminal: &mut Terminal) -> Vec<Action> {
    std::iter::from_fn(|| terminal.next_action(VIEWPORT)).collect()
}

fn actions_after(terminal: &mut Terminal, input: &str) -> Vec<Action> {
    terminal.receive(input.as_bytes());
    actions(terminal)
}

fn parse(input: &str) -> Vec<Input> {
    InputParser::default().parse(input.as_bytes())
}

fn parse_key(input: &str) -> KeyReport {
    match parse(input)[..] {
        [Input::Key(report)] => report,
        ref inputs => panic!("{input:?} gave {inputs:?}"),
    }
}

#[test]
fn keys_have_the_modifiers_phase_and_text_that_the_terminal_reports() {
    let report = parse_key("\x1b[97:65;6:2;65u");
    assert_eq!(report.key, KeyCode(b'A'));
    assert_eq!(report.code_point, u32::from('a'));
    assert_eq!(report.shifted_code_point, Some(u32::from('A')));
    assert_eq!(report.modifiers, Modifiers::SHIFT.with(Modifiers::CONTROL));
    assert_eq!(report.phase, KeyPhase::Repeat);
    assert_eq!(report.text_code_point, Some(u32::from('A')));
    assert!(!report.is_legacy_encoding);

    let report = parse_key("\x1b[1;3:3D");
    assert_eq!((report.key, report.phase), (KeyCode::LEFT, KeyPhase::Release));
    assert_eq!(report.modifiers, Modifiers::ALT);

    assert_eq!(parse_key("\x1b[15~").key, KeyCode::function(5));
    assert_eq!(parse_key("\x1b[24~").key, KeyCode::function(12));
    assert_eq!(parse_key("\x1b[57444u").key, KeyCode::LEFT_SUPER);
    assert_eq!(parse("\x1b[57428u\x1b[99~\x1b[1;2Z\x1b[u"), []);
}

#[test]
fn every_character_on_a_keyboard_has_a_key_of_its_own() {
    let mut keys = Vec::new();
    for character in (b' '..=b'~').filter(|character| !character.is_ascii_uppercase()) {
        keys.push(KeyCode::of_character(character.into()).unwrap().0);
    }
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 95 - 26);
    assert_eq!(KeyCode::of_character(u32::from('~')), Some(KeyCode(0x8b)));
    assert_eq!(KeyCode::of_character(u32::from(':')), Some(KeyCode(0x6f)));
    assert_eq!(KeyCode::of_character(u32::from('é')), None);
}

#[test]
fn legacy_bytes_are_keys() {
    let report = parse_key("\x12");
    assert_eq!((report.key, report.modifiers), (KeyCode(b'R'), Modifiers::CONTROL));
    assert!(report.is_legacy_encoding);
    assert_eq!(parse_key("\n").key, KeyCode::RETURN);
    assert_eq!(parse_key("\x7f").key, KeyCode::BACKSPACE);
    assert_eq!(parse_key("\x1b").key, KeyCode::ESCAPE);
    assert_eq!(parse_key("\x1bOR").key, KeyCode::F3);

    let report = parse_key("\x1bb");
    assert_eq!((report.key, report.modifiers), (KeyCode(b'B'), Modifiers::ALT));
    let report = parse_key("\x1b\x1b[1;5C");
    assert_eq!(report.modifiers, Modifiers::ALT.with(Modifiers::CONTROL));
    assert!(report.is_legacy_encoding);
}

#[test]
fn a_chunk_can_end_anywhere() {
    let input = "x\x1b[<0;10;20M\x1b[200~a\x1b[20b\x1b[201~\x1b_ladybird;open;a;b\x1b\\\x1b[I\x1b[4;30;40t\x1b[?2u";
    let expected = parse(input);
    assert_eq!(
        expected[1..],
        [
            Input::Mouse(MouseReport {
                action: MouseAction::Press(MouseButtons::PRIMARY),
                modifiers: Modifiers::NONE,
                position: Point { x: 9, y: 19 },
            }),
            Input::Paste("a\x1b[20b".to_owned()),
            Input::Command {
                name: "open".to_owned(),
                argument: "a;b".to_owned(),
            },
            Input::FocusChange { has_focus: true },
            Input::PixelSizeReport(Size { width: 40, height: 30 }),
            Input::KeyboardProtocolFlags(2),
        ]
    );
    for end in 1..input.len() {
        // A chunk that is only an ESC is the Escape key.
        if end == 1 && input.starts_with('\x1b') {
            continue;
        }
        let mut parser = InputParser::default();
        let mut inputs = parser.parse(&input.as_bytes()[..end]);
        inputs.extend(parser.parse(&input.as_bytes()[end..]));
        assert_eq!(inputs, expected, "split at {end}");
    }
}

#[test]
fn sequences_without_a_use_or_a_meaning_are_skipped() {
    for sequence in [
        "\x1b[?62;4c",
        "\x1b[?1016;1$y",
        "\x1b]11;rgb:0/0/0\x07",
        "\x1b]11;rgb:0/0/0\x1b\\",
        "\x1bP1+r\x1b\\",
        "\x1b[<0;1M",
        "\x1b[<3;1;1M",
        "\x1b[<0;99999999999;1M",
        "\x1b[99999999999u",
        "\x1b[4;1t",
        "\x1b_other\x1b\\",
        "é",
    ] {
        assert_eq!(
            parse(&format!("{sequence}\x1b[I")),
            [Input::FocusChange { has_focus: true }]
        );
    }
    let inputs = InputParser::default().parse(b"\xff\xc3(\x1b[I");
    assert_eq!(inputs, [Input::FocusChange { has_focus: true }]);
}

#[test]
fn mouse_reports_become_events_of_the_page() {
    let (mut terminal, _) = terminal(true);
    let event = |kind, button, held_buttons, click_count| MouseEvent {
        kind,
        position: Point { x: 9, y: 19 },
        button,
        held_buttons,
        modifiers: Modifiers::NONE,
        click_count,
        wheel_lines: Point::default(),
    };
    assert_eq!(
        actions_after(
            &mut terminal,
            "\x1b[<2;10;20M\x1b[<34;10;20M\x1b[<2;10;20m\x1b[<2;10;20m"
        ),
        [
            Action::SendMouseEvent(event(MouseEventKind::Down, 2, 2, 1)),
            Action::SendMouseEvent(event(MouseEventKind::Move, 0, 2, 0)),
            Action::SendMouseEvent(event(MouseEventKind::Up, 2, 0, 1)),
        ]
    );

    // Shift turns the wheel sideways.
    for (input, wheel_lines) in [
        ("\x1b[<65;10;20M", Point { x: 0, y: 1 }),
        ("\x1b[<69;10;20M", Point { x: 1, y: 0 }),
        ("\x1b[<66;10;20M", Point { x: -1, y: 0 }),
    ] {
        let actions = actions_after(&mut terminal, input);
        let [Action::SendMouseEvent(event)] = actions[..] else {
            panic!("{actions:?}");
        };
        assert_eq!((event.kind, event.wheel_lines), (MouseEventKind::Wheel, wheel_lines));
    }
}

#[test]
fn clicks_count_while_they_are_close_in_time_and_place() {
    let (mut terminal, _) = terminal(true);
    let start = Instant::now();
    let mut click = |x, button, milliseconds| {
        let report = MouseReport {
            action: MouseAction::Press(button),
            modifiers: Modifiers::NONE,
            position: Point { x, y: 5 },
        };
        terminal.handle_mouse_report(report, VIEWPORT, start + Duration::from_millis(milliseconds));
        match terminal.next_action(VIEWPORT) {
            Some(Action::SendMouseEvent(event)) => event.click_count,
            action => panic!("{action:?}"),
        }
    };
    assert_eq!(click(10, MouseButtons::PRIMARY, 0), 1);
    assert_eq!(click(14, MouseButtons::PRIMARY, 499), 2);
    assert_eq!(click(14, MouseButtons::PRIMARY, 900), 3);
    assert_eq!(click(14, MouseButtons::PRIMARY, 1400), 1);
    assert_eq!(click(19, MouseButtons::PRIMARY, 1410), 1);
    assert_eq!(click(19, MouseButtons::SECONDARY, 1420), 1);
}

#[test]
fn only_a_drag_goes_on_over_the_status_line() {
    let (mut terminal, _) = terminal(true);
    assert_eq!(actions_after(&mut terminal, "\x1b[<35;10;380M\x1b[<65;10;380M"), []);
    let actions = actions_after(&mut terminal, "\x1b[<0;10;20M\x1b[<32;10;380M");
    let [_, Action::SendMouseEvent(event)] = actions[..] else {
        panic!("{actions:?}");
    };
    assert_eq!(event.position, Point { x: 9, y: 367 });
}

fn key_events(actions: &[Action]) -> Vec<(bool, u8, bool)> {
    actions
        .iter()
        .map(|action| match action {
            Action::SendKeyEvent(event) => (event.is_down, event.key.0, event.inserts_text),
            _ => panic!("{action:?}"),
        })
        .collect()
}

#[test]
fn a_page_gets_the_release_of_each_key_that_it_got_the_press_of() {
    let (mut terminal, _) = terminal(true);
    // Without reports of releases, each press has one.
    let actions = actions_after(&mut terminal, "\x1b[97u");
    assert_eq!(key_events(&actions), [(true, b'A', true), (false, b'A', false)]);

    assert_eq!(actions_after(&mut terminal, "\x1b[?27u"), []);
    let actions = actions_after(&mut terminal, "\x1b[97u\x1b[97;1:2u\x1b[97;1:3u\x1b[97;1:3u");
    assert_eq!(
        key_events(&actions),
        [(true, b'A', true), (true, b'A', true), (false, b'A', false)]
    );
    let actions = actions_after(&mut terminal, "a");
    assert_eq!(key_events(&actions), [(true, b'A', true), (false, b'A', false)]);
    // The release of a shortcut stays with the browser.
    assert_eq!(
        actions_after(&mut terminal, "\x1b[114;5u\x1b[114;5:3u"),
        [Action::Reload]
    );
    // A key held with Control types nothing.
    let actions = actions_after(&mut terminal, "\x1b[97;5u");
    assert_eq!(key_events(&actions), [(true, b'A', false)]);
}

#[test]
fn shortcuts_and_commands_drive_the_browser() {
    let (mut terminal, _) = terminal(false);
    assert_eq!(
        actions_after(&mut terminal, "\x11\x12\x1b[15~\x1bb\x1b[1;3C"),
        [
            Action::Quit,
            Action::Reload,
            Action::Reload,
            Action::TraverseHistory(-1),
            Action::TraverseHistory(1),
        ]
    );
    assert_eq!(
        actions_after(
            &mut terminal,
            "\x1b_ladybird;open;example.com\x1b\\\x1b_ladybird;back\x1b\\\x1b[O\x1b[200~hi\x1b[201~"
        ),
        [
            Action::OpenUrl("example.com".to_owned(), FromUrlPrompt::No),
            Action::TraverseHistory(-1),
            Action::SetFocus(false),
            Action::CommitText("hi".to_owned()),
        ]
    );
}

#[test]
fn the_url_prompt_takes_the_keys_and_edits_by_characters() {
    let (mut terminal, output) = terminal(true);
    assert_eq!(actions_after(&mut terminal, "\x0c"), []);
    assert!(output.take().contains("Go to: https://example.com/█"));
    assert_eq!(actions_after(&mut terminal, &"\x7f".repeat(30)), []);
    assert_eq!(
        actions_after(&mut terminal, "\x1b[200~a日本\x1b[201~\x7f\x1b[98:66;2u\x12"),
        []
    );
    assert!(output.take().contains("Go to: a日B█"));
    assert_eq!(
        actions_after(&mut terminal, "\r"),
        [Action::OpenUrl("a日B".to_owned(), FromUrlPrompt::Yes)]
    );
    assert!(output.take().contains("Example — https://example.com/"));
}

#[test]
fn a_hidden_status_line_shows_only_for_the_prompt_and_what_came_of_it() {
    let (mut terminal, output) = terminal(false);
    terminal.show_notice("not shown".to_owned(), FromUrlPrompt::No);
    assert_eq!(actions(&mut terminal), []);
    assert_eq!(output.take(), "");

    let page_with_status_line = Action::SetViewportSize(Size {
        width: 640,
        height: 368,
    });
    let whole_page = Action::SetViewportSize(PANE.pixel_size);
    assert_eq!(
        actions_after(&mut terminal, "\x0c"),
        [page_with_status_line, Action::ScheduleFrame]
    );

    // The notice takes the place of the prompt, before the key after it dismisses it.
    terminal.receive(b"\rx");
    assert!(matches!(terminal.next_action(VIEWPORT), Some(Action::OpenUrl(..))));
    terminal.show_notice("not a URL".to_owned(), FromUrlPrompt::Yes);
    assert!(output.take().contains(" not a URL\x1b[0m"));
    let actions = actions(&mut terminal);
    assert_eq!(
        actions[..4],
        [
            Action::StartNoticeTimer,
            Action::StopNoticeTimer,
            whole_page,
            Action::ScheduleFrame
        ]
    );
    assert_eq!(key_events(&actions[4..]).len(), 2);
}

#[test]
fn the_status_line_replaces_what_could_disrupt_it_and_fits_the_pane() {
    let (mut terminal, output) = terminal(true);
    let mut page = Page {
        title: "a\x1b\u{9b}\u{2028}\u{202e}\u{2066}b".to_owned(),
        is_loading: true,
        ..Page::default()
    };
    terminal.set_page(page.clone());
    let status_line = output.take();
    assert!(
        status_line
            .starts_with("\x1b[24;1H\x1b[2K\x1b[33m●\x1b[0m\x1b[2m a\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}b — ")
    );
    terminal.set_page(page.clone());
    assert_eq!(output.take(), "");

    page.title = "é".repeat(200);
    terminal.set_page(page);
    assert_eq!(output.take().matches('é').count(), 77);
}

#[test]
fn a_pixel_size_that_the_system_does_not_know_comes_from_the_terminal() {
    let output = Output::default();
    let pane = PaneGeometry {
        pixel_size: Size::default(),
        ..PANE
    };
    let mut terminal = Terminal::new(Box::new(output.clone()), pane, true);
    assert!(output.take().ends_with(QUERY_PANE_PIXEL_SIZE));
    let expected = [
        Action::SetViewportSize(Size {
            width: 640,
            height: 368,
        }),
        Action::ScheduleFrame,
    ];
    assert_eq!(actions_after(&mut terminal, "\x1b[4;384;640t"), expected);
    assert_eq!(actions_after(&mut terminal, "\x1b[4;768;1280t"), []);
}

#[test]
fn frames_alternate_between_two_images_or_edit_the_one_on_display() {
    let (mut terminal, output) = terminal(true);
    // A terminal that cannot read the files gets the frames inline.
    assert_eq!(
        actions_after(&mut terminal, "\x1b_Gi=1;ENOENT\x1b\\")[1..],
        [Action::ScheduleFrame]
    );
    output.take();

    let pixels = [3, 2, 1, 255, 6, 5, 4, 255, 0, 0, 0, 0];
    let bitmap = Bitmap {
        pixels: &pixels,
        bytes_per_row: 12,
        size: Size { width: 2, height: 1 },
        red_comes_first: false,
    };
    let damage = |x| Rect {
        position: Point { x, y: 0 },
        size: Size { width: 1, height: 1 },
    };
    terminal.draw_frame(&bitmap);
    assert_eq!(
        output.take(),
        "\x1b[1;1H\x1b_Ga=T,f=24,s=2,v=1,i=1,p=1,C=1,q=1,m=0;AQIDBAUG\x1b\\"
    );
    terminal.draw_frame(&bitmap);
    assert_eq!(output.take(), "");

    terminal.add_damage(damage(1));
    terminal.draw_frame(&bitmap);
    assert_eq!(
        output.take(),
        "\x1b[1;1H\x1b_Ga=T,f=24,s=2,v=1,i=2,p=1,C=1,q=1,m=0;AQIDBAUG\x1b\\\x1b_Ga=d,d=I,i=1,q=2\x1b\\"
    );

    actions_after(&mut terminal, "\x1b_ladybird;frames;damage\x1b\\");
    terminal.draw_frame(&bitmap);
    output.take();
    terminal.add_damage(damage(1));
    terminal.draw_frame(&bitmap);
    assert_eq!(
        output.take(),
        "\x1b_Ga=f,r=1,i=1,x=1,y=0,s=1,v=1,f=24,q=1,m=0;BAUG\x1b\\"
    );
}

#[test]
fn a_large_frame_goes_inline_in_chunks() {
    let mut frames = FrameTransmitter::default();
    assert!(frames.send_inline());
    assert!(!frames.send_inline());
    let mut output = Vec::new();
    let bitmap = Bitmap {
        pixels: &[7; 2000 * 4],
        bytes_per_row: 2000 * 4,
        size: Size { width: 2000, height: 1 },
        red_comes_first: true,
    };
    frames.transmit(&mut output, &bitmap, Size::default()).unwrap();
    let output = String::from_utf8(output).unwrap();
    let payloads: Vec<&str> = output.split("\x1b\\").collect();
    assert_eq!(payloads.len(), 3);
    assert!(payloads[0].contains(",m=1;") && payloads[0].ends_with(&"BwcH".repeat(1024)));
    assert!(payloads[1].starts_with("\x1b_Gm=0;"));
}

#[test]
fn files_of_frames_that_the_terminal_did_not_read_are_removed() {
    let (mut terminal, output) = terminal(true);
    terminal.draw_frame(&Bitmap {
        pixels: &[1, 2, 3, 4],
        bytes_per_row: 4,
        size: Size { width: 1, height: 1 },
        red_comes_first: true,
    });
    let path = terminal.frames.recent_files[0].clone();
    let payload = encode_base64(path.as_os_str().as_encoded_bytes(), Base64Alphabet::Base64, false);
    let payload = String::from_utf16(&payload.to_utf16()).unwrap();
    assert!(output.take().ends_with(&format!(",t=t;{payload}\x1b\\")));
    assert!(
        path.to_str()
            .unwrap()
            .starts_with("/tmp/tty-graphics-protocol-ladybird-")
    );
    assert_eq!(std::fs::read(&path).unwrap(), [1, 2, 3]);
    terminal.leave();
    assert!(!path.exists());
}
