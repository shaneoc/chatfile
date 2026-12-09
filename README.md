# chatfile

> **Important:** `chatfile` is under active early development and is not
> currently usable by third parties. At this stage, the repository is best
> suited for reading the code and documentation in order to follow development
> progress.

Plain-text LLM conversations as Markdown files, with an interactive terminal UI
and a bubblewrap-sandboxed tool-calling agent — for local models (llama.cpp and
friends) and any OpenAI-compatible endpoint.

Every conversation is a single `.chat.md` file: YAML frontmatter plus turns
delimited by `---` boundaries (`**User**`, `**Assistant**`, `**Tool**`).
Because the format is plain Markdown, conversations are diffable in git,
editable by hand, and portable between tools.

## Features

- **Plain-file conversations** — one `.chat.md` per conversation; reasoning
  (from thinking models) is persisted inline between `think` / `endthink` tags.
- **Hierarchical context** — before each turn, chatfile walks up from the
  file's directory to the project root (the nearest ancestor containing a
  `.git` entry or a `.chatfile/config.toml` project config) and concatenates
  every `AGENTS.md` found along the way into the system prompt, most general
  first.
- **Profiles & modes** — named assistant personas (a base system prompt plus
  overridable tools/compaction and nested operational **modes**) configured in
  `config.toml`; switch provider, profile, or mode in the TUI
  (`/provider`, `/profile`, `/mode`, Shift+Tab). Mode switches ride on your
  next message, so the leading system message and the server's KV cache stay
  warm.
- **Interactive TUI** — a `ratatui` terminal UI with per-role styling, live
  streaming, cancel (Ctrl+C), and keyboard/mouse-wheel scrolling; `run` mode
  streams the next assistant turn to stdout for scripting (e.g. from Neovim).
- **Sandboxed agent tools** — built-in `list_files`, `read_file`, `read_pdf`
  (page-by-page PDF text via poppler-utils' `pdfinfo`/`pdftotext`, default
  pages 1-5, at most 20 pages per call, so long papers and datasheets can be
  read without overflowing the context window), `write_file`, `edit_file`,
  `search_files`, `repo_map`, `find_references`, `fetch_url`, and a `bash`
  tool executed inside a
  rootless [`bubblewrap`](https://github.com/containers/bubblewrap) sandbox:
  the model can only see its working directory, and nothing else — no host
  filesystem, no network (unless you opt in per conversation). `repo_map`
  builds a structural map of the code (Rust items with exact line spans and
  doc-comment spans, honoring `.gitignore`; test files and `#[cfg(test)]`
  modules excluded by default) and `find_references` locates
  whole-identifier references classified as `[def]`/`[call]`/`[type]`/
  `[use]`/`[ref]`, so the model can navigate large codebases without reading
  every file.
- **Multi-turn tool loop** — tool calls are streamed, executed against the
  conversation's working directory, persisted as `**Tool**` turns, and fed back
  to the model until it produces a final answer.

## Quickstart

```sh
# Open (or create) a conversation in the TUI
chatfile notes.chat.md

# Stream the next assistant turn to stdout and append it to the file
chatfile run notes.chat.md

# Create a starter template
chatfile new notes
```

With no configuration, chatfile targets llama.cpp at
`http://localhost:9000/v1/chat/completions` with model `local-model`.

### Conversation frontmatter

```yaml
---
provider: local      # the conversation's LLM provider (beats `default_provider`)
profile: dev         # the conversation's assistant profile (beats `default_profile`)
model: unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF:Q8_0
endpoint: http://localhost:9000/v1/chat/completions
scope: folder        # tools operate in the file's directory (default) or the project root
tools: true          # enable built-in tools (default true; false disables them all)
network: false       # allow fetch_url and shared-net bash (default false)
allow_shell: false   # allow the bash tool (default false)
---
```

- `provider: <name>` / `profile: <name>` — pick the conversation's LLM
  provider and assistant profile (config.md §3, §4); each beats the
  corresponding `default_*` key. The mode is *not* a frontmatter key — it is
  a `**User**` header tag (format.md §2.6) and the TUI's `/mode` command.
- `scope: folder` (default) — file tools operate in the conversation file's own
  directory.
- `scope: vault` — file tools operate in the project root (nearest ancestor
  with a `.git` entry or `.chatfile/config.toml` project config). The
  `AGENTS.md` context walk always goes to the project root regardless of
  scope.

### Turn headers

Each section starts with a bold role, optionally followed by plain metadata
segments separated by ` | ` — a bare timestamp first (with an explicit numeric
UTC offset, `YYYY-MM-DD HH:MM ±HH:MM`), then `key: value` pairs (all
optional):

```markdown
**Assistant** | 2026-11-23 22:42 +00:00 | model: unsloth/Qwen3.8-27B-GGUF:Q8_K_XL
```

The first section of the body must be `**System**` or `**User**`; a
`**System**` section is only valid there (its content is folded into the
single leading system message). The parser is strict about the header format
and reports violations with line numbers.

The complete specification — file structure, header grammar, fenced blocks,
tool turns, and the full error catalog — lives in
[docs/format.md](docs/format.md).

## Configuration

The effective configuration is the merge of up to four layers, lowest
priority first — a later layer overrides an earlier one field by field, every
key is optional, and missing files are skipped:

1. **System** — `<dir>/chatfile/config.toml` for each directory in
   `$XDG_CONFIG_DIRS` (colon-separated; per the XDG spec the *first* entry
   has the *highest* priority), falling back to
   `/etc/xdg/chatfile/config.toml` when the variable is unset or empty.
2. **User** — `$XDG_CONFIG_HOME/chatfile/config.toml`, falling back to
   `~/.config/chatfile/config.toml` when `$XDG_CONFIG_HOME` is unset or empty.
3. **Project** — the `.chatfile/config.toml` of the nearest ancestor
   directory of the conversation file's directory (or of the current working
   directory when no file is given), found by walking upward and taking the
   first one. A `.chatfile` directory with a `config.toml` designates the
   project root: it bounds the hierarchical `AGENTS.md` walk and the
   `scope: vault` working directory (alongside a `.git` entry).
4. **Frontmatter** — the `.chat.md` file selects its **provider** and
   **profile** (`provider:`, `profile:`) and overrides the resolved provider
   for the session (`model`, `endpoint`, `max_output_tokens`, plus the
   per-conversation `tools`/`scope`/`network`/`allow_shell` switches). It does
   not select a mode — the mode is a `**User**` header tag (format.md §2.6)
   and the TUI's `/mode` command.

Each file may name any subset of the keys; unnamed keys keep the value from
the layer below, and missing files are skipped. Providers and profiles (and a
profile's nested modes) merge **by name and field by field** across layers, so
a profile can be assembled piece by piece. A file that exists but is not valid
TOML is a hard error. Every field in the schema below is optional:

```toml
# The default LLM provider and assistant profile (the frontmatter can override
# both per conversation).
default_provider = "local"
default_profile = "dev"

# --- Named LLM providers (endpoints + models) -------------------------------

[providers.local]
endpoint = "http://localhost:9000/v1/chat/completions"
model = "qwen"
# api_key_env = "MY_KEY"         # name of the env var holding the key (never the key itself)
scope = "vault"                  # default tool scope: "folder" (default) or "vault"
tools = ["read_file", "bash"]    # tier-1 allow-list of built-in tools
context_limit = 262144           # model context window in tokens; enables the TUI's ctx meter
auto_compact_percent = 80        # stage automatic compaction at this % of context_limit (default 80)
compact_activate_percent = 92    # activate the staged compaction at this % (default 92; must exceed the above)
system_prompt = "Be concise."    # tier-2 system prompt (a profile's system_prompt overrides it)

[providers.cloud]
endpoint = "https://api.example.com/v1/chat/completions"
model = "gpt-x"
api_key_env = "MY_API_KEY"

# --- Named assistant profiles (personas + nested operational modes) ---------

[profiles.dev]
system_prompt = "You are a careful senior engineer."  # tier-1 system prompt
default_mode = "planning"                             # the mode new files start in
tools = ["read_file", "search_files", "bash"]         # tier-2 allow-list override

[profiles.dev.modes.planning]
mode_switch_prompt = "Switch to PLANNING mode: design only; do not write or run code."
tools = ["read_file", "search_files"]                 # tier-3 (highest) override

[sandbox]
bwrap_path = "bwrap"             # path to the bwrap binary (bare names use PATH)
ro_bind = ["/usr", "/etc"]       # host paths bound read-only
ro_bind_try = ["/nix", "/opt"]   # ...only if they exist
symlink_or_ro_bind = ["/bin"]    # recreate symlinks / bind dirs (usr-merged distros)
mask_tmpfs = ["/etc/ssh"]        # cover with an empty tmpfs
mask_devnull = ["/etc/shadow"]   # replace with /dev/null
env = { PATH = "/usr/local/bin:/usr/bin:/bin" }  # the complete environment (--clearenv is used)
extra_args = []                  # raw bwrap flags appended last

[tui]
mouse = true                     # capture mouse events (scroll wheel scrolls the history)
```

The complete specification — every `config.toml` key with its type, default,
and validation rule, the resolution chains, the frontmatter overrides, and
the full error catalog — lives in [docs/config.md](docs/config.md).

### LLM resolution precedence

**Endpoint / model / API key:** `.chat.md` frontmatter > the active provider
(frontmatter `provider:`, else `default_provider`, as merged from the system,
user, and project config layers) > built-in defaults (llama.cpp at
`http://localhost:9000/v1/chat/completions`, model `local-model`). The API key
resolves from the active provider's `api_key_env` variable (unset or empty
variable → no key).

**System prompt (the single leading system message):** the active profile's
`system_prompt`, else the provider's, else the top-level `system_prompt` —
then the hierarchical `AGENTS.md` context, then the file's `**System**`
section, blank-line-joined. A mode can never change it.

**Tool allow-list:** active mode → profile → provider (unset → all built-in
tools); `fetch_url` and `bash` still require the frontmatter's
`network`/`allow_shell` flags, and `tools: false` disables everything.

**Compaction prompt:** active mode → profile → provider → top-level
`compaction_prompt` → the built-in instruction.

The `[tui] mouse` setting (default `true`) can be overridden per invocation
with `chatfile --mouse <file>` or `chatfile --mouse=false <file>`.

### Profiles, modes, and the TUI session

A **profile** is a persona (base `system_prompt`, overridable `tools` /
`compaction_prompt`, and nested **modes**). A **mode** is a mid-conversation
state that can further override `tools` / `compaction_prompt` and carries the
text prepended to your message when you switch into it. In the TUI:

- The status bar shows `provider`, `profile`, and `mode` (when set).
- `/provider [name]` and `/profile [name]` switch in place, rewriting the
  file's frontmatter so the choice survives reopening; `/mode [name]` and
  **Shift+Tab** (which cycles the profile's modes, `default_mode` first)
  switch in memory only.
- A mode switch is **pending** until you send a message: that message carries
  the `mode: <name>` header tag with the mode's `mode_switch_prompt` (when
  set) prepended inside the text — a KV-cache-safe switch that never rewrites
  the leading system message (format.md §2.6).

### Context meter and automatic compaction

Every request asks the endpoint for per-response token usage
(`stream_options: { "include_usage": true }`), and each persisted assistant
turn that receives one records it as a `tokens: <n>` header tag. When a
profile sets `context_limit`, the TUI status bar shows a meter
(`ctx: 18.4k/262k (7%)`; `ctx: 18.4k` without a limit), seeded from the
persisted count of the most recent assistant turn in the current window and
updated on every usage report. When that count reaches
`auto_compact_percent` (default `80`) of `context_limit`, chatfile stages an
automatic compaction — before the first request of a run/submit, and mid
tool-loop when a streamed response crosses the threshold: a
`compact: pending` request turn and its handoff summary are persisted, and
the conversation continues with the full history (the staged pair is skipped
out of the payload, so warm-phase requests stay a cache-friendly prefix of
the summary request). When the count later reaches
`compact_activate_percent` (default `92`), the outgoing turn is rewritten in
place to carry `compact: activate`, and every request from that point on
starts at the staged pair, dropping the older turns from the payload. See
§5.4 of [docs/format.md](docs/format.md).

### Sandbox behavior

The `bash` tool runs through bubblewrap with the policy from the `[sandbox]`
table above, falling back to built-in distro-agnostic defaults when no config
names a key. Inside the sandbox, the conversation's working directory is the
only writable location and becomes the child's cwd; `/proc`, `/dev`, and a
private `/tmp` are provided by bubblewrap. The network namespace is unshared
unless `network: true` is set in the conversation's frontmatter (loopback
works either way). Commands are killed after a timeout and their combined
output is truncated before being fed back to the model.

## Development notes

This project was developed iteratively via [OpenCode](https://opencode.ai): the
code was generated by a local LLM —
[unsloth/Qwen3.8-27B-GGUF](https://huggingface.co/unsloth/Qwen3.8-27B-GGUF)
running on [llama.cpp](https://llama.app/) — which wrote, tested, and reviewed
its own output as it went, with a single human steering the milestones; some
advice was provided by [Google Search AI Mode](https://www.google.com/search).
External pull requests are not accepted, but bug reports and feature ideas in
GitHub Issues are very welcome.

## License

chatfile is dual-licensed: you may use it under the terms of either the
[MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE)
at your option.

Copyright (c) 2026 Shane O'Connell.
