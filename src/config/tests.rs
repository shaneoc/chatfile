use super::*;
use std::ffi::OsStr;
use tempfile::TempDir;

fn opt(s: &str) -> Option<&OsStr> {
    Some(s.as_ref())
}

// ---------------------------------------------------------------------------
// Layered path resolution (system XDG < user XDG < project tier)
// ---------------------------------------------------------------------------

/// A fresh temp dir to use as the project-tier start so no `.chatfile`
/// config exists in its ancestry (the walk is bounded at the filesystem
/// root, which carries none on the test host).
fn plain_start_dir() -> TempDir {
    TempDir::new().unwrap()
}

#[test]
fn config_paths_custom_xdg_config_home_and_dirs() {
    let start = plain_start_dir();
    let paths = config_paths_from(
        start.path(),
        opt("/home/u/.cfg"),
        opt("/etc/xdg:/usr/share/xdg"),
        opt("/home/u"),
    );
    // System dirs in reverse (spec's first entry = highest priority), then
    // the user config; no project tier (no `.chatfile/config.toml` above
    // `start`).
    assert_eq!(
        paths,
        vec![
            PathBuf::from("/usr/share/xdg/chatfile/config.toml"),
            PathBuf::from("/etc/xdg/chatfile/config.toml"),
            PathBuf::from("/home/u/.cfg/chatfile/config.toml"),
        ]
    );
}

#[test]
fn config_paths_xdg_config_dirs_priority_order() {
    let start = plain_start_dir();
    let paths = config_paths_from(start.path(), opt("/u"), opt("a:b:c"), opt("/h"));
    // Lowest first: c, b, a; the user layer is highest.
    assert_eq!(
        paths,
        vec![
            PathBuf::from("c/chatfile/config.toml"),
            PathBuf::from("b/chatfile/config.toml"),
            PathBuf::from("a/chatfile/config.toml"),
            PathBuf::from("/u/chatfile/config.toml"),
        ]
    );
}

#[test]
fn config_paths_fallbacks() {
    let start = plain_start_dir();
    // Unset XDG_CONFIG_HOME falls back to $HOME/.config; unset
    // XDG_CONFIG_DIRS falls back to /etc/xdg.
    let paths = config_paths_from(start.path(), None, None, opt("/home/u"));
    assert_eq!(
        paths,
        vec![
            PathBuf::from("/etc/xdg/chatfile/config.toml"),
            PathBuf::from("/home/u/.config/chatfile/config.toml"),
        ]
    );

    // Empty variables behave like unset.
    let paths = config_paths_from(start.path(), opt(""), opt(""), opt("/home/u"));
    assert_eq!(
        paths,
        vec![
            PathBuf::from("/etc/xdg/chatfile/config.toml"),
            PathBuf::from("/home/u/.config/chatfile/config.toml"),
        ]
    );

    // No HOME and no XDG_CONFIG_HOME: no user layer at all.
    let paths = config_paths_from(start.path(), None, None, None);
    assert_eq!(paths, vec![PathBuf::from("/etc/xdg/chatfile/config.toml")]);
}

// ---------------------------------------------------------------------------
// Project-tier discovery (`.chatfile/config.toml` ancestor walk)
// ---------------------------------------------------------------------------

/// Write `toml` to `dir/.chatfile/config.toml`.
fn write_project_config(dir: &Path, toml: &str) {
    let proj = dir.join(PROJECT_DIR);
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join(CONFIG_FILE), toml).unwrap();
}

#[test]
fn find_project_config_returns_nearest_ancestor() {
    let root = TempDir::new().unwrap();
    let root_cfg = root.path().join(PROJECT_DIR).join(CONFIG_FILE);
    std::fs::create_dir_all(root.path().join(PROJECT_DIR)).unwrap();
    std::fs::write(&root_cfg, "# root project config\n").unwrap();
    let sub = root.path().join("sub");
    write_project_config(&sub, "# sub project config\n");
    let deep = sub.join("deep");
    std::fs::create_dir_all(&deep).unwrap();

    // The nearest ancestor wins, no matter how deep the start dir is.
    assert_eq!(
        find_project_config(&deep).as_deref(),
        Some(sub.join(PROJECT_DIR).join(CONFIG_FILE).as_path())
    );
    // The walk is inclusive of the start dir itself.
    assert_eq!(
        find_project_config(&sub).as_deref(),
        Some(sub.join(PROJECT_DIR).join(CONFIG_FILE).as_path())
    );
    assert_eq!(
        find_project_config(root.path()).as_deref(),
        Some(root_cfg.as_path())
    );
}

#[test]
fn find_project_config_none_without_config_file() {
    let root = TempDir::new().unwrap();
    // A bare `.chatfile` directory (or a marker file) is not a project
    // config: the walk must keep going.
    std::fs::create_dir_all(root.path().join(PROJECT_DIR)).unwrap();
    assert_eq!(find_project_config(root.path()), None);

    let sub = root.path().join("sub");
    write_project_config(&sub, "default_profile = \"p\"\n");
    // Start below a `.chatfile` dir that carries no config.toml: the
    // nearest *config* further up is found.
    assert_eq!(
        find_project_config(&sub).as_deref(),
        Some(sub.join(PROJECT_DIR).join(CONFIG_FILE).as_path())
    );
}

#[test]
fn config_paths_project_tier_is_highest_and_nearest() {
    let root = TempDir::new().unwrap();
    write_project_config(root.path(), "default_profile = \"root\"\n");
    let sub = root.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    write_project_config(&sub, "default_profile = \"sub\"\n");

    // From a dir under `sub`, the nearest (highest-priority) project tier
    // is `sub/.chatfile/config.toml`, listed after the system and user
    // layers.
    let deep = sub.join("deep");
    std::fs::create_dir_all(&deep).unwrap();
    let paths = config_paths_from(deep.as_path(), opt("/u"), opt("s1:s2"), opt("/h"));
    assert_eq!(
        paths,
        vec![
            PathBuf::from("s2/chatfile/config.toml"),
            PathBuf::from("s1/chatfile/config.toml"),
            PathBuf::from("/u/chatfile/config.toml"),
            sub.join(PROJECT_DIR).join(CONFIG_FILE),
        ]
    );
}

// ---------------------------------------------------------------------------
// Four-tier precedence: system XDG < user XDG < project < frontmatter
// ---------------------------------------------------------------------------

/// A four-tier fixture: two system dirs (XDG_CONFIG_DIRS), one user dir,
/// one project root (`.chatfile/config.toml`) with a conversation file.
fn four_tier_fixture() -> (
    TempDir,
    PathBuf, // system dir 1 (higher priority within the system tier)
    PathBuf, // system dir 2
    PathBuf, // user dir
    PathBuf, // project root
    PathBuf, // conversation file (under the project root)
) {
    let base = TempDir::new().unwrap();
    let sys1 = base.path().join("sys1");
    let sys2 = base.path().join("sys2");
    let user = base.path().join("user");
    let proj = base.path().join("proj");
    for d in [&sys1, &sys2, &user, &proj] {
        std::fs::create_dir_all(d.join(CONFIG_DIR)).unwrap();
    }
    let file = proj.join("notes").join("convo.chat.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    (base, sys1, sys2, user, proj, file)
}

/// `Option<&OsStr>` from a `Path`.
fn opt_path(p: &Path) -> Option<&OsStr> {
    Some(p.as_os_str())
}

#[test]
fn four_tier_config_paths_order() {
    let (base, sys1, sys2, user, proj, file) = four_tier_fixture();
    write_project_config(&proj, "default_profile = \"proj\"\n");

    // XDG_CONFIG_DIRS is colon-separated; the first entry has the highest
    // system-tier priority.
    let xdg_dirs = format!("{}:{}", sys1.display(), sys2.display());
    let paths = config_paths_from(
        file.parent().unwrap(),
        opt_path(&user),
        opt(&xdg_dirs),
        opt_path(base.path()),
    );
    // Lowest priority first: system dir 2, system dir 1, user, project.
    assert_eq!(
        paths,
        vec![
            sys2.join(CONFIG_DIR).join(CONFIG_FILE),
            sys1.join(CONFIG_DIR).join(CONFIG_FILE),
            user.join(CONFIG_DIR).join(CONFIG_FILE),
            proj.join(PROJECT_DIR).join(CONFIG_FILE),
        ]
    );
}

// ---------------------------------------------------------------------------
// TOML parsing
// ---------------------------------------------------------------------------

#[test]
fn load_empty_and_missing_files_yield_defaults() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("nope.toml");
    assert_eq!(
        AppConfig::load_from(&[missing.to_path_buf()]).unwrap(),
        AppConfig::default()
    );

    let empty = dir.path().join("empty.toml");
    std::fs::write(&empty, "").unwrap();
    assert_eq!(
        AppConfig::load_from(&[empty.to_path_buf()]).unwrap(),
        AppConfig::default()
    );
}

#[test]
fn load_full_toml_sets_every_table() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        r#"
default_profile = "local"

[profiles.local]
endpoint = "http://localhost:9000/v1/chat/completions"
model = "qwen"
api_key_env = "MY_KEY"
max_output_tokens = 512
max_tool_output_bytes = 4096
scope = "vault"
tools = ["read_file", "bash"]

[profiles.cloud]
endpoint = "https://api.example.com/v1/chat/completions"
model = "gpt-x"

[sandbox]
bwrap_path = "/usr/local/bin/bwrap"
ro_bind = ["/opt/only"]
env = { PATH = "/bin", HOME = "/tmp" }

[tui]
mouse = false

[prompts]
compact = """
Summarize in three bullets.
Keep it short.
"""
"#,
    )
    .unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.default_profile.as_deref(), Some("local"));
    assert_eq!(config.profiles.len(), 2);

    let local = &config.profiles["local"];
    assert_eq!(
        local.endpoint.as_deref(),
        Some("http://localhost:9000/v1/chat/completions")
    );
    assert_eq!(local.model.as_deref(), Some("qwen"));
    assert_eq!(local.api_key_env.as_deref(), Some("MY_KEY"));
    assert_eq!(local.max_output_tokens, Some(512));
    assert_eq!(local.max_tool_output_bytes, Some(4096));
    assert_eq!(local.scope.as_deref(), Some("vault"));
    assert_eq!(
        local.tools.as_deref(),
        Some(&["read_file".to_string(), "bash".to_string()][..])
    );

    let cloud = &config.profiles["cloud"];
    assert_eq!(
        cloud.endpoint.as_deref(),
        Some("https://api.example.com/v1/chat/completions")
    );
    assert_eq!(cloud.model.as_deref(), Some("gpt-x"));
    assert_eq!(cloud.api_key_env, None);
    assert_eq!(cloud.max_output_tokens, None);
    assert_eq!(cloud.max_tool_output_bytes, None);
    assert_eq!(cloud.scope, None);
    assert_eq!(cloud.tools, None);

    assert_eq!(config.sandbox.bwrap_path, "/usr/local/bin/bwrap");
    assert_eq!(config.sandbox.ro_bind, vec!["/opt/only".to_string()]);
    // Unnamed sandbox keys keep their defaults.
    let defaults = SandboxConfig::default();
    assert_eq!(
        config.sandbox.symlink_or_ro_bind,
        defaults.symlink_or_ro_bind
    );
    assert_eq!(config.sandbox.mask_devnull, defaults.mask_devnull);
    assert_eq!(
        config.sandbox.env.get("PATH").map(String::as_str),
        Some("/bin")
    );

    assert!(!config.tui.mouse);

    assert_eq!(
        config.prompts.compact.as_deref(),
        Some("Summarize in three bullets.\nKeep it short.\n")
    );

    // The default profile resolves.
    assert_eq!(
        config.active_profile().unwrap().model.as_deref(),
        Some("qwen")
    );
}

#[test]
fn load_partial_toml_overrides_only_named_keys() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[tui]\nmouse = false\n").unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert!(!config.tui.mouse);
    // Everything else is untouched.
    let defaults = AppConfig::default();
    assert_eq!(config.sandbox, defaults.sandbox);
    assert!(config.profiles.is_empty());
    assert_eq!(config.default_profile, None);
    assert_eq!(config.prompts, PromptsConfig::default());
}

#[test]
fn load_merges_layers_lowest_first() {
    let dir = TempDir::new().unwrap();
    let first = dir.path().join("first.toml");
    std::fs::write(
        &first,
        r#"
[profiles.p]
endpoint = "http://first"
model = "m1"

[sandbox]
bwrap_path = "first-bwrap"
ro_bind = ["/first"]

[tui]
mouse = false
"#,
    )
    .unwrap();
    let second = dir.path().join("second.toml");
    std::fs::write(
        &second,
        r#"
[profiles.p]
model = "m2"

[sandbox]
bwrap_path = "second-bwrap"
"#,
    )
    .unwrap();

    let config = AppConfig::load_from(&[first.to_path_buf(), second.to_path_buf()]).unwrap();
    // Key by key: the later file wins where it names a key.
    assert_eq!(config.sandbox.bwrap_path, "second-bwrap");
    assert_eq!(config.sandbox.ro_bind, vec!["/first".to_string()]);
    let p = &config.profiles["p"];
    assert_eq!(p.endpoint.as_deref(), Some("http://first"));
    assert_eq!(p.model.as_deref(), Some("m2"));
    // A key only the earlier file names survives.
    assert!(!config.tui.mouse);

    // Reversed order flips the winner: `first` (with `mouse = false`) is now
    // the highest-priority layer.
    let config = AppConfig::load_from(&[second.to_path_buf(), first.to_path_buf()]).unwrap();
    assert_eq!(config.sandbox.bwrap_path, "first-bwrap");
    assert_eq!(config.sandbox.ro_bind, vec!["/first".to_string()]);
    let p = &config.profiles["p"];
    assert_eq!(p.endpoint.as_deref(), Some("http://first"));
    assert_eq!(p.model.as_deref(), Some("m1"));
    assert!(!config.tui.mouse);
}

#[test]
fn load_malformed_toml_is_an_error() {
    let dir = TempDir::new().unwrap();
    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "bwrap_path = [unclosed\n").unwrap();

    let err = AppConfig::load_from(&[bad.to_path_buf()]).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("invalid TOML"), "unexpected error: {msg}");
    assert!(msg.contains("bad.toml"), "unexpected error: {msg}");
}

#[test]
fn load_unknown_fields_are_rejected() {
    let dir = TempDir::new().unwrap();

    let bad_top = dir.path().join("top.toml");
    std::fs::write(&bad_top, "bogus_key = 1\n").unwrap();
    assert!(AppConfig::load_from(&[bad_top.to_path_buf()]).is_err());

    let bad_table = dir.path().join("table.toml");
    std::fs::write(&bad_table, "[sandbox]\nrobinds = [\"/x\"]\n").unwrap();
    assert!(AppConfig::load_from(&[bad_table.to_path_buf()]).is_err());

    let bad_profile = dir.path().join("profile.toml");
    std::fs::write(&bad_profile, "[profiles.p]\nendpoints = \"x\"\n").unwrap();
    assert!(AppConfig::load_from(&[bad_profile.to_path_buf()]).is_err());
}

#[test]
fn load_default_profile_must_name_a_profile() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "default_profile = \"nope\"\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(
        err.to_string().contains("default_profile"),
        "unexpected error: {err}"
    );
}

#[test]
fn load_invalid_scope_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[profiles.p]\nscope = \"everywhere\"\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(err.to_string().contains("scope"), "unexpected error: {err}");
}

#[test]
fn load_zero_max_output_tokens_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[profiles.p]\nmax_output_tokens = 0\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(
        err.to_string().contains("max_output_tokens"),
        "unexpected error: {err}"
    );
}

#[test]
fn load_max_tool_output_bytes_parses_and_defaults() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[profiles.p]\nmax_tool_output_bytes = 4096\n").unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.profiles["p"].max_tool_output_bytes, Some(4096));
    // Unnamed keys keep the unset value.
    assert_eq!(config.profiles["p"].max_output_tokens, None);
}

#[test]
fn load_zero_max_tool_output_bytes_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[profiles.p]\nmax_tool_output_bytes = 0\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(
        err.to_string().contains("max_tool_output_bytes"),
        "unexpected error: {err}"
    );
}

#[test]
fn load_context_limit_and_auto_compact_percent_parse() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[profiles.a]\ncontext_limit = 262144\nauto_compact_percent = 75\n\
         [profiles.b]\ncontext_limit = 32768\n",
    )
    .unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.profiles["a"].context_limit, Some(262144));
    assert_eq!(config.profiles["a"].auto_compact_percent, Some(75));
    // Unnamed keys keep the unset value (the default of 80 applies at use
    // time, not in the config).
    assert_eq!(config.profiles["b"].context_limit, Some(32768));
    assert_eq!(config.profiles["b"].auto_compact_percent, None);
}

#[test]
fn load_zero_context_limit_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[profiles.p]\ncontext_limit = 0\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(
        err.to_string().contains("context_limit"),
        "unexpected error: {err}"
    );
}

#[test]
fn load_out_of_range_auto_compact_percent_is_rejected() {
    for v in [0, 101] {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, format!("[profiles.p]\nauto_compact_percent = {v}\n")).unwrap();

        let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
        assert!(
            err.to_string().contains("auto_compact_percent"),
            "unexpected error for {v}: {err}"
        );
    }
    // The boundaries are accepted — but 100 would no longer be: stage 2
    // must fire strictly after stage 1, and an unset
    // `compact_activate_percent` resolves to the default of 92.
    for v in [1, 91] {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, format!("[profiles.p]\nauto_compact_percent = {v}\n")).unwrap();
        assert_eq!(
            AppConfig::load_from(&[file.to_path_buf()])
                .unwrap()
                .profiles["p"]
                .auto_compact_percent,
            Some(v)
        );
    }
}

#[test]
fn load_compact_activate_percent_parses_and_validates() {
    // Parses; an unset key stays `None` (the default of 92 applies at use
    // time, not in the config).
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[profiles.a]\ncontext_limit = 262144\nauto_compact_percent = 75\n\
         compact_activate_percent = 90\n\
         [profiles.b]\ncontext_limit = 32768\n",
    )
    .unwrap();
    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.profiles["a"].compact_activate_percent, Some(90));
    assert_eq!(config.profiles["b"].compact_activate_percent, None);

    // Out of range is rejected.
    for v in [0, 101] {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(
            &file,
            format!("[profiles.p]\ncompact_activate_percent = {v}\n"),
        )
        .unwrap();
        let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
        assert!(
            err.to_string().contains("compact_activate_percent"),
            "unexpected error for {v}: {err}"
        );
    }

    // Stage 2 must fire strictly after stage 1, resolved defaults
    // included: auto 91 passes against the default activate of 92, but
    // auto 92 (or any activate at/below the default auto of 80) does not.
    let load = |toml: &str| -> Result<AppConfig, anyhow::Error> {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, format!("[profiles.p]\n{toml}")).unwrap();
        AppConfig::load_from(&[file.to_path_buf()])
    };
    assert!(load("auto_compact_percent = 91\n").is_ok());
    assert!(load("compact_activate_percent = 81\n").is_ok());
    for toml in [
        "auto_compact_percent = 92\n",
        "auto_compact_percent = 95\n",
        "compact_activate_percent = 80\n",
        "auto_compact_percent = 90\ncompact_activate_percent = 90\n",
    ] {
        let err = load(toml).unwrap_err();
        assert!(
            err.to_string().contains("compact_activate_percent"),
            "expected a validation error for {toml:?}, got: {err}"
        );
    }
}

#[test]
fn load_reasoning_history_parses_all_values() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[profiles.a]\nreasoning_history = \"active_turn\"\n\
         [profiles.b]\nreasoning_history = \"all\"\n\
         [profiles.c]\nreasoning_history = \"none\"\n",
    )
    .unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(
        config.profiles["a"].reasoning_history,
        Some(ReasoningHistory::ActiveTurn)
    );
    assert_eq!(
        config.profiles["b"].reasoning_history,
        Some(ReasoningHistory::All)
    );
    assert_eq!(
        config.profiles["c"].reasoning_history,
        Some(ReasoningHistory::None)
    );
}

#[test]
fn load_invalid_reasoning_history_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[profiles.p]\nreasoning_history = \"sometimes\"\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    let chain = err
        .chain()
        .map(|e| e.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        chain.contains("reasoning_history"),
        "unexpected error: {chain}"
    );
}

#[test]
fn active_profile_none_when_unset() {
    let config = AppConfig::default();
    assert_eq!(config.active_profile(), None);
}

// ---------------------------------------------------------------------------
// LLM resolution precedence
// ---------------------------------------------------------------------------

fn profiled_config() -> AppConfig {
    let mut profiles = HashMap::new();
    profiles.insert(
        "p".into(),
        ProfileConfig {
            endpoint: Some("http://profile".into()),
            model: Some("profile-model".into()),
            api_key_env: Some("PROFILE_KEY".into()),
            max_output_tokens: Some(4096),
            max_tool_output_bytes: None,
            reasoning_history: None,
            scope: None,
            tools: None,
            context_limit: None,
            auto_compact_percent: None,
            compact_activate_percent: None,
        },
    );
    AppConfig {
        default_profile: Some("p".into()),
        profiles,
        ..Default::default()
    }
}

/// A fixed environment for the resolution tests (only `api_key_env` values
/// are consulted; no config comes from the environment anymore).
fn env_map<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_string())
    }
}

#[test]
fn four_tier_load_merges_system_user_project() {
    let (base, sys1, sys2, user, proj, file) = four_tier_fixture();
    // System dir 2 (lowest priority): the base endpoint.
    std::fs::write(
        sys2.join(CONFIG_DIR).join(CONFIG_FILE),
        "[profiles.p]\nendpoint = \"http://sys2\"\nmodel = \"sys2-model\"\n",
    )
    .unwrap();
    // System dir 1: overrides only the model.
    std::fs::write(
        sys1.join(CONFIG_DIR).join(CONFIG_FILE),
        "[profiles.p]\nmodel = \"sys1-model\"\n",
    )
    .unwrap();
    // User layer: activates the profile, overrides the endpoint.
    std::fs::write(
        user.join(CONFIG_DIR).join(CONFIG_FILE),
        "default_profile = \"p\"\n[profiles.p]\nendpoint = \"http://user\"\n",
    )
    .unwrap();
    // Project layer (nearest ancestor of the file): overrides the model.
    write_project_config(&proj, "[profiles.p]\nmodel = \"proj-model\"\n");

    let xdg_dirs = format!("{}:{}", sys1.display(), sys2.display());
    let paths = config_paths_from(
        file.parent().unwrap(),
        opt_path(&user),
        opt(&xdg_dirs),
        opt_path(base.path()),
    );
    let config = AppConfig::load_from(&paths).unwrap();
    // Key by key, later layers win where they name a key:
    // - endpoint: project (unset) < user (set) — user wins over sys2.
    // - model: project wins over both system layers.
    let p = &config.profiles["p"];
    assert_eq!(p.endpoint.as_deref(), Some("http://user"));
    assert_eq!(p.model.as_deref(), Some("proj-model"));
    assert_eq!(config.default_profile.as_deref(), Some("p"));

    // Without the project layer (start dir outside `proj`), the user's
    // profile fields stand unmerged-with-project: endpoint stays, model
    // falls back to system dir 1.
    let paths = config_paths_from(
        base.path(),
        opt_path(&user),
        opt(&xdg_dirs),
        opt_path(base.path()),
    );
    let config = AppConfig::load_from(&paths).unwrap();
    let p = &config.profiles["p"];
    assert_eq!(p.endpoint.as_deref(), Some("http://user"));
    assert_eq!(p.model.as_deref(), Some("sys1-model"));
}

#[test]
fn load_for_file_walks_from_the_file_directory() {
    let base = TempDir::new().unwrap();
    let proj = base.path().join("proj");
    write_project_config(&proj, "[profiles.p]\nmodel = \"proj-model\"\n");
    let other = base.path().join("other");
    write_project_config(&other, "[profiles.p]\nmodel = \"other-model\"\n");

    let file = proj.join("deep").join("convo.chat.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // A file under `proj` picks up `proj`'s project tier even though
    // `other`'s config is closer to the filesystem root.
    let config = AppConfig::load_for_file(&file).unwrap();
    assert_eq!(config.profiles["p"].model.as_deref(), Some("proj-model"));

    // A file under `other` picks up `other`'s project tier instead.
    let file2 = other.join("convo.chat.md");
    let config = AppConfig::load_for_file(&file2).unwrap();
    assert_eq!(config.profiles["p"].model.as_deref(), Some("other-model"));
}

#[test]
fn resolve_llm_frontmatter_wins_over_merged_profile() {
    // Tier 4 (frontmatter) overrides tiers 1–3 (the merged profile).
    let config = profiled_config();
    let env = env_map(&[("PROFILE_KEY", "k-profile")]);
    let (endpoint, model, api_key) =
        resolve_llm(&config, Some("http://fm"), Some("fm-model"), &env);
    assert_eq!(endpoint, "http://fm");
    assert_eq!(model, "fm-model");
    // The key still comes from the profile's api_key_env variable.
    assert_eq!(api_key.as_deref(), Some("k-profile"));
}

#[test]
fn resolve_llm_partial_frontmatter_keeps_profile_fields() {
    // Only the endpoint in frontmatter: the model still resolves from the
    // active profile.
    let config = profiled_config();
    let env = env_map(&[("PROFILE_KEY", "k-profile")]);
    let (endpoint, model, api_key) = resolve_llm(&config, Some("http://fm"), None, &env);
    assert_eq!(endpoint, "http://fm");
    assert_eq!(model, "profile-model");
    assert_eq!(api_key.as_deref(), Some("k-profile"));
}

#[test]
fn resolve_llm_reads_no_config_env_variables() {
    // CHATFILE_* / OPENAI_* variables are no longer read for endpoint,
    // model, or key: with none of them honored, the result equals the
    // profile-only resolution.
    let config = profiled_config();
    let env = env_map(&[
        ("CHATFILE_ENDPOINT", "http://env"),
        ("CHATFILE_MODEL", "env-model"),
        ("CHATFILE_API_KEY", "k-chatfile"),
        ("OPENAI_API_BASE", "http://openai"),
        ("OPENAI_API_KEY", "k-openai"),
    ]);
    let (endpoint, model, api_key) = resolve_llm(&config, None, None, &env);
    assert_eq!(endpoint, "http://profile");
    assert_eq!(model, "profile-model");
    // The key comes only from the profile's api_key_env (PROFILE_KEY unset).
    assert_eq!(api_key, None);
}

#[test]
fn resolve_llm_api_key_from_profile_env_variable_only() {
    let config = profiled_config();
    // Set: the key is read from the named variable.
    let env = env_map(&[("PROFILE_KEY", "k-profile")]);
    let (_, _, api_key) = resolve_llm(&config, None, None, &env);
    assert_eq!(api_key.as_deref(), Some("k-profile"));
    // Unset or empty: no key (no fallback variables exist).
    let env = env_map(&[]);
    let (_, _, api_key) = resolve_llm(&config, None, None, &env);
    assert_eq!(api_key, None);
    let env = env_map(&[("PROFILE_KEY", "")]);
    let (_, _, api_key) = resolve_llm(&config, None, None, &env);
    assert_eq!(api_key, None);
    // No active profile: no key.
    let empty = AppConfig::default();
    let env = env_map(&[("PROFILE_KEY", "k-profile")]);
    let (_, _, api_key) = resolve_llm(&empty, None, None, &env);
    assert_eq!(api_key, None);
}

#[test]
fn resolve_llm_defaults_when_nothing_is_set() {
    let config = AppConfig::default();
    let env = env_map(&[]);
    let (endpoint, model, api_key) = resolve_llm(&config, None, None, &env);
    assert_eq!(endpoint, crate::llm::DEFAULT_ENDPOINT);
    assert_eq!(model, DEFAULT_MODEL);
    assert_eq!(api_key, None);
}

// ---------------------------------------------------------------------------
// Output-token limit precedence (CLI > frontmatter > profile)
// ---------------------------------------------------------------------------

#[test]
fn resolve_max_output_tokens_cli_wins_over_frontmatter_and_profile() {
    // The profile carries Some(4096); the CLI flag must win over both it
    // and the frontmatter.
    let config = profiled_config();
    assert_eq!(
        resolve_max_output_tokens(&config, Some(100), Some(200)),
        Some(100)
    );
}

#[test]
fn resolve_max_output_tokens_frontmatter_wins_over_profile() {
    let config = profiled_config();
    assert_eq!(
        resolve_max_output_tokens(&config, None, Some(200)),
        Some(200)
    );
}

#[test]
fn resolve_max_output_tokens_profile_fallback_and_unset() {
    // Nothing above the profile: the profile's value applies.
    let config = profiled_config();
    assert_eq!(resolve_max_output_tokens(&config, None, None), Some(4096));
    // No profile (or no value in it): the field is omitted from requests.
    let empty = AppConfig::default();
    assert_eq!(resolve_max_output_tokens(&empty, None, None), None);
}
