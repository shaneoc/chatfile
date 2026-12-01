//! Interactive TUI for chatting with a conversation file.
//!
//! Layout: a scrollable conversation history on top (distinct styling per
//! role, with timestamps), a multi-line input box below it (`Enter` sends,
//! `Alt+Enter`/`Ctrl+J` insert a newline), and a thin status bar showing the
//! filename, active model, provider, profile, and mode, plus keybinding
//! hints.
//!
//! Streaming runs on a background tokio task feeding a `tokio::sync::mpsc`
//! channel, so the UI stays responsive while a reply arrives: `Ctrl+C`
//! cancels an active stream, and `PageUp`/`PageDown` (or `Ctrl+U`/`Ctrl+D`,
//! or the mouse wheel when `[tui] mouse` is enabled) scroll the history at
//! any time. Slash commands (typed in the input box, Enter to run):
//!
//! - `/compact` appends a `**User** | compact: true` request turn and
//!   streams the model's handoff summary as the next `**Assistant**` turn
//!   (context compaction, §5 of `docs/format.md`).
//! - `/provider [name]`, `/profile [name]` switch the conversation's
//!   provider or profile (bare command lists the available names); the
//!   choice is written to the file's YAML frontmatter in place, so it
//!   survives reopening the file.
//! - `/mode [name]` switches the conversation's operational mode (bare
//!   command lists the active profile's modes). `Shift+Tab` cycles the
//!   modes starting at the profile's `default_mode`. A mode switch is kept
//!   in memory until the user sends their own message: that message is
//!   then persisted with a `mode: <name>` header tag and the mode's
//!   `mode_switch_prompt` (when set) prepended inside it, so the leading
//!   system message — and the server's KV-cache prefix — are never
//!   rewritten (§2.6 of `docs/format.md`).

use std::path::PathBuf;

use anyhow::{Context, Result};
use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures::StreamExt;
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};
use tokio::sync::mpsc;

use crate::{config, context, llm, parser, tools};

/// Scroll step for PageUp/PageDown/Ctrl+U/Ctrl+D (and the mouse wheel),
/// in lines.
const SCROLL_STEP: usize = 10;

/// Events produced by the background streaming task (one user turn, which
/// may span several LLM round-trips when tools are called).
enum StreamEvent {
    /// A streamed delta: reasoning (thinking) text or answer content.
    Delta(llm::StreamDelta),
    /// The current assistant response has ended (before tool execution, or
    /// as the final response of the turn), with the calls it issued and how
    /// the response ended (§2.5 of `docs/format.md`).
    ResponseEnd {
        tool_calls: Vec<crate::llm::CompletedToolCall>,
        finish: crate::llm::FinishReason,
    },
    /// A tool call has been executed; the fields describe the persisted
    /// result (the call's arguments live on the issuing assistant turn).
    ToolResult {
        id: String,
        name: String,
        output: String,
    },
    /// Automatic compaction stage 1 has started (§5.4 of `docs/format.md`):
    /// the `compact: pending` request turn is persisted and the summary is
    /// streaming.
    CompactionStarted,
    /// Automatic compaction stage 1 finished; the staged pair (request +
    /// summary) is persisted. `tokens` is the summary response's total
    /// usage when reported (the new context size).
    CompactionDone { tokens: Option<u64> },
    /// Automatic compaction stage 2 (§5.4 of `docs/format.md`): the staged
    /// `compact: pending` pair was activated — the outgoing turn now
    /// carries `compact: activate` and the file was re-saved.
    CompactActivated,
    /// The whole turn finished successfully.
    Done,
    /// The turn failed with an error message.
    Failed(String),
}

/// Decoupled TUI application: UI state plus pure event handling and
/// rendering. No I/O or async inside [`App::handle_key`], the slash-command
/// handlers, or [`App::draw`]; side effects are queued in `pending_send`,
/// `pending_compact`, `pending_provider`, `pending_profile`,
/// `cancel_requested`, or `quit` for the event loop to execute.
pub struct App {
    /// Path of the conversation file being edited.
    pub path: PathBuf,
    /// Parsed conversation (kept in sync with the file).
    pub conv: parser::Conversation,
    /// The merged layered configuration (providers, profiles, modes,
    /// sandbox policy, …) for this conversation file.
    pub app_config: config::AppConfig,
    /// The active provider name (the frontmatter's `provider:` or
    /// `default_provider`); `None` when neither names one.
    pub provider: Option<String>,
    /// The active profile name (the frontmatter's `profile:` or
    /// `default_profile`); `None` when neither names one.
    pub profile: Option<String>,
    /// The active operational mode: one of the active profile's defined
    /// modes (the file's last `mode:` header tag, the profile's
    /// `default_mode`, or a mid-conversation switch); `None` when no
    /// profile is active or the profile defines no modes.
    pub mode: Option<String>,
    /// The active mode's `mode_switch_prompt` (mode tier only); `None` when
    /// no mode is active or the mode sets no switch prompt. Prepended inside
    /// the next user message when the switch has not been persisted yet
    /// (see [`App::mode_pending`]).
    pub mode_switch_prompt: Option<String>,
    /// Model name shown in the status bar and written to turn metadata.
    pub model: String,
    /// Endpoint used for streaming.
    pub endpoint: String,
    /// API key, when configured via the environment.
    pub api_key: Option<String>,
    /// The `--max-output-tokens` CLI flag value for this invocation.
    pub cli_max_output_tokens: Option<u32>,
    /// Per-response output-token limit (CLI `--max-output-tokens` >
    /// frontmatter `max_output_tokens` > active provider), sent as
    /// `max_tokens` on every request; `None` omits the field.
    pub max_output_tokens: Option<u32>,
    /// Tool configuration for this conversation (frontmatter over the
    /// resolved session from config.toml).
    pub tool_config: tools::ToolConfig,
    /// The resolved compaction prompt (mode → profile → provider →
    /// top-level `compaction_prompt` in config.toml), when set.
    pub compact_prompt: Option<String>,
    /// The model's context window in tokens (the active provider's
    /// `context_limit`); `None` disables the limit part of the context
    /// meter and automatic compaction (§5.4 of `docs/format.md`).
    pub context_limit: Option<u64>,
    /// Percentage of `context_limit` at which to stage an automatic
    /// compaction, stage 1 (the active provider's `auto_compact_percent`);
    /// `None` keeps the default of 80.
    pub auto_compact_percent: Option<u8>,
    /// Percentage of `context_limit` at which to activate a staged
    /// automatic compaction, stage 2 (the active provider's
    /// `compact_activate_percent`); `None` keeps the default of 92.
    pub compact_activate_percent: Option<u8>,
    /// The context size in tokens shown by the status-bar meter: seeded
    /// from the persisted `tokens:` count of the most recent assistant turn
    /// in the window ([`parser::Conversation::last_assistant_tokens_in_window`])
    /// and updated on every streamed usage report.
    pub context_used: Option<u64>,
    /// The total token usage of the response currently streaming (from its
    /// final chunk's `usage`); persisted as the `tokens:` count when the
    /// response is saved.
    pub last_usage: Option<u64>,
    /// Multi-line input buffer.
    pub input: String,
    /// Byte offset of the cursor within `input`.
    pub cursor: usize,
    /// Index of the first visible history line (clamped at render time).
    pub scroll: usize,
    /// When true, new content keeps the view pinned to the bottom.
    pub stick: bool,
    /// True while an assistant reply is streaming.
    pub streaming: bool,
    /// In-progress reasoning (thinking) text for the active reply.
    pub reason_buf: String,
    /// In-progress assistant reply text.
    pub stream_buf: String,
    /// Whether the active turn has persisted anything yet (an assistant
    /// response or a tool result); decides the "no reply produced" status.
    pub got_reply: bool,
    /// User message queued by [`App::handle_key`] for the event loop to send.
    pub pending_send: Option<String>,
    /// A `/compact` command queued by [`App::handle_key`] for the event loop
    /// to run (persists the `compact: true` request turn, then streams the
    /// handoff summary).
    pub pending_compact: bool,
    /// A `/provider <name>` command queued by [`App::handle_key`] for the
    /// event loop (rewrites the frontmatter in place, then re-resolves the
    /// session).
    pub pending_provider: Option<String>,
    /// A `/profile <name>` command queued by [`App::handle_key`] for the
    /// event loop (rewrites the frontmatter in place, re-validates the
    /// active mode, then re-resolves the session).
    pub pending_profile: Option<String>,
    /// True while a `/compact` summary is streaming; the reply is persisted
    /// as an `**Assistant**` turn when the stream ends.
    pub compacting: bool,
    /// Set by Ctrl+C while streaming; the event loop aborts the task.
    pub cancel_requested: bool,
    /// Set when the user quits (Esc, or Ctrl+C while idle).
    pub quit: bool,
    /// The finish reason of the most recent response that ended this turn
    /// (cleared when the turn completes); drives the status-bar truncation
    /// notice and non-fatal warnings (§2.5 of `docs/format.md`).
    pub last_finish: Option<llm::FinishReason>,
    /// Short message shown in the status bar.
    pub status: String,
}

impl App {
    /// Load a conversation file and prepare an app for it. The session —
    /// the active provider, profile, and mode plus the endpoint, model, API
    /// key, tool configuration, and compaction prompt — is resolved from
    /// the frontmatter, the file's last `mode:` header tag, and the layered
    /// configuration (see [`config::resolve_session`]); the output-token
    /// limit from the CLI flag, the frontmatter, and the active provider.
    pub fn load(
        path: PathBuf,
        cli_max_output_tokens: Option<u32>,
        app_config: &config::AppConfig,
    ) -> Result<Self> {
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let conv =
            parser::parse(&raw).with_context(|| format!("failed to parse {}", path.display()))?;
        // The conversation's current mode is the last `mode:` header tag in
        // the file; when none has been sent, the session falls back to the
        // active profile's `default_mode` (or to no mode).
        let session = app_config.resolve_session(
            conv.frontmatter.provider.as_deref(),
            conv.frontmatter.profile.as_deref(),
            conv.frontmatter.model.as_deref(),
            conv.frontmatter.endpoint.as_deref(),
            conv.last_mode(),
        )?;
        let max_output_tokens = cli_max_output_tokens
            .or(conv.frontmatter.max_output_tokens)
            .or(session.max_output_tokens);
        let tool_config = tools::ToolConfig::for_session(&conv.frontmatter, &path, &session);
        // Seed the context meter from the persisted `tokens:` count of the
        // most recent assistant turn in the window.
        let context_used = conv.last_assistant_tokens_in_window();
        Ok(Self {
            path,
            conv,
            app_config: app_config.clone(),
            provider: session.provider.clone(),
            profile: session.profile.clone(),
            mode: session.mode.clone(),
            mode_switch_prompt: session.mode_switch_prompt.clone(),
            model: session.model.clone(),
            endpoint: session.endpoint.clone(),
            api_key: session.api_key.clone(),
            cli_max_output_tokens,
            max_output_tokens,
            tool_config,
            compact_prompt: session.compaction_prompt.clone(),
            context_limit: session.context_limit,
            auto_compact_percent: session.auto_compact_percent,
            compact_activate_percent: session.compact_activate_percent,
            context_used,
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
            last_finish: None,
            status: String::new(),
        })
    }

    /// Re-resolve the session from the current frontmatter, active profile,
    /// and in-memory mode, refreshing every session-derived field (endpoint,
    /// model, API key, output-token limit, tool configuration, compaction
    /// prompt, and the active mode's switch prompt and thresholds). Pure: no
    /// I/O, so it is safe from [`App::handle_key`].
    pub fn apply_session(&mut self) -> Result<()> {
        let session = self.app_config.resolve_session(
            self.conv.frontmatter.provider.as_deref(),
            self.conv.frontmatter.profile.as_deref(),
            self.conv.frontmatter.model.as_deref(),
            self.conv.frontmatter.endpoint.as_deref(),
            self.mode.as_deref(),
        )?;
        self.provider = session.provider.clone();
        self.profile = session.profile.clone();
        self.mode = session.mode.clone();
        self.mode_switch_prompt = session.mode_switch_prompt.clone();
        self.model = session.model.clone();
        self.endpoint = session.endpoint.clone();
        self.api_key = session.api_key.clone();
        self.max_output_tokens = self
            .cli_max_output_tokens
            .or(self.conv.frontmatter.max_output_tokens)
            .or(session.max_output_tokens);
        self.tool_config =
            tools::ToolConfig::for_session(&self.conv.frontmatter, &self.path, &session);
        self.compact_prompt = session.compaction_prompt.clone();
        self.context_limit = session.context_limit;
        self.auto_compact_percent = session.auto_compact_percent;
        self.compact_activate_percent = session.compact_activate_percent;
        Ok(())
    }

    /// True when the active mode differs from the file's last `mode:` header
    /// tag: the user's next message carries the switch marker — the
    /// `mode: <name>` header tag and, when set, the mode's
    /// `mode_switch_prompt` prepended inside the text — so the switch is
    /// persisted without rewriting the leading system message (the
    /// KV-cache-safe switch; §2.6 of `docs/format.md`).
    pub fn mode_pending(&self) -> bool {
        self.mode.as_deref() != self.conv.last_mode()
    }

    /// The active profile's persona system prompt (the leading tier of the
    /// session's system message), or `None` when no profile is active or
    /// the profile sets no `system_prompt`.
    pub fn profile_system_prompt(&self) -> Option<&str> {
        self.profile.as_deref().and_then(|p| {
            self.app_config
                .profiles
                .get(p)
                .and_then(|pr| pr.system_prompt.as_deref())
        })
    }

    /// Re-read the file, apply `f` to its frontmatter, and write the whole
    /// file back (the parse/serialize round trip is lossless by spec).
    /// Replaces the in-memory conversation with the re-parsed file.
    fn write_frontmatter(&mut self, f: impl FnOnce(&mut parser::Frontmatter)) -> Result<()> {
        let raw = std::fs::read_to_string(&self.path)
            .with_context(|| format!("failed to read {}", self.path.display()))?;
        let mut conv = parser::parse(&raw)
            .with_context(|| format!("failed to parse {}", self.path.display()))?;
        f(&mut conv.frontmatter);
        // The frontmatter block is (re)created when the switch left
        // non-default fields on a file that previously had none.
        if !conv.frontmatter.is_empty() {
            conv.had_frontmatter = true;
        }
        let markdown = parser::to_markdown(&conv);
        std::fs::write(&self.path, markdown)
            .with_context(|| format!("failed to write {}", self.path.display()))?;
        self.conv = conv;
        Ok(())
    }

    /// A `/provider <name>` switch: rewrite the file's frontmatter in place
    /// (so the choice survives reopening the file), then re-resolve the
    /// session. The mode is untouched by a provider switch.
    fn switch_provider(&mut self, name: &str) -> Result<()> {
        self.write_frontmatter(|fm| fm.provider = Some(name.to_string()))?;
        self.apply_session()?;
        Ok(())
    }

    /// A `/profile <name>` switch: rewrite the file's frontmatter in place,
    /// then re-resolve the session. When the active mode is not defined
    /// under the new profile, it falls back to the new profile's
    /// `default_mode` (or no mode); because the file's last `mode:` tag then
    /// differs from the active mode, the fallback rides on the user's next
    /// message like any other switch.
    fn switch_profile(&mut self, name: &str) -> Result<()> {
        self.write_frontmatter(|fm| fm.profile = Some(name.to_string()))?;
        if let (Some(current), Some(profile)) =
            (self.mode.clone(), self.app_config.profiles.get(name))
        {
            if !profile.modes.contains_key(&current) {
                self.mode = profile.default_mode.clone();
            }
        }
        self.apply_session()?;
        Ok(())
    }

    /// Scroll up by one step, unpinning from the bottom.
    pub fn scroll_up(&mut self) {
        self.scroll += SCROLL_STEP;
        self.stick = false;
    }

    /// Scroll down by one step; at the bottom, re-pin to it.
    pub fn scroll_down(&mut self) {
        if self.scroll <= SCROLL_STEP {
            // Reached the bottom: re-pin to it.
            self.stick = true;
            self.scroll = 0;
        } else {
            self.scroll -= SCROLL_STEP;
        }
    }

    /// Handle a mouse event: the scroll wheel scrolls the history like
    /// PageUp/PageDown (events are only delivered when mouse capture is
    /// enabled).
    pub fn handle_mouse(&mut self, mouse: crossterm::event::MouseEvent) {
        match mouse.kind {
            crossterm::event::MouseEventKind::ScrollUp => self.scroll_up(),
            crossterm::event::MouseEventKind::ScrollDown => self.scroll_down(),
            _ => {}
        }
    }

    /// Insert `s` at the cursor and advance the cursor past it.
    fn insert_str(&mut self, s: &str) {
        self.input.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    /// Delete the character before the cursor (UTF-8 safe).
    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.cursor;
        let mut start = self.cursor - 1;
        while !self.input.is_char_boundary(start) {
            start -= 1;
        }
        self.input.replace_range(start..end, "");
        self.cursor = start;
    }

    /// Move the cursor one character left.
    fn cursor_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut start = self.cursor - 1;
        while start > 0 && !self.input.is_char_boundary(start) {
            start -= 1;
        }
        self.cursor = start;
    }

    /// Move the cursor one character right.
    fn cursor_right(&mut self) {
        if self.cursor == self.input.len() {
            return;
        }
        let mut end = self.cursor + 1;
        while end < self.input.len() && !self.input.is_char_boundary(end) {
            end += 1;
        }
        self.cursor = end;
    }
}

impl App {
    /// Process one key event. Pure state transition: no I/O, no async.
    /// Side effects are queued in `pending_send`, `cancel_requested`, or
    /// `quit` for the event loop to execute.
    pub fn handle_key(&mut self, key: KeyEvent) {
        match (key.code, key.modifiers) {
            // Quit: Esc always; Ctrl+C cancels an active stream first.
            (KeyCode::Esc, _) => self.quit = true,
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                if self.streaming {
                    self.cancel_requested = true;
                    self.status = "cancelling…".into();
                } else {
                    self.quit = true;
                }
            }
            // Scrolling works at any time, including while streaming.
            (KeyCode::PageUp, _) | (KeyCode::Char('u'), KeyModifiers::CONTROL) => self.scroll_up(),
            (KeyCode::PageDown, _) | (KeyCode::Char('d'), KeyModifiers::CONTROL) => {
                self.scroll_down()
            }
            // Input editing is locked while a reply is streaming.
            _ if self.streaming => {}
            // Newline: Alt+Enter or Ctrl+J.
            (KeyCode::Enter, m) if m.contains(KeyModifiers::ALT) => self.insert_str("\n"),
            (KeyCode::Char('j'), KeyModifiers::CONTROL) => self.insert_str("\n"),
            // Plain Enter sends the input or runs a slash command
            // (`/compact`, `/provider [name]`, `/profile [name]`,
            // `/mode [name]`).
            (KeyCode::Enter, m) if m.is_empty() => {
                let text = self.input.trim().to_string();
                if !text.is_empty() {
                    self.run_input(&text);
                    self.input.clear();
                    self.cursor = 0;
                    self.scroll = 0;
                    self.stick = true;
                }
            }
            (KeyCode::Backspace, _) => self.backspace(),
            (KeyCode::Left, _) => self.cursor_left(),
            (KeyCode::Right, _) => self.cursor_right(),
            (KeyCode::Home, _) => self.cursor = 0,
            (KeyCode::End, _) => self.cursor = self.input.len(),
            // Shift+Tab cycles the active profile's modes; plain Tab
            // indents.
            (KeyCode::Tab, KeyModifiers::SHIFT) => self.cycle_mode(),
            (KeyCode::Tab, _) => self.insert_str("    "),
            (KeyCode::Char(c), m) if !m.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
                let mut s = String::new();
                s.push(c);
                self.insert_str(&s);
            }
            _ => {}
        }
    }

    /// Run the text just submitted: send it as a user message, or — when it
    /// is a slash command — dispatch it (`/compact`, `/provider [name]`,
    /// `/profile [name]`, `/mode [name]`). Pure: file writes are queued in
    /// `pending_*` for the event loop.
    fn run_input(&mut self, text: &str) {
        if text == "/compact" {
            self.pending_compact = true;
            self.status = "compacting…".into();
            return;
        }
        let Some(rest) = text.strip_prefix('/') else {
            self.pending_send = Some(text.to_string());
            self.status = "sending…".into();
            return;
        };
        let mut parts = rest.splitn(2, ' ');
        let cmd = parts.next().unwrap_or("");
        let arg = parts.next();
        match cmd {
            "provider" => self.cmd_provider(arg),
            "profile" => self.cmd_profile(arg),
            "mode" => self.cmd_mode(arg),
            other => {
                self.status = format!(
                    "unknown command /{other} (available: /compact, /provider, /profile, /mode)"
                );
            }
        }
    }

    /// The status-bar text listing the named `kind`s (`providers: a, b`, or
    /// a "none configured" note).
    fn list_names(kind: &str, names: Vec<String>) -> String {
        if names.is_empty() {
            format!("no {kind}s configured (set [{kind}s.<name>] in config.toml)")
        } else {
            format!("{kind}s: {}", names.join(", "))
        }
    }

    /// `/provider [name]`: bare lists the configured providers; with a valid
    /// argument, queues the switch for the event loop (which rewrites the
    /// file's frontmatter in place and re-resolves the session).
    fn cmd_provider(&mut self, arg: Option<&str>) {
        let mut names: Vec<String> = self.app_config.providers.keys().cloned().collect();
        names.sort();
        match arg {
            None => self.status = Self::list_names("provider", names),
            Some(name) => {
                if !self.app_config.providers.contains_key(name) {
                    self.status = format!(
                        "unknown provider '{name}' ({})",
                        Self::list_names("provider", names)
                    );
                    return;
                }
                self.pending_provider = Some(name.to_string());
                self.status = format!("switching provider to {name}…");
            }
        }
    }

    /// `/profile [name]`: bare lists the configured profiles; with a valid
    /// argument, queues the switch for the event loop (which rewrites the
    /// file's frontmatter in place, re-validates the active mode, and
    /// re-resolves the session).
    fn cmd_profile(&mut self, arg: Option<&str>) {
        let mut names: Vec<String> = self.app_config.profiles.keys().cloned().collect();
        names.sort();
        match arg {
            None => self.status = Self::list_names("profile", names),
            Some(name) => {
                if !self.app_config.profiles.contains_key(name) {
                    self.status = format!(
                        "unknown profile '{name}' ({})",
                        Self::list_names("profile", names)
                    );
                    return;
                }
                self.pending_profile = Some(name.to_string());
                self.status = format!("switching profile to {name}…");
            }
        }
    }

    /// `/mode [name]`: bare lists the active profile's modes; with a valid
    /// argument, switches to that mode in memory and re-resolves the
    /// session. The switch is not persisted yet — it rides on the user's
    /// next message as the `mode: <name>` header tag with the mode's
    /// `mode_switch_prompt` (when set) prepended inside the text (§2.6 of
    /// `docs/format.md`).
    fn cmd_mode(&mut self, arg: Option<&str>) {
        let profile_name = self.profile.clone();
        let profile = profile_name
            .as_deref()
            .and_then(|p| self.app_config.profiles.get(p));
        match arg {
            None => {
                let Some(profile) = profile else {
                    self.status = "no active profile (set one with /profile)".into();
                    return;
                };
                let mut names: Vec<String> = profile.modes.keys().cloned().collect();
                names.sort();
                self.status = if names.is_empty() {
                    format!(
                        "no modes defined for the active profile ({})",
                        profile_name.as_deref().unwrap_or("?")
                    )
                } else {
                    format!("modes: {}", names.join(", "))
                };
            }
            Some(name) => {
                let Some(profile_name) = &profile_name else {
                    self.status = "no active profile (set one with /profile)".into();
                    return;
                };
                let Some(profile) = self.app_config.profiles.get(profile_name) else {
                    // Unreachable: `default_profile` is validated at load.
                    self.status = "no active profile".into();
                    return;
                };
                if !profile.modes.contains_key(name) {
                    let mut names: Vec<String> = profile.modes.keys().cloned().collect();
                    names.sort();
                    self.status = format!(
                        "mode '{name}' is not defined under [profiles.{profile_name}.modes] ({})",
                        Self::list_names("mode", names)
                    );
                    return;
                }
                self.mode = Some(name.to_string());
                if let Err(e) = self.apply_session() {
                    self.status = format!("error: {e}");
                    return;
                }
                self.status = if self.mode_pending() {
                    format!("mode: {name} (applies to your next message)")
                } else {
                    format!("mode: {name}")
                };
            }
        }
    }

    /// Shift+Tab: cycle to the next mode of the active profile — the
    /// profile's `default_mode` first, then the remaining modes in sorted
    /// order. Like `/mode`, the switch is in memory only and rides on the
    /// user's next message.
    fn cycle_mode(&mut self) {
        let Some(profile_name) = &self.profile else {
            self.status = "no active profile (set one with /profile)".into();
            return;
        };
        let Some(profile) = self.app_config.profiles.get(profile_name) else {
            self.status = "no active profile".into();
            return;
        };
        if profile.modes.is_empty() {
            self.status = format!("no modes defined for the active profile ({profile_name})");
            return;
        }
        // Cycle order: the profile's `default_mode` first, then the
        // remaining modes in sorted order.
        let mut order: Vec<&String> = Vec::new();
        if let Some(d) = &profile.default_mode {
            order.push(d);
        }
        let mut rest: Vec<&String> = profile
            .modes
            .keys()
            .filter(|k| Some(*k) != profile.default_mode.as_ref())
            .collect();
        rest.sort();
        order.extend(rest);
        let next = match self.mode.as_deref() {
            Some(cur) => order
                .iter()
                .position(|n| n.as_str() == cur)
                .map(|i| order[(i + 1) % order.len()])
                .unwrap_or(order[0]),
            None => order[0],
        };
        let next = next.to_string();
        self.mode = Some(next.clone());
        if let Err(e) = self.apply_session() {
            self.status = format!("error: {e}");
            return;
        }
        self.status = if self.mode_pending() {
            format!("mode: {next} (applies to your next message)")
        } else {
            format!("mode: {next}")
        };
    }

    /// The conversation as styled lines for the history pane, including the
    /// in-progress assistant reply while streaming.
    pub fn history_lines(&self) -> Vec<Line<'static>> {
        let mut lines: Vec<Line<'static>> = Vec::new();
        for t in &self.conv.turns {
            if t.role == parser::Role::Tool {
                push_tool_turn(&mut lines, t);
            } else {
                push_turn(
                    &mut lines,
                    t.role,
                    &t.meta,
                    t.reasoning.as_deref(),
                    &t.content,
                );
            }
            lines.push(Line::default());
        }
        if self.streaming {
            let meta = parser::TurnMeta {
                timestamp: Some(parser::now_timestamp()),
                tags: vec![("model".into(), self.model.clone())],
                mode: None,
                compact: parser::CompactState::None,
                length_limit_reached: false,
                content_filtered: false,
                tokens: None,
            };
            let reason = (!self.reason_buf.is_empty()).then_some(self.reason_buf.as_str());
            push_turn(
                &mut lines,
                parser::Role::Assistant,
                &meta,
                reason,
                &self.stream_buf,
            );
        }
        lines
    }

    /// Wrap one logical line into visual segments of display width `width`
    /// (a single over-wide character may exceed it).
    fn wrap_logical(line: &str, width: usize) -> Vec<String> {
        if width == 0 {
            return vec![line.to_string()];
        }
        let mut segs = Vec::new();
        let mut cur = String::new();
        let mut w = 0usize;
        for c in line.chars() {
            let cw = char_width(c);
            if w + cw > width && !cur.is_empty() {
                segs.push(std::mem::take(&mut cur));
                w = 0;
            }
            cur.push(c);
            w += cw;
        }
        segs.push(cur);
        segs
    }

    /// The cursor position in display cells `(row, col)` of the wrapped
    /// input, matching how the input pane is rendered.
    fn cursor_visual(&self, width: usize) -> (usize, usize) {
        let before = &self.input[..self.cursor];
        let line_idx = before.matches('\n').count();
        let line_start = before.rfind('\n').map(|p| p + 1).unwrap_or(0);
        let target_col: usize = self.input[line_start..self.cursor]
            .chars()
            .map(char_width)
            .sum();
        let mut row = 0usize;
        for (i, logical) in self.input.split('\n').enumerate() {
            if i > line_idx {
                break;
            }
            let segs = Self::wrap_logical(logical, width);
            if i == line_idx {
                let mut acc = 0usize;
                for (si, seg) in segs.iter().enumerate() {
                    let sw: usize = seg.chars().map(char_width).sum();
                    if target_col <= acc + sw || si == segs.len() - 1 {
                        return (row + si, target_col.saturating_sub(acc));
                    }
                    acc += sw;
                }
            }
            row += segs.len().max(1);
        }
        (0, 0)
    }

    /// Render the app into `frame`. Pure: reads state only.
    pub fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        if area.height < 2 || area.width == 0 {
            return;
        }
        let history = self.history_lines();
        let total = history.len();

        let input_logical = self.input.lines().count().max(1);
        let input_height = (input_logical as u16).min(area.height - 1).max(1);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(0),
                Constraint::Length(input_height),
                Constraint::Length(1),
            ])
            .split(area);

        // History pane (scrollable).
        let h_area = chunks[0];
        if h_area.height > 0 {
            let visible = h_area.height as usize;
            let first = if total <= visible {
                0
            } else if self.stick {
                total - visible
            } else {
                self.scroll.min(total - visible)
            };
            let end = (first + visible).min(total);
            let view: Vec<Line<'static>> = history[first..end].to_vec();
            frame.render_widget(Paragraph::new(view).wrap(Wrap { trim: false }), h_area);
        }

        // Input pane (wrapped, with the terminal cursor placed in it).
        let i_area = chunks[1];
        if i_area.height > 0 {
            let width = i_area.width as usize;
            let mut visual: Vec<Line<'static>> = Vec::new();
            for l in self.input.split('\n') {
                for seg in Self::wrap_logical(l, width) {
                    visual.push(Line::from(seg));
                }
            }
            // The input grows upward: keep the last `height` visual lines.
            let skip = visual.len().saturating_sub(i_area.height as usize);
            let view: Vec<Line<'static>> = visual[skip..].to_vec();
            frame.render_widget(Paragraph::new(view), i_area);

            let (row, col) = self.cursor_visual(width);
            let row = row.saturating_sub(skip);
            if (row as u16) < i_area.height {
                frame.set_cursor_position((i_area.x + col as u16, i_area.y + row as u16));
            }
        }

        // Status bar.
        let s_area = chunks[2];
        if s_area.height > 0 {
            let state = if self.streaming {
                if self.stream_buf.is_empty() && !self.reason_buf.is_empty() {
                    format!("thinking… ({} chars)", self.reason_buf.chars().count())
                } else if !self.stream_buf.is_empty() {
                    format!("streaming… ({} chars)", self.stream_buf.chars().count())
                } else if !self.status.is_empty() {
                    // Between responses (e.g. a tool just ran).
                    self.status.clone()
                } else {
                    "waiting…".to_string()
                }
            } else if self.status.is_empty() {
                "ready".to_string()
            } else {
                self.status.clone()
            };
            let name = self
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("?");
            // Context meter: `ctx: 18.4k/262k (7%)` when the profile sets a
            // `context_limit`, `ctx: 18.4k` otherwise; hidden until a token
            // count is known (seeded at load, updated on usage reports).
            // While a `compact: pending` pair is staged, a note marks the
            // warm phase (§5.4 of `docs/format.md`).
            let staged = self.conv.has_staged_pending();
            let ctx = self.context_used.map(|used| {
                let base = match self.context_limit {
                    Some(limit) if limit > 0 => format!(
                        "ctx: {}/{} ({}%)",
                        format_tokens(used),
                        format_tokens(limit),
                        used * 100 / limit
                    ),
                    _ => format!("ctx: {}", format_tokens(used)),
                };
                if staged {
                    format!("{base} (compaction pending)")
                } else {
                    base
                }
            });
            let mut parts = vec![name.to_string(), format!("model: {}", self.model)];
            if let Some(p) = &self.provider {
                parts.push(format!("provider: {p}"));
            }
            if let Some(p) = &self.profile {
                parts.push(format!("profile: {p}"));
            }
            if let Some(m) = &self.mode {
                parts.push(format!("mode: {m}"));
            }
            if let Some(ctx) = ctx {
                parts.push(ctx);
            }
            parts.push(state);
            let text = format!(
                " {} | Enter send · /provider /profile /mode switch · Shift+Tab cycle mode · Alt+Enter newline · PgUp/PgDn scroll · Ctrl+C cancel/quit",
                parts.join(" | ")
            );
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    text,
                    Style::default().add_modifier(Modifier::DIM),
                ))),
                s_area,
            );
        }
    }
}

/// Push one turn (role line, optional reasoning block, content) into
/// `lines` with role styling. Reasoning renders dimmed and italic so it is
/// clearly secondary to the answer.
fn push_turn(
    lines: &mut Vec<Line<'static>>,
    role: parser::Role,
    meta: &parser::TurnMeta,
    reasoning: Option<&str>,
    content: &str,
) {
    let mut spans = vec![Span::styled(
        role.title().to_string(),
        role_style(role).add_modifier(Modifier::BOLD),
    )];
    if let Some(m) = meta.render() {
        spans.push(Span::styled(
            format!(" | {m}"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    lines.push(Line::from(spans));
    let reason_style = Style::default().add_modifier(Modifier::DIM | Modifier::ITALIC);
    if let Some(r) = reasoning {
        for l in r.lines() {
            lines.push(Line::from(Span::styled(l.to_string(), reason_style)));
        }
    }
    for l in content.lines() {
        lines.push(Line::from(l.to_string()));
    }
}

/// Push a persisted `**Tool**` turn into `lines`: the role line, the tool
/// name dimmed, then the output indented. Falls back to the raw content
/// when the turn is not a well-formed tool turn.
fn push_tool_turn(lines: &mut Vec<Line<'static>>, t: &parser::Turn) {
    let mut spans = vec![Span::styled(
        t.role.title().to_string(),
        role_style(t.role).add_modifier(Modifier::BOLD),
    )];
    if let Some(m) = t.meta.render() {
        spans.push(Span::styled(
            format!(" | {m}"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    lines.push(Line::from(spans));
    let dim = Style::default().add_modifier(Modifier::DIM);
    match parser::parse_tool_turn(t) {
        Some(data) => {
            lines.push(Line::from(Span::styled(
                format!("{} ({})", data.name, data.id),
                dim,
            )));
            for l in data.output.lines() {
                lines.push(Line::from(Span::styled(format!("  {l}"), dim)));
            }
        }
        None => {
            for l in t.content.lines() {
                lines.push(Line::from(Span::styled(format!("  {l}"), dim)));
            }
        }
    }
}

/// Format a token count for the status-bar context meter (`18432` →
/// `18.4k`, `262144` → `262k`, `1234567` → `1.2M`).
fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 100_000 {
        format!("{:.0}k", n as f64 / 1000.0)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        format!("{n}")
    }
}

/// Display width of a character (control characters count as one cell).
fn char_width(c: char) -> usize {
    unicode_width::UnicodeWidthChar::width(c)
        .unwrap_or(0)
        .max(1)
}

/// Per-role base color for the history pane.
fn role_style(role: parser::Role) -> Style {
    let color = match role {
        parser::Role::User => Color::Blue,
        parser::Role::Assistant => Color::Green,
        parser::Role::System => Color::Yellow,
        parser::Role::Tool => Color::Magenta,
    };
    Style::default().fg(color)
}

/// Run the interactive TUI for `path` (the file must exist). When `mouse`
/// is true, mouse capture is enabled so the scroll wheel scrolls the
/// history. `cli_max_output_tokens` is the `--max-output-tokens` flag value,
/// which overrides the frontmatter and the active profile.
pub async fn run_tui(
    path: PathBuf,
    mouse: bool,
    cli_max_output_tokens: Option<u32>,
    config: &config::AppConfig,
) -> Result<()> {
    let mut app = App::load(path, cli_max_output_tokens, config)?;
    enable_raw_mode().context("failed to enable raw terminal mode")?;
    let mut stdout = std::io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    if mouse {
        execute!(stdout, EnableMouseCapture)?;
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = event_loop(&mut terminal, &mut app).await;
    // Restore the terminal even when the loop failed.
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    if mouse {
        execute!(terminal.backend_mut(), DisableMouseCapture)?;
    }
    terminal.show_cursor()?;
    result
}

/// The main select! loop: terminal events, stream events, and queued
/// side effects (send / cancel).
async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel::<StreamEvent>();
    let mut stream_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut key_events = event::EventStream::new();

    loop {
        terminal.draw(|f| app.draw(f))?;

        // Queued user submission: persist the turn, then start streaming.
        if let Some(content) = app.pending_send.take() {
            match submit(app, &tx, content).await {
                Ok(task) => stream_task = Some(task),
                Err(e) => {
                    app.status = format!("error: {e}");
                }
            }
        }

        // Queued `/compact`: persist the request turn, then stream the
        // handoff summary.
        if app.pending_compact {
            app.pending_compact = false;
            match compact(app, &tx).await {
                Ok(task) => stream_task = Some(task),
                Err(e) => {
                    app.status = format!("error: {e}");
                }
            }
        }

        // Queued `/provider <name>`: rewrite the file's frontmatter in
        // place, then re-resolve the session.
        if let Some(name) = app.pending_provider.take() {
            match app.switch_provider(&name) {
                Ok(()) => app.status = format!("provider: {name}"),
                Err(e) => app.status = format!("error: {e}"),
            }
        }

        // Queued `/profile <name>`: rewrite the file's frontmatter in
        // place, re-validate the active mode, then re-resolve the session.
        if let Some(name) = app.pending_profile.take() {
            match app.switch_profile(&name) {
                Ok(()) => app.status = format!("profile: {name}"),
                Err(e) => app.status = format!("error: {e}"),
            }
        }

        // Queued cancel (Ctrl+C while streaming).
        if app.cancel_requested {
            app.cancel_requested = false;
            if let Some(h) = stream_task.take() {
                h.abort();
            }
            app.streaming = false;
            app.compacting = false;
            app.reason_buf.clear();
            app.stream_buf.clear();
            app.got_reply = false;
            app.status = "stream cancelled".into();
        }

        tokio::select! {
            maybe_ev = key_events.next() => {
                match maybe_ev {
                    Some(Ok(Event::Key(key))) => {
                        app.handle_key(key);
                        if app.quit {
                            break;
                        }
                    }
                    // Mouse wheel scrolls the history (only delivered when
                    // mouse capture is enabled).
                    Some(Ok(Event::Mouse(mouse))) => app.handle_mouse(mouse),
                    Some(Err(e)) => return Err(e.into()),
                    _ => {}
                }
            }
            maybe_event = rx.recv() => {
                match maybe_event {
                    Some(StreamEvent::Delta(llm::StreamDelta::Reasoning(s))) => {
                        app.reason_buf.push_str(&s);
                    }
                    Some(StreamEvent::Delta(llm::StreamDelta::Content(s))) => {
                        app.stream_buf.push_str(&s);
                    }
                    // The response's usage updates the context meter and is
                    // persisted as the `tokens:` count of the saved turn.
                    Some(StreamEvent::Delta(llm::StreamDelta::Usage(u))) => {
                        app.context_used = Some(u.total_tokens);
                        app.last_usage = Some(u.total_tokens);
                    }
                    // Tool-call fragments and finish markers are consumed by
                    // the loop itself; they never reach the UI.
                    Some(StreamEvent::Delta(_)) => {}
                    Some(StreamEvent::CompactionStarted) => {
                        app.status = "compacting…".into();
                    }
                    Some(StreamEvent::CompactionDone { tokens }) => {
                        if let Some(t) = tokens {
                            app.context_used = Some(t);
                        }
                        // The summary was displayed only; its turn is already
                        // persisted by the compaction itself. Drop the
                        // displayed text and the summary's usage (which must
                        // not leak into the next saved turn), and re-read the
                        // file so the history shows the new checkpoint turns.
                        app.reason_buf.clear();
                        app.stream_buf.clear();
                        app.last_usage = None;
                        if let Ok(raw) = std::fs::read_to_string(&app.path) {
                            if let Ok(c) = parser::parse(&raw) {
                                app.conv = c;
                            }
                        }
                        app.status = "compacted".into();
                    }
                    Some(StreamEvent::CompactActivated) => {
                        // The outgoing turn now carries `compact: activate`
                        // and the file was re-saved; re-read it so the
                        // windowing (and the staged-pair note) reflect the
                        // activation.
                        if let Ok(raw) = std::fs::read_to_string(&app.path) {
                            if let Ok(c) = parser::parse(&raw) {
                                app.conv = c;
                            }
                        }
                        app.status = "compaction activated".into();
                    }
                    Some(StreamEvent::ResponseEnd {
                        tool_calls,
                        finish,
                    }) => {
                        let tokens = app.last_usage.take();
                        finalize_response(
                            app,
                            &tool_calls,
                            finish.is_length(),
                            finish.is_content_filter(),
                            tokens,
                        )?;
                        app.last_finish = Some(finish);
                    }
                    Some(StreamEvent::ToolResult {
                        id,
                        name,
                        output,
                    }) => {
                        let turn = tools::tool_turn(&name, &id, &output);
                        tools::append_turn(&app.path, &turn)?;
                        app.conv.turns.push(turn);
                        app.got_reply = true;
                        app.status = format!("tool: {name}");
                    }
                    Some(StreamEvent::Done) => {
                        if let Some(h) = stream_task.take() {
                            let _ = h.await;
                        }
                        app.streaming = false;
                        let compacting = app.compacting;
                        app.compacting = false;
                        // The status reflects whether anything was persisted,
                        // and — when a response was — how it ended (§2.5):
                        // the truncation notice for "length", or the
                        // non-fatal warning for a missing/unknown
                        // finish_reason.
                        app.status = if !app.got_reply {
                            (if compacting {
                                "no summary produced"
                            } else {
                                "no reply produced"
                            })
                            .into()
                        } else {
                            app.last_finish
                                .take()
                                .map(finish_status)
                                .unwrap_or_default()
                        };
                        app.got_reply = false;
                    }
                    Some(StreamEvent::Failed(e)) => {
                        if let Some(h) = stream_task.take() {
                            let _ = h.await;
                        }
                        app.streaming = false;
                        app.compacting = false;
                        app.reason_buf.clear();
                        app.stream_buf.clear();
                        app.got_reply = false;
                        app.last_finish = None;
                        app.status = format!("error: {e}");
                    }
                    None => {} // sender dropped (task aborted or finished)
                }
            }
        }
    }
    Ok(())
}

/// Persist a submitted user turn immediately, then spawn the streaming task.
async fn submit(
    app: &mut App,
    tx: &mpsc::UnboundedSender<StreamEvent>,
    content: String,
) -> Result<tokio::task::JoinHandle<()>> {
    let ts = parser::now_timestamp();
    // The mode switch rides on this message (§2.6 of `docs/format.md`):
    // when the active mode differs from the file's last `mode:` header tag,
    // the turn carries the tag and the mode's `mode_switch_prompt` (when
    // set) is prepended inside the user's text. The leading system message
    // is never rewritten, so the server's KV-cache prefix stays warm.
    let mode = if app.mode_pending() {
        app.mode.clone()
    } else {
        None
    };
    let content = match &mode {
        Some(_) => llm::mode_switch_content(app.mode_switch_prompt.as_deref(), &content),
        None => content,
    };
    let user_turn = parser::Turn {
        role: parser::Role::User,
        content: content.clone(),
        meta: parser::TurnMeta {
            timestamp: Some(ts),
            tags: vec![],
            mode,
            compact: parser::CompactState::None,
            length_limit_reached: false,
            content_filtered: false,
            tokens: None,
        },
        reasoning: None,
        tool_calls: Vec::new(),
    };
    tools::append_turn(&app.path, &user_turn)?;
    app.conv.turns.push(user_turn);

    let system_section = app
        .conv
        .turns
        .first()
        .filter(|t| t.role == parser::Role::System)
        .map(|t| t.content.as_str());
    let system_prompt =
        context::build_system_prompt(&app.path, app.profile_system_prompt(), system_section);

    let tool_config = app.tool_config.clone();
    let auto_compact = app.context_limit.map(|limit| tools::AutoCompact {
        file: app.path.clone(),
        context_limit: Some(limit),
        auto_compact_percent: app.auto_compact_percent,
        compact_activate_percent: app.compact_activate_percent,
        system_prompt: system_prompt.clone(),
        compact_prompt: app.compact_prompt.clone(),
        model: app.model.clone(),
    });
    let client = llm::Client::new(app.endpoint.clone(), app.model.clone(), app.api_key.clone())
        .with_max_output_tokens(app.max_output_tokens);
    // The conversation as of now, including the just-persisted prompt; the
    // task re-reads the file when pre-turn compaction runs.
    let conv = app.conv.clone();

    let tx = tx.clone();
    let task = tokio::spawn(async move {
        // Automatic compaction before the first request (§5.4 of
        // docs/format.md): when the profile sets `context_limit` and the
        // persisted `tokens:` count of the most recent assistant turn in
        // the window has reached the threshold, compact so the new request
        // starts from the handoff summary (both checkpoint turns are
        // persisted to the file). The trailing user turn — the prompt being
        // answered — is moved after the new checkpoint so the rebuilt
        // request answers it with the summary as context. Runs in this task
        // (not synchronously in `submit`) so the UI stays responsive and
        // cancellable while the summary streams.
        let conv = match auto_compact.as_ref() {
            Some(ac) => {
                match tools::pre_turn_auto_compact(&client, ac, &tool_config, &conv, |ev| {
                    let ev = match ev {
                        tools::LoopEvent::Reasoning(s) => {
                            StreamEvent::Delta(llm::StreamDelta::Reasoning(s.clone()))
                        }
                        tools::LoopEvent::Content(s) => {
                            StreamEvent::Delta(llm::StreamDelta::Content(s.clone()))
                        }
                        tools::LoopEvent::Usage(u) => {
                            StreamEvent::Delta(llm::StreamDelta::Usage(*u))
                        }
                        tools::LoopEvent::CompactionStart => StreamEvent::CompactionStarted,
                        tools::LoopEvent::CompactionDone { tokens } => {
                            StreamEvent::CompactionDone { tokens: *tokens }
                        }
                        tools::LoopEvent::CompactActivated => StreamEvent::CompactActivated,
                        _ => return true,
                    };
                    tx.send(ev).is_ok()
                })
                .await
                {
                    Ok(Some(c)) => c,
                    Ok(None) => conv,
                    Err(e) => {
                        let _ = tx.send(StreamEvent::Failed(e.to_string()));
                        return;
                    }
                }
            }
            None => conv,
        };

        // `build_api_messages` applies the compaction windowing (§5 of
        // docs/format.md) and projects the surviving turns; `set_system_prompt`
        // overlays the hierarchical AGENTS.md prompt on the leading system
        // message; `complete_tool_calls` answers any call left dangling by a
        // cancelled or interrupted execution, so reloaded histories are valid
        // API payloads.
        let mut messages = llm::build_api_messages(&conv, tool_config.reasoning_history);
        llm::set_system_prompt(&mut messages, &system_prompt);
        llm::complete_tool_calls(&mut messages);

        // The whole (possibly multi-round) turn runs here; each event is
        // forwarded to the UI over the channel.
        let res = tools::run_turn(
            &client,
            messages,
            &tool_config,
            auto_compact.as_ref(),
            |ev| {
                let ev = match ev {
                    tools::LoopEvent::Reasoning(s) => {
                        StreamEvent::Delta(llm::StreamDelta::Reasoning(s.clone()))
                    }
                    tools::LoopEvent::Content(s) => {
                        StreamEvent::Delta(llm::StreamDelta::Content(s.clone()))
                    }
                    tools::LoopEvent::Usage(u) => StreamEvent::Delta(llm::StreamDelta::Usage(*u)),
                    tools::LoopEvent::CompactionStart => StreamEvent::CompactionStarted,
                    tools::LoopEvent::CompactionDone { tokens } => {
                        StreamEvent::CompactionDone { tokens: *tokens }
                    }
                    tools::LoopEvent::CompactActivated => StreamEvent::CompactActivated,
                    tools::LoopEvent::ResponseEnd { tool_calls, finish } => {
                        StreamEvent::ResponseEnd {
                            tool_calls: tool_calls.clone(),
                            finish: finish.clone(),
                        }
                    }
                    tools::LoopEvent::ToolResult {
                        id,
                        name,
                        arguments: _,
                        output,
                    } => StreamEvent::ToolResult {
                        id: id.clone(),
                        name: name.clone(),
                        output: output.clone(),
                    },
                };
                tx.send(ev).is_ok()
            },
        )
        .await;
        match res {
            Ok(()) => {
                let _ = tx.send(StreamEvent::Done);
            }
            Err(e) => {
                let _ = tx.send(StreamEvent::Failed(e.to_string()));
            }
        }
    });
    app.streaming = true;
    app.reason_buf.clear();
    app.stream_buf.clear();
    app.got_reply = false;
    Ok(task)
}

/// Persist a `**User** | compact: true` compaction request, then spawn the
/// streaming task for the model's handoff summary. The summary is a single
/// response (no tool loop), so it is persisted by the event loop when the
/// stream ends (see [`StreamEvent::Done`]).
async fn compact(
    app: &mut App,
    tx: &mpsc::UnboundedSender<StreamEvent>,
) -> Result<tokio::task::JoinHandle<()>> {
    let request =
        llm::compact_request_turn(parser::CompactState::Active, app.compact_prompt.as_deref());
    tools::append_turn(&app.path, &request)?;
    app.conv.turns.push(request);

    let system_section = app
        .conv
        .turns
        .first()
        .filter(|t| t.role == parser::Role::System)
        .map(|t| t.content.as_str());
    let system_prompt =
        context::build_system_prompt(&app.path, app.profile_system_prompt(), system_section);
    let client = llm::Client::new(app.endpoint.clone(), app.model.clone(), app.api_key.clone())
        .with_max_output_tokens(app.max_output_tokens);
    let tool_config = app.tool_config.clone();
    let conv = app.conv.clone();
    let tx = tx.clone();
    let task = tokio::spawn(async move {
        let res = llm::run_compact(&client, &conv, &system_prompt, &tool_config, |ev| {
            match ev {
                tools::LoopEvent::Reasoning(s) => tx
                    .send(StreamEvent::Delta(llm::StreamDelta::Reasoning(s.clone())))
                    .is_ok(),
                tools::LoopEvent::Content(s) => tx
                    .send(StreamEvent::Delta(llm::StreamDelta::Content(s.clone())))
                    .is_ok(),
                // The summary's usage refreshes the context meter (the new
                // window starts at this checkpoint).
                tools::LoopEvent::Usage(u) => tx
                    .send(StreamEvent::Delta(llm::StreamDelta::Usage(*u)))
                    .is_ok(),
                _ => true,
            }
        })
        .await;
        match res {
            Ok(turn) => {
                // The summary is one response; report it like any other
                // ResponseEnd so its finish reason is persisted on the turn
                // and surfaced in the status bar (§2.5).
                let _ = tx.send(StreamEvent::ResponseEnd {
                    tool_calls: Vec::new(),
                    finish: turn.finish(),
                });
                let _ = tx.send(StreamEvent::Done);
            }
            Err(e) => {
                let _ = tx.send(StreamEvent::Failed(e.to_string()));
            }
        }
    });
    app.streaming = true;
    app.compacting = true;
    app.reason_buf.clear();
    app.stream_buf.clear();
    app.got_reply = false;
    Ok(task)
}

/// Persist the assistant response that just ended (reasoning in a
/// collapsible Thinking block ahead of the answer, tool calls as trailing
/// blocks, the `length_limit_reached` / `content_filtered` header tags when
/// set — §2.5 of `docs/format.md` — and the `tokens:` count from the
/// response's streamed usage, when reported) and push it into the in-memory
/// conversation. A response with neither text, reasoning, nor tool calls is
/// skipped.
fn finalize_response(
    app: &mut App,
    tool_calls: &[crate::llm::CompletedToolCall],
    length_limit_reached: bool,
    content_filtered: bool,
    tokens: Option<u64>,
) -> Result<()> {
    let reply = app.stream_buf.trim_end().to_string();
    let reasoning = app.reason_buf.trim_end().to_string();
    app.reason_buf.clear();
    app.stream_buf.clear();
    if reply.is_empty() && reasoning.is_empty() && tool_calls.is_empty() {
        return Ok(());
    }
    let turn = tools::assistant_turn(
        &app.model,
        &reasoning,
        &reply,
        tool_calls,
        length_limit_reached,
        content_filtered,
        tokens,
    );
    tools::append_turn(&app.path, &turn)?;
    app.conv.turns.push(turn);
    app.got_reply = true;
    Ok(())
}

/// The status-bar message for a finished response, from its finish reason
/// (§2.5 of `docs/format.md`): the truncation notice for `"length"`, the
/// non-fatal warning for a missing or unrecognized value, or empty for the
/// known values.
fn finish_status(finish: llm::FinishReason) -> String {
    if finish.is_length() {
        "response truncated at the output-token limit; tool calls not executed".into()
    } else if let Some(w) = finish.warning() {
        format!("warning: {w}")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests;
