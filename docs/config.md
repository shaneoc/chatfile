# Configuration

This is the authoritative specification of chatfile's configuration: the
layered `config.toml` files, their schema and validation rules, the
resolution precedence of every setting, and the per-file YAML frontmatter
overrides. It is written for both human readers and LLM agents that create or
edit these files. The `.chat.md` file format itself (frontmatter grammar,
headers, tool turns, error catalog) is specified in
[docs/format.md](format.md); the frontmatter keys documented in §7 here are
a subset of the fields of format.md §1.1.

**Minimal example** (a user config with one provider and one profile):

```toml
default_provider = "local"
default_profile = "dev"

[providers.local]
endpoint = "http://localhost:9000/v1/chat/completions"
model = "qwen"

[profiles.dev]
system_prompt = "You are a careful senior engineer."
```

---

## 1. Configuration hierarchy & precedence

The effective configuration is the merge of up to four layers, **lowest
priority first** — a later layer overrides an earlier one at the **field
level** (and, for named tables, by name: providers and profiles, §3.2 and
§4.2):

1. **System** — `<dir>/chatfile/config.toml` for each directory in
   `$XDG_CONFIG_DIRS` (colon-separated). Per the XDG spec the *first* entry
   has the *highest* priority, so the directories are merged in reverse
   order (the last entry is the lowest-priority layer). When
   `$XDG_CONFIG_DIRS` is unset or empty, `/etc/xdg` is used.
2. **User** — `$XDG_CONFIG_HOME/chatfile/config.toml`, falling back to
   `$HOME/.config/chatfile/config.toml` when `$XDG_CONFIG_HOME` is unset or
   empty. When neither is set, the user layer is skipped entirely.
3. **Project** — the `.chatfile/config.toml` of the **nearest ancestor** of
   the conversation file's directory: walking upward (the file's directory
   itself included) and taking the first one found. For a file path with no
   directory component (a bare file name), the walk starts at the current
   working directory. A `.chatfile` directory containing a `config.toml`
   designates the **project root** (alongside a `.git` entry) — the boundary
   of the hierarchical `AGENTS.md` walk and of the `scope: vault` working
   directory. A bare `.chatfile` directory *without* a `config.toml` does
   **not** stop the walk.
4. **Frontmatter** — the top-level YAML frontmatter of the `.chat.md` file
   selects the conversation's **provider** and **profile** (`provider:`,
   `profile:`) and overrides the resolved provider's `model` / `endpoint` /
   `max_output_tokens` for the session, plus the per-conversation tool
   switches (§7). It does not select a mode (the mode is a `**User**` header
   tag, format.md §2.6) and cannot configure the `[sandbox]` or `[tui]`
   tables or the top-level `system_prompt` / `compaction_prompt`.

**Merge semantics:**

- Every field of every table is **optional**: a partial layer overrides only
  the keys it names; a key no layer names keeps its built-in default.
- **Providers** merge **by name**: a `[providers.<name>]` in a higher layer
  overrides only the fields it names for that provider, leaving the
  provider's other fields (and the other providers) from lower layers intact.
- **Profiles** merge **by name and field by field**, and their nested
  **modes** merge **by name and field by field** the same way: a
  `[profiles.<name>.modes.<m>]` in a higher layer overrides only the fields
  it names for that mode. So a profile (and its modes) can be assembled
  piece by piece across the system, user, and project layers.
- Array and map values are **whole-value** overrides: naming `ro_bind` (or
  `env`, `tools`, …) in a higher layer replaces the lower layer's list (map)
  entirely; there is no element-wise merge.
- Missing files are **skipped**; an empty file is a no-op.
- A file that **exists** but is not valid TOML is a **hard error** (§10.1).
- **Unknown keys are rejected** at every level (top level, inside a provider,
  inside a profile, inside a mode, inside a table) — a hard error (§10.1).
  (Unlike the `.chat.md` frontmatter, where unknown YAML keys are ignored,
  format.md §1.1.)
- Cross-field validation (§10.2) runs once on the **fully merged**
  configuration, so a validation rule can involve fields supplied by
  different layers.

**Loading.** The CLI loads the effective configuration once per command,
walking for the project tier from the conversation file's directory
(`config::AppConfig::load_for_file`) — so the project tier is always the
nearest `.chatfile/config.toml` ancestor of the *file*, not of the shell's
working directory. The library's `AppConfig::load()` is the same merge with
the current working directory as the project-tier start.

**Environment variables.** No `CHATFILE_*` or `OPENAI_*` variables are read.
The only environment access is the active provider's `api_key_env` variable
(§3.4), read at request time so API keys never live in config files.

---

## 2. Top-level schema

A `config.toml` may contain any subset of these keys (all optional):

| Key                 | Type   | Default                  | Notes                                                                     |
| ------------------- | ------ | ------------------------ | ------------------------------------------------------------------------- |
| `default_provider`  | string | *(unset)*                | Name of the `[providers.<name>]` entry used as the default LLM provider (§3.1). |
| `providers`         | table  | *(empty)*                | Named LLM endpoint/model providers (§3).                                   |
| `default_profile`   | string | *(unset)*                | Name of the `[profiles.<name>]` entry used as the default assistant profile (§4.1). |
| `profiles`          | table  | *(empty)*                | Named assistant profiles with nested operational modes (§4).               |
| `system_prompt`     | string | *(unset)*                | The global base system prompt: the **lowest** tier of the system-prompt chain; a provider's or a profile's `system_prompt` overrides it (§4.4). |
| `compaction_prompt` | string | the built-in handoff instruction (§4.5) | The global compaction prompt: the **lowest** tier of the compaction-prompt chain; a provider's, profile's, or mode's `compaction_prompt` overrides it (§4.4). |
| `sandbox`           | table  | built-in defaults (§5)   | Sandbox policy for the `bash` tool.                                       |
| `tui`               | table  | `mouse = true`           | Terminal UI settings (§6).                                                |

The three runtime concepts — **providers**, **profiles**, and **modes** —
are described in §3 and §4. Overridable settings inherit across **three
tiers, highest first: mode → profile → provider**, with a global top-level
tier underneath for `system_prompt` and `compaction_prompt` (§4.4).

---

## 3. Providers (`[providers.<name>]`)

A **provider** is a named LLM endpoint and model: where to send requests and
what model to ask for. It is the renamed successor of the old "profile".

### 3.1 Selection

There is no CLI flag to pick a provider per conversation: the **active**
provider is the frontmatter's `provider:` (§7), falling back to
`default_provider` (as merged from the layers above). Consequences:

- **No active provider** (frontmatter names none and `default_provider` is
  unset) → built-in defaults apply wherever a provider would supply a value
  (endpoint `http://localhost:9000/v1/chat/completions`, model `local-model`,
  no API key, all built-in tools, default scope, no context meter).
- **A provider is named but missing** → an error at session resolution
  (§10.2), whether it came from the frontmatter or `default_provider`.
- To point a **single conversation** at a different endpoint or model,
  override `endpoint` / `model` in that file's YAML frontmatter (§7):
  frontmatter wins over the active provider's fields.

### 3.2 Fields

Every field is optional. "Built-in default" is the value in effect when
neither the frontmatter nor the active provider supplies one (§8).

| Field                    | Type             | Built-in default | Validation | Purpose |
| ------------------------ | ---------------- | ---------------- | ---------- | ------- |
| `endpoint`               | string           | *(none)* → `http://localhost:9000/v1/chat/completions` | — | The full `/v1/chat/completions` endpoint URL. |
| `model`                  | string           | *(none)* → `local-model` | — | The model name to request. |
| `api_key_env`            | string           | *(none)* → no API key | — | **Name** of the environment variable holding the API key; the value is read at request time, so keys never live in config files (§3.4). |
| `max_output_tokens`      | positive integer | *(none)* → the endpoint's default | `0` is rejected | Cap on the model's output per response; sent as `max_tokens` in the API request. Overridden per file by the frontmatter and per invocation by `--max-output-tokens` (§8.2). |
| `max_tool_output_bytes`  | positive integer | `16384` (16 KiB) | `0` is rejected | Hard cap on tool-output bytes fed back to the model (and persisted to `**Tool**` turns). |
| `reasoning_history`      | string           | `"active_turn"`  | one of `"active_turn"`, `"all"`, `"none"` | Which persisted assistant reasoning blocks are re-sent to the API as `reasoning_content` (§3.3). |
| `scope`                  | string           | `folder`         | `"folder"` or `"vault"` | Default tool scope for conversations using this provider (§3.5). |
| `tools`                  | array of strings | *(none)* → all built-in tools | names outside the built-in set are ignored | Tier-1 allow-list of built-in tools (§3.5, §4.4). |
| `context_limit`          | positive integer | *(none)* → context meter and automatic compaction disabled | `0` is rejected | The model's context window in tokens; drives the TUI's context meter and automatic compaction (§5.4 of [docs/format.md](format.md)). |
| `auto_compact_percent`   | integer `1..=100` | `80` | `1..=100`; the resolved value must be **strictly less** than `compact_activate_percent` | Percentage of `context_limit` at which chatfile *stages* an automatic compaction (`compact: pending`, stage 1). Only meaningful when `context_limit` is set. |
| `compact_activate_percent` | integer `1..=100` | `92` | `1..=100`; the resolved value must be **strictly greater** than `auto_compact_percent` | Percentage of `context_limit` at which the staged compaction is *activated* (`compact: activate`, stage 2). Only meaningful when `context_limit` is set. |
| `system_prompt`          | string           | *(none)* | — | The provider's base system prompt: tier 2 of the system-prompt chain; an active profile's `system_prompt` overrides it, and it overrides the top-level `system_prompt` (§4.4). |
| `compaction_prompt`      | string           | *(none)* | — | The provider's compaction prompt: tier 3 of the compaction chain; an active profile's or mode's `compaction_prompt` overrides it, and it overrides the top-level `compaction_prompt` (§4.4). |

The "strictly less/greater" rule is checked on the **resolved** values,
where an unset key counts its default (`80` / `92`). Examples:
`auto_compact_percent = 91` alone is valid (91 < 92); `auto_compact_percent
= 92` alone is **not** (92 ≥ 92); `compact_activate_percent = 80` alone is
**not** (80 ≥ 80).

The built-in tool names (the default allow-list when `tools` is unset) are:
`list_files`, `read_file`, `read_pdf`, `write_file`, `edit_file`,
`search_files`, `repo_map`, `find_references`, `fetch_url`, `bash`.

### 3.3 `reasoning_history` values

| Value                 | Behavior |
| --------------------- | -------- |
| `active_turn` (default) | Only assistant turns of the active turn — those after the last user message — re-send their persisted reasoning as `reasoning_content`. |
| `all`                 | Every assistant turn with persisted reasoning re-sends it. |
| `none`                | No reasoning content is ever re-sent. |

### 3.4 API keys (`api_key_env`)

- The API key is **never stored** in any config file or frontmatter: the
  provider names an environment variable (`api_key_env`), and its value is
  read **at request time**.
- The key is absent (no `Authorization` header) when there is no active
  provider, the active provider names no variable, or the variable is unset
  or empty. There are no fallback variables.

### 3.5 `scope` and `tools` semantics

- **Scope** — the directory file tools operate in. Resolution: an explicit
  `scope: vault` in the conversation frontmatter always selects the project
  root; otherwise the active provider's `scope` default applies; otherwise
  `folder` (the file's own directory). Note the asymmetry: an explicit
  `scope: folder` in the frontmatter does **not** override a provider's
  `scope = "vault"`, because the format treats `folder` as the absent value
  for the frontmatter key (format.md §1.1).
- **Tool allow-list** — the session's resolved `tools` list (§4.4) restricts
  which built-in tools are offered; unknown names in any tier's list are
  silently ignored. `fetch_url` and `bash` are additionally gated by the
  conversation frontmatter's `network: true` / `allow_shell: true`
  respectively, no matter what the allow-list says; `read_pdf` is **not**
  gated (it shells out to poppler-utils directly, not through the sandbox);
  and the frontmatter's `tools: false` disables all tools entirely.

---

## 4. Profiles (`[profiles.<name>]`) and modes (`[profiles.<p>.modes.<m>]`)

A **profile** is a named assistant persona: a base system prompt,
overridable `tools` and `compaction_prompt`, and a set of nested
operational **modes**. A **mode** is a mid-conversation state (e.g.
`planning`, `building`) that can further override `tools` and
`compaction_prompt` and that carries the text prepended to the user's
message when the conversation switches into it.

### 4.1 Selection

- **Profile.** The active profile is the frontmatter's `profile:` (§7),
  falling back to `default_profile` (as merged from the layers above).
  `default_profile` unset and the frontmatter naming none → no profile is
  active (no profile system prompt, no default mode, no profile-tier
  overrides). A named-but-missing profile is an error at session resolution
  (§10.2).
- **Mode.** The active mode is the conversation's **last `mode: <name>`
  header tag** in the file (format.md §2.6) when that name is defined under
  the active profile, falling back to the profile's `default_mode`.
  - A requested mode that the active profile does not define is an error
    (§10.2).
  - A requested mode with **no active profile** is an error (§10.2).
  - With no profile active (or one defining no modes) and no tag, there is
    no active mode.

`default_mode`, when set, must name a `modes` entry of the **same** profile
(§10.2).

### 4.2 Profile fields

Every field is optional.

| Field           | Type             | Default  | Validation | Purpose |
| --------------- | ---------------- | -------- | ---------- | ------- |
| `system_prompt` | string           | *(none)* | — | The profile's persona system prompt: tier 1 (highest) of the system-prompt chain. It leads the conversation's single system message, ahead of the hierarchical `AGENTS.md` context and the file's `**System**` section (§4.4, §8.3). |
| `default_mode`  | string           | *(none)* | must name a `[profiles.<name>.modes.<m>]` entry of this profile | The mode a conversation starts in when no `mode: <name>` header tag has been sent yet (§4.1). |
| `tools`         | array of strings | *(none)* | names outside the built-in set are ignored | Tier-2 tool allow-list override (a mode's `tools` overrides it, and it overrides the active provider's `tools`) (§4.4). |
| `compaction_prompt` | string        | *(none)* | — | Tier-2 compaction-prompt override (a mode's `compaction_prompt` overrides it, and it overrides the provider's and the top-level `compaction_prompt`) (§4.4). |
| `modes`         | table            | *(empty)* | — | Named operational modes under `[profiles.<name>.modes.<m>]` (§4.3). |

### 4.3 Mode fields

Every field is optional. A mode is defined under
`[profiles.<name>.modes.<m>]`.

| Field               | Type             | Default  | Validation | Purpose |
| ------------------- | ---------------- | -------- | ---------- | ------- |
| `mode_switch_prompt` | string          | *(none)* | — | The text **prepended inside the user's message** when the conversation switches to this mode mid-conversation (§4.4, format.md §2.6). `None` (or blank) switches the mode without any prepended text. |
| `tools`             | array of strings | *(none)* | names outside the built-in set are ignored | Tier-3 (highest) tool allow-list override (§4.4). |
| `compaction_prompt` | string           | *(none)* | — | Tier-3 (highest) compaction-prompt override (§4.4). |
| `system_prompt`     | string           | —        | **forbidden** at mode level | Parsed only so validation can reject it with a precise error naming the offending profile and mode (§10.2). A mode **cannot** carry its own system prompt: system prompts live at the top level, in a provider, or in a profile (§4.4). |

### 4.4 The overridable settings and their chains

Four settings are overridable across tiers. "Highest first" lists the tier
whose value wins when more than one tier sets it; a setting a higher tier
leaves unset falls through to the next tier.

| Setting              | Tier 1 (highest) | Tier 2 | Tier 3 | Tier 4 (lowest) |
| -------------------- | ---------------- | ------ | ------ | --------------- |
| `system_prompt`      | the active **profile**'s `system_prompt` | the active **provider**'s `system_prompt` | the top-level `system_prompt` | *(unset)* |
| `compaction_prompt`  | the active **mode**'s `compaction_prompt` | the active **profile**'s `compaction_prompt` | the active **provider**'s `compaction_prompt` | the top-level `compaction_prompt`, else the built-in instruction (§4.5) |
| `tools` (allow-list) | the active **mode**'s `tools` | the active **profile**'s `tools` | the active **provider**'s `tools` | *(unset)* → all built-in tools |
| `mode_switch_prompt` | the active **mode**'s `mode_switch_prompt` | — | — | *(mode tier only; never set elsewhere)* |

Notes:

- **`system_prompt` is never set at mode level.** The system-prompt chain is
  profile → provider → top level; the resolved value is the *leading* tier of
  the single system message (§8.3). A `system_prompt` key under a mode is a
  config error (§10.2).
- **`mode_switch_prompt` exists only at mode level.** It is the text the
  KV-cache-safe mode switch (§2.6 of format.md) prepends to the user's next
  message. When the active mode sets no `mode_switch_prompt`, the switch
  writes the `mode: <name>` header tag but prepends nothing.
- An overridable setting whose highest *set* tier is `None` resolves to
  `None` (no value); the caller then applies its own built-in default (the
  context meter is disabled with no `context_limit`, the built-in
  `COMPACT_INSTRUCTION` when no `compaction_prompt` resolves, all built-in
  tools when no allow-list resolves).

### 4.5 Built-in compaction instruction

When no tier resolves a `compaction_prompt`, the default request body used
by `chatfile compact`, the TUI's `/compact`, and automatic compaction's stage
1 (§5 of [docs/format.md](format.md)) is:

> The conversation above is being compacted to keep its context small. Write
> a handoff summary of it; your reply will be kept while the older turns are
> dropped from future requests. Do not call any tools. Cover, in order:
> **Goal** — what the user asked for; **Key decisions** — technical choices
> made and why; **Files** — files created or modified, with a one-line note
> each; **Current state** — what is done and just verified; **Next steps** —
> what remains, in order.

A resolved `compaction_prompt` that is empty or whitespace-only falls back
to the built-in instruction.

---

## 5. Sandbox policy (`[sandbox]`)

The `[sandbox]` table drives the rootless bubblewrap sandbox used by the
`bash` tool. Every key is optional; a named key **replaces** the built-in
value for the whole layer merge (lists and maps are not merged
element-wise).

| Field              | Type               | Default | Purpose |
| ------------------ | ------------------ | ------- | ------- |
| `bwrap_path`       | string             | `bwrap` | Path to the `bwrap` binary (bare names are resolved via `PATH`). |
| `ro_bind`          | array of strings   | `["/usr", "/etc"]` | Host paths bind-mounted read-only into the sandbox. |
| `ro_bind_try`      | array of strings   | `["/nix", "/opt"]` | Host paths bind-mounted read-only only **if they exist** on the host. |
| `symlink_or_ro_bind` | array of strings | `["/bin", "/sbin", "/lib", "/lib64", "/lib32"]` | Host paths recreated inside the sandbox as a symlink (using the host's link target) when they are symlinks, or read-only bound when they are directories; missing paths are skipped. This keeps usr-merged distros (`/bin -> usr/bin`) working without binding `/`. |
| `mask_tmpfs`       | array of strings   | `["/etc/ssh"]` | Host paths covered by an empty tmpfs inside the sandbox, only when the path exists on the host. |
| `mask_devnull`     | array of strings   | `["/etc/shadow", "/etc/gshadow"]` | Host files replaced by a bind of `/dev/null` inside the sandbox, only when the path is a regular file on the host. |
| `env`              | map of string → string | `PATH = "/usr/local/bin:/usr/bin:/bin"`, `HOME = "/tmp"`, `LANG = "C.UTF-8"`, `CARGO_HOME = "/tmp/.cargo"` | The **complete** environment of the sandboxed program (`--clearenv` is always used, so nothing else leaks in). |
| `extra_args`       | array of strings   | `[]` | Extra raw `bwrap` flags appended after all standard flags. |

Inside the sandbox, the conversation's working directory (from `scope`,
§3.5) is the only writable location and becomes the child's cwd; `/proc`,
`/dev`, and a private `/tmp` are provided by bubblewrap. The network
namespace is unshared unless the conversation's frontmatter sets
`network: true` (loopback works either way). Commands are killed after a
timeout and their combined output is truncated (to the active provider's
`max_tool_output_bytes`, §3.2) before being fed back to the model.

---

## 6. TUI settings (`[tui]`)

| Field   | Type    | Default | Notes |
| ------- | ------- | ------- | ----- |
| `mouse` | boolean | `true`  | Capture mouse events in the TUI (the scroll wheel scrolls the history). |

The setting can be overridden per invocation: `chatfile --mouse <file>`
enables capture, `chatfile --mouse=false <file>` disables it; the CLI flag
beats the config value.

The TUI also exposes **session commands** and a **mode cycle** that operate
on the provider/profile/mode of the open conversation:

- **Status bar** — `file | model: <model> | provider: <provider> | profile:
  <profile> | mode: <mode> | ctx: … | <state>`, each of the `provider` /
  `profile` / `mode` segments omitted when unset.
- **`/provider [name]`** — bare lists the configured providers; with a
  name, switches the conversation's provider by rewriting the file's
  frontmatter `provider:` in place (so it survives reopening) and
  re-resolving the session.
- **`/profile [name]`** — bare lists the configured profiles; with a name,
  switches by rewriting the frontmatter `profile:` in place and
  re-resolving the session. If the active mode is not defined under the new
  profile, it falls back to the new profile's `default_mode` (or no mode).
- **`/mode [name]`** — bare lists the active profile's modes; with a name,
  switches to that mode in memory only (no file write). The switch is
  **pending** until the user sends a message; that message then carries the
  `mode: <name>` header tag with the mode's `mode_switch_prompt` (when set)
  prepended inside the text (format.md §2.6).
- **Shift+Tab** — cycles the mode: the profile's `default_mode` first, then
  the remaining modes in sorted order, wrapping around. Like `/mode`, the
  switch is in memory only and rides on the next message.

Unknown `/` commands report a status error (they are not sent to the model).
The footer help reads:
`Enter send · /provider /profile /mode switch · Shift+Tab cycle mode ·
Alt+Enter newline · PgUp/PgDn scroll · Ctrl+C cancel/quit`.

---

## 7. YAML frontmatter overrides (layer 4)

The top-level YAML frontmatter of a `.chat.md` file (grammar and error
catalog: format.md §1.1) is the highest-priority configuration layer: for
the session it selects the provider and profile and overrides the resolved
provider's settings. The configuration-relevant frontmatter keys
(serialization order in parentheses):

| Key                 | Type             | Default | Overrides / effect |
| ------------------- | ---------------- | ------- | ------------------ |
| `provider`          | string           | *(none)* | The conversation's provider name (a `[providers.<name>]` entry, or the built-in defaults when unset). Beats `default_provider`. |
| `profile`           | string           | *(none)* | The conversation's profile name (a `[profiles.<name>]` entry). Beats `default_profile`. |
| `model`             | string           | *(none)* | The active provider's `model` (built-in `local-model` when neither is set). |
| `endpoint`          | string           | *(none)* | The active provider's `endpoint` (built-in `http://localhost:9000/v1/chat/completions` when neither is set). |
| `max_output_tokens` | positive integer | *(none)* | The active provider's `max_output_tokens`; itself overridden by the CLI `--max-output-tokens` flag (§8.2). `0` (and any non-integer) is a frontmatter error (format.md §4.1); an explicit `null` reads as unset. |
| `tools`             | boolean          | `true`  | Enable built-in tools for the conversation. **Lenient deserialization**: any non-boolean YAML value (e.g. the legacy free-form list) reads as `true` (format.md §1.1). |
| `scope`             | `folder` / `vault` | `folder` | Which directory file tools operate in. An explicit `scope: vault` wins over the provider's `scope` default; an explicit `scope: folder` does **not** override a provider's `scope = "vault"` (§3.5). |
| `network`           | boolean          | `false` | Allow `fetch_url` and shared-net sandboxed bash. |
| `allow_shell`       | boolean          | `false` | Allow the `bash` tool. |

The frontmatter **does not** select a mode — the mode is a `**User**` header
tag (format.md §2.6), and the TUI's `/mode` command is in memory only.

What frontmatter **cannot** do: select a mode, supply an API key (always the
active provider's `api_key_env`, §3.4), or override the `[sandbox]`,
`[tui]` tables or the top-level `system_prompt` / `compaction_prompt`.
Unknown frontmatter keys are **ignored** on parse (format.md §1.1), unlike
unknown `config.toml` keys, which are rejected (§10.1).

Annotated example — all nine keys, each optional:

```yaml
---
provider: local            # beats `default_provider` (and the built-in defaults)
profile: dev               # beats `default_profile`
model: unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF:Q8_0  # beats the provider's `model` (and the built-in `local-model`)
endpoint: http://localhost:9000/v1/chat/completions    # beats the provider's `endpoint` (and the built-in llama.cpp URL)
max_output_tokens: 4096    # cap on the model's output per response; `--max-output-tokens` still wins
tools: true                # enable built-in tools (default true; false disables them all)
scope: vault               # tools operate in the project root instead of the file's directory
network: true              # allow fetch_url and shared-net sandboxed bash (default false)
allow_shell: true          # allow the bash tool (default false)
---
```

Note the interaction: `fetch_url` and `bash` must be present in the
session's resolved `tools` allow-list (mode → profile → provider, or the
list unset) **and** gated by `network: true` / `allow_shell: true` here;
`tools: false` overrides all of it.

---

## 8. Resolution precedence

### 8.1 Endpoint, model, and API key

Highest first, per conversation:

1. the `.chat.md` **frontmatter** (`model`, `endpoint`),
2. the **active provider**'s `model` / `endpoint` (the provider as merged
   from the system, user, and project config layers) — and its `api_key_env`
   for the API key (§3.4),
3. **built-in defaults**: `http://localhost:9000/v1/chat/completions` and
   `local-model`.

The API key has **no frontmatter layer**: it always comes from the active
provider's `api_key_env` variable, read at request time.

### 8.2 Output-token limit

Highest first:

1. the CLI `--max-output-tokens` flag,
2. the frontmatter's `max_output_tokens`,
3. the active provider's `max_output_tokens`.

When nothing supplies a value, the field is **omitted** from the request and
the endpoint's default applies.

### 8.3 System prompt (the single leading system message)

Every request carries exactly one `role: "system"` message, always first. Its
content is the **blank-line-joined** concatenation of, in order:

1. the **resolved system prompt** — the active **profile**'s
   `system_prompt`, else the active **provider**'s `system_prompt`, else the
   top-level `system_prompt` (the §4.4 chain), when any tier sets one;
2. the **hierarchical `AGENTS.md` context** — the `AGENTS.md` files from the
   file's directory up to the project root, most general first
   (see `src/context.rs`);
3. the file's **`**System**` section** content (when the file has one).

Empty pieces are dropped; if all three are empty there is no system message.
A mode **cannot** change this (no mode-level `system_prompt`, §4.4):
switching modes never rewrites the leading system message, which is what
keeps the switch KV-cache-safe (format.md §2.6).

### 8.4 Compaction prompt

Highest first (the §4.4 chain): the active **mode**'s
`compaction_prompt`, else the active **profile**'s, else the active
**provider**'s, else the top-level `compaction_prompt`, else the built-in
instruction (§4.5). Used by `chatfile compact`, the TUI's `/compact`, and
automatic compaction's stage 1.

### 8.5 Tool allow-list

Highest first (the §4.4 chain): the active **mode**'s `tools`, else the
active **profile**'s, else the active **provider**'s; when none is set, all
built-in tools are enabled. The list only *enables* tools: `fetch_url` and
`bash` additionally require the frontmatter's `network: true` /
`allow_shell: true`, and `tools: false` disables everything (§3.5).

### 8.6 New-file seeding

`chatfile new <file>` (and the TUI when it creates a missing file) seeds the
starter template's frontmatter with the **resolved** provider and profile
(the frontmatter's `provider:` / `profile:` or `default_provider` /
`default_profile`, with no value written when neither is set) and the
resolved endpoint and model — i.e. the active provider's values, or the
built-in defaults when no provider is active.

---

## 9. Complete annotated examples

### 9.1 Global user config — `~/.config/chatfile/config.toml`

A complete user-level config exercising every key (every key and every
table is optional):

```toml
# The default LLM provider (§3.1) and assistant profile (§4.1); the
# conversation's frontmatter can override both per file (§7).
default_provider = "local"
default_profile = "dev"

# A global base system prompt (lowest tier of the system-prompt chain, §8.3);
# a provider's or the active profile's `system_prompt` overrides it.
system_prompt = "Always answer concisely."

# --- Named LLM providers ----------------------------------------------------

[providers.local]
endpoint = "http://localhost:9000/v1/chat/completions"  # full /v1/chat/completions URL (default: this llama.cpp URL)
model = "qwen"                                           # model name (default: "local-model")
# api_key_env = "..."  # name of the env var holding the key — the key
                       # itself is never stored in config files (§3.4); a
                       # local endpoint needs none

max_output_tokens = 8192         # cap on output per response, sent as `max_tokens`
                                 # (default: unset — the endpoint's default applies)
max_tool_output_bytes = 32768    # hard cap on tool output fed back to the model
                                 # and persisted (default: 16384)
reasoning_history = "active_turn"  # "active_turn" (default) | "all" | "none":
                                   # which persisted reasoning is re-sent
scope = "folder"                 # default tool scope: "folder" (default) | "vault"
tools = ["read_file", "write_file", "edit_file", "search_files", "bash"]
                                 # tier-1 allow-list of built-in tools (default:
                                 # all of them); fetch_url/bash still need the
                                 # frontmatter's network/allow_shell
context_limit = 262144           # context window in tokens (default: unset —
                                 # disables the TUI's context meter and
                                 # automatic compaction)
auto_compact_percent = 80        # stage compaction at this % of context_limit
                                 # (default: 80; must be 1..=100)
compact_activate_percent = 92    # activate the staged compaction at this %
                                 # (default: 92; must exceed
                                 # auto_compact_percent)
system_prompt = "Prefer local examples."   # tier-2 system prompt (a profile's
                                           # system_prompt overrides it)
# compaction_prompt = "..."     # tier-3 compaction prompt (a profile's or a
                                # mode's compaction_prompt overrides it)

[providers.cloud]
endpoint = "https://api.example.com/v1/chat/completions"
model = "gpt-x"
api_key_env = "MY_API_KEY"

# --- Named assistant profiles ------------------------------------------------

[profiles.dev]
system_prompt = "You are a careful senior engineer."  # tier-1 system prompt
default_mode = "planning"                             # the mode new files start in
tools = ["read_file", "search_files", "repo_map", "find_references", "bash"]
                                                      # tier-2 allow-list override
# compaction_prompt = "..."   # tier-2 compaction override

# Operational modes nested under this profile.
[profiles.dev.modes.planning]
mode_switch_prompt = "Switch to PLANNING mode: design only; do not write or run code."
tools = ["read_file", "search_files", "repo_map", "find_references"]  # tier-3 (highest)

[profiles.dev.modes.building]
mode_switch_prompt = "Switch to BUILDING mode: implement the plan now."
# tools / compaction_prompt omitted → inherit the profile's (or the provider's)

[profiles.cloud]
# A profile can carry a system prompt and modes even when it names no
# provider fields of its own.
system_prompt = "You are a concise analyst."

# --- Sandbox policy for the `bash` tool -------------------------------------

[sandbox]
bwrap_path = "bwrap"  # path to the bwrap binary (bare names use PATH)
ro_bind = ["/usr", "/etc"]  # host paths bound read-only
ro_bind_try = ["/nix", "/opt"]  # ...only if they exist on the host
symlink_or_ro_bind = ["/bin", "/sbin", "/lib", "/lib64", "/lib32"]
                    # symlinks recreated with the host's target, directories
                    # bound read-only, missing paths skipped (usr-merged distros)
mask_tmpfs = ["/etc/ssh"]  # covered by an empty tmpfs (only if present)
mask_devnull = ["/etc/shadow", "/etc/gshadow"]  # replaced by /dev/null (only if regular files)
env = {  # the complete environment (--clearenv is always used)
    PATH = "/usr/local/bin:/usr/bin:/bin",
    HOME = "/tmp",
    LANG = "C.UTF-8",
    CARGO_HOME = "/tmp/.cargo",
}
extra_args = []  # raw bwrap flags appended after all standard flags

# --- Terminal UI --------------------------------------------------------------

[tui]
mouse = true  # capture mouse events (scroll wheel scrolls the history)
```

### 9.2 Project-level override — `<project>/.chatfile/config.toml`

A project-tier config is **partial by design**: it names only the keys that
differ from the layers below (here: the user config of §9.1) and overrides
them field by field — including, by name, a single field of one profile or
one mode. Placing a `.chatfile/config.toml` in a project root also
designates that root (§1, layer 3).

```toml
# Re-point the defaults for this project.
default_provider = "local"
default_profile = "dev"

# Field-by-field merge with the user layer's [providers.local]: the project
# pins its own model; every other key (endpoint, max_output_tokens, ...)
# still comes from the user config.
[providers.local]
model = "project-model"

# A higher layer can also *add* keys to a lower layer's profile or mode.
# Here the project narrows the `planning` mode's tool list; the mode's
# mode_switch_prompt stays the user config's.
[profiles.dev.modes.planning]
tools = ["read_file", "search_files"]

# Restrict the sandbox for all of this project's conversations: only the
# keys named here differ from the global policy (whole-value replacement, §5).
[sandbox]
env = { PATH = "/usr/local/bin:/usr/bin:/bin", HOME = "/tmp" }
```

---

## 10. Complete catalog of configuration errors

Config errors are whole-file errors: no line numbers, but every message
context names the offending file. Loading fails fast — at the first invalid
file (lowest-priority layer first), or at validation after all layers have
merged. Session-resolution errors surface when a conversation's session is
resolved (loading the TUI, `run`, `compact`).

### 10.1 File-level errors

| Error | Condition |
| ----- | --------- |
| `reading config file {path}` (context) | The file exists but cannot be read (I/O error). |
| `parsing config file {path}: invalid TOML` (context), plus the underlying TOML error | The file is not valid TOML, a known field has the wrong type, or an **unknown key** appears (including the removed top-level `[prompts]` table, which no longer exists). The underlying TOML error is line-numbered and names the key, e.g. `unknown field `bogus_key`, expected one of `default_provider`, `providers`, `default_profile`, `profiles`, `system_prompt`, `compaction_prompt`, `sandbox`, `tui``; `invalid type: integer `1`, expected a string`; `unknown variant `sometimes`, expected one of `active_turn`, `all`, `none``. |

### 10.2 Cross-field validation errors (on the merged config)

| Error message | Condition |
| ------------- | --------- |
| `default_provider '{name}' does not match any [providers.{name}] entry` | `default_provider` is set (by any layer) but no `[providers.<name>]` table exists in the merged configuration. |
| `default_profile '{name}' does not match any [profiles.{name}] entry` | `default_profile` is set (by any layer) but no `[profiles.<name>]` table exists in the merged configuration. |
| `profiles.{name}.default_mode '{mode}' does not match any [profiles.{name}.modes.{mode}] entry` | A profile's `default_mode` is set but names no `[profiles.{name}.modes.{mode}]` table of that profile. |
| `profiles.{name}.modes.{mode}: 'system_prompt' is not allowed at mode level; set it at the top level of config.toml, in a [providers.<name>] block, or in the [profiles.{name}] block` | A mode sets `system_prompt` (§4.3). |
| `providers.{name}.scope must be 'folder' or 'vault', found '{scope}'` | The merged provider's `scope` is any other string. |
| `providers.{name}.max_output_tokens must be a positive integer` | The merged value is `0`. |
| `providers.{name}.max_tool_output_bytes must be a positive integer` | The merged value is `0`. |
| `providers.{name}.context_limit must be a positive integer` | The merged value is `0`. |
| `providers.{name}.auto_compact_percent must be between 1 and 100, found {percent}` | The merged value is outside `1..=100`. |
| `providers.{name}.compact_activate_percent must be between 1 and 100, found {percent}` | The merged value is outside `1..=100`. |
| `providers.{name}.auto_compact_percent ({auto}) must be less than compact_activate_percent ({activate})` | The resolved stage-1 threshold (unset → `80`) is not strictly below the resolved stage-2 threshold (unset → `92`) — e.g. `auto_compact_percent = 92` alone, `compact_activate_percent = 80` alone, or `auto = 90` with `activate = 90`. |

### 10.3 Session-resolution errors (per conversation)

These are raised by `resolve_session` when a conversation's frontmatter or
`default_provider` / `default_profile` / mode cannot be matched:

| Error message | Condition |
| ------------- | --------- |
| `provider '{name}' does not match any [providers.{name}] entry (set by the frontmatter's `provider:` or by `default_provider`)` | The frontmatter's `provider:` names a provider not present in the merged configuration. |
| `profile '{name}' does not match any [profiles.{name}] entry (set by the frontmatter's `profile:` or by `default_profile`)` | The frontmatter's `profile:` names a profile not present in the merged configuration. |
| `mode '{name}' is not defined under [profiles.{profile}.modes] (defined modes: …)` | The requested mode (a `**User**` header tag or `/mode`) is not a mode of the active profile. |
| `mode '{name}' requires an active profile (no `default_profile` is set and the frontmatter names no `profile:`); modes are defined under [profiles.<name>.modes]` | A mode is requested but no profile is active. |

### 10.4 What is *not* an error

- **Missing files** at any layer — skipped.
- **Empty files** — pure defaults for every unnamed key.
- **A bare `.chatfile` directory without a `config.toml`** on the
  project-tier walk — the walk continues upward.
- **Unknown frontmatter YAML keys** in the `.chat.md` file — ignored
  (format.md §1.1).
- **A `default_provider` / `default_profile` that names a table defined in a
  *lower* layer** — the check runs on the merged configuration.
- **Tool names in a `tools` list (any tier) that are not built-ins** —
  silently ignored.
- **A profile (or mode) assembled across layers** — the merge is by name and
  field, so a `[profiles.<name>]` in the user layer and a
  `[profiles.<name>.modes.<m>]` in the project layer combine freely.
