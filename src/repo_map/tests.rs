use super::*;
use tempfile::TempDir;

/// Write `content` to `dir/rel`, creating parent directories.
fn write(dir: &Path, rel: &str, content: &str) {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
}

#[test]
fn repo_map_lists_rust_items_with_spans_and_doc_comments() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "src/widget.rs",
        r#"/// Documents the widget.
/// Second line of docs.
pub struct Widget {
    pub label: String,
}

pub enum State {
    On,
    Off,
}

pub trait Draw {
    fn draw(&self);
    const SIZE: u32;
}

impl Widget {
    pub fn new(label: &str) -> Self {
        Self { label: label.into() }
    }
    fn render(&self) -> String {
        format!("{}", self.label)
    }
}

pub const LIMIT: u32 = 10;
static COUNT: u32 = 0;
type Alias = Widget;
mod inner {
    pub fn deep() {}
}

pub fn free_fn(x: i32) -> i32 {
    x + 1
}
"#,
    );

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(
        out,
        r#"== src/widget.rs ==
pub struct Widget L3-L5 [doc L1-L2]
pub enum State L7-L10
pub trait Draw L12-L15
  fn draw(&self) L13-L13
  const SIZE: u32 L14-L14
impl Widget L17-L24
  pub fn new(label: &str) -> Self L18-L20
  fn render(&self) -> String L21-L23
pub const LIMIT: u32 L26-L26
static COUNT: u32 L27-L27
type Alias L28-L28
mod inner L29-L31
  pub fn deep() L30-L30
pub fn free_fn(x: i32) -> i32 L33-L35
"#
    );
}

#[test]
fn repo_map_recurses_into_nested_inline_modules() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "nested.rs",
        "pub fn top() {}\n\nmod a {\n    pub fn alpha() {}\n\n    impl Thing {\n        pub fn beta() {}\n    }\n\n    mod b {\n        pub fn gamma() {}\n    }\n}\n",
    );

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(
        out,
        r#"== nested.rs ==
pub fn top() L1-L1
mod a L3-L13
  pub fn alpha() L4-L4
  impl Thing L6-L8
    pub fn beta() L7-L7
  mod b L10-L12
    pub fn gamma() L11-L11
"#
    );
}

#[test]
fn repo_map_skips_cfg_test_items_by_default() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "lib.rs",
        "pub fn real() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() {}\n}\n",
    );

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(out, "== lib.rs ==\npub fn real() L1-L1\n");

    let out = build_repo_map(dir.path(), dir.path(), 200, true).unwrap();
    assert_eq!(
        out,
        r#"== lib.rs ==
pub fn real() L1-L1
mod tests L4-L7
  fn it_works() L6-L6
"#
    );
}

#[test]
fn repo_map_skips_standalone_test_files_by_default() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "src/lib.rs", "pub fn kept() {}\n");
    write(dir.path(), "tests.rs", "pub fn root_tests() {}\n");
    write(dir.path(), "src/thing_test.rs", "pub fn unit() {}\n");
    write(dir.path(), "src/thing_tests.rs", "pub fn multi() {}\n");
    write(
        dir.path(),
        "tests/integration.rs",
        "pub fn integration() {}\n",
    );

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(out, "== src/lib.rs ==\npub fn kept() L1-L1\n");

    let out = build_repo_map(dir.path(), dir.path(), 200, true).unwrap();
    assert_eq!(
        out,
        r#"== src/lib.rs ==
pub fn kept() L1-L1
== src/thing_test.rs ==
pub fn unit() L1-L1
== src/thing_tests.rs ==
pub fn multi() L1-L1
== tests/integration.rs ==
pub fn integration() L1-L1
== tests.rs ==
pub fn root_tests() L1-L1
"#
    );
}

#[test]
fn repo_map_honors_gitignore_and_skips_dotdirs() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), ".gitignore", "ignored.rs\ngen/\n");
    write(dir.path(), "keep.rs", "pub fn kept() {}\n");
    write(dir.path(), "ignored.rs", "pub fn gone() {}\n");
    write(dir.path(), "gen/auto.rs", "pub fn generated() {}\n");
    write(dir.path(), ".git/config", "[core]\n");
    write(dir.path(), ".hidden/secret.rs", "pub fn hidden() {}\n");

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert!(out.contains("== keep.rs =="), "{out}");
    assert!(out.contains("pub fn kept() L1-L1"), "{out}");
    assert!(!out.contains("ignored.rs"), "{out}");
    assert!(!out.contains("gen/auto.rs"), "{out}");
    assert!(!out.contains(".git"), "{out}");
    assert!(!out.contains(".hidden"), "{out}");
}

#[test]
fn repo_map_rejects_subdir_outside_root() {
    let root = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    write(outside.path(), "x.rs", "pub fn x() {}\n");

    let err = build_repo_map(root.path(), outside.path(), 200, false).unwrap_err();
    assert!(err.contains("outside root"), "{err}");
}

#[test]
fn repo_map_truncates_at_max_entries() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "many.rs",
        "pub fn a() {}\npub fn b() {}\npub fn c() {}\npub fn d() {}\npub fn e() {}\n",
    );

    let out = build_repo_map(dir.path(), dir.path(), 3, false).unwrap();
    assert_eq!(
        out,
        "== many.rs ==\n\
         pub fn a() L1-L1\n\
         pub fn b() L2-L2\n\
         pub fn c() L3-L3\n\
         … (truncated at 3 entries)\n"
    );
}

#[test]
fn repo_map_reports_no_entries_when_unmappable() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "notes.txt", "just text\n");

    assert_eq!(
        build_repo_map(dir.path(), dir.path(), 200, false).unwrap(),
        "(no entries)"
    );
}

#[test]
fn find_references_classifies_kinds() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "refs.rs",
        r#"use crate::widget::Widget;

pub struct Widget {
    pub label: String,
}

impl Widget {
    pub fn new(label: &str) -> Self {
        Self { label: label.into() }
    }
}

pub fn make() -> Widget {
    let w = Widget::new("hi");
    w.label.push('!');
    w
}
"#,
    );

    let out = find_symbol_references(dir.path(), dir.path(), "Widget", 100).unwrap();
    assert_eq!(
        out,
        "refs.rs:1 [use]: use crate::widget::Widget;\n\
         refs.rs:3 [def]: pub struct Widget {\n\
         refs.rs:7 [def]: impl Widget {\n\
         refs.rs:13 [type]: pub fn make() -> Widget {\n\
         refs.rs:14 [call]: let w = Widget::new(\"hi\");\n"
    );

    let out = find_symbol_references(dir.path(), dir.path(), "label", 100).unwrap();
    assert_eq!(
        out,
        "refs.rs:4 [def]: pub label: String,\n\
         refs.rs:9 [ref]: Self { label: label.into() }\n\
         refs.rs:15 [ref]: w.label.push('!');\n"
    );

    let out = find_symbol_references(dir.path(), dir.path(), "new", 100).unwrap();
    assert_eq!(
        out,
        "refs.rs:8 [def]: pub fn new(label: &str) -> Self {\n\
         refs.rs:14 [call]: let w = Widget::new(\"hi\");\n"
    );
}

#[test]
fn find_references_ignores_substrings_comments_and_strings() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "subs.rs",
        r#"pub fn foobar() {}

pub fn real() {
    // foo in a comment
    let s = "foo in a string";
    let t = format!("foo {x}");
    foobar();
}
"#,
    );

    // `foo` occurs only in a comment and string literals: no hits.
    let out = find_symbol_references(dir.path(), dir.path(), "foo", 100).unwrap();
    assert_eq!(out, "No matches for 'foo'.");

    // The whole identifier `foobar` is found as a definition and a call.
    let out = find_symbol_references(dir.path(), dir.path(), "foobar", 100).unwrap();
    assert_eq!(
        out,
        r#"subs.rs:1 [def]: pub fn foobar() {}
subs.rs:7 [call]: foobar();
"#
    );
}

#[test]
fn repo_map_maps_markdown_headings() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "README.md",
        r#"# Title

Intro paragraph.

## Section One

Some text.

### Nested

More text.

Title Two
=========

Setext body.

```text
# fake heading in a fence
```
"#,
    );

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(
        out,
        r#"== README.md ==
h1 Title L1-L4
  h2 Section One L5-L8
    h3 Nested L9-L12
h1 Title Two L13-L20
"#
    );
}

#[test]
fn find_references_matches_markdown_prose_only() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "docs.md",
        r#"# Guide

Use widget here.

```
widget in a fence
```

Inline `widget` code.

widget again and widgets plural.
"#,
    );

    let out = find_symbol_references(dir.path(), dir.path(), "widget", 100).unwrap();
    assert_eq!(
        out,
        r#"docs.md:3 [ref]: Use widget here.
docs.md:11 [ref]: widget again and widgets plural.
"#
    );
}

const C_FIXTURE: &str = r#"/* make_point is documented here. */
typedef struct Point {
    int x;
} Point;

struct Vec3 {
    float v[3];
};

enum Color { RED, GREEN };

int make_point(int x) {
    return scale(x);
}

const char *label = "make_point";
"#;

#[test]
fn repo_map_maps_c_declarations() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "probe.c", C_FIXTURE);

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(
        out,
        r#"== probe.c ==
typedef Point L2-L4
struct Vec3 L6-L8
enum Color L10-L10
fn make_point L12-L14
var label L16-L16
"#
    );
}

#[test]
fn find_references_classifies_c_kinds() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "probe.c", C_FIXTURE);

    // The comment (line 1) and string literal (line 16) are skipped.
    let out = find_symbol_references(dir.path(), dir.path(), "make_point", 100).unwrap();
    assert_eq!(out, "probe.c:12 [def]: int make_point(int x) {\n");

    let out = find_symbol_references(dir.path(), dir.path(), "Point", 100).unwrap();
    assert_eq!(
        out,
        r#"probe.c:2 [type]: typedef struct Point {
probe.c:4 [type]: } Point;
"#
    );

    let out = find_symbol_references(dir.path(), dir.path(), "scale", 100).unwrap();
    assert_eq!(out, "probe.c:13 [call]: return scale(x);\n");
}

const LUA_FIXTURE: &str = r#"-- init mentioned in a comment
function app.init(config)
    local x = "init"
    return x
end

local function helper()
    return 2
end

app.init({})
"#;

#[test]
fn repo_map_maps_lua_functions() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "app.lua", LUA_FIXTURE);

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(
        out,
        r#"== app.lua ==
fn app.init L2-L5
fn helper L7-L9
"#
    );
}

#[test]
fn find_references_classifies_lua_kinds() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "app.lua", LUA_FIXTURE);

    // The comment (line 1) and string literal (line 3) are skipped; dotted
    // names match via their field identifiers.
    let out = find_symbol_references(dir.path(), dir.path(), "init", 100).unwrap();
    assert_eq!(
        out,
        r#"app.lua:2 [ref]: function app.init(config)
app.lua:11 [ref]: app.init({})
"#
    );
}

#[test]
fn repo_map_maps_fallback_files() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "script.py",
        "# helper module\nimport os\n\ndef greet(name):\n    return \"hi\"\n\nclass Greeter:\n    pass\n",
    );
    write(
        dir.path(),
        "config.toml",
        "[package]\nname = \"x\"\n\n[build]\ntask = 1\n",
    );

    let out = build_repo_map(dir.path(), dir.path(), 200, false).unwrap();
    assert_eq!(
        out,
        r#"== config.toml ==
[package] L1-L1
[build] L4-L4
== script.py ==
def greet(name): L4-L4
class Greeter: L7-L7
"#
    );
}

#[test]
fn find_references_fallback_skips_comments_and_strings() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "refs.py",
        "# foo in a comment\ns = \"foo in a string\"\nbar = 'foo' # trailing comment foo\ndef foo():\n    pass\nx = foo  # not used\nfoo()\n",
    );

    let out = find_symbol_references(dir.path(), dir.path(), "foo", 100).unwrap();
    assert_eq!(
        out,
        r#"refs.py:4 [def]: def foo():
refs.py:6 [ref]: x = foo  # not used
refs.py:7 [ref]: foo()
"#
    );
}

#[test]
fn find_references_rejects_empty_symbol_and_caps_matches() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "many.rs",
        "pub fn hit() {}\nfn a() { hit(); }\nfn b() { hit(); }\n",
    );

    assert!(find_symbol_references(dir.path(), dir.path(), "  ", 100).is_err());

    let out = find_symbol_references(dir.path(), dir.path(), "hit", 2).unwrap();
    assert_eq!(
        out,
        "many.rs:1 [def]: pub fn hit() {}\n\
         many.rs:2 [call]: fn a() { hit(); }\n\
         … (truncated at 2 matches)\n"
    );
}
