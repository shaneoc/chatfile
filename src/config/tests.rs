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
    write_project_config(&sub, "default_provider = \"p\"\n");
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
    write_project_config(root.path(), "default_provider = \"root\"\n");
    let sub = root.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    write_project_config(&sub, "default_provider = \"sub\"\n");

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
    write_project_config(&proj, "default_provider = \"proj\"\n");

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
default_provider = "local"
default_profile = "dev"
system_prompt = "Global base prompt."
compaction_prompt = "Global compact prompt."

[providers.local]
endpoint = "http://localhost:9000/v1/chat/completions"
model = "qwen"
api_key_env = "MY_KEY"
max_output_tokens = 512
max_tool_output_bytes = 4096
scope = "vault"
tools = ["read_file", "bash"]

[providers.cloud]
endpoint = "https://api.example.com/v1/chat/completions"
model = "gpt-x"
system_prompt = "Provider prompt."
compaction_prompt = "Provider compact prompt."

[profiles.dev]
system_prompt = "You are a careful engineer."
default_mode = "planning"
tools = ["read_file"]
compaction_prompt = "Profile compact prompt."

[profiles.dev.modes.planning]
mode_switch_prompt = "Plan only; do not build."
tools = ["read_file", "search_files"]

[profiles.dev.modes.building]
mode_switch_prompt = "Build the plan."

[sandbox]
bwrap_path = "/usr/local/bin/bwrap"
ro_bind = ["/opt/only"]
env = { PATH = "/bin", HOME = "/tmp" }

[tui]
mouse = false
"#,
    )
    .unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.default_provider.as_deref(), Some("local"));
    assert_eq!(config.providers.len(), 2);
    assert_eq!(config.default_profile.as_deref(), Some("dev"));
    assert_eq!(config.profiles.len(), 1);
    assert_eq!(config.system_prompt.as_deref(), Some("Global base prompt."));
    assert_eq!(
        config.compaction_prompt.as_deref(),
        Some("Global compact prompt.")
    );

    let local = &config.providers["local"];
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

    let cloud = &config.providers["cloud"];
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
    assert_eq!(cloud.system_prompt.as_deref(), Some("Provider prompt."));
    assert_eq!(
        cloud.compaction_prompt.as_deref(),
        Some("Provider compact prompt.")
    );

    let dev = &config.profiles["dev"];
    assert_eq!(
        dev.system_prompt.as_deref(),
        Some("You are a careful engineer.")
    );
    assert_eq!(dev.default_mode.as_deref(), Some("planning"));
    assert_eq!(dev.tools.as_deref(), Some(&["read_file".to_string()][..]));
    assert_eq!(
        dev.compaction_prompt.as_deref(),
        Some("Profile compact prompt.")
    );
    assert_eq!(dev.modes.len(), 2);
    let planning = &dev.modes["planning"];
    assert_eq!(
        planning.mode_switch_prompt.as_deref(),
        Some("Plan only; do not build.")
    );
    assert_eq!(
        planning.tools.as_deref(),
        Some(&["read_file".to_string(), "search_files".to_string()][..])
    );
    let building = &dev.modes["building"];
    assert_eq!(
        building.mode_switch_prompt.as_deref(),
        Some("Build the plan.")
    );
    assert_eq!(building.tools, None);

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
    assert!(config.providers.is_empty());
    assert!(config.profiles.is_empty());
    assert_eq!(config.default_provider, None);
    assert_eq!(config.default_profile, None);
    assert_eq!(config.system_prompt, None);
    assert_eq!(config.compaction_prompt, None);
}

#[test]
fn load_merges_layers_lowest_first() {
    let dir = TempDir::new().unwrap();
    let first = dir.path().join("first.toml");
    std::fs::write(
        &first,
        r#"
[providers.p]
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
[providers.p]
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
    let p = &config.providers["p"];
    assert_eq!(p.endpoint.as_deref(), Some("http://first"));
    assert_eq!(p.model.as_deref(), Some("m2"));
    // A key only the earlier file names survives.
    assert!(!config.tui.mouse);

    // Reversed order flips the winner: `first` (with `mouse = false`) is now
    // the highest-priority layer.
    let config = AppConfig::load_from(&[second.to_path_buf(), first.to_path_buf()]).unwrap();
    assert_eq!(config.sandbox.bwrap_path, "first-bwrap");
    assert_eq!(config.sandbox.ro_bind, vec!["/first".to_string()]);
    let p = &config.providers["p"];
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

    // The removed `[prompts]` table is an unknown field now.
    let bad_prompts = dir.path().join("prompts.toml");
    std::fs::write(&bad_prompts, "[prompts]\ncompact = \"x\"\n").unwrap();
    assert!(AppConfig::load_from(&[bad_prompts.to_path_buf()]).is_err());

    let bad_table = dir.path().join("table.toml");
    std::fs::write(&bad_table, "[sandbox]\nrobinds = [\"/x\"]\n").unwrap();
    assert!(AppConfig::load_from(&[bad_table.to_path_buf()]).is_err());

    // Provider fields no longer belong to profiles (and vice versa).
    let bad_profile = dir.path().join("profile.toml");
    std::fs::write(&bad_profile, "[profiles.p]\nendpoint = \"x\"\n").unwrap();
    assert!(AppConfig::load_from(&[bad_profile.to_path_buf()]).is_err());

    let bad_provider = dir.path().join("provider.toml");
    std::fs::write(&bad_provider, "[providers.p]\nendpoints = [\"x\"]\n").unwrap();
    assert!(AppConfig::load_from(&[bad_provider.to_path_buf()]).is_err());

    let bad_mode = dir.path().join("mode.toml");
    std::fs::write(&bad_mode, "[profiles.p.modes.m]\nbogus = 1\n").unwrap();
    assert!(AppConfig::load_from(&[bad_mode.to_path_buf()]).is_err());
}

#[test]
fn load_default_provider_must_name_a_provider() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "default_provider = \"nope\"\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(
        err.to_string().contains("default_provider"),
        "unexpected error: {err}"
    );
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
fn load_profile_default_mode_must_name_a_mode() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[profiles.p]\ndefault_mode = \"nope\"\n[profiles.p.modes.real]\nmode_switch_prompt = \"x\"\n",
    )
    .unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(
        err.to_string().contains("default_mode"),
        "unexpected error: {err}"
    );
}

#[test]
fn load_mode_level_system_prompt_is_rejected_naming_profile_and_mode() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[profiles.dev.modes.planning]\nsystem_prompt = \"nope\"\n",
    )
    .unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("profiles.dev.modes.planning"),
        "unexpected error: {msg}"
    );
    assert!(msg.contains("system_prompt"), "unexpected error: {msg}");
}

#[test]
fn load_invalid_scope_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[providers.p]\nscope = \"everywhere\"\n").unwrap();

    let err = AppConfig::load_from(&[file.to_path_buf()]).unwrap_err();
    assert!(err.to_string().contains("scope"), "unexpected error: {err}");
}

#[test]
fn load_zero_max_output_tokens_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[providers.p]\nmax_output_tokens = 0\n").unwrap();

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
    std::fs::write(&file, "[providers.p]\nmax_tool_output_bytes = 4096\n").unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.providers["p"].max_tool_output_bytes, Some(4096));
    // Unnamed keys keep the unset value.
    assert_eq!(config.providers["p"].max_output_tokens, None);
}

#[test]
fn load_zero_max_tool_output_bytes_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[providers.p]\nmax_tool_output_bytes = 0\n").unwrap();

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
        "[providers.a]\ncontext_limit = 262144\nauto_compact_percent = 75\n\
         [providers.b]\ncontext_limit = 32768\n",
    )
    .unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.providers["a"].context_limit, Some(262144));
    assert_eq!(config.providers["a"].auto_compact_percent, Some(75));
    // Unnamed keys keep the unset value (the default of 80 applies at use
    // time, not in the config).
    assert_eq!(config.providers["b"].context_limit, Some(32768));
    assert_eq!(config.providers["b"].auto_compact_percent, None);
}

#[test]
fn load_zero_context_limit_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[providers.p]\ncontext_limit = 0\n").unwrap();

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
        std::fs::write(
            &file,
            format!("[providers.p]\nauto_compact_percent = {v}\n"),
        )
        .unwrap();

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
        std::fs::write(
            &file,
            format!("[providers.p]\nauto_compact_percent = {v}\n"),
        )
        .unwrap();
        assert_eq!(
            AppConfig::load_from(&[file.to_path_buf()])
                .unwrap()
                .providers["p"]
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
        "[providers.a]\ncontext_limit = 262144\nauto_compact_percent = 75\n\
         compact_activate_percent = 90\n\
         [providers.b]\ncontext_limit = 32768\n",
    )
    .unwrap();
    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(config.providers["a"].compact_activate_percent, Some(90));
    assert_eq!(config.providers["b"].compact_activate_percent, None);

    // Out of range is rejected.
    for v in [0, 101] {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(
            &file,
            format!("[providers.p]\ncompact_activate_percent = {v}\n"),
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
        std::fs::write(&file, format!("[providers.p]\n{toml}")).unwrap();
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
        "[providers.a]\nreasoning_history = \"active_turn\"\n\
         [providers.b]\nreasoning_history = \"all\"\n\
         [providers.c]\nreasoning_history = \"none\"\n",
    )
    .unwrap();

    let config = AppConfig::load_from(&[file.to_path_buf()]).unwrap();
    assert_eq!(
        config.providers["a"].reasoning_history,
        Some(ReasoningHistory::ActiveTurn)
    );
    assert_eq!(
        config.providers["b"].reasoning_history,
        Some(ReasoningHistory::All)
    );
    assert_eq!(
        config.providers["c"].reasoning_history,
        Some(ReasoningHistory::None)
    );
}

#[test]
fn load_invalid_reasoning_history_is_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[providers.p]\nreasoning_history = \"sometimes\"\n").unwrap();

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

// ---------------------------------------------------------------------------
// Layered merging of profiles and modes (field by field, by name)
// ---------------------------------------------------------------------------

#[test]
fn load_merges_profiles_and_modes_field_by_field() {
    let dir = TempDir::new().unwrap();
    // Layer 1 (lowest): the profile and both modes with base values.
    let first = dir.path().join("first.toml");
    std::fs::write(
        &first,
        r#"
default_profile = "dev"

[profiles.dev]
system_prompt = "Base persona."
default_mode = "planning"

[profiles.dev.modes.planning]
mode_switch_prompt = "Plan."
tools = ["read_file"]

[profiles.dev.modes.building]
mode_switch_prompt = "Build."
"#,
    )
    .unwrap();
    // Layer 2: overrides one mode's prompt, adds tools to the other, and
    // adds a brand-new mode.
    let second = dir.path().join("second.toml");
    std::fs::write(
        &second,
        r#"
[profiles.dev.modes.planning]
mode_switch_prompt = "Plan carefully."

[profiles.dev.modes.building]
tools = ["write_file"]

[profiles.dev.modes.reviewing]
mode_switch_prompt = "Review."
"#,
    )
    .unwrap();

    let config = AppConfig::load_from(&[first.to_path_buf(), second.to_path_buf()]).unwrap();
    let dev = &config.profiles["dev"];
    // Profile fields the higher layer does not name survive.
    assert_eq!(dev.system_prompt.as_deref(), Some("Base persona."));
    assert_eq!(dev.default_mode.as_deref(), Some("planning"));
    // The mode now exists on both layers: its own field was overridden,
    // its other field survived, and the added mode is present.
    assert_eq!(dev.modes.len(), 3);
    assert_eq!(
        dev.modes["planning"].mode_switch_prompt.as_deref(),
        Some("Plan carefully.")
    );
    assert_eq!(
        dev.modes["planning"].tools.as_deref(),
        Some(&["read_file".to_string()][..])
    );
    assert_eq!(
        dev.modes["building"].mode_switch_prompt.as_deref(),
        Some("Build.")
    );
    assert_eq!(
        dev.modes["building"].tools.as_deref(),
        Some(&["write_file".to_string()][..])
    );
    assert_eq!(
        dev.modes["reviewing"].mode_switch_prompt.as_deref(),
        Some("Review.")
    );

    // A mode name only the later layer names is still a valid
    // `default_mode` target (validated on the merged config).
    let third = dir.path().join("third.toml");
    std::fs::write(&third, "[profiles.dev]\ndefault_mode = \"reviewing\"\n").unwrap();
    let config = AppConfig::load_from(&[
        first.to_path_buf(),
        second.to_path_buf(),
        third.to_path_buf(),
    ])
    .unwrap();
    assert_eq!(
        config.profiles["dev"].default_mode.as_deref(),
        Some("reviewing")
    );
}

#[test]
fn four_tier_load_merges_system_user_project() {
    let (base, sys1, sys2, user, proj, file) = four_tier_fixture();
    // System dir 2 (lowest priority): the base provider fields.
    std::fs::write(
        sys2.join(CONFIG_DIR).join(CONFIG_FILE),
        "[providers.p]\nendpoint = \"http://sys2\"\nmodel = \"sys2-model\"\n",
    )
    .unwrap();
    // System dir 1: overrides only the model.
    std::fs::write(
        sys1.join(CONFIG_DIR).join(CONFIG_FILE),
        "[providers.p]\nmodel = \"sys1-model\"\n",
    )
    .unwrap();
    // User layer: activates the provider, overrides the endpoint.
    std::fs::write(
        user.join(CONFIG_DIR).join(CONFIG_FILE),
        "default_provider = \"p\"\n[providers.p]\nendpoint = \"http://user\"\n",
    )
    .unwrap();
    // Project layer (nearest ancestor of the file): overrides the model.
    write_project_config(&proj, "[providers.p]\nmodel = \"proj-model\"\n");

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
    let p = &config.providers["p"];
    assert_eq!(p.endpoint.as_deref(), Some("http://user"));
    assert_eq!(p.model.as_deref(), Some("proj-model"));
    assert_eq!(config.default_provider.as_deref(), Some("p"));

    // Without the project layer (start dir outside `proj`), the user's
    // provider fields stand unmerged-with-project: endpoint stays, model
    // falls back to system dir 1.
    let paths = config_paths_from(
        base.path(),
        opt_path(&user),
        opt(&xdg_dirs),
        opt_path(base.path()),
    );
    let config = AppConfig::load_from(&paths).unwrap();
    let p = &config.providers["p"];
    assert_eq!(p.endpoint.as_deref(), Some("http://user"));
    assert_eq!(p.model.as_deref(), Some("sys1-model"));
}

#[test]
fn load_for_file_walks_from_the_file_directory() {
    let base = TempDir::new().unwrap();
    let proj = base.path().join("proj");
    write_project_config(&proj, "[providers.p]\nmodel = \"proj-model\"\n");
    let other = base.path().join("other");
    write_project_config(&other, "[providers.p]\nmodel = \"other-model\"\n");

    let file = proj.join("deep").join("convo.chat.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // A file under `proj` picks up `proj`'s project tier even though
    // `other`'s config is closer to the filesystem root.
    let config = AppConfig::load_for_file(&file).unwrap();
    assert_eq!(config.providers["p"].model.as_deref(), Some("proj-model"));

    // A file under `other` picks up `other`'s project tier instead.
    let file2 = other.join("convo.chat.md");
    let config = AppConfig::load_for_file(&file2).unwrap();
    assert_eq!(config.providers["p"].model.as_deref(), Some("other-model"));
}

// ---------------------------------------------------------------------------
// Session resolution (provider/profile/mode selection + inheritance)
// ---------------------------------------------------------------------------

/// A config with one provider (`p`) and one profile (`dev`) with two modes.
fn session_config() -> AppConfig {
    let mut providers = HashMap::new();
    providers.insert(
        "p".into(),
        ProviderConfig {
            endpoint: Some("http://provider".into()),
            model: Some("provider-model".into()),
            api_key_env: Some("PROVIDER_KEY".into()),
            max_output_tokens: Some(4096),
            system_prompt: Some("Provider prompt.".into()),
            compaction_prompt: Some("Provider compact.".into()),
            tools: Some(vec!["read_file".into(), "write_file".into()]),
            ..Default::default()
        },
    );
    let mut modes = HashMap::new();
    modes.insert(
        "planning".into(),
        ModeConfig {
            mode_switch_prompt: Some("Plan.".into()),
            tools: Some(vec!["read_file".into()]),
            compaction_prompt: Some("Mode compact.".into()),
            ..Default::default()
        },
    );
    modes.insert("building".into(), ModeConfig::default());
    let mut profiles = HashMap::new();
    profiles.insert(
        "dev".into(),
        ProfileConfig {
            system_prompt: Some("Profile prompt.".into()),
            default_mode: Some("planning".into()),
            tools: Some(vec!["read_file".into()]),
            compaction_prompt: Some("Profile compact.".into()),
            modes,
        },
    );
    AppConfig {
        default_provider: Some("p".into()),
        providers,
        default_profile: Some("dev".into()),
        profiles,
        system_prompt: Some("Global prompt.".into()),
        compaction_prompt: Some("Global compact.".into()),
        ..Default::default()
    }
}

/// A fixed environment for the resolution tests (only `api_key_env` values
/// are consulted).
fn env_map<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_string())
    }
}

#[test]
fn resolve_session_selection_defaults_and_frontmatter() {
    let config = session_config();
    let env = env_map(&[("PROVIDER_KEY", "k")]);

    // Everything defaults: the config's default provider and profile apply,
    // and the mode falls back to the profile's default mode.
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.provider.as_deref(), Some("p"));
    assert_eq!(s.profile.as_deref(), Some("dev"));
    assert_eq!(s.mode.as_deref(), Some("planning"));
    assert_eq!(s.endpoint, "http://provider");
    assert_eq!(s.model, "provider-model");
    assert_eq!(s.api_key.as_deref(), Some("k"));

    // The frontmatter's provider/profile win over the defaults, and an
    // explicit `mode` tag wins over the profile's default mode.
    let s = resolve_session(
        &config,
        Some("p"),
        Some("dev"),
        Some("fm-model"),
        Some("http://fm"),
        Some("building"),
        &env,
    )
    .unwrap();
    assert_eq!(s.model, "fm-model");
    assert_eq!(s.endpoint, "http://fm");
    assert_eq!(s.mode.as_deref(), Some("building"));
}

#[test]
fn resolve_session_unknown_names_are_errors() {
    let config = session_config();
    let env = env_map(&[]);

    let err = resolve_session(&config, Some("nope"), None, None, None, None, &env).unwrap_err();
    assert!(
        err.to_string().contains("provider 'nope'"),
        "unexpected error: {err}"
    );

    let err = resolve_session(&config, None, Some("nope"), None, None, None, &env).unwrap_err();
    assert!(
        err.to_string().contains("profile 'nope'"),
        "unexpected error: {err}"
    );

    // A mode must be defined under the *active* profile, naming the
    // defined modes.
    let err = resolve_session(&config, None, None, None, None, Some("nope"), &env).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("mode 'nope'"), "unexpected error: {msg}");
    assert!(
        msg.contains("[profiles.dev.modes]"),
        "unexpected error: {msg}"
    );
    assert!(
        msg.contains("building") && msg.contains("planning"),
        "{msg}"
    );
}

#[test]
fn resolve_session_mode_requires_an_active_profile() {
    // No default profile and no frontmatter profile: a mode cannot apply.
    let config = AppConfig::default();
    let env = env_map(&[]);
    let err = resolve_session(&config, None, None, None, None, Some("planning"), &env).unwrap_err();
    assert!(
        err.to_string().contains("requires an active profile"),
        "unexpected error: {err}"
    );
}

#[test]
fn resolve_session_reads_no_config_env_variables() {
    // CHATFILE_* / OPENAI_* variables are no longer read for endpoint,
    // model, or key: the only environment access is the active provider's
    // `api_key_env` variable.
    let config = session_config();
    let env = env_map(&[
        ("CHATFILE_ENDPOINT", "http://env"),
        ("CHATFILE_MODEL", "env-model"),
        ("CHATFILE_API_KEY", "k-chatfile"),
        ("OPENAI_API_BASE", "http://openai"),
        ("OPENAI_API_KEY", "k-openai"),
    ]);
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.endpoint, "http://provider");
    assert_eq!(s.model, "provider-model");
    // The key comes only from the provider's api_key_env (unset here).
    assert_eq!(s.api_key, None);
}

#[test]
fn resolve_session_api_key_from_provider_env_variable_only() {
    let config = session_config();
    // Set: the key is read from the named variable.
    let env = env_map(&[("PROVIDER_KEY", "k-provider")]);
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.api_key.as_deref(), Some("k-provider"));
    // Unset or empty: no key (no fallback variables exist).
    let env = env_map(&[]);
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.api_key, None);
    let env = env_map(&[("PROVIDER_KEY", "")]);
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.api_key, None);
    // No active provider: no key.
    let empty = AppConfig::default();
    let env = env_map(&[("PROVIDER_KEY", "k-provider")]);
    let s = resolve_session(&empty, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.api_key, None);
}

#[test]
fn resolve_session_defaults_when_nothing_is_set() {
    let config = AppConfig::default();
    let env = env_map(&[]);
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.provider, None);
    assert_eq!(s.profile, None);
    assert_eq!(s.mode, None);
    assert_eq!(s.endpoint, crate::llm::DEFAULT_ENDPOINT);
    assert_eq!(s.model, DEFAULT_MODEL);
    assert_eq!(s.api_key, None);
    assert_eq!(s.max_output_tokens, None);
    assert_eq!(s.system_prompt, None);
    assert_eq!(s.compaction_prompt, None);
    assert_eq!(s.mode_switch_prompt, None);
    assert_eq!(s.allowed_tools, None);
}

#[test]
fn resolve_session_system_prompt_inherits_profile_over_provider_over_global() {
    let config = session_config();
    let env = env_map(&[]);

    // Profile set: it wins over provider and global.
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.system_prompt.as_deref(), Some("Profile prompt."));

    // No active profile: the provider's applies.
    let config = AppConfig {
        default_profile: None,
        profiles: HashMap::new(),
        ..config
    };
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.system_prompt.as_deref(), Some("Provider prompt."));

    // No provider or profile: the global top-level applies.
    let config = AppConfig {
        default_provider: None,
        providers: HashMap::new(),
        ..config
    };
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.system_prompt.as_deref(), Some("Global prompt."));
}

#[test]
fn resolve_session_compaction_prompt_inherits_mode_over_profile_over_provider_over_global() {
    let config = session_config();
    let env = env_map(&[]);

    // Active mode `planning` sets one: it wins over every other tier.
    let s = resolve_session(&config, None, None, None, None, Some("planning"), &env).unwrap();
    assert_eq!(s.compaction_prompt.as_deref(), Some("Mode compact."));

    // Mode `building` sets none: the profile's applies.
    let s = resolve_session(&config, None, None, None, None, Some("building"), &env).unwrap();
    assert_eq!(s.compaction_prompt.as_deref(), Some("Profile compact."));

    // No active profile: the provider's applies.
    let config = AppConfig {
        default_profile: None,
        profiles: HashMap::new(),
        ..config
    };
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.compaction_prompt.as_deref(), Some("Provider compact."));

    // No provider or profile: the global top-level applies.
    let config = AppConfig {
        default_provider: None,
        providers: HashMap::new(),
        ..config
    };
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.compaction_prompt.as_deref(), Some("Global compact."));
}

#[test]
fn resolve_session_tools_inherit_mode_over_profile_over_provider() {
    let config = session_config();
    let env = env_map(&[]);

    // Active mode `planning` sets one: it wins.
    let s = resolve_session(&config, None, None, None, None, Some("planning"), &env).unwrap();
    assert_eq!(
        s.allowed_tools.as_deref(),
        Some(["read_file".to_string()].as_slice())
    );

    // Mode `building` sets none: the profile's applies.
    let s = resolve_session(&config, None, None, None, None, Some("building"), &env).unwrap();
    assert_eq!(
        s.allowed_tools.as_deref(),
        Some(["read_file".to_string()].as_slice())
    );

    // No active profile: the provider's applies.
    let config = AppConfig {
        default_profile: None,
        profiles: HashMap::new(),
        ..config
    };
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(
        s.allowed_tools.as_deref(),
        Some(["read_file".to_string(), "write_file".to_string()].as_slice())
    );

    // No tier sets one: all built-in tools are enabled.
    let config = AppConfig::default();
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.allowed_tools, None);
}

#[test]
fn resolve_session_mode_switch_prompt_is_mode_tier_only() {
    let config = session_config();
    let env = env_map(&[]);

    // The active mode's switch prompt...
    let s = resolve_session(&config, None, None, None, None, Some("planning"), &env).unwrap();
    assert_eq!(s.mode_switch_prompt.as_deref(), Some("Plan."));
    // ...and `None` when the mode sets none.
    let s = resolve_session(&config, None, None, None, None, Some("building"), &env).unwrap();
    assert_eq!(s.mode_switch_prompt, None);
    // No active mode at all: `None` too.
    let s = resolve_session(&config, None, None, None, None, None, &env).unwrap();
    assert_eq!(s.mode_switch_prompt.as_deref(), Some("Plan."));
}
