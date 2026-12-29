//! The format of `adapters/*.toml`: how to read a real linter's config, and which rules it maps to.

use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Adapter {
    pub name: String,
    /// `*` means every file astint can read
    pub extensions: Vec<String>,
    /// Command of the real tool that fixes every rule here. `{files}` becomes the list of files.
    pub fix: Option<String>,
    /// Decides the layout of the code, and says nothing about its contents
    #[serde(default)]
    pub formatter: bool,
    /// Extensions covered without an explicit `files` entry. Defaults to `extensions`
    pub base_extensions: Option<Vec<String>>,
    #[serde(default, rename = "source")]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub ignore_files: Vec<String>,
    /// Files containing any of these strings are skipped
    #[serde(default)]
    pub skip_if_contains: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<Exclude>,
    /// When set, only files in this range are covered
    #[serde(default)]
    pub include: Vec<Exclude>,
    #[serde(default)]
    pub default_exclude: Vec<String>,
    #[serde(default)]
    pub layers: Layers,
    /// The key that holds settings inside a layer
    pub settings_key: Option<String>,
    /// Having a config at all turns every rule on (formatters)
    #[serde(default)]
    pub always: bool,
    /// Initial value when none of the `base` entries with `style = "prefix"` in `enable` is present
    #[serde(default)]
    pub default_enable: Vec<String>,
    #[serde(default)]
    pub enable: Vec<Select>,
    #[serde(default)]
    pub disable: Vec<Select>,
    /// Exclusions of the form `{ glob = [code, …] }`
    #[serde(default)]
    pub per_file_disable: Vec<String>,
    /// Conditional exclusions. Not interpreted: any rule they mention is dropped
    #[serde(default)]
    pub uncertain: Vec<Uncertain>,
    /// When true, the whole tool stays off
    #[serde(default)]
    pub disable_if: Vec<String>,
    #[serde(default)]
    pub presets: BTreeMap<String, Preset>,
    #[serde(default)]
    pub suppress: Arc<Suppress>,
    #[serde(default, rename = "rule")]
    pub rules: Vec<Arc<RuleDef>>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub files: Vec<String>,
    pub format: Format,
    #[serde(default)]
    pub search: Search,
    /// For `search = "project"`: keys in the same file further up that hold settings for everything below
    #[serde(default)]
    pub inherit: Vec<String>,
    /// The key that holds the settings. Without it, the file is not a config
    pub root: Option<String>,
    /// When true, use `delegate_root` from a parent directory instead of this file
    pub delegate_if: Option<String>,
    pub delegate_root: Option<String>,
    /// Without this key, the file is not a config
    pub require: Option<String>,
    /// Keys pointing at another file that holds the real settings. The first one found wins
    #[serde(default)]
    pub follow: Vec<String>,
    pub follow_format: Option<Format>,
    /// Path to use when no `follow` key is present
    pub follow_default: Option<String>,
}

/// How to look for a config, from the directory of the checked file up to `/`.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Search {
    /// All of them, up to one with `root: true`. The nearer one wins, and the rest of the others stays
    #[default]
    Cascade,
    /// The first one with settings. For formatters: their command could not fix what comes from anywhere else
    Nearest,
    /// The first one, even without settings: it describes the project the file belongs to
    Project,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    Json,
    Yaml,
    Toml,
    Js,
    XmlModules,
    XmlRules,
    /// A list of `<setting id="…" value="…"/>`
    XmlSettings,
    Gradle,
    PhpCsFixer,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Layers {
    #[default]
    None,
    /// Either an array (ESLint flat config) or an object with `overrides`
    Eslint,
    Overrides,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Exclude {
    pub path: String,
    #[serde(default)]
    pub style: PathStyle,
    /// When the value equals this, use `pattern` instead
    pub equals: Option<Value>,
    pub pattern: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PathStyle {
    #[default]
    Gitignore,
    Regex,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Select {
    pub path: String,
    pub style: Style,
    pub equals: Option<Value>,
    #[serde(default)]
    pub base: bool,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    /// `{ name = level | [level, option…] | { option… } }`
    Map,
    List,
    /// Prefix match, such as `E5`. The longest match wins
    Prefix,
    /// Every rule, if the value equals `equals`
    All,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Uncertain {
    pub path: String,
    pub key: String,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    #[serde(default)]
    pub rules: Vec<PresetRule>,
    #[serde(default)]
    pub off: Vec<String>,
    /// Extensions the preset adds to the covered files
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum PresetRule {
    Name(String),
    WithArgs { name: String, args: Vec<Value> },
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Suppress {
    pub line: Vec<String>,
    pub next_line: Vec<String>,
    pub start: Vec<String>,
    pub end: Vec<String>,
    pub file: Vec<String>,
    /// On the same line as a rule name, drops that rule for the whole file
    pub mention: Vec<String>,
    pub block: bool,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct RuleDef {
    pub name: String,
    pub message: String,
    pub langs: Vec<String>,
    /// In `.astint.toml`: only for files that match, written as in `.gitignore`
    pub files: Vec<String>,
    pub severity: Option<String>,
    /// Like `Adapter::fix`, for this rule only
    pub fix: Option<String>,
    /// A check written in Rust. Without it, the patterns in `match` are used
    #[serde(rename = "use")]
    pub check: Option<String>,
    #[serde(rename = "match")]
    pub patterns: Vec<String>,
    pub not_after: Vec<String>,
    pub only_after: Vec<String>,
    pub not_before: Vec<String>,
    pub not_before_block: bool,
    /// For `indent-size`: look at `{` only
    pub only_braces: bool,
    pub outside_parens: bool,
    pub not_in_macro: bool,
    pub not_after_text: Vec<String>,
    /// Drop the match if the last matched token, or the block after it, contains this word (or two, like `file =`)
    pub unless_contains: Vec<String>,
    /// Drop the match if a comment starting with any of these comes before it in the same statement.
    /// Annotations and modifiers in between do not matter.
    pub unless_comment: Vec<String>,
    /// Report at the last matched token instead of the first
    pub report_last: bool,
    /// Drop the match if the file declares the same name
    pub global: bool,
    pub declares: Vec<String>,
    pub options: BTreeMap<String, OptionDef>,
    /// Drop the rule if an argument has any other value
    pub accept: BTreeMap<String, Vec<Value>>,
    /// Arguments that do not affect the result
    pub ignore_args: Vec<String>,
    /// Use this definition only when the arguments have these values. A missing argument compares as `"unset"`
    pub only_if: BTreeMap<String, Vec<Value>>,
    /// Other names for the same rule
    pub aliases: Vec<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct OptionDef {
    /// The first one found wins. `@0.max` is an argument of the rule; anything else is a path in the whole config
    pub from: Vec<String>,
    pub default: Option<Value>,
    pub value: Option<Value>,
    /// If this file exists further up, the real tool takes its default from there
    pub default_unless: Option<String>,
}

/// Name of the built-in adapter used when no config is found
pub const DEFAULT: &str = "astint";

pub fn parse(text: &str) -> Result<Adapter, String> {
    toml::from_str(text).map(expand_aliases).map_err(|e| e.to_string())
}

/// Generated from `adapters/*.toml` by `build.rs`.
pub fn builtin() -> Vec<Adapter> {
    let all: Vec<Adapter> = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/adapters.json"))).expect("built-in adapters are checked by tests");
    all.into_iter().map(expand_aliases).collect()
}

fn expand_aliases(mut a: Adapter) -> Adapter {
    for r in a.rules.iter_mut().filter(|r| r.fix.is_none()) {
        Arc::make_mut(r).fix = a.fix.clone();
    }
    let extra: Vec<_> = a.rules.iter().flat_map(|r| r.aliases.iter().map(|n| Arc::new(RuleDef { name: n.clone(), ..(**r).clone() }))).collect();
    a.rules.extend(extra);
    a
}

impl Adapter {
    pub fn preset(&self, name: &str) -> Option<&Preset> {
        self.presets.get(name).or_else(|| {
            self.presets.iter().filter_map(|(k, v)| Some((k.strip_suffix('*')?, v))).filter(|(k, _)| name.starts_with(k)).max_by_key(|(k, _)| k.len()).map(|(_, v)| v)
        })
    }
}
