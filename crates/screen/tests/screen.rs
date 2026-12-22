use nyoru_screen::Screen;
use serde_json::Value;

fn write(client: &mut vt100::Parser, view: &Value) {
    if view["reset"] == true {
        *client = vt100::Parser::new(
            view["rows"].as_u64().unwrap() as u16,
            view["cols"].as_u64().unwrap() as u16,
            10_010,
        );
    }
    client.process(view["ansi"].as_str().unwrap().as_bytes());
    assert_eq!(view["screen"], client.screen().contents());
    assert_eq!(view["alt"], client.screen().alternate_screen());
}

fn attach(view: &Value) -> vt100::Parser {
    assert_eq!(view["reset"], true);
    let mut client = vt100::Parser::default();
    write(&mut client, view);
    client
}

#[test]
fn readers_are_independent_and_get_only_new_output() {
    let mut s = Screen::new(80, 24);
    let initial = s.view(None);
    assert_eq!(initial["seq"], 0);
    assert_eq!(initial["gap"], false);
    assert_eq!(initial["screen"], "");
    let mut client = attach(&initial);
    s.feed(b"hello");
    let fast = s.seq();
    write(&mut client, &s.view(Some(0)));
    s.feed(b" ");
    s.feed(b"world");
    s.feed(b"");
    let update = s.view(Some(fast));
    assert_eq!(update["seq"], s.seq());
    assert_eq!(update["ansi"], " world");
    assert_eq!(update["reset"], false);
    assert_eq!(update["gap"], false);
    write(&mut client, &update);
    assert_eq!(s.view(Some(0))["ansi"], "hello world");
    assert_eq!(s.view(Some(fast)), update);
    let idle = s.view(Some(s.seq()));
    assert_eq!(idle["ansi"], "");
    assert_eq!(idle["reset"], false);
    let future = s.view(Some(u64::MAX));
    assert_eq!(future["gap"], true);
    attach(&future);
}

#[test]
fn every_byte_can_end_a_chunk_including_inside_utf8_or_csi() {
    let mut s = Screen::new(24, 4);
    let mut client = attach(&s.view(None));
    let input = "\x1b[?25l\x1b[?1;2004h\x1b[31m中夜𠀀e\u{301}!";
    for &byte in input.as_bytes() {
        let before = s.seq();
        s.feed(&[byte]);
        let view = s.view(Some(before));
        assert_eq!(view["reset"], false);
        write(&mut client, &view);
    }
    assert_eq!(client.screen().contents(), "中夜𠀀e\u{301}!");
    assert_eq!(client.screen().cursor_position(), (0, 8));
    let late = attach(&s.view(None));
    assert_eq!(late.screen().cursor_position(), (0, 8));
    assert!(late.screen().cell(0, 1).unwrap().is_wide_continuation());
    assert_eq!(late.screen().fgcolor(), vt100::Color::Idx(1));
    assert!(late.screen().application_cursor());
    assert!(late.screen().bracketed_paste());
    assert!(late.screen().hide_cursor());
    s.feed(b"\x1b[?25h\x1b[?2004l");
    let late = attach(&s.view(None));
    assert!(!late.screen().hide_cursor());
    assert!(!late.screen().bracketed_paste());
}

#[test]
fn history_is_in_scrollback_and_agent_text_is_visible_only() {
    let mut s = Screen::new(16, 3);
    s.feed(b"\x1b[32mold\x1b[m\r\nnext\r\na\r\nb\r\nc");
    let view = s.view(None);
    assert_eq!(view["screen"], "a\nb\nc");
    let mut client = attach(&view);
    client.screen_mut().set_scrollback(usize::MAX);
    assert_eq!(client.screen().scrollback(), 2);
    assert_eq!(client.screen().contents(), "old\nnext\na");
    s.feed(b"\x1b[3J");
    let client = attach(&s.view(None));
    assert_eq!(client.screen().contents(), "a\nb\nc");
    assert!(!s.view(None)["ansi"].as_str().unwrap().contains("old"));
}

#[test]
fn b09_attach_during_fullscreen_after_truncation_then_restore_prompt() {
    let mut s = Screen::new(16, 3);
    let log = (0..10_020)
        .map(|i| format!("log{i:05}\r\n"))
        .collect::<String>();
    s.feed(log.as_bytes());
    s.feed(b"$ ");
    let normal = s.view(Some(0));
    assert_eq!(normal["gap"], true);
    assert_eq!(normal["screen"], "log10018\nlog10019\n$ ");
    let mut client = attach(&normal);
    client.screen_mut().set_scrollback(usize::MAX);
    assert_eq!(client.screen().scrollback(), 10_000);
    assert!(client.screen().contents().starts_with("log00018\n"));
    client.screen_mut().set_scrollback(0);
    let seq = s.seq();
    s.feed("\x1b[?1049h\x1b[?25l\x1b[?2004h编辑中\x1b[2;4H".as_bytes());
    write(&mut client, &s.view(Some(seq)));
    let full = s.view(None);
    assert_eq!(full["gap"], true);
    assert_eq!(full["screen"], "编辑中");
    assert!(!full["ansi"].as_str().unwrap().contains("log"));
    let mut late = attach(&full);
    assert!(late.screen().alternate_screen());
    assert_eq!(late.screen().cursor_position(), (1, 3));
    assert!(late.screen().hide_cursor());
    assert!(late.screen().bracketed_paste());
    let seq = s.seq();
    s.feed(b"\x1b[?2004l\x1b[?25h\x1b[?1049lOK");
    let exit = s.view(Some(seq));
    write(&mut late, &exit);
    assert_eq!(exit["alt"], false);
    assert!(!late.screen().hide_cursor());
    assert!(!late.screen().bracketed_paste());
    assert_eq!(late.screen().cursor_position(), (2, 4));
    assert_eq!(exit["screen"], "log10018\nlog10019\n$ OK");
    assert!(exit["ansi"].as_str().unwrap().contains("log10017"));
}

#[test]
fn control_strings_never_reach_the_screen_history_or_incremental_stream() {
    let mut s = Screen::new(80, 3);
    let data: &[&[u8]] = &[
        b"before\x1b]52;c;dGVzdA==\x07",
        b"\x1b]8;id=1;https://example.invalid\x1b\\label\x1b]8;;\x1b\\",
        b"\x9d52;c;secret\x9c",
        "\u{9d}8;;file:///private\u{9c}".as_bytes(),
        b"\x1bPdiscard\x1b\\\x1b_hidden\x1b\\",
        b"\x1b[6n\x1b[c\x1b[8;5;3t",
        b"\x1b]52;c;?\x1b\\after",
    ];
    for &byte in data.iter().flat_map(|chunk| chunk.iter()) {
        s.feed(&[byte]);
    }
    let delta = s.view(Some(0));
    assert_eq!(delta["ansi"], "beforelabelafter");
    assert_eq!(delta["screen"], "beforelabelafter");
    s.feed(b"\r\n1\r\n2\r\n3");
    let snapshot = s.view(None);
    let ansi = snapshot["ansi"].as_str().unwrap();
    assert!(ansi.contains("beforelabelafter"));
    for marker in [
        "\x1b]",
        "\u{9d}",
        "secret",
        "example.invalid",
        "dGVzdA==",
        "private",
    ] {
        assert!(!ansi.contains(marker));
    }
    attach(&snapshot);
}

#[test]
fn huge_unterminated_control_payloads_dont_create_frames() {
    let mut s = Screen::new(80, 3);
    s.feed(b"\x1b]52;c;");
    let block = [b'x'; 65_536];
    for _ in 0..160 {
        s.feed(&block);
    }
    s.feed(b"\x1b");
    assert_eq!(s.seq(), 0);
    s.feed(b"\\\x1b[");
    s.feed(&[b'9'; 512]);
    s.feed(b"mready");
    assert_eq!(s.view(Some(0))["ansi"], "ready");
}

#[test]
fn resize_clips_wide_glyphs_in_both_buffers_and_keeps_split_input() {
    let mut s = Screen::new(12, 4);
    s.feed("ab中\x1b[?1049hab文".as_bytes());
    let seq = s.seq();
    s.resize(12, 4);
    assert_eq!(s.seq(), seq);
    s.resize(3, 3);
    let view = s.view(Some(seq));
    assert_eq!(view["gap"], false);
    assert_eq!(view["cols"], 3);
    assert_eq!(view["screen"], "ab");
    attach(&view);
    s.feed(b"c\x1b[?1049ld");
    assert_eq!(s.view(None)["screen"], "abd");
    s.feed(b"\r\n\xe4");
    s.resize(10, 4);
    s.feed(b"\xb8\xad");
    assert_eq!(s.view(None)["screen"], "abd\n中");
    attach(&s.view(None));
}

#[test]
fn old_offsets_expire_but_recent_changes_are_still_incremental() {
    let mut s = Screen::new(16, 2);
    for _ in 0..4100 {
        s.feed(b"\rT");
    }
    let late = s.view(Some(0));
    assert_eq!(late["gap"], true);
    attach(&late);
    let mut recent = late["seq"].as_u64().unwrap();
    s.feed(b"!");
    assert_eq!(s.view(Some(recent))["ansi"], "!");
    recent = s.seq();
    s.feed(&vec![b'a'; 1024 * 1024 + 8]);
    let huge = s.view(Some(recent));
    assert_eq!(huge["gap"], true);
    assert!(huge["ansi"].as_str().unwrap().len() < 200_000);
    attach(&huge);
}

#[test]
fn late_attach_recovers_saved_cursor_and_scroll_margins() {
    let mut s = Screen::new(12, 5);
    s.feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\x1b[2;4r\x1b[3;4H\x1b7\x1b[4;1H");
    let mut late = attach(&s.view(None));
    let before = s.seq();
    s.feed(b"\r\nnew\x1b8!");
    write(&mut late, &s.view(Some(before)));
    assert_eq!(late.screen().cursor_position(), (2, 4));
    assert_eq!(late.screen().contents(), "one\nthree\nfou!\nnew\nfive");
}

#[test]
fn tail_and_search_cover_scrollback_and_screen() {
    let mut s = Screen::new(20, 3);
    for i in 1..=8 {
        s.feed(format!("line-{i} error\r\n").as_bytes());
    }
    let tail = s.tail(3);
    let lines = tail["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[2], "line-8 error");
    let found = s.search("ERROR", 2);
    assert_eq!(found["total_matches"], 8);
    assert_eq!(found["matches"].as_array().unwrap().len(), 2);
    assert_eq!(found["truncated"], true);
    assert_eq!(found["matches"][1]["text"], "line-8 error");
}

#[test]
fn dimension_extremes_remain_bounded() {
    let mut s = Screen::new(0, 0);
    s.feed("中文测试".as_bytes());
    let view = s.view(None);
    assert_eq!(view["cols"], 2);
    assert_eq!(view["rows"], 2);
    attach(&view);
    s.resize(u16::MAX, u16::MAX);
    let view = s.view(None);
    assert_eq!(view["cols"], 400);
    assert_eq!(view["rows"], 200);
    attach(&view);
}

#[test]
fn a_single_large_feed_can_hit_the_byte_limit_before_the_line_limit() {
    let mut s = Screen::new(400, 3);
    // Combining marks consume bytes without adding more columns or rows.
    let row = format!("{}\r\n", "e\u{301}".repeat(400));
    let data = format!("obsolete\r\n{}recent\r\ndone", row.repeat(7200));
    assert!(data.len() > 8 * 1024 * 1024);
    s.feed(data.as_bytes());
    let view = s.view(None);
    assert_eq!(view["gap"], true);
    assert!(view["screen"].as_str().unwrap().ends_with("recent\ndone"));
    let ansi = view["ansi"].as_str().unwrap();
    assert!(!ansi.contains("obsolete"));
    assert!(ansi.len() < 8 * 1024 * 1024);
    assert!(ansi.contains(&row));
    let seq = s.seq();
    s.feed(b"!");
    assert_eq!(s.view(Some(seq))["ansi"], "!");
}
