//! Layered TOML configuration for chatfile.
//!
//! The effective configuration is the merge of up to four layers, lowest
//! priority first — a later layer overrides an earlier one at the field and
//! name level, and every field of every table is optional, so a partial
//! layer only overrides the keys it names:
//!
//! 1. **System:** `<dir>/chatfile/config.toml` for each directory in
//!    `$XDG_CONFIG_DIRS` (colon-separated; the XDG spec's *first* entry has
//!    the *highest* priority, so they are merged in reverse). When
//!    `$XDG_CONFIG_DIRS` is unset or empty, `/etc/xdg` is used.
//! 2. **User:** `$XDG_CONFIG_HOME/chatfile/config.toml`, falling back to
//!    `$HOME/.config/chatfile/config.toml` when `$XDG_CONFIG_HOME` is unset
//!    or empty (skipped entirely when neither is set).
//! 3. **Project:** the `.chatfile/config.toml` of the nearest ancestor
//!    directory of the conversation file's directory (or of the current
//!    working directory when no file is known yet), walking upward and
//!    taking the first one found. The `.chatfile` directory contains the
//!    project config and designates the project root (alongside a `.git`
//!    entry) — the boundary of the hierarchical `AGENTS.md` walk and of the
//!    `scope: vault` working directory.
//! 4. **Frontmatter:** the top-level YAML frontmatter of the `.chat.md`
//!    file selects the conversation's provider and profile and overrides
//!    the resolved provider's `model` / `endpoint` / `max_output_tokens`
//!    for the session (see [`resolve_session`]).
//!
//! The three runtime concepts:
//!
//! - **Providers** (`[providers.<name>]`): LLM endpoints and models —
//!   `endpoint`, `model`, `api_key_env`, context-window and compaction
//!   settings, tool scope and allow-lists. The active provider is the
//!   frontmatter's `provider:`, falling back to `default_provider`.
//! - **Profiles** (`[profiles.<name>]`): assistant personas — a base
//!   `system_prompt`, overridable `tools` and `compaction_prompt`, and
//!   nested **modes** under `[profiles.<name>.modes.<m>]`. The active
//!   profile is the frontmatter's `profile:`, falling back to
//!   `default_profile`.
//! - **Modes** (`[profiles.<p>.modes.<m>]`): mid-conversation operational
//!   modes such as `planning` and `building`. The conversation's current
//!   mode is the last `mode: <name>` header tag in the file (format.md
//!   §2.6), falling back to the profile's `default_mode`.
//!
//! Overridable settings inherit across three tiers, highest first: **mode
//! → profile → provider**, with a global top-level tier underneath for
//! `system_prompt` and `compaction_prompt`. `system_prompt` may be set at
//! the top level, in a provider, or in a profile — but **never** at mode
//! level (a validation error); `mode_switch_prompt` exists only at mode
//! level.
//!
//! Missing layers are skipped; built-in defaults fill in at the bottom. A
//! file that exists but is not valid TOML is a hard error with a
//! descriptive message.
//!
//! Resolution precedence for LLM settings: `.chat.md` frontmatter > the
//! active provider (as merged from the config layers) > built-in defaults.
//! The per-response output-token limit resolves as CLI flag > frontmatter >
//! active provider. No `CHATFILE_*` or `OPENAI_*` environment variables are
//! read; the only environment access is the active provider's `api_key_env`
//! variable (the key's value, read at request time so keys never live in
//! config files).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::de::Deserializer;
use serde::{Deserialize, Serialize};

/// The app's configuration directory name inside each XDG config root.
pub const CONFIG_DIR: &str = "chatfile";

/// The project-tier directory name: a `.chatfile` directory in a project
/// root, whose `config.toml` is the project-tier config file.
pub const PROJECT_DIR: &str = ".chatfile";

/// The app's configuration file name.
pub const CONFIG_FILE: &str = "config.toml";

/// Fallback system config directory when `$XDG_CONFIG_DIRS` is unset or empty.
pub const DEFAULT_XDG_CONFIG_DIRS: &str = "/etc/xdg";

/// Default model name (used when nothing else supplies one).
pub const DEFAULT_MODEL: &str = "local-model";

// ---------------------------------------------------------------------------
// XDG path lookup
// ---------------------------------------------------------------------------

/// The candidate `config.toml` paths in *increasing* priority order (lowest
/// first): the `$XDG_CONFIG_DIRS` entries in reverse, the user config, and —
/// when one exists — the `.chatfile/config.toml` of the nearest ancestor of
/// `start_dir` (the project tier; `start_dir` is a directory the walk
/// begins at, inclusive).
pub fn config_paths(start_dir: &Path) -> Vec<PathBuf> {
    let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME");
    let xdg_config_dirs = std::env::var_os("XDG_CONFIG_DIRS");
    let home = std::env::var_os("HOME");
    config_paths_from(
        start_dir,
        xdg_config_home.as_deref(),
        xdg_config_dirs.as_deref(),
        home.as_deref(),
    )
}

/// Same as [`config_paths`] with the environment injected, so tests can
/// exercise the XDG and project-tier rules without mutating process state.
fn config_paths_from(
    start_dir: &Path,
    xdg_config_home: Option<&std::ffi::OsStr>,
    xdg_config_dirs: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();

    // System directories, lowest priority first (the spec's first entry is
    // the highest priority). Unset or empty falls back to /etc/xdg.
    let dirs: Vec<PathBuf> = xdg_config_dirs
        .filter(|s| !s.is_empty())
        .into_iter()
        .flat_map(std::env::split_paths)
        .collect();
    let dirs = if dirs.is_empty() {
        vec![PathBuf::from(DEFAULT_XDG_CONFIG_DIRS)]
    } else {
        dirs
    };
    for dir in dirs.iter().rev() {
        paths.push(dir.join(CONFIG_DIR).join(CONFIG_FILE));
    }

    // User config. Unset or empty XDG_CONFIG_HOME falls back to
    // $HOME/.config; with neither set there is no user layer.
    let user_dir = xdg_config_home
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| Path::new(h).join(".config")));
    if let Some(dir) = user_dir {
        paths.push(dir.join(CONFIG_DIR).join(CONFIG_FILE));
    }

    // Project tier, highest priority: the first `.chatfile/config.toml`
    // walking up from `start_dir` (inclusive).
    if let Some(path) = find_project_config(start_dir) {
        paths.push(path);
    }
    paths
}

/// The `.chatfile/config.toml` of the nearest ancestor of `start_dir`
/// (inclusive), walking upward; `None` when no ancestor carries one. A
/// relative `start_dir` is resolved against the current working directory
/// first, so the walk always runs to the filesystem root.
pub fn find_project_config(start_dir: &Path) -> Option<PathBuf> {
    let start = if start_dir.is_absolute() {
        start_dir.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(start_dir),
            Err(_) => return None,
        }
    };
    let mut dir: Option<&Path> = Some(start.as_path());
    while let Some(d) = dir {
        let candidate = d.join(PROJECT_DIR).join(CONFIG_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = d.parent();
    }
    None
}

/// The directory the project-tier walk begins at for a conversation file:
/// the file's parent, or the current working directory when the path
/// carries no directory component.
fn project_start_dir(file: &Path) -> PathBuf {
    file.parent()
        .map(Path::to_path_buf)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."))
}

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

/// The fully resolved configuration: built-in defaults with every config
/// file merged on top, lowest priority first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppConfig {
    /// Name of the `[providers]` entry used as the default provider.
    pub default_provider: Option<String>,
    /// Named LLM endpoint/model providers.
    pub providers: HashMap<String, ProviderConfig>,
    /// Name of the `[profiles]` entry used as the default assistant profile.
    pub default_profile: Option<String>,
    /// Named assistant profiles (personas with nested modes).
    pub profiles: HashMap<String, ProfileConfig>,
    /// The global base system prompt (the lowest tier of the system-prompt
    /// chain; a provider's or profile's `system_prompt` overrides it).
    pub system_prompt: Option<String>,
    /// The global compaction prompt (the lowest tier of the compaction
    /// chain; provider/profile/mode `compaction_prompt` values override it).
    pub compaction_prompt: Option<String>,
    /// Sandbox policy for the `bash` tool.
    pub sandbox: SandboxConfig,
    /// Terminal UI settings.
    pub tui: TuiConfig,
}

impl<'de> Deserialize<'de> for AppConfig {
    /// A single config file deserializes into defaults with the file's keys
    /// applied on top (an empty document yields pure defaults).
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let overrides = Option::<FileOverrides>::deserialize(deserializer)?;
        let mut config = AppConfig::default();
        if let Some(overrides) = overrides {
            overrides.apply(&mut config);
        }
        Ok(config)
    }
}

impl AppConfig {
    /// Load the effective configuration with the current working directory
    /// as the project-tier start (see [`config_paths`]). Missing layers are
    /// skipped; an existing file with invalid TOML is an error.
    pub fn load() -> Result<Self> {
        Self::load_from(&config_paths(Path::new(".")))
    }

    /// Like [`Self::load`] but for a conversation file: the project tier is
    /// the nearest `.chatfile/config.toml` of the file's directory (the
    /// current working directory when the path carries none).
    pub fn load_for_file(file: &Path) -> Result<Self> {
        Self::load_from(&config_paths(&project_start_dir(file)))
    }

    /// Like [`Self::load`] but from an explicit list of config files in
    /// increasing precedence order. Missing files are skipped.
    pub fn load_from(paths: &[PathBuf]) -> Result<Self> {
        let mut config = AppConfig::default();
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading config file {}", path.display()))?;
            let overrides: FileOverrides = toml::from_str(&text)
                .with_context(|| format!("parsing config file {}: invalid TOML", path.display()))?;
            overrides.apply(&mut config);
        }
        config.validate()?;
        Ok(config)
    }

    /// Resolve the session settings for a conversation using the real
    /// process environment for the provider's `api_key_env` variable (see
    /// [`resolve_session`] for the selection and inheritance rules).
    pub fn resolve_session(
        &self,
        fm_provider: Option<&str>,
        fm_profile: Option<&str>,
        fm_model: Option<&str>,
        fm_endpoint: Option<&str>,
        mode: Option<&str>,
    ) -> Result<Session> {
        resolve_session(
            self,
            fm_provider,
            fm_profile,
            fm_model,
            fm_endpoint,
            mode,
            |name| std::env::var(name).ok().filter(|s| !s.is_empty()),
        )
    }

    /// Cross-field validation of the merged config.
    fn validate(&self) -> Result<()> {
        if let Some(name) = &self.default_provider {
            if !self.providers.contains_key(name) {
                anyhow::bail!(
                    "default_provider '{name}' does not match any [providers.{name}] entry"
                );
            }
        }
        if let Some(name) = &self.default_profile {
            if !self.profiles.contains_key(name) {
                anyhow::bail!(
                    "default_profile '{name}' does not match any [profiles.{name}] entry"
                );
            }
        }
        for (name, provider) in &self.providers {
            if let Some(scope) = &provider.scope {
                if scope != "folder" && scope != "vault" {
                    anyhow::bail!(
                        "providers.{name}.scope must be 'folder' or 'vault', found '{scope}'"
                    );
                }
            }
            if provider.max_output_tokens == Some(0) {
                anyhow::bail!("providers.{name}.max_output_tokens must be a positive integer");
            }
            if provider.max_tool_output_bytes == Some(0) {
                anyhow::bail!("providers.{name}.max_tool_output_bytes must be a positive integer");
            }
            if provider.context_limit == Some(0) {
                anyhow::bail!("providers.{name}.context_limit must be a positive integer");
            }
            if let Some(percent) = provider.auto_compact_percent {
                if !(1..=100).contains(&percent) {
                    anyhow::bail!(
                        "providers.{name}.auto_compact_percent must be between 1 and 100, found {percent}"
                    );
                }
            }
            if let Some(percent) = provider.compact_activate_percent {
                if !(1..=100).contains(&percent) {
                    anyhow::bail!(
                        "providers.{name}.compact_activate_percent must be between 1 and 100, found {percent}"
                    );
                }
            }
            // Stage 2 must fire strictly after stage 1 (resolved defaults
            // included), so a staged pair can warm up before it activates.
            let auto = provider.auto_compact_percent.unwrap_or(80);
            let activate = provider.compact_activate_percent.unwrap_or(92);
            if auto >= activate {
                anyhow::bail!(
                    "providers.{name}.auto_compact_percent ({auto}) must be less than compact_activate_percent ({activate})"
                );
            }
        }
        for (name, profile) in &self.profiles {
            if let Some(mode_name) = &profile.default_mode {
                if !profile.modes.contains_key(mode_name) {
                    anyhow::bail!(
                        "profiles.{name}.default_mode '{mode_name}' does not match any [profiles.{name}.modes.{mode_name}] entry"
                    );
                }
            }
            for (mode_name, mode) in &profile.modes {
                if mode.system_prompt.is_some() {
                    anyhow::bail!(
                        "profiles.{name}.modes.{mode_name}: 'system_prompt' is not allowed at mode level; set it at the top level of config.toml, in a [providers.<name>] block, or in the [profiles.{name}] block"
                    );
                }
            }
        }
        Ok(())
    }
}

/// Which persisted assistant reasoning blocks are re-sent to the API as
/// `reasoning_content` on outgoing requests (the `reasoning_history`
/// provider key).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningHistory {
    /// Only assistant turns of the active turn — those after the last user
    /// message — re-send their reasoning (the default).
    #[default]
    ActiveTurn,
    /// Every assistant turn with persisted reasoning re-sends it.
    All,
    /// No reasoning content is ever re-sent.
    None,
}

/// A named LLM endpoint/model provider under `[providers.<name>]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// The full `/v1/chat/completions` endpoint URL.
    pub endpoint: Option<String>,
    /// The model name to request.
    pub model: Option<String>,
    /// Name of the environment variable holding the API key (the value is
    /// read at request time, so keys never live in config files).
    pub api_key_env: Option<String>,
    /// Cap on the model's output per response (sent as `max_tokens`);
    /// `None` leaves the endpoint's default in effect.
    pub max_output_tokens: Option<u32>,
    /// Hard cap on tool output bytes fed back to the model (and persisted);
    /// `None` keeps the built-in default (16 KiB).
    pub max_tool_output_bytes: Option<usize>,
    /// Which assistant turns' persisted reasoning is re-sent to the API as
    /// `reasoning_content` (`"active_turn"` (default), `"all"`, or
    /// `"none"`); `None` keeps the default.
    pub reasoning_history: Option<ReasoningHistory>,
    /// Default tool scope: `"folder"` or `"vault"`.
    pub scope: Option<String>,
    /// Built-in tools enabled by this provider (tier 1 of the tool
    /// allow-list chain; a profile's or mode's `tools` overrides it); names
    /// from `list_files`, `read_file`, `read_pdf`, `write_file`,
    /// `edit_file`, `search_files`, `repo_map`, `find_references`,
    /// `fetch_url`, `bash` (`fetch_url` and `bash` still require the
    /// conversation frontmatter's `network`/`allow_shell`; `read_pdf` shells
    /// out to poppler-utils' `pdfinfo` and `pdftotext`).
    pub tools: Option<Vec<String>>,
    /// The model's context window in tokens (a positive integer); when set,
    /// it drives the TUI's context meter and automatic compaction (§5.4 of
    /// `docs/format.md`). `None` disables both.
    pub context_limit: Option<u64>,
    /// Percentage (`1..=100`) of `context_limit` at which chatfile stages
    /// an automatic compaction (`compact: pending`, stage 1); `None` keeps
    /// the built-in default of 80. Only meaningful when `context_limit` is
    /// set.
    pub auto_compact_percent: Option<u8>,
    /// Percentage (`1..=100`) of `context_limit` at which a staged
    /// automatic compaction is activated (`compact: activate`, stage 2);
    /// `None` keeps the built-in default of 92. Must be greater than
    /// `auto_compact_percent`. Only meaningful when `context_limit` is set.
    pub compact_activate_percent: Option<u8>,
    /// The provider's base system prompt (overrides the top-level
    /// `system_prompt`; an active profile's `system_prompt` overrides both).
    pub system_prompt: Option<String>,
    /// The provider's compaction prompt (overrides the top-level
    /// `compaction_prompt`; an active profile's or mode's `compaction_prompt`
    /// overrides it).
    pub compaction_prompt: Option<String>,
}

/// A named assistant profile under `[profiles.<name>]`: a persona with a
/// base system prompt, overridable settings, and nested operational modes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileConfig {
    /// The profile's persona system prompt (tier 2 of the system-prompt
    /// chain; overrides the active provider's and the top-level
    /// `system_prompt`). It leads the conversation's single system message
    /// (ahead of the hierarchical `AGENTS.md` context and the file's
    /// `**System**` section).
    pub system_prompt: Option<String>,
    /// Name of this profile's default mode: the mode a conversation starts
    /// in when no `mode: <name>` header tag has been sent yet (must name a
    /// `modes` entry of this profile).
    pub default_mode: Option<String>,
    /// Tool allow-list override (tier 2 of the tool chain; a mode's `tools`
    /// overrides it, and it overrides the active provider's `tools`).
    pub tools: Option<Vec<String>>,
    /// Compaction prompt override (tier 2 of the compaction chain; a mode's
    /// `compaction_prompt` overrides it, and it overrides the active
    /// provider's and the top-level `compaction_prompt`).
    pub compaction_prompt: Option<String>,
    /// Named operational modes under `[profiles.<name>.modes.<m>]`.
    pub modes: HashMap<String, ModeConfig>,
}

/// A named operational mode under `[profiles.<p>.modes.<m>]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeConfig {
    /// The text prepended inside the user's message when the conversation
    /// switches to this mode mid-conversation (the `mode: <name>` header
    /// tag marks the turn; see format.md §2.6). `None` switches the mode
    /// without any prepended text.
    pub mode_switch_prompt: Option<String>,
    /// Tool allow-list override (tier 3 — the highest tier of the tool
    /// chain; overrides the profile's and the active provider's `tools`).
    pub tools: Option<Vec<String>>,
    /// Compaction prompt override (tier 3 — the highest tier of the
    /// compaction chain).
    pub compaction_prompt: Option<String>,
    /// Validation sentinel: `system_prompt` is **forbidden** at mode level.
    /// The field is parsed only so that [`AppConfig::validate`] can reject
    /// the config file with a precise error naming the offending mode; it
    /// has no runtime effect.
    pub system_prompt: Option<String>,
}

/// The fully resolved settings of one conversation session: the active
/// provider, profile, and mode plus every overridable field after the
/// 3-tier inheritance (mode → profile → provider, with the top-level tier
/// underneath) and the frontmatter/provider selection have been applied.
/// Produced by [`resolve_session`].
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// The active provider name (the frontmatter's `provider:` or
    /// `default_provider`); `None` when neither names one.
    pub provider: Option<String>,
    /// The active profile name (the frontmatter's `profile:` or
    /// `default_profile`); `None` when neither names one.
    pub profile: Option<String>,
    /// The active mode name — always one of the active profile's defined
    /// modes when set (the requested mode, or the profile's
    /// `default_mode`); `None` when no profile is active or the profile
    /// defines no modes.
    pub mode: Option<String>,
    /// The endpoint URL for the session (frontmatter `endpoint` > the
    /// active provider's `endpoint` > the built-in llama.cpp default).
    pub endpoint: String,
    /// The model name for the session (frontmatter `model` > the active
    /// provider's `model` > `local-model`).
    pub model: String,
    /// The API key (the active provider's `api_key_env` variable, read at
    /// resolution time); `None` when no key applies.
    pub api_key: Option<String>,
    /// The provider-tier output-token cap; the caller applies the CLI
    /// `--max-output-tokens` flag and the frontmatter's
    /// `max_output_tokens` on top (CLI > frontmatter > provider).
    pub max_output_tokens: Option<u32>,
    /// Hard cap on tool output bytes from the active provider; the caller
    /// falls back to the built-in 16 KiB default when `None`.
    pub max_tool_output_bytes: Option<usize>,
    /// Which assistant turns' persisted reasoning is re-sent as
    /// `reasoning_content` (the active provider's `reasoning_history`,
    /// defaulting to [`ReasoningHistory::ActiveTurn`]).
    pub reasoning_history: ReasoningHistory,
    /// The default tool scope from the active provider (`"folder"` or
    /// `"vault"`); the frontmatter's explicit `scope: vault` wins.
    pub scope: Option<String>,
    /// The model's context window in tokens (the active provider's
    /// `context_limit`); `None` disables the context meter and automatic
    /// compaction.
    pub context_limit: Option<u64>,
    /// Percentage of `context_limit` at which to stage an automatic
    /// compaction (the active provider's `auto_compact_percent`); `None`
    /// keeps the built-in default of 80.
    pub auto_compact_percent: Option<u8>,
    /// Percentage of `context_limit` at which to activate a staged
    /// compaction (the active provider's `compact_activate_percent`);
    /// `None` keeps the built-in default of 92.
    pub compact_activate_percent: Option<u8>,
    /// The resolved system prompt (profile → provider → top-level
    /// `system_prompt`); `None` when no tier sets one.
    pub system_prompt: Option<String>,
    /// The resolved compaction prompt (mode → profile → provider →
    /// top-level `compaction_prompt`); `None` when no tier sets one (the
    /// caller then uses the built-in instruction).
    pub compaction_prompt: Option<String>,
    /// The active mode's `mode_switch_prompt` (mode tier only); `None`
    /// when no mode is active or the mode sets no switch prompt.
    pub mode_switch_prompt: Option<String>,
    /// The resolved built-in-tool allow-list (mode → profile → provider);
    /// `None` means all built-in tools are enabled.
    pub allowed_tools: Option<Vec<String>>,
    /// Sandbox policy for the `bash` tool (from `[sandbox]`, with built-in
    /// defaults).
    pub sandbox: SandboxConfig,
}

/// Sandbox policy for the `bash` tool (the `[sandbox]` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SandboxConfig {
    /// Path to the `bwrap` binary (bare names are resolved via `PATH`).
    pub bwrap_path: String,
    /// Host paths bind-mounted read-only into the sandbox.
    pub ro_bind: Vec<String>,
    /// Host paths bind-mounted read-only only if they exist on the host.
    pub ro_bind_try: Vec<String>,
    /// Host paths recreated inside the sandbox as a symlink (using the
    /// host's link target) when they are symlinks, or read-only bound when
    /// they are directories; missing paths are skipped. This keeps
    /// usr-merged distros (`/bin -> usr/bin`) working without binding `/`.
    pub symlink_or_ro_bind: Vec<String>,
    /// Host paths covered by an empty tmpfs inside the sandbox, only when
    /// the path exists on the host (so masking a missing dir under a
    /// read-only bind can never fail).
    pub mask_tmpfs: Vec<String>,
    /// Host files replaced by a bind of `/dev/null` inside the sandbox,
    /// only when the path is a regular file on the host.
    pub mask_devnull: Vec<String>,
    /// The complete environment of the sandboxed program (`--clearenv` is
    /// always used, so nothing else leaks in).
    pub env: BTreeMap<String, String>,
    /// Extra raw `bwrap` flags appended after all standard flags.
    pub extra_args: Vec<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into());
        env.insert("HOME".into(), "/tmp".into());
        env.insert("LANG".into(), "C.UTF-8".into());
        env.insert("CARGO_HOME".into(), "/tmp/.cargo".into());
        Self {
            bwrap_path: "bwrap".into(),
            ro_bind: vec!["/usr".into(), "/etc".into()],
            ro_bind_try: vec!["/nix".into(), "/opt".into()],
            symlink_or_ro_bind: vec![
                "/bin".into(),
                "/sbin".into(),
                "/lib".into(),
                "/lib64".into(),
                "/lib32".into(),
            ],
            mask_tmpfs: vec!["/etc/ssh".into()],
            mask_devnull: vec!["/etc/shadow".into(), "/etc/gshadow".into()],
            env,
            extra_args: Vec::new(),
        }
    }
}

impl<'de> Deserialize<'de> for SandboxConfig {
    /// A `SandboxConfig` deserializes from the same partial TOML as a config
    /// file, with missing keys filled in from the built-in defaults (an empty
    /// document yields pure defaults).
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let overrides = Option::<SandboxOverrides>::deserialize(deserializer)?;
        let mut config = SandboxConfig::default();
        if let Some(overrides) = overrides {
            overrides.apply(&mut config);
        }
        Ok(config)
    }
}

/// Terminal UI settings (the `[tui]` table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuiConfig {
    /// Capture mouse events in the TUI (scroll wheel scrolls the history).
    #[serde(default = "default_mouse")]
    pub mouse: bool,
}

fn default_mouse() -> bool {
    true
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self { mouse: true }
    }
}

// ---------------------------------------------------------------------------
// Session resolution
// ---------------------------------------------------------------------------

/// Resolve the session settings for a conversation from the layered
/// configuration.
///
/// **Selection**, highest first:
///
/// 1. the `.chat.md` frontmatter (`fm_provider`, `fm_profile`, `fm_model`,
///    `fm_endpoint`) for the provider, profile, model, and endpoint,
/// 2. `default_provider` / `default_profile` (as merged from the system,
///    user, and project config layers),
/// 3. built-in defaults (`http://localhost:9000/v1/chat/completions`,
///    `local-model`).
///
/// The active mode is `mode` (the conversation's current mode — the last
/// `mode: <name>` header tag in the file for the CLI, or the in-memory
/// selection in the TUI) when it is defined under the active profile,
/// falling back to the profile's `default_mode`; a requested mode that the
/// active profile does not define, or a mode with no active profile, is an
/// error. The API key is read from the environment variable named by the
/// active provider's `api_key_env` (keys never live in config files); it is
/// `None` when no provider is active, the provider names no variable, or
/// the variable is unset or empty. `env` is that environment lookup
/// (injected so tests stay hermetic).
///
/// **Inheritance**, highest first (see [`Session`]): `system_prompt` —
/// profile → provider → top level; `compaction_prompt` — mode → profile →
/// provider → top level; `mode_switch_prompt` — mode only; the tool
/// allow-list — mode → profile → provider.
pub fn resolve_session(
    config: &AppConfig,
    fm_provider: Option<&str>,
    fm_profile: Option<&str>,
    fm_model: Option<&str>,
    fm_endpoint: Option<&str>,
    mode: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Session> {
    // Provider selection: frontmatter > default_provider. (A
    // `default_provider` naming a missing provider is already rejected by
    // `AppConfig::validate` at load time.)
    let provider_name = fm_provider
        .map(str::to_string)
        .or_else(|| config.default_provider.clone());
    let provider = provider_name
        .as_deref()
        .and_then(|name| config.providers.get(name));
    if provider_name.is_some() && provider.is_none() {
        let name = provider_name.as_ref().unwrap();
        anyhow::bail!(
            "provider '{name}' does not match any [providers.{name}] entry \
             (set by the frontmatter's `provider:` or by `default_provider`)"
        );
    }

    // Profile selection: frontmatter > default_profile.
    let profile_name = fm_profile
        .map(str::to_string)
        .or_else(|| config.default_profile.clone());
    let profile = profile_name
        .as_deref()
        .and_then(|name| config.profiles.get(name));
    if profile_name.is_some() && profile.is_none() {
        let name = profile_name.as_ref().unwrap();
        anyhow::bail!(
            "profile '{name}' does not match any [profiles.{name}] entry \
             (set by the frontmatter's `profile:` or by `default_profile`)"
        );
    }

    // Mode selection: the requested mode must be defined under the active
    // profile; without a request, the profile's default mode applies.
    let profile_name_ref = profile_name.as_deref().unwrap_or("");
    let mode_name = match (mode, profile) {
        (Some(m), Some(p)) if p.modes.contains_key(m) => Some(m.to_string()),
        (Some(m), Some(p)) => {
            let defined: Vec<&str> = p.modes.keys().map(String::as_str).collect();
            anyhow::bail!(
                "mode '{m}' is not defined under [profiles.{profile_name_ref}.modes] \
                 (defined modes: {})",
                defined.join(", ")
            );
        }
        (Some(m), None) => {
            anyhow::bail!(
                "mode '{m}' requires an active profile (no `default_profile` is set and \
                 the frontmatter names no `profile:`); modes are defined under \
                 [profiles.<name>.modes]"
            );
        }
        (None, Some(p)) => p.default_mode.clone(),
        (None, None) => None,
    };
    let mode_config = mode_name
        .as_deref()
        .and_then(|m| profile.and_then(|p| p.modes.get(m)));

    Ok(Session {
        provider: provider_name,
        profile: profile_name,
        mode: mode_name,
        endpoint: fm_endpoint
            .map(str::to_string)
            .or_else(|| provider.and_then(|p| p.endpoint.clone()))
            .unwrap_or_else(|| crate::llm::DEFAULT_ENDPOINT.to_string()),
        model: fm_model
            .map(str::to_string)
            .or_else(|| provider.and_then(|p| p.model.clone()))
            .unwrap_or_else(|| DEFAULT_MODEL.to_string()),
        api_key: provider
            .and_then(|p| p.api_key_env.as_deref())
            .and_then(env)
            .filter(|s| !s.is_empty()),
        max_output_tokens: provider.and_then(|p| p.max_output_tokens),
        max_tool_output_bytes: provider.and_then(|p| p.max_tool_output_bytes),
        reasoning_history: provider
            .and_then(|p| p.reasoning_history)
            .unwrap_or_default(),
        scope: provider.and_then(|p| p.scope.clone()),
        context_limit: provider.and_then(|p| p.context_limit),
        auto_compact_percent: provider.and_then(|p| p.auto_compact_percent),
        compact_activate_percent: provider.and_then(|p| p.compact_activate_percent),
        system_prompt: profile
            .and_then(|p| p.system_prompt.clone())
            .or_else(|| provider.and_then(|p| p.system_prompt.clone()))
            .or_else(|| config.system_prompt.clone()),
        compaction_prompt: mode_config
            .and_then(|m| m.compaction_prompt.clone())
            .or_else(|| profile.and_then(|p| p.compaction_prompt.clone()))
            .or_else(|| provider.and_then(|p| p.compaction_prompt.clone()))
            .or_else(|| config.compaction_prompt.clone()),
        mode_switch_prompt: mode_config.and_then(|m| m.mode_switch_prompt.clone()),
        allowed_tools: mode_config
            .and_then(|m| m.tools.clone())
            .or_else(|| profile.and_then(|p| p.tools.clone()))
            .or_else(|| provider.and_then(|p| p.tools.clone())),
        sandbox: config.sandbox.clone(),
    })
}

// ---------------------------------------------------------------------------
// Wire format (one config file, every field optional)
// ---------------------------------------------------------------------------

/// The wire format of a single `config.toml`: every field optional so a
/// partial file only overrides the keys it names. Mirrors [`AppConfig`].
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FileOverrides {
    default_provider: Option<String>,
    providers: HashMap<String, ProviderOverrides>,
    default_profile: Option<String>,
    profiles: HashMap<String, ProfileOverrides>,
    system_prompt: Option<String>,
    compaction_prompt: Option<String>,
    sandbox: SandboxOverrides,
    tui: TuiOverrides,
}

impl FileOverrides {
    fn apply(self, config: &mut AppConfig) {
        if let Some(name) = self.default_provider {
            config.default_provider = Some(name);
        }
        for (name, overrides) in self.providers {
            let entry = config.providers.entry(name).or_default();
            overrides.apply(entry);
        }
        if let Some(name) = self.default_profile {
            config.default_profile = Some(name);
        }
        for (name, overrides) in self.profiles {
            let entry = config.profiles.entry(name).or_default();
            overrides.apply(entry);
        }
        if let Some(v) = self.system_prompt {
            config.system_prompt = Some(v);
        }
        if let Some(v) = self.compaction_prompt {
            config.compaction_prompt = Some(v);
        }
        self.sandbox.apply(&mut config.sandbox);
        self.tui.apply(&mut config.tui);
    }
}

/// Wire format of one `[providers.<name>]` table.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProviderOverrides {
    endpoint: Option<String>,
    model: Option<String>,
    api_key_env: Option<String>,
    max_output_tokens: Option<u32>,
    max_tool_output_bytes: Option<usize>,
    reasoning_history: Option<ReasoningHistory>,
    scope: Option<String>,
    tools: Option<Vec<String>>,
    context_limit: Option<u64>,
    auto_compact_percent: Option<u8>,
    compact_activate_percent: Option<u8>,
    system_prompt: Option<String>,
    compaction_prompt: Option<String>,
}

impl ProviderOverrides {
    fn apply(self, provider: &mut ProviderConfig) {
        if let Some(v) = self.endpoint {
            provider.endpoint = Some(v);
        }
        if let Some(v) = self.model {
            provider.model = Some(v);
        }
        if let Some(v) = self.api_key_env {
            provider.api_key_env = Some(v);
        }
        if let Some(v) = self.max_output_tokens {
            provider.max_output_tokens = Some(v);
        }
        if let Some(v) = self.max_tool_output_bytes {
            provider.max_tool_output_bytes = Some(v);
        }
        if let Some(v) = self.reasoning_history {
            provider.reasoning_history = Some(v);
        }
        if let Some(v) = self.scope {
            provider.scope = Some(v);
        }
        if let Some(v) = self.tools {
            provider.tools = Some(v);
        }
        if let Some(v) = self.context_limit {
            provider.context_limit = Some(v);
        }
        if let Some(v) = self.auto_compact_percent {
            provider.auto_compact_percent = Some(v);
        }
        if let Some(v) = self.compact_activate_percent {
            provider.compact_activate_percent = Some(v);
        }
        if let Some(v) = self.system_prompt {
            provider.system_prompt = Some(v);
        }
        if let Some(v) = self.compaction_prompt {
            provider.compaction_prompt = Some(v);
        }
    }
}

/// Wire format of one `[profiles.<name>]` table.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProfileOverrides {
    system_prompt: Option<String>,
    default_mode: Option<String>,
    tools: Option<Vec<String>>,
    compaction_prompt: Option<String>,
    modes: HashMap<String, ModeOverrides>,
}

impl ProfileOverrides {
    fn apply(self, profile: &mut ProfileConfig) {
        if let Some(v) = self.system_prompt {
            profile.system_prompt = Some(v);
        }
        if let Some(v) = self.default_mode {
            profile.default_mode = Some(v);
        }
        if let Some(v) = self.tools {
            profile.tools = Some(v);
        }
        if let Some(v) = self.compaction_prompt {
            profile.compaction_prompt = Some(v);
        }
        for (name, overrides) in self.modes {
            let entry = profile.modes.entry(name).or_default();
            overrides.apply(entry);
        }
    }
}

/// Wire format of one `[profiles.<p>.modes.<m>]` table. `system_prompt` is
/// parsed (into the sentinel field of [`ModeConfig`]) only so validation
/// can reject it with a precise error.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ModeOverrides {
    mode_switch_prompt: Option<String>,
    tools: Option<Vec<String>>,
    compaction_prompt: Option<String>,
    system_prompt: Option<String>,
}

impl ModeOverrides {
    fn apply(self, mode: &mut ModeConfig) {
        if let Some(v) = self.mode_switch_prompt {
            mode.mode_switch_prompt = Some(v);
        }
        if let Some(v) = self.tools {
            mode.tools = Some(v);
        }
        if let Some(v) = self.compaction_prompt {
            mode.compaction_prompt = Some(v);
        }
        if let Some(v) = self.system_prompt {
            mode.system_prompt = Some(v);
        }
    }
}

/// Wire format of the `[sandbox]` table.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SandboxOverrides {
    bwrap_path: Option<String>,
    ro_bind: Option<Vec<String>>,
    ro_bind_try: Option<Vec<String>>,
    symlink_or_ro_bind: Option<Vec<String>>,
    mask_tmpfs: Option<Vec<String>>,
    mask_devnull: Option<Vec<String>>,
    env: Option<BTreeMap<String, String>>,
    extra_args: Option<Vec<String>>,
}

impl SandboxOverrides {
    fn apply(self, config: &mut SandboxConfig) {
        if let Some(v) = self.bwrap_path {
            config.bwrap_path = v;
        }
        if let Some(v) = self.ro_bind {
            config.ro_bind = v;
        }
        if let Some(v) = self.ro_bind_try {
            config.ro_bind_try = v;
        }
        if let Some(v) = self.symlink_or_ro_bind {
            config.symlink_or_ro_bind = v;
        }
        if let Some(v) = self.mask_tmpfs {
            config.mask_tmpfs = v;
        }
        if let Some(v) = self.mask_devnull {
            config.mask_devnull = v;
        }
        if let Some(v) = self.env {
            config.env = v;
        }
        if let Some(v) = self.extra_args {
            config.extra_args = v;
        }
    }
}

/// Wire format of the `[tui]` table.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct TuiOverrides {
    mouse: Option<bool>,
}

impl TuiOverrides {
    fn apply(self, config: &mut TuiConfig) {
        if let Some(v) = self.mouse {
            config.mouse = v;
        }
    }
}

#[cfg(test)]
mod tests;
