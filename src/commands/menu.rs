//! Custom menu entries (`space menu run <space|tab> <index> <target>`),
//! configured in `config.toml` under `[[menu.space]]` and `[[menu.tab]]`.

use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::config::Config;
use crate::context;
use crate::hypr::Hypr;
use crate::live;
use crate::name::{self, HOME};
use crate::paths;
use crate::terminal;

/// Which right-click menu a custom entry belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    Space,
    Tab,
}

impl MenuKind {
    fn as_str(self) -> &'static str {
        match self {
            MenuKind::Space => "space",
            MenuKind::Tab => "tab",
        }
    }
}

/// Runs custom menu entry `index` from `config.toml` against `target` (a space
/// id/name for `Space`, or a tab id for `Tab`).
///
/// When `label` is given, bails if the entry at `index` no longer has that
/// label (e.g. `config.toml` was edited while the menu was open).
///
/// The command runs with `sh -c`, detached, with `SPACE_ID` and `SPACE_DIR`
/// set (and `SPACE_TAB` for a tab's menu). `SPACE_DIR` is the space's reported
/// folder, even when remote. The command runs in it when it's a local folder
/// on this computer (`Row::local_folder`), else in `$HOME`.
pub fn run(kind: MenuKind, index: usize, target: String, label: Option<String>) -> Result<()> {
    let config = Config::load()?;
    let entries = match kind {
        MenuKind::Space => &config.menu.space,
        MenuKind::Tab => &config.menu.tab,
    };
    let entry = entries
        .get(index)
        .ok_or_else(|| anyhow::anyhow!("no custom {} menu entry #{index}", kind.as_str()))?;
    if let Some(expected) = label.as_deref()
        && entry.label != expected
    {
        bail!(
            "custom {} menu entry #{index} changed (expected '{expected}', found '{}')",
            kind.as_str(),
            entry.label
        );
    }

    let hypr = Hypr::from_env()?;
    let (rows, _) = live::load_rows(Some(&hypr))?;

    let (space_id, tab_id) = match kind {
        MenuKind::Space => {
            let space_id = live::resolve(&rows, &target)?;
            if space_id == HOME {
                bail!("'home' has no space menu");
            }
            (space_id, None)
        }
        MenuKind::Tab => {
            let (space_id, key) = name::parse_tab_id(&target).with_context(|| {
                format!("'{target}' isn't a tab: give its id, as `space ls --json` shows it")
            })?;
            let row = rows.iter().find(|r| r.id == space_id);
            if !row
                .and_then(|r| r.workspaces.as_deref())
                .is_some_and(|open| open.contains(&key))
            {
                bail!("there's no tab {}", name::tab_id(space_id, key));
            }
            let space_id = space_id.to_string();
            let tab_id = name::tab_id(&space_id, key);
            (space_id, Some(tab_id))
        }
    };

    let row = rows.iter().find(|r| r.id == space_id);
    let space_dir = row
        .and_then(|r| r.folder.as_ref())
        .map(|f| f.path().to_path_buf())
        .unwrap_or_else(paths::home);
    let cwd = row
        .and_then(live::Row::local_folder)
        .map_or_else(paths::home, Path::to_path_buf);
    let space_dir_str = space_dir.to_string_lossy();
    let mut env: Vec<(&str, &str)> = vec![
        (context::SPACE_ID_ENV, space_id.as_str()),
        (context::SPACE_DIR_ENV, space_dir_str.as_ref()),
    ];
    if let Some(tab) = tab_id.as_deref() {
        env.push((context::SPACE_TAB_ENV, tab));
    }

    terminal::launch_env(&entry.command, &cwd, &env)
}
