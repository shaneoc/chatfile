# Project Specification: chatfile
A Rust CLI for managing LLM conversations stored as plain Markdown files.

## Core Design Principles
1. **Plain-Text First:** Every conversation is a standard Markdown file with
   YAML frontmatter (`model`, `endpoint`, `tools`) and explicit role markers
   in bold lines (`**User**`, `**Assistant**`, `**Tool**`), optionally
   followed by plain metadata segments separated by ` | ` (a bare timestamp
   with an explicit numeric UTC offset, `YYYY-MM-DD HH:MM ±HH:MM`, first,
   then `key: value` pairs — e.g. `**Assistant** | 2026-11-23 22:42 +00:00 |
   model: local-model`). The first section after the frontmatter must be
   `**System**` or `**User**` (the frontmatter's closing fence serves as its
   leading horizontal rule); every later section is preceded by a `---`
   horizontal rule. Conversation files are saved with a `.chat.md` extension.
2. **Hierarchical Context:** Before sending a prompt, walk up from the `.md`
   file's directory to the project root and concatenate any `AGENTS.md` files
   found into the system prompt. The project root is identified by the
   existence of a `.git` entry or a `.chatfile/config.toml` project config.
   Every request carries exactly one system message,
   always first: the `AGENTS.md` context followed by the file's `**System**`
   section content (when present).
3. **OpenAI-Compatible Backend:** Target
   `http://localhost:9000/v1/chat/completions` (`llama.cpp`) by default,
   supporting streaming responses and multi-turn tool calling, with
   configurable cloud endpoints via named config profiles (API keys are
   referenced by the profile's `api_key_env` variable name, never stored in
   config files).

## File Format Spec
- `docs/format.md` is the authoritative specification of the `.chat.md` file
  format: frontmatter fields, header grammar, fenced blocks, tool turns,
  and the complete error catalog.
- Before modifying `.chat.md` parsing, serialization, or turn validation
  (`src/parser.rs`, `append_turn` in `src/tools.rs`, turn rendering in
  `src/tui.rs`), read `docs/format.md` first.
- Keep `docs/format.md` in sync with the implementation: every format change
  must update the spec and the unit tests in `src/parser/tests.rs` together.

## Configuration Spec
- `docs/config.md` is the authoritative specification of the configuration:
  the four config layers in exact override order, every `config.toml` key
  with its type, default value, and validation rule, the LLM/output-token
  resolution chains, the per-file frontmatter config overrides, and the
  complete error catalog.
- Before modifying configuration loading, schema, precedence, defaults,
  validation, or frontmatter config overrides (`src/config.rs`, the
  frontmatter schema in `src/parser.rs`, the resolution code in
  `src/llm.rs` and `src/tools.rs`), read `docs/config.md` first.
- Keep `docs/config.md` in sync with the implementation: any change to the
  configuration schema, precedence, defaults, validation, or frontmatter
  config overrides must update `docs/config.md` in the same commit.

## Source Layout
- `src/lib.rs` — crate root; exposes the public modules so docs.rs renders
  complete documentation.
- `src/main.rs` — thin CLI entrypoint (`chatfile <file>` with a `--mouse`
  override, `run`, `compact`, `new`); loads the layered config per
  conversation file (project tier walked from the file's directory) and
  threads it through.
- `src/config.rs` — layered TOML configuration (`config.toml`): system
  (`$XDG_CONFIG_DIRS`) < user (`$XDG_CONFIG_HOME`) < project (the nearest
  `.chatfile/config.toml` ancestor of the conversation file) < frontmatter.
  Named endpoint/model profiles, sandbox policy, TUI settings, prompt
  overrides; `resolve_llm` implements the precedence chain frontmatter >
  active profile (as merged from the config layers) > built-in defaults.
  Spec: `docs/config.md`.
- `src/parser.rs` — parse/serialize `.chat.md` files: frontmatter, turn
  boundaries, persisted tool turns, reasoning tags; `to_messages` folds the
  file into OpenAI wire-format messages.
- `src/context.rs` — hierarchical `AGENTS.md` walk to the project root
  (`.git` or `.chatfile/config.toml`) and system-prompt assembly.
- `src/llm.rs` — OpenAI-compatible streaming client (SSE deltas, reasoning,
  streamed tool-call fragments), context-window assembly
  (`build_api_messages`, `set_system_prompt`), and conversation compaction
  (`compact_request_turn`, `run_compact`).
- `src/tools.rs` — built-in tools (`list_files`, `read_file`, `write_file`,
  `edit_file`, `search_files`, `fetch_url`, `bash`) with path-containment
  safety (`resolve_safe_path`), and the multi-turn tool-calling loop
  (`run_turn`) that executes calls against the conversation's working
  directory and persists `**Tool**` turns.
- `src/sandbox.rs` — rootless bubblewrap sandbox used by the `bash` tool,
  driven by the `[sandbox]` table of the XDG config (see `src/config.rs`):
  fresh mount/network namespaces, the work dir as the only writable location,
  timeouts and output truncation.
- `src/tui.rs` — the `ratatui` interactive UI (streaming, cancel, scrolling).

## Build & Verification Rules
- Run `cargo fmt` before every commit so all Rust code matches standard
  `rustfmt` style.
- Run `cargo clippy --all-targets -- -D warnings` and `cargo test` after every
  module change, ensuring zero warnings and all passing tests before
  committing.
- Keep dependencies minimal and well-maintained.

## Rust Dependencies
- It is possible that cargo may have been configured to only use Rust crates
  provided by Debian project, which are located in `/usr/share/cargo/registry`.
- Before adding any new dependency to `Cargo.toml`, check if it exists in
  `/usr/share/cargo/registry`, and if does not, then temporarily stop your work
  and inform the user that the corresponding Debian package needs to be
  installed.

## Git Commit Attribution
- When creating Git commits, always append an `Assisted-by:` trailer at the
  very bottom of the commit message (separated by a blank line) using the
  format:

```text
Assisted-by: <client-tool-name> (<active-model-id>)
```

- Substitute `<client-tool-name>` with the actual coding agent/client you are
  running inside (for example, OpenCode or chatfile).
- Substitute `<active-model-id>` with the exact model identifier currently
  active in your session.
