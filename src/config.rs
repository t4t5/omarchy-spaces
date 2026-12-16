//! `~/.config/omarchy-spaces/config.toml`, the global config: what Spaces
//! itself does. What Omarchy has a setting for, such as which terminal to
//! open, is Omarchy's to say (`launch.rs`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};

use crate::paths;

/// Settings that aren't ours: misspelled, or an older or newer Spaces'. Each
/// table takes its own, to warn of them; the rest of the file still counts.
type Unknown = BTreeMap<String, IgnoredAny>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// What runs inside new terminals (`space shell`).
    pub terminal: Terminal,
    /// What comes back after a restart (`space restore`).
    pub restore: Restore,
    /// The sounds when an agent needs you (`sound.rs`).
    pub sounds: Sounds,
    /// What a new space opens with (`space new`).
    pub new_space: OnNew,
    /// What a new tab opens with (`space tab new`).
    pub new_tab: OnNew,
    /// Custom entries for the space and tab right-click menus (`[[menu.space]]`, `[[menu.tab]]`).
    pub menu: Menu,
    /// How Spaces handles multiple monitors (`[monitors]`).
    pub monitors: Monitors,
    #[serde(flatten)]
    unknown: Unknown,
}

/// `[monitors]`: how Spaces handles multiple monitors.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Monitors {
    /// Each monitor keeps a space of its own: switching spaces only changes
    /// the monitor you are on instead of taking every monitor along.
    pub independent: bool,
    /// Monitors left out of Spaces, by connector name (e.g. `["eDP-1"]`):
    /// they show neither the sidebar rail nor the tabs widget, and stay on
    /// their own Hyprland workspaces when other monitors switch spaces.
    /// When every connected monitor is listed (such as an undocked laptop),
    /// Spaces stays active so you are never locked out.
    pub ignore: Vec<String>,
    #[serde(flatten)]
    unknown: Unknown,
}

impl Monitors {
    /// Trims monitor names, drops empty entries with a warning, and removes
    /// duplicates while preserving order.
    fn clean(&mut self, path: &Path) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut kept = Vec::with_capacity(self.ignore.len());
        for (i, raw) in self.ignore.drain(..).enumerate() {
            let name = raw.trim().to_string();
            if name.is_empty() {
                warnings.push(format!(
                    "monitors.ignore entry {} is empty, in {}",
                    i + 1,
                    paths::tilde(path)
                ));
                continue;
            }
            if !kept.contains(&name) {
                kept.push(name);
            }
        }
        self.ignore = kept;
        warnings
    }

    /// Whether `monitor` is effectively ignored given the `connected` monitors.
    /// Returns `false` when every connected monitor is in `ignore` so a lone
    /// display (e.g. an undocked laptop) keeps Spaces active.
    pub fn is_ignored(&self, monitor: &str, connected: &[&str]) -> bool {
        if self.ignore.is_empty() || !self.ignore.iter().any(|m| m == monitor) {
            return false;
        }
        connected
            .iter()
            .any(|name| !self.ignore.iter().any(|ignored| ignored == name))
    }
}

/// `[menu]`: custom entries shown in the space and tab right-click menus.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Menu {
    /// Entries shown in a space's right-click menu in the sidebar.
    pub space: Vec<MenuEntry>,
    /// Entries shown in a tab's right-click menu on the bar.
    pub tab: Vec<MenuEntry>,
    #[serde(flatten)]
    unknown: Unknown,
}

/// One custom entry in a space or tab right-click menu.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MenuEntry {
    pub label: String,
    pub icon: Option<String>,
    pub command: String,
    pub when: Option<String>,
    #[serde(flatten)]
    unknown: Unknown,
}

fn valid_when(raw: &str) -> bool {
    let expr = raw.strip_prefix('!').unwrap_or(raw);
    let Some(rest) = expr.strip_prefix("meta.") else {
        return false;
    };
    let key = rest.split_once('=').map_or(rest, |(k, _)| k);
    !key.is_empty() && !key.chars().any(char::is_whitespace)
}

impl Menu {
    pub fn is_empty(&self) -> bool {
        self.space.is_empty() && self.tab.is_empty()
    }

    /// Drops entries missing `label` or `command`, returning a warning for each,
    /// and trims `label` and `icon` on the kept ones.
    fn clean(&mut self, path: &Path) -> Vec<String> {
        let mut warnings = Vec::new();
        for (section, entries) in [("menu.space", &mut self.space), ("menu.tab", &mut self.tab)] {
            let mut kept = Vec::with_capacity(entries.len());
            for (i, mut entry) in entries.drain(..).enumerate() {
                let label = entry.label.trim().to_string();
                let command = entry.command.trim();
                let missing = match (label.is_empty(), command.is_empty()) {
                    (true, true) => Some("'label' and 'command'"),
                    (true, false) => Some("'label'"),
                    (false, true) => Some("'command'"),
                    (false, false) => None,
                };
                if let Some(missing) = missing {
                    warnings.push(format!(
                        "{section} entry {} is missing {missing}, in {}",
                        i + 1,
                        paths::tilde(path)
                    ));
                    continue;
                }
                entry.label = label;
                entry.icon = entry
                    .icon
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                entry.when = entry
                    .when
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(ref when) = entry.when
                    && !valid_when(when)
                {
                    warnings.push(format!(
                        "{section} entry {} has invalid 'when' '{when}' (use 'meta.<key>', '!meta.<key>', 'meta.<key>=<value>', or '!meta.<key>=<value>'), in {}",
                        i + 1,
                        paths::tilde(path)
                    ));
                    continue;
                }
                kept.push(entry);
            }
            *entries = kept;
        }
        warnings
    }
}

/// `[new_space]` and `[new_tab]`: a command to run in place of the terminal
/// that a new space or tab opens with.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct OnNew {
    /// `None` opens the terminal as always. A command is run by `sh -c` in the
    /// space's folder, with `SPACE_ID`, `SPACE_DIR` and `SPACE_TAB` set, and
    /// `""` opens nothing at all, an empty space or tab.
    pub command: Option<String>,
    #[serde(flatten)]
    unknown: Unknown,
}

/// `[terminal]`: what runs inside new terminals (`space shell`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Terminal {
    /// A command your shell runs through, such as `["space", "rex", "shell"]`
    /// or `["ssh", "-t", "hal-1"]`. It gets no arguments for a plain terminal
    /// (start your shell there), and `-- <argv...>` for a command to run in
    /// that shell. Skipped by `--exec` and by restores that resume a command.
    #[serde(deserialize_with = "deserialize_wrapper")]
    pub wrapper: Option<Vec<String>>,
    #[serde(flatten)]
    unknown: Unknown,
}

fn deserialize_wrapper<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Vec<String>>, D::Error> {
    let argv: Option<Vec<String>> = Option::deserialize(deserializer)?;
    if let Some(ref argv) = argv
        && argv.first().is_none_or(|arg| arg.trim().is_empty())
    {
        return Err(serde::de::Error::custom(
            "terminal.wrapper must be a non-empty command array (e.g. [\"space\", \"rex\", \"shell\"])",
        ));
    }
    Ok(argv)
}

/// `[restore]`: whether your spaces open again after a restart. What comes back
/// isn't configurable: everything that can.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Restore {
    /// Whether the plugin opens your last spaces again after a restart. `space
    /// restore` does either way. 0.4.0 called it `auto`.
    #[serde(alias = "auto")]
    pub enabled: bool,
    /// The programs a restart opens again in the terminals that were running
    /// them, as their command names (`nvim`), without what they were given.
    pub programs: Vec<String>,
    #[serde(flatten)]
    unknown: Unknown,
}

impl Default for Restore {
    fn default() -> Self {
        Self {
            enabled: true,
            programs: [
                "nvim",
                "vim",
                "hx",
                "lazygit",
                "lazydocker",
                "btop",
                "htop",
                "top",
                "yazi",
            ]
            .map(String::from)
            .to_vec(),
            unknown: Unknown::new(),
        }
    }
}

/// `[sounds]`: whether to play them, and files in place of the defaults.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Sounds {
    pub enabled: bool,
    /// When an agent finishes while you aren't looking.
    pub done: Option<String>,
    /// When an agent starts waiting for you.
    pub waiting: Option<String>,
    #[serde(flatten)]
    unknown: Unknown,
}

impl Config {
    /// Reads the config file, or the defaults when there is none.
    pub fn load() -> Result<Self> {
        Self::load_from(&paths::config_file())
    }

    /// Reads the config file, warning and falling back to defaults when it
    /// can't be read.
    pub fn load_or_default() -> Self {
        Self::load().unwrap_or_else(|e| {
            eprintln!("space: warning: {e:#}");
            Self::default()
        })
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut config: Self = toml::from_str(&text)
                    .with_context(|| format!("can't read {}", paths::tilde(path)))?;
                for setting in config.unknown() {
                    eprintln!(
                        "space: warning: there's no setting '{setting}', in {}",
                        paths::tilde(path)
                    );
                }
                for warning in config.menu.clean(path) {
                    eprintln!("space: warning: {warning}");
                }
                for warning in config.monitors.clean(path) {
                    eprintln!("space: warning: {warning}");
                }
                Ok(config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("can't read {}", paths::tilde(path))),
        }
    }

    /// The settings that aren't ours, as `sounds.bell`.
    fn unknown(&self) -> Vec<String> {
        let mut out: Vec<String> = [
            ("", &self.unknown),
            ("terminal.", &self.terminal.unknown),
            ("restore.", &self.restore.unknown),
            ("sounds.", &self.sounds.unknown),
            ("new_space.", &self.new_space.unknown),
            ("new_tab.", &self.new_tab.unknown),
            ("menu.", &self.menu.unknown),
            ("monitors.", &self.monitors.unknown),
        ]
        .into_iter()
        .flat_map(|(table, unknown)| unknown.keys().map(move |key| format!("{table}{key}")))
        .collect();
        for (section, entries) in [
            ("menu.space", &self.menu.space),
            ("menu.tab", &self.menu.tab),
        ] {
            for (i, entry) in entries.iter().enumerate() {
                for key in entry.unknown.keys() {
                    out.push(format!("{section}[{i}].{key}"));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        Config::load_from(&path)
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(&dir.path().join("config.toml")).unwrap();
        let restore = config.restore;
        assert!(restore.enabled);
        assert!(!config.sounds.enabled, "no new noises unless you ask");
        assert_eq!(config.terminal.wrapper, None);
    }

    #[test]
    fn reads_terminal_wrapper() {
        let config = read("[terminal]\nwrapper = [\"space\", \"rex\", \"shell\"]\n").unwrap();
        assert_eq!(
            config.terminal.wrapper,
            Some(vec!["space".into(), "rex".into(), "shell".into()])
        );
        assert!(read("[terminal]\nwrapper = []\n").is_err());
        assert!(read("[terminal]\nwrapper = [\"\"]\n").is_err());
        assert!(read("[terminal]\nwrapper = \"space-rex\"\n").is_err());
    }

    #[test]
    fn reads_restore() {
        let config = read("[restore]\nenabled = false\n").unwrap();
        assert!(!config.restore.enabled);
        let config = read("[restore]\nauto = false\n").unwrap();
        assert!(!config.restore.enabled, "0.4.0's name still works");
        assert!(config.unknown().is_empty());
        let config = read("[restore]\nprograms = [\"lazygit\"]\n").unwrap();
        assert_eq!(config.restore.programs, ["lazygit"]);
        assert!(
            Config::default()
                .restore
                .programs
                .contains(&"nvim".to_string())
        );
    }

    #[test]
    fn reads_sounds() {
        let sounds = read("[sounds]\nenabled = true\ndone = \"~/ding.oga\"\n")
            .unwrap()
            .sounds;
        assert!(sounds.enabled);
        assert_eq!(sounds.done.as_deref(), Some("~/ding.oga"));
        assert_eq!(sounds.waiting, None);
    }

    #[test]
    fn reads_what_a_new_space_or_tab_opens_with() {
        let config = read("").unwrap();
        assert_eq!(config.new_space.command, None, "unset opens the terminal");
        assert_eq!(config.new_tab.command, None);

        let config = read(
            "[new_space]\ncommand = \"space terminal -- claude\"\n\
             [new_tab]\ncommand = \"\"\n",
        )
        .unwrap();
        assert_eq!(
            config.new_space.command.as_deref(),
            Some("space terminal -- claude")
        );
        assert_eq!(
            config.new_tab.command.as_deref(),
            Some(""),
            "empty is not unset"
        );

        let config = read("[new_tab]\ncmd = \"x\"\n").unwrap();
        assert_eq!(config.new_tab.command, None);
        assert_eq!(config.unknown(), ["new_tab.cmd"]);
        assert!(read("[new_space]\ncommand = 3\n").is_err());
    }

    #[test]
    fn unknown_settings_leave_the_others_be() {
        let config = read(
            "roots = [\"~/dev\"]\n\
             [terminal]\nfont = \"mono\"\n\
             [restore]\nenabled = false\nbrowsers = false\n\
             [sounds]\nenabled = true\nbell = { a = 1.5 }\n\
             [icons]\nsize = 2\n",
        )
        .unwrap();
        assert!(!config.restore.enabled);
        assert!(config.sounds.enabled);
        assert_eq!(
            config.unknown(),
            [
                "icons",
                "roots",
                "terminal.font",
                "restore.browsers",
                "sounds.bell",
            ]
        );

        // A value of the wrong kind is still a mistake.
        assert!(read("[sounds]\nenabled = \"no\"\n").is_err());
    }

    #[test]
    fn reads_custom_menu_entries() {
        let config = read(
            "[[menu.space]]\n\
             label = \"Open folder\"\n\
             icon = \"󰉋\"\n\
             when = \"!meta.group\"\n\
             command = \"xdg-open \\\"$SPACE_DIR\\\"\"\n\
             \n\
             [[menu.space]]\n\
             label = \"Remove worktree\"\n\
             when = \"meta.worktree\"\n\
             command = \"space-worktree rm\"\n\
             \n\
             [[menu.space]]\n\
             label = \"Bad when\"\n\
             when = \"worktree\"\n\
             command = \"true\"\n\
             \n\
             [[menu.space]]\n\
             label = \"Missing command\"\n\
             \n\
             [[menu.space]]\n\
             command = \"echo no-label\"\n\
             \n\
             [[menu.tab]]\n\
             label = \"Open terminal here\"\n\
             icon = \"  \"\n\
             when = \"  \"\n\
             command = \"space terminal -s \\\"$SPACE_ID\\\"\"\n",
        )
        .unwrap();
        assert_eq!(config.menu.space.len(), 2);
        assert_eq!(config.menu.space[0].label, "Open folder");
        assert_eq!(config.menu.space[0].icon.as_deref(), Some("󰉋"));
        assert_eq!(config.menu.space[0].when.as_deref(), Some("!meta.group"));
        assert_eq!(config.menu.space[0].command, "xdg-open \"$SPACE_DIR\"");
        assert_eq!(config.menu.space[1].label, "Remove worktree");
        assert_eq!(config.menu.space[1].when.as_deref(), Some("meta.worktree"));

        assert_eq!(config.menu.tab.len(), 1);
        assert_eq!(config.menu.tab[0].label, "Open terminal here");
        assert_eq!(config.menu.tab[0].icon, None);
        assert_eq!(config.menu.tab[0].when, None);

        assert!(valid_when("meta.worktree"));
        assert!(valid_when("!meta.group"));
        assert!(valid_when("meta.herdr.machine=hal-1"));
        assert!(!valid_when("meta."));
        assert!(!valid_when("meta.=x"));
        assert!(!valid_when("worktree"));
        assert!(!valid_when("meta.bad key"));

        let extra: Config = toml::from_str(
            "[menu]\nfoo = 1\n[[menu.space]]\nlabel = \"X\"\ncommand = \"true\"\nbar = 2\n",
        )
        .unwrap();
        assert_eq!(extra.unknown(), ["menu.foo", "menu.space[0].bar"]);

        assert!(read("[[menu.space]]\nlabel = 42\ncommand = \"true\"\n").is_err());
    }

    #[test]
    fn reads_monitor_settings() {
        let defaults = read("").unwrap();
        assert!(!defaults.monitors.independent);
        assert!(defaults.monitors.ignore.is_empty());

        let config = read("[monitors]\nindependent = true\nignore = [\" eDP-1 \", \"\", \"eDP-1\", \"HDMI-A-1\"]\n")
            .unwrap();
        assert!(config.monitors.independent);
        assert_eq!(config.monitors.ignore, ["eDP-1", "HDMI-A-1"]);

        assert!(config.monitors.is_ignored("eDP-1", &["DP-1", "eDP-1"]));
        assert!(!config.monitors.is_ignored("DP-1", &["DP-1", "eDP-1"]));
        // When every connected monitor is ignored (e.g. an undocked laptop),
        // Spaces stays active so you are never locked out.
        assert!(!config.monitors.is_ignored("eDP-1", &["eDP-1"]));
        assert!(!config.monitors.is_ignored("eDP-1", &["eDP-1", "HDMI-A-1"]));

        let extra: Config = toml::from_str("[monitors]\nfoo = true\n").unwrap();
        assert_eq!(extra.unknown(), ["monitors.foo"]);
        assert!(read("[monitors]\nindependent = \"yes\"\n").is_err());
    }
}
