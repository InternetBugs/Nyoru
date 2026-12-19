use nyoru_screen::Screen;
use std::process::{Command, Stdio};

/// Opt-in because a standalone Rust checkout doesn't need Node or Web packages.
#[test]
#[ignore = "requires Node and the installed apps/web @xterm/xterm package"]
fn xterm_replays_worker_views() {
    let mut s = Screen::new(16, 3);
    s.feed(&b"history\r\n".repeat(10_020));
    s.feed(b"line1\r\nline2\r\n$ ");
    let normal = s.view(None);
    let seq = s.seq();
    s.feed("\x1b[?1049h\x1b[?2004h\x1b[?25l编辑\x1b[2;4H".as_bytes());
    let enter = s.view(Some(seq));
    let late = s.view(None);
    let seq = s.seq();
    s.feed(b"\x1b]52;c;?\x07\x1b]8;;https://example.invalid\x1b\\OK\x1b]8;;\x1b\\");
    let update = s.view(Some(seq));
    let seq = s.seq();
    s.feed(b"\x1b[?2004l\x1b[?25h\x1b[?1049lOK");
    let exit = s.view(Some(seq));
    let mut child = Command::new("node")
        .arg("tests/xterm.cjs")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(
        child.stdin.take().unwrap(),
        &[normal, enter, late, update, exit],
    )
    .unwrap();
    assert!(child.wait().unwrap().success());
}
