//! chatfile: plain-text LLM conversations as Markdown files, with a TUI and
//! a sandboxed tool-calling agent.
//!
//! Every conversation is a single `.chat.md` file: YAML frontmatter
//! (provider, profile, model, endpoint, tool settings) followed by turns
//! delimited by `---` boundaries (`**User**`, `**Assistant**`, `**Tool**`).
//! Because the format is plain Markdown, conversations are diffable,
//! editable by hand, and portable.
//!
//! # Modules
//!
//! - [`config`] — layered TOML configuration: system
//!   (`$XDG_CONFIG_DIRS`), user (`$XDG_CONFIG_HOME`), project (the nearest
//!   `.chatfile/config.toml` ancestor of the conversation file), and
//!   frontmatter overrides: named LLM providers, assistant profiles with
//!   nested operational modes, sandbox policy, TUI settings, and the
//!   top-level system/compaction prompt tiers.
//! - [`parser`] — parse and serialize `.chat.md` files (frontmatter, turns,
//!   persisted tool results, reasoning blocks).
//! - [`repo_map`] — repository map (`repo_map`) and symbol-reference lookup
//!   (`find_references`) over the working directory: `syn`-based Rust
//!   analysis with exact line spans, a `.gitignore`-aware walker, and
//!   per-language dispatch hooks.
//! - [`context`] — hierarchical `AGENTS.md` context: walk up from the
//!   conversation file to the project root (a `.git` entry or a
//!   `.chatfile/config.toml` project config) and concatenate the
//!   instructions found along the way.
//! - [`llm`] — OpenAI-compatible `/v1/chat/completions` client with SSE
//!   streaming, including tool-call fragments and `reasoning_content`.
//! - [`tools`] — built-in tools (`list_files`, `read_file`, `read_pdf`
//!   (page-by-page PDF text via poppler-utils), `write_file`, `edit_file`,
//!   `search_files`, `repo_map`, `find_references`, `fetch_url`, sandboxed
//!   `bash`) and the multi-turn tool-calling loop ([`tools::run_turn`]).
//! - [`sandbox`] — rootless bubblewrap sandbox used by the `bash` tool
//!   (policy comes from [`config::SandboxConfig`]).
//! - [`tui`] — the interactive `ratatui` terminal UI.
//!
//! The binary (`src/main.rs`) is a thin CLI over these modules:
//! `chatfile <file>` opens the TUI, `chatfile run <file>` streams the next
//! assistant turn to stdout, and `chatfile new <file>` creates a starter
//! template.
//!
//! # Example: parse a conversation file
//!
//! ```no_run
//! use chatfile::parser;
//!
//! let raw = std::fs::read_to_string("notes.chat.md").unwrap();
//! let conv = parser::parse(&raw).unwrap();
//! for turn in &conv.turns {
//!     println!("{}: {} chars", turn.role, turn.content.len());
//! }
//! ```

#![warn(missing_docs)]

pub mod config;
pub mod context;
pub mod llm;
pub mod parser;
pub mod repo_map;
pub mod sandbox;
pub mod tools;
pub mod tui;
