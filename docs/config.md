# Configuration

This is the authoritative specification of chatfile's configuration: the
layered `config.toml` files, their schema and validation rules, the
resolution precedence of every setting, and the per-file YAML frontmatter
overrides. It is written for both human readers and LLM agents that create or
edit these files. The `.chat.md` file format itself (frontmatter grammar,
headers, tool turns, error catalog) is specified in
[docs/format.md](format.md); the frontmatter keys documented in §7 here are
a subset of the fields of format.md §1.1.

**Minimal example** (a user config pinning one local profile):

```toml
default_profile = "local"

[profiles.local]
endpoint = "http://localhost:9000/v1/chat/completions"
model = "qwen"
```

---

## 1. Configuration hierarchy & precedence

The effective configuration is the merge of up to four layers, **lowest
priority first** — a later layer overrides an earlier one at the **field
level** (and at the profile level, §3.2):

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
   overrides the resolved active profile's settings for the session
   (`model`, `endpoint`, `max_output_tokens`) plus the per-conversation tool
   switches (§7). It does not select a profile and cannot configure the
   `[sandbox]`, `[tui]`, or `[prompts]` tables.

**Merge semantics:**

- Every field of every table is **optional**: a partial layer overrides only
  the keys it names; a key no layer names keeps its built-in default.
- Profile tables merge **by name**: a `[profiles.<name>]` in a higher layer
  overrides only the fields it names for that profile, leaving the
  profile's other fields (and the other profiles) from lower layers intact.
- Array and map values are **whole-value** overrides: naming `ro_bind` (or
  `env`, `tools`, …) in a higher layer replaces the lower layer's list (map)
  entirely; there is no element-wise merge.
- Missing files are **skipped**; an empty file is a no-op.
- A file that **exists** but is not valid TOML is a **hard error** (§10.1).
- **Unknown keys are rejected** at every level (top level, inside a
  profile, inside a table) — a hard error (§10.1). (Unlike the `.chat.md`
  frontmatter, where unknown YAML keys are ignored, format.md §1.1.)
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
The only environment access is the active profile's `api_key_env` variable
(§3.4), read at request time so API keys never live in config files.

---

## 2. Top-level schema

A `config.toml` may contain any subset of these keys (all optional):

| Key               | Type  | Default                  | Notes                                                                     |
| ----------------- | ----- | ------------------------ | ------------------------------------------------------------------------- |
| `default_profile` | string | *(unset)*               | Name of the `[profiles.<name>]` entry used as the default ("active") LLM profile (§3.1). |
| `profiles`        | table | *(empty)*                | Named endpoint/model profiles (§3).                                       |
| `sandbox`         | table | built-in defaults (§4)  | Sandbox policy for the `bash` tool.                                       |
| `tui`             | table | `mouse = true`           | Terminal UI settings (§5).                                                |
| `prompts`         | table | built-in instruction (§6.1) | Prompt overrides.                                                       |

---

## 3. Profiles (`[profiles.<name>]`)

### 3.1 Selection

There is no CLI flag and no frontmatter key to pick a profile per
conversation: the **active** profile is always the one named by
`default_profile` (as merged from the layers above). Consequences:

- `default_profile` **unset** → no profile is active: built-in defaults
  apply wherever a profile would supply a value (endpoint
  `http://localhost:9000/v1/chat/completions`, model `local-model`, no API
  key, all built-in tools, default scope, no context meter).
- `default_profile` **set** → it must name a `[profiles.<name>]` entry of
  the *merged* configuration; otherwise loading fails (§10.2). The entry
  itself may be spread across layers — e.g. `default_profile` in the user
  config and `[profiles.<name>]` in the project config.
- To point a **single conversation** at a different endpoint or model,
  override `endpoint` / `model` in that file's YAML frontmatter (§7):
  frontmatter wins over the active profile's fields.

### 3.2 Fields

Every field is optional. "Built-in default" is the value in effect when
neither the frontmatter nor the active profile supplies one (§8).

| Field                    | Type             | Built-in default | Validation | Purpose |
| ------------------------ | ---------------- | ---------------- | ---------- | ------- |
| `endpoint`               | string           | *(none)* → `http://localhost:9000/v1/chat/completions` | — | The full `/v1/chat/completions` endpoint URL. |
| `model`                  | string           | *(none)* → `local-model` | — | The model name to request. |
| `api_key_env`            | string           | *(none)* → no API key | — | **Name** of the environment variable holding the API key; the value is read at request time, so keys never live in config files (§3.4). |
| `max_output_tokens`      | positive integer | *(none)* → the endpoint's default | `0` is rejected | Cap on the model's output per response; sent as `max_tokens` in the API request. Overridden per file by the frontmatter and per invocation by `--max-output-tokens` (§8.2). |
| `max_tool_output_bytes`  | positive integer | `16384` (16 KiB) | `0` is rejected | Hard cap on tool-output bytes fed back to the model (and persisted to `**Tool**` turns). |
| `reasoning_history`      | string           | `"active_turn"`  | one of `"active_turn"`, `"all"`, `"none"` | Which persisted assistant reasoning blocks are re-sent to the API as `reasoning_content` (§3.3). |
| `scope`                  | string           | `folder`         | `"folder"` or `"vault"` | Default tool scope for conversations using this profile (§3.5). |
| `tools`                  | array of strings | *(none)* → all built-in tools | names outside the built-in set are ignored | Allow-list of built-in tools enabled for conversations using this profile (§3.5). |
| `context_limit`          | positive integer | *(none)* → context meter and automatic compaction disabled | `0` is rejected | The model's context window in tokens; drives the TUI's context meter and automatic compaction (§5.4 of [docs/format.md](format.md)). |
| `auto_compact_percent`   | integer `1..=100` | `80` | `1..=100`; the resolved value must be **strictly less** than `compact_activate_percent` | Percentage of `context_limit` at which chatfile *stages* an automatic compaction (`compact: pending`, stage 1). Only meaningful when `context_limit` is set. |
| `compact_activate_percent` | integer `1..=100` | `92` | `1..=100`; the resolved value must be **strictly greater** than `auto_compact_percent` | Percentage of `context_limit` at which the staged compaction is *activated* (`compact: activate`, stage 2). Only meaningful when `context_limit` is set. |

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
  profile names an environment variable (`api_key_env`), and its value is
  read **at request time**.
- The key is absent (no `Authorization` header) when there is no active
  profile, the active profile names no variable, or the variable is unset or
  empty. There are no fallback variables.

### 3.5 `scope` and `tools` semantics

- **Scope** — the directory file tools operate in. Resolution: an explicit
  `scope: vault` in the conversation frontmatter always selects the project
  root; otherwise the active profile's `scope` default applies; otherwise
  `folder` (the file's own directory). Note the asymmetry: an explicit
  `scope: folder` in the frontmatter does **not** override a profile's
  `scope = "vault"`, because the format treats `folder` as the absent value
  for the frontmatter key (format.md §1.1).
- **Tool allow-list** — the profile's `tools` list restricts which built-in
  tools are offered to conversations using the profile; unknown names in the
  list are silently ignored. `fetch_url` and `bash` are additionally gated
  by the conversation frontmatter's `network: true` / `allow_shell: true`
  respectively, no matter what the allow-list says; and the frontmatter's
  `tools: false` disables all tools entirely.

---

## 4. Sandbox policy (`[sandbox]`)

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
timeout and their combined output is truncated (to the active profile's
`max_tool_output_bytes`, §3.2) before being fed back to the model.

---

## 5. TUI settings (`[tui]`)

| Field   | Type    | Default | Notes |
| ------- | ------- | ------- | ----- |
| `mouse` | boolean | `true`  | Capture mouse events in the TUI (the scroll wheel scrolls the history). |

The setting can be overridden per invocation: `chatfile --mouse <file>`
enables capture, `chatfile --mouse=false <file>` disables it; the CLI flag
beats the config value.

---

## 6. Prompt overrides (`[prompts]`)

| Field     | Type   | Default | Notes |
| --------- | ------ | ------- | ----- |
| `compact` | string | the built-in handoff instruction (§6.1) | Replaces the body of the `**User** \| compact: true` / `compact: pending` compaction request turn, used by `chatfile compact`, the TUI's `/compact`, and automatic compaction's stage 1 (§5 of [docs/format.md](format.md)). An empty or whitespace-only override falls back to the built-in. |

### 6.1 Built-in compaction instruction

The default request body is:

> The conversation above is being compacted to keep its context small. Write
> a handoff summary of it; your reply will be kept while the older turns are
> dropped from future requests. Do not call any tools. Cover, in order:
> **Goal** — what the user asked for; **Key decisions** — technical choices
> made and why; **Files** — files created or modified, with a one-line note
> each; **Current state** — what is done and just verified; **Next steps** —
> what remains, in order.

---

## 7. YAML frontmatter overrides (layer 4)

The top-level YAML frontmatter of a `.chat.md` file (grammar and error
catalog: format.md §1.1) is the highest-priority configuration layer: for
the session it overrides the resolved active profile's settings. The
configuration-relevant frontmatter keys:

| Key                 | Type             | Default | Overrides / effect |
| ------------------- | ---------------- | ------- | ------------------ |
| `model`             | string           | *(none)* | The active profile's `model` (built-in `local-model` when neither is set). |
| `endpoint`          | string           | *(none)* | The active profile's `endpoint` (built-in `http://localhost:9000/v1/chat/completions` when neither is set). |
| `max_output_tokens` | positive integer | *(none)* | The active profile's `max_output_tokens`; itself overridden by the CLI `--max-output-tokens` flag (§8.2). `0` (and any non-integer) is a frontmatter error (format.md §4.1); an explicit `null` reads as unset. |
| `tools`             | boolean          | `true`  | Enable built-in tools for the conversation. **Lenient deserialization**: any non-boolean YAML value (e.g. the legacy free-form list) reads as `true` (format.md §1.1). |
| `scope`             | `folder` / `vault` | `folder` | Which directory file tools operate in. An explicit `scope: vault` wins over the profile's `scope` default; an explicit `scope: folder` does **not** override a profile's `scope = "vault"` (§3.5). |
| `network`           | boolean          | `false` | Allow `fetch_url` and shared-net sandboxed bash. |
| `allow_shell`       | boolean          | `false` | Allow the `bash` tool. |

What frontmatter **cannot** do: select a profile, supply an API key (always
the active profile's `api_key_env`, §3.4), or override the `[sandbox]`,
`[tui]`, or `[prompts]` tables. Unknown frontmatter keys are **ignored** on
parse (format.md §1.1), unlike unknown `config.toml` keys, which are
rejected (§10.1).

Annotated example — all seven keys, each optional:

```yaml
---
model: unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF:Q8_0  # beats the active profile's `model` (and the built-in `local-model`)
endpoint: http://localhost:9000/v1/chat/completions    # beats the active profile's `endpoint` (and the built-in llama.cpp URL)
max_output_tokens: 4096   # cap on the model's output per response; `--max-output-tokens` still wins
tools: true               # enable built-in tools (default true; false disables them all)
scope: vault              # tools operate in the project root instead of the file's directory
network: true             # allow fetch_url and shared-net sandboxed bash (default false)
allow_shell: true         # allow the bash tool (default false)
---
```

Note the interaction: `fetch_url` and `bash` must be present in the active
profile's `tools` allow-list (or the list unset) **and** gated by
`network: true` / `allow_shell: true` here; `tools: false` overrides all of
it.

---

## 8. Resolution precedence

### 8.1 Endpoint, model, and API key

Highest first, per conversation:

1. the `.chat.md` **frontmatter** (`model`, `endpoint`),
2. the **active profile**'s `model` / `endpoint` (the profile as merged from
   the system, user, and project config layers) — and its `api_key_env` for
   the API key (§3.4),
3. **built-in defaults**: `http://localhost:9000/v1/chat/completions` and
   `local-model`.

The API key has **no frontmatter layer**: it always comes from the active
profile's `api_key_env` variable, read at request time.

### 8.2 Output-token limit

Highest first:

1. the CLI `--max-output-tokens` flag,
2. the frontmatter's `max_output_tokens`,
3. the active profile's `max_output_tokens`.

When nothing supplies a value, the field is **omitted** from the request and
the endpoint's default applies.

### 8.3 New-file seeding

`chatfile new <file>` (and the TUI when it creates a missing file) seeds the
starter template's frontmatter with the **resolved** endpoint and model —
i.e. the active profile's values, or the built-in defaults when no profile
is active.

---

## 9. Complete annotated examples

### 9.1 Global user config — `~/.config/chatfile/config.toml`

A complete user-level config exercising every key (every key and every
table is optional):

```toml
# The profile used for every conversation unless the conversation's
# frontmatter overrides model/endpoint (§7, §8.1); also seeds the
# frontmatter of files created by `chatfile new` (§8.3).
default_profile = "local"

# --- Named endpoint/model profiles -----------------------------------------

[profiles.local]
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
                                 # allow-list of built-in tools (default: all
                                 # of them); fetch_url/bash still need the
                                 # frontmatter's network/allow_shell
context_limit = 262144           # context window in tokens (default: unset —
                                 # disables the TUI's context meter and
                                 # automatic compaction)
auto_compact_percent = 80        # stage compaction at this % of context_limit
                                 # (default: 80; must be 1..=100)
compact_activate_percent = 92    # activate the staged compaction at this %
                                 # (default: 92; must exceed
                                 # auto_compact_percent)

[profiles.cloud]
endpoint = "https://api.example.com/v1/chat/completions"
model = "gpt-x"
api_key_env = "MY_API_KEY"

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

# --- Prompt overrides ----------------------------------------------------------

[prompts]
compact = """Summarize in three bullets.
Keep it short."""
```

### 9.2 Project-level override — `<project>/.chatfile/config.toml`

A project-tier config is **partial by design**: it names only the keys that
differ from the layers below (here: the user config of §9.1) and overrides
them field by field. Placing a `.chatfile/config.toml` in a project root
also designates that root (§1, layer 3).

```toml
# Re-point the default profile's fields for this project.
default_profile = "local"

[profiles.local]
# Field-by-field merge with the user layer's [profiles.local]: the project
# pins its own model; every other key (endpoint, max_output_tokens, ...)
# still comes from the user config.
model = "project-model"

[profiles.cloud]
# A higher layer can also *add* keys to a lower layer's profile — here the
# project supplies the API-key variable the user's cloud profile omitted;
# endpoint and model stay the user's.
api_key_env = "ORG_API_KEY"

# Restrict the sandbox for all of this project's conversations: only the
# keys named here differ from the global policy (whole-value replacement, §4).
[sandbox]
env = { PATH = "/usr/local/bin:/usr/bin:/bin", HOME = "/tmp" }
```

---

## 10. Complete catalog of configuration errors

Config errors are whole-file errors: no line numbers, but every message
context names the offending file. Loading fails fast — at the first invalid
file (lowest-priority layer first), or at validation after all layers have
merged.

### 10.1 File-level errors

| Error | Condition |
| ----- | --------- |
| `reading config file {path}` (context) | The file exists but cannot be read (I/O error). |
| `parsing config file {path}: invalid TOML` (context), plus the underlying TOML error | The file is not valid TOML, a known field has the wrong type, or an **unknown key** appears. The underlying TOML error is line-numbered and names the key, e.g. `unknown field `bogus_key`, expected one of `default_profile`, `profiles`, `sandbox`, `tui`, `prompts``; `invalid type: integer `1`, expected a string`; `unknown variant `sometimes`, expected one of `active_turn`, `all`, `none``. |

### 10.2 Cross-field validation errors (on the merged config)

| Error message | Condition |
| ------------- | --------- |
| `default_profile '{name}' does not match any [profiles.{name}] entry` | `default_profile` is set (by any layer) but no `[profiles.<name>]` table exists in the merged configuration. |
| `profiles.{name}.scope must be 'folder' or 'vault', found '{scope}'` | The merged profile's `scope` is any other string. |
| `profiles.{name}.max_output_tokens must be a positive integer` | The merged value is `0`. |
| `profiles.{name}.max_tool_output_bytes must be a positive integer` | The merged value is `0`. |
| `profiles.{name}.context_limit must be a positive integer` | The merged value is `0`. |
| `profiles.{name}.auto_compact_percent must be between 1 and 100, found {percent}` | The merged value is outside `1..=100`. |
| `profiles.{name}.compact_activate_percent must be between 1 and 100, found {percent}` | The merged value is outside `1..=100`. |
| `profiles.{name}.auto_compact_percent ({auto}) must be less than compact_activate_percent ({activate})` | The resolved stage-1 threshold (unset → `80`) is not strictly below the resolved stage-2 threshold (unset → `92`) — e.g. `auto_compact_percent = 92` alone, `compact_activate_percent = 80` alone, or `auto = 90` with `activate = 90`. |

### 10.3 What is *not* an error

- **Missing files** at any layer — skipped.
- **Empty files** — pure defaults for every unnamed key.
- **A bare `.chatfile` directory without a `config.toml`** on the
  project-tier walk — the walk continues upward.
- **Unknown frontmatter YAML keys** in the `.chat.md` file — ignored
  (format.md §1.1).
- **A `default_profile` that names a profile defined in a *lower* layer** —
  the check runs on the merged configuration.
- **Tool names in a profile's `tools` list that are not built-ins** —
  silently ignored.
