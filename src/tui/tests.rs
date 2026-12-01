use super::*;
use ratatui::backend::TestBackend;

fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

/// The test configuration: two providers (`local` with `test-model`,
/// `cloud` with `cloud-model`) and two profiles — `dev` (default; modes
/// `planning` (default) and `building`) and `ops` (mode `reviewing` (default)
/// and `building`).
fn test_config() -> config::AppConfig {
    let mut providers = std::collections::HashMap::new();
    providers.insert(
        "local".into(),
        config::ProviderConfig {
            model: Some("test-model".into()),
            ..Default::default()
        },
    );
    providers.insert(
        "cloud".into(),
        config::ProviderConfig {
            model: Some("cloud-model".into()),
            endpoint: Some("http://cloud.example/v1/chat/completions".into()),
            ..Default::default()
        },
    );
    let mut dev_modes = std::collections::HashMap::new();
    dev_modes.insert(
        "planning".into(),
        config::ModeConfig {
            mode_switch_prompt: Some("Plan only; do not build.".into()),
            ..Default::default()
        },
    );
    dev_modes.insert(
        "building".into(),
        config::ModeConfig {
            mode_switch_prompt: Some("Build the plan.".into()),
            ..Default::default()
        },
    );
    let mut ops_modes = std::collections::HashMap::new();
    ops_modes.insert("reviewing".into(), config::ModeConfig::default());
    ops_modes.insert(
        "building".into(),
        config::ModeConfig {
            mode_switch_prompt: Some("Build the review.".into()),
            ..Default::default()
        },
    );
    let mut profiles = std::collections::HashMap::new();
    profiles.insert(
        "dev".into(),
        config::ProfileConfig {
            system_prompt: Some("You are a careful engineer.".into()),
            default_mode: Some("planning".into()),
            modes: dev_modes,
            ..Default::default()
        },
    );
    profiles.insert(
        "ops".into(),
        config::ProfileConfig {
            default_mode: Some("reviewing".into()),
            modes: ops_modes,
            ..Default::default()
        },
    );
    config::AppConfig {
        default_provider: Some("local".into()),
        providers,
        default_profile: Some("dev".into()),
        profiles,
        ..Default::default()
    }
}

/// A minimal app with a short conversation, no file I/O. The session is
/// resolved the same way [`App::load`] does: the frontmatter's model wins,
/// the config supplies the default provider (`local`) and profile (`dev`),
/// and the mode falls back to the profile's `default_mode` (`planning`).
fn test_app() -> App {
    let conv = parser::parse(
        "---\nmodel: test-model\n---\n**User** | 2026-11-22 14:30 +00:00\n\nHello there!\n\n---\n**Assistant** | 2026-11-22 14:31 +00:00 | model: test-model\n\nHi, how can I help?\n",
    )
    .unwrap();
    let app_config = test_config();
    let session = app_config
        .resolve_session(
            conv.frontmatter.provider.as_deref(),
            conv.frontmatter.profile.as_deref(),
            conv.frontmatter.model.as_deref(),
            conv.frontmatter.endpoint.as_deref(),
            conv.last_mode(),
        )
        .unwrap();
    App {
        path: PathBuf::from("test.chat.md"),
        conv,
        app_config,
        provider: session.provider.clone(),
        profile: session.profile.clone(),
        mode: session.mode.clone(),
        mode_switch_prompt: session.mode_switch_prompt.clone(),
        model: session.model.clone(),
        endpoint: session.endpoint.clone(),
        api_key: None,
        cli_max_output_tokens: None,
        max_output_tokens: session.max_output_tokens,
        tool_config: tools::ToolConfig {
            enabled: false,
            network: false,
            allow_shell: false,
            work_dir: PathBuf::from("."),
            allowed_tools: session.allowed_tools.clone(),
            sandbox: session.sandbox.clone(),
            max_tool_output_bytes: session.max_tool_output_bytes.unwrap_or(16384),
            reasoning_history: session.reasoning_history,
        },
        compact_prompt: session.compaction_prompt.clone(),
        context_limit: session.context_limit,
        auto_compact_percent: session.auto_compact_percent,
        compact_activate_percent: session.compact_activate_percent,
        context_used: None,
        last_usage: None,
        input: String::new(),
        cursor: 0,
        scroll: 0,
        stick: true,
        streaming: false,
        reason_buf: String::new(),
        stream_buf: String::new(),
        got_reply: false,
        pending_send: None,
        pending_compact: false,
        pending_provider: None,
        pending_profile: None,
        compacting: false,
        cancel_requested: false,
        quit: false,
        status: String::new(),
        last_finish: None,
    }
}

/// Render `app` into an offscreen buffer and return its lines.
fn render(app: &App, w: u16, h: u16) -> Vec<String> {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer().content().to_vec();
    (0..h)
        .map(|y| {
            let y = y as usize;
            let w = w as usize;
            buf[y * w..(y + 1) * w]
                .iter()
                .map(|c| c.symbol().to_string())
                .collect()
        })
        .collect()
}

#[test]
fn render_220x24_shows_history_and_status() {
    let app = test_app();
    let screen = render(&app, 220, 24).join("\n");
    assert!(screen.contains("User"), "missing User role: {screen}");
    assert!(
        screen.contains("Assistant"),
        "missing Assistant role: {screen}"
    );
    assert!(screen.contains("Hello there!"));
    assert!(screen.contains("Hi, how can I help?"));
    assert!(screen.contains("test.chat.md"));
    assert!(screen.contains("model: test-model"));
    // The session names in the status bar.
    assert!(screen.contains("provider: local"), "{screen}");
    assert!(screen.contains("profile: dev"), "{screen}");
    assert!(screen.contains("mode: planning"), "{screen}");
    assert!(screen.contains("Enter send"));
    assert!(screen.contains("Shift+Tab cycle mode"));
}

#[test]
fn render_status_bar_shows_context_meter_with_limit() {
    let mut app = test_app();
    app.context_used = Some(18432);
    app.context_limit = Some(262144);
    let screen = render(&app, 140, 24).join("\n");
    // `ctx: <used>/<limit> (<pct>%)`, with k-formatted counts.
    assert!(screen.contains("ctx: 18.4k/262k (7%)"), "{screen}");
}

#[test]
fn render_status_bar_shows_context_meter_without_limit() {
    let mut app = test_app();
    app.context_used = Some(18432);
    app.context_limit = None;
    let screen = render(&app, 140, 24).join("\n");
    // No limit: the bare used count, no `/` part.
    assert!(screen.contains("ctx: 18.4k"), "{screen}");
    assert!(!screen.contains("ctx: 18.4k/"), "{screen}");

    // No count at all: the meter is hidden entirely.
    let mut app = test_app();
    app.context_used = None;
    app.context_limit = Some(262144);
    let screen = render(&app, 140, 24).join("\n");
    assert!(!screen.contains("ctx:"), "{screen}");
}

#[test]
fn render_status_bar_shows_staged_compaction_note() {
    let mut app = test_app();
    // A staged `compact: pending` pair (request + summary).
    app.conv = parser::parse(
        "**User** | 2026-11-22 14:30 +00:00\n\nHello there!\n\n---\n\
         **Assistant** | 2026-11-22 14:31 +00:00 | model: test-model\n\nHi\n\n---\n\
         **User** | compact: pending\n\nsummarize so far\n\n---\n\
         **Assistant** | 2026-11-22 14:32 +00:00 | model: test-model | tokens: 90000\n\nsummary\n",
    )
    .unwrap();
    app.context_used = Some(18432);
    app.context_limit = Some(262144);
    let screen = render(&app, 160, 24).join("\n");
    assert!(screen.contains("(compaction pending)"), "{screen}");

    // Without a staged pair the note is absent.
    let mut app = test_app();
    app.context_used = Some(18432);
    app.context_limit = Some(262144);
    let screen = render(&app, 160, 24).join("\n");
    assert!(!screen.contains("(compaction pending)"), "{screen}");
}

#[test]
fn render_narrow_20x10_no_panic() {
    let mut app = test_app();
    app.input = "a very long input line that must wrap in a narrow pane".into();
    app.cursor = app.input.len();
    let screen = render(&app, 20, 10).join("\n");
    assert!(screen.contains("test.chat.md"));
}

#[test]
fn render_streaming_shows_partial_reply() {
    let mut app = test_app();
    app.streaming = true;
    app.stream_buf = "partial answer".into();
    let screen = render(&app, 140, 24).join("\n");
    assert!(screen.contains("partial answer"));
    assert!(screen.contains("streaming…"));
}

#[test]
fn render_streaming_shows_reasoning_and_thinking_status() {
    let mut app = test_app();
    app.streaming = true;
    app.reason_buf = "let me work this out".into();
    let screen = render(&app, 140, 24).join("\n");
    assert!(screen.contains("let me work this out"));
    assert!(screen.contains("thinking…"));
}

#[test]
fn render_persisted_turn_splits_reasoning_from_answer() {
    let mut app = test_app();
    app.conv.turns.push(parser::Turn {
        role: parser::Role::Assistant,
        content: "54".into(),
        meta: parser::TurnMeta {
            timestamp: Some("2026-11-23 00:00 +00:00".into()),
            tags: vec![("thinking".into(), "true".into())],
            mode: None,
            compact: parser::CompactState::None,
            length_limit_reached: false,
            content_filtered: false,
            tokens: None,
        },
        reasoning: Some("because 6*9".into()),
        tool_calls: Vec::new(),
    });
    let screen = render(&app, 80, 24).join("\n");
    assert!(screen.contains("because 6*9"));
    assert!(screen.contains("54"));
}

#[test]
fn typing_inserts_chars_at_cursor() {
    let mut app = test_app();
    for c in "hi".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(app.input, "hi");
    assert_eq!(app.cursor, 2);
}

#[test]
fn cursor_movement_and_backspace() {
    let mut app = test_app();
    for c in "abc".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.handle_key(key(KeyCode::Left, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(app.input, "ac");
    assert_eq!(app.cursor, 1);
    app.handle_key(key(KeyCode::End, KeyModifiers::NONE));
    assert_eq!(app.cursor, 2);
    app.handle_key(key(KeyCode::Home, KeyModifiers::NONE));
    assert_eq!(app.cursor, 0);
}

#[test]
fn alt_enter_and_ctrl_j_insert_newline() {
    let mut app = test_app();
    app.handle_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Enter, KeyModifiers::ALT));
    assert_eq!(app.input, "a\n");
    assert!(app.pending_send.is_none());

    app.handle_key(key(KeyCode::Char('b'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('j'), KeyModifiers::CONTROL));
    assert_eq!(app.input, "a\nb\n");
}

#[test]
fn plain_enter_sends_and_clears_input() {
    let mut app = test_app();
    for c in "hello".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.pending_send.as_deref(), Some("hello"));
    assert!(app.input.is_empty());
    assert_eq!(app.cursor, 0);
    assert!(app.stick);
}

#[test]
fn empty_enter_does_not_send() {
    let mut app = test_app();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.pending_send.is_none());
}

#[test]
fn input_locked_while_streaming() {
    let mut app = test_app();
    app.streaming = true;
    app.handle_key(key(KeyCode::Char('x'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.input.is_empty());
    assert!(app.pending_send.is_none());
}

#[test]
fn scrolling_steps_and_repins() {
    let mut app = test_app();
    app.handle_key(key(KeyCode::PageUp, KeyModifiers::NONE));
    assert_eq!(app.scroll, SCROLL_STEP);
    assert!(!app.stick);

    app.handle_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.scroll, 2 * SCROLL_STEP);

    app.handle_key(key(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(app.scroll, SCROLL_STEP);

    // At the bottom, PageDown re-pins to the bottom.
    app.handle_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(app.stick);
    assert_eq!(app.scroll, 0);
}

#[test]
fn ctrl_c_cancels_stream_or_quits() {
    let mut app = test_app();
    // Idle: quits.
    app.handle_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.quit);

    // Streaming: requests cancel instead.
    let mut app = test_app();
    app.streaming = true;
    app.quit = false;
    app.handle_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app.quit);
    assert!(app.cancel_requested);
}

#[test]
fn esc_quits() {
    let mut app = test_app();
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.quit);
}

// -----------------------------------------------------------------------
// Slash commands and mode switching
// -----------------------------------------------------------------------

#[test]
fn slash_provider_bare_lists_and_named_switch_is_queued() {
    let mut app = test_app();

    // Bare: lists the configured providers.
    app.input = "/provider".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        app.status.contains("providers: cloud, local"),
        "{}",
        app.status
    );
    assert!(app.pending_provider.is_none());

    // Unknown: an error naming the available ones, nothing queued.
    app.input = "/provider nope".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        app.status.contains("unknown provider 'nope'"),
        "{}",
        app.status
    );
    assert!(
        app.status.contains("providers: cloud, local"),
        "{}",
        app.status
    );
    assert!(app.pending_provider.is_none());

    // Valid: queued for the event loop, which writes the frontmatter.
    app.input = "/provider cloud".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.pending_provider.as_deref(), Some("cloud"));
    assert!(app.input.is_empty());
}

#[test]
fn slash_profile_bare_lists_and_named_switch_is_queued() {
    let mut app = test_app();

    // Bare: lists the configured profiles.
    app.input = "/profile".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.status.contains("profiles: dev, ops"), "{}", app.status);

    // Unknown: an error, nothing queued.
    app.input = "/profile nope".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        app.status.contains("unknown profile 'nope'"),
        "{}",
        app.status
    );
    assert!(app.pending_profile.is_none());

    // Valid: queued for the event loop.
    app.input = "/profile ops".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.pending_profile.as_deref(), Some("ops"));
}

#[test]
fn slash_compact_still_works_and_unknown_commands_error() {
    let mut app = test_app();
    app.input = "/compact".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.pending_compact);
    assert!(app.pending_send.is_none());

    let mut app = test_app();
    app.input = "/frobnicate now".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        app.status.contains("unknown command /frobnicate"),
        "{}",
        app.status
    );
    assert!(app.pending_send.is_none());
    assert!(!app.pending_compact);
}

#[test]
fn slash_mode_switches_in_memory_and_lists_modes() {
    let mut app = test_app();
    // The active profile is `dev`: planning (default) and building.
    assert_eq!(app.mode.as_deref(), Some("planning"));

    // Bare: lists the active profile's modes (sorted).
    app.input = "/mode".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        app.status.contains("modes: building, planning"),
        "{}",
        app.status
    );

    // Switch to `building`: in memory only, and the session is re-resolved
    // (the mode's switch prompt is picked up).
    app.input = "/mode building".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.mode.as_deref(), Some("building"));
    assert!(app.mode_pending());
    assert_eq!(app.mode_switch_prompt.as_deref(), Some("Build the plan."));
    assert!(
        app.status.contains("applies to your next message"),
        "{}",
        app.status
    );

    // Unknown mode: an error naming the defined ones, no change.
    app.input = "/mode nope".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.mode.as_deref(), Some("building"));
    assert!(
        app.status
            .contains("not defined under [profiles.dev.modes]"),
        "{}",
        app.status
    );
}

#[test]
fn slash_mode_without_profile_reports_the_missing_profile() {
    let mut app = test_app();
    app.profile = None;
    app.mode = None;
    app.mode_switch_prompt = None;

    app.input = "/mode".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.status.contains("no active profile"), "{}", app.status);

    app.input = "/mode building".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.status.contains("no active profile"), "{}", app.status);
}

#[test]
fn shift_tab_cycles_modes_default_first_and_tab_indents() {
    let mut app = test_app();
    // From the default (planning): building, then back to planning.
    app.handle_key(key(KeyCode::Tab, KeyModifiers::SHIFT));
    assert_eq!(app.mode.as_deref(), Some("building"));
    assert!(app.mode_pending());
    app.handle_key(key(KeyCode::Tab, KeyModifiers::SHIFT));
    assert_eq!(app.mode.as_deref(), Some("planning"));

    // Plain Tab still indents.
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.input, "    ");
}

#[test]
fn shift_tab_without_modes_reports_an_error() {
    let mut app = test_app();
    app.profile = None;
    app.mode = None;
    app.handle_key(key(KeyCode::Tab, KeyModifiers::SHIFT));
    assert!(app.status.contains("no active profile"), "{}", app.status);
}

#[test]
fn mode_pending_tracks_the_file_mode_tag() {
    let mut app = test_app();
    // The fixture file has no mode tag, so the default-mode fallback is a
    // pending switch (the next message carries `mode: planning`).
    assert_eq!(app.mode.as_deref(), Some("planning"));
    assert!(app.mode_pending());

    // A file that already ends in the same tag is not pending...
    app.conv.turns[0].meta.mode = Some("planning".into());
    assert!(!app.mode_pending());
    // ...but one that ends in another mode is.
    app.conv.turns[0].meta.mode = Some("building".into());
    assert!(app.mode_pending());
}

#[test]
fn provider_and_profile_switches_rewrite_the_frontmatter() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("c.chat.md");
    std::fs::write(&path, "**User**\n\nhi\n").unwrap();
    let mut app = App::load(path.clone(), None, &test_config()).unwrap();

    // The config's defaults apply: provider `local`, profile `dev`, mode
    // `planning` (the file carries no frontmatter or mode tag).
    assert_eq!(app.provider.as_deref(), Some("local"));
    assert_eq!(app.profile.as_deref(), Some("dev"));
    assert_eq!(app.mode.as_deref(), Some("planning"));
    assert_eq!(app.model, "test-model");

    // `/provider cloud`: queued by handle_key, applied by the event loop —
    // the frontmatter is created and rewritten in place.
    app.input = "/provider cloud".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    let name = app.pending_provider.take().expect("queued");
    app.switch_provider(&name).unwrap();
    assert_eq!(app.provider.as_deref(), Some("cloud"));
    assert_eq!(app.endpoint, "http://cloud.example/v1/chat/completions");
    assert_eq!(app.model, "cloud-model");
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.starts_with("---\nprovider: cloud\n---\n"), "{raw}");

    // `/profile ops`: the active mode `planning` is not defined under `ops`,
    // so it falls back to `ops`' default mode (`reviewing`) — a pending
    // switch that the next user message will carry.
    app.input = "/profile ops".into();
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    let name = app.pending_profile.take().expect("queued");
    app.switch_profile(&name).unwrap();
    assert_eq!(app.profile.as_deref(), Some("ops"));
    assert_eq!(app.mode.as_deref(), Some("reviewing"));
    assert!(app.mode_pending());
    let conv = parser::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(conv.frontmatter.provider.as_deref(), Some("cloud"));
    assert_eq!(conv.frontmatter.profile.as_deref(), Some("ops"));

    // Reopening the file preserves the switched session.
    let app2 = App::load(path, None, &test_config()).unwrap();
    assert_eq!(app2.provider.as_deref(), Some("cloud"));
    assert_eq!(app2.profile.as_deref(), Some("ops"));
    assert_eq!(app2.mode.as_deref(), Some("reviewing"));
}

#[test]
fn provider_switch_on_a_file_without_frontmatter_creates_it() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("c.chat.md");
    std::fs::write(&path, "**User**\n\nhi\n").unwrap();
    let mut app = App::load(path.clone(), None, &test_config()).unwrap();

    let name = "local".to_string();
    app.switch_provider(&name).unwrap();
    let conv = parser::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(conv.had_frontmatter);
    assert_eq!(conv.frontmatter.provider.as_deref(), Some("local"));
    // The round trip preserved the conversation.
    assert_eq!(conv.turns.len(), 1);
    assert_eq!(conv.turns[0].content, "hi");
}
