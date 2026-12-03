//! The hosts named in your ssh config, for the sidebar's "Add a machine"
//! dialog (`space ssh-hosts`). Only `Host` lines name them: Spaces reads those
//! (following `Include`) and asks `ssh -G` what each resolves to, so the rest
//! of the config means what ssh says it does.

use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Result;
use serde::Serialize;

use crate::paths;

/// How deep `Include`s may nest, as ssh allows.
const MAX_DEPTH: usize = 16;

#[derive(Debug, PartialEq, Serialize)]
pub struct SshHost {
    /// What the config calls it, and what to give `ssh`.
    pub name: String,
    /// Who it logs in as, from `ssh -G`.
    pub user: String,
    /// The address it reaches, from `ssh -G`.
    pub hostname: String,
    pub port: u16,
}

/// Prints the hosts in `~/.ssh/config` as a JSON array, in the order the
/// config names them.
pub fn print() -> Result<()> {
    let config = paths::home().join(".ssh/config");
    let hosts = resolve(names(&config));
    println!("{}", serde_json::to_string(&hosts)?);
    Ok(())
}

/// The concrete names on `Host` lines in `config` and the files it includes,
/// without patterns (`*`, `?`, `!`) and without repeats.
pub fn names(config: &Path) -> Vec<String> {
    let mut out = Vec::new();
    read(config, 0, &mut out);
    out
}

fn read(file: &Path, depth: usize, out: &mut Vec<String>) {
    let Ok(text) = fs::read_to_string(file) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (keyword, rest) = line
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or((line, ""));
        let args = rest
            .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
            .split_whitespace()
            .map(|arg| arg.trim_matches('"'));
        if keyword.eq_ignore_ascii_case("host") {
            for name in args {
                let pattern = name.contains(['*', '?', '!']);
                if !pattern && !name.is_empty() && !out.iter().any(|n| n == name) {
                    out.push(name.to_string());
                }
            }
        } else if keyword.eq_ignore_ascii_case("include") && depth < MAX_DEPTH {
            for arg in args {
                for path in glob(&include_path(arg)) {
                    read(&path, depth + 1, out);
                }
            }
        }
    }
}

/// Where an `Include` points: `~` is home, and a relative path is in `~/.ssh`.
fn include_path(arg: &str) -> PathBuf {
    if let Some(rest) = arg.strip_prefix("~/") {
        paths::home().join(rest)
    } else if Path::new(arg).is_absolute() {
        PathBuf::from(arg)
    } else {
        paths::home().join(".ssh").join(arg)
    }
}

/// The files `pattern` matches, sorted, as ssh reads them.
fn glob(pattern: &Path) -> Vec<PathBuf> {
    let Ok(c_pattern) = CString::new(pattern.as_os_str().as_encoded_bytes()) else {
        return Vec::new();
    };
    let mut found: libc::glob_t = unsafe { std::mem::zeroed() };
    let mut out = Vec::new();
    // SAFETY: `found` is zeroed and freed with globfree whatever glob returns;
    // its paths are read only while it lives.
    unsafe {
        if libc::glob(c_pattern.as_ptr(), 0, None, &mut found) == 0 {
            for i in 0..found.gl_pathc {
                let path = *found.gl_pathv.add(i);
                if !path.is_null() {
                    let bytes = CStr::from_ptr(path).to_bytes();
                    out.push(PathBuf::from(String::from_utf8_lossy(bytes).into_owned()));
                }
            }
        }
        libc::globfree(&mut found);
    }
    out
}

/// What each name resolves to, asking `ssh -G` about them all at once.
fn resolve(names: Vec<String>) -> Vec<SshHost> {
    let asks: Vec<_> = names
        .into_iter()
        .map(|name| std::thread::spawn(move || resolve_one(name)))
        .collect();
    asks.into_iter().filter_map(|ask| ask.join().ok()).collect()
}

fn resolve_one(name: String) -> SshHost {
    let output = Command::new("ssh")
        .args(["-G", "--", &name])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let text = match output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
        _ => String::new(),
    };
    parse_resolved(name, &text)
}

/// A host from `ssh -G`'s `keyword value` lines, the name standing in for
/// what it doesn't say.
fn parse_resolved(name: String, text: &str) -> SshHost {
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    SshHost {
        user: value("user").unwrap_or_default().to_string(),
        hostname: value("hostname").unwrap_or(&name).to_string(),
        port: value("port").and_then(|p| p.parse().ok()).unwrap_or(22),
        name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_concrete_host_names_through_includes() {
        let dir = tempfile::tempdir().unwrap();
        let more = dir.path().join("more.d");
        fs::create_dir(&more).unwrap();
        fs::write(more.join("a.conf"), "Host included\n  User me\n").unwrap();
        let config = dir.path().join("config");
        fs::write(
            &config,
            format!(
                "# Host commented\nHost example.com\n  User git\n\nHost=nas.local web-git\nhost \"quoted\"\nHost * !bad\nHost web-?\nHost example.com\nInclude {}/*.conf\nMatch host x\n",
                more.display()
            ),
        )
        .unwrap();
        assert_eq!(
            names(&config),
            ["example.com", "nas.local", "web-git", "quoted", "included"]
        );
        assert!(names(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn parses_ssh_g_output() {
        let text = "host vps\nuser me\nhostname 192.0.2.10\nport 2222\nuserknownhostsfile ~/.ssh/known_hosts\n";
        assert_eq!(
            parse_resolved("vps".into(), text),
            SshHost {
                name: "vps".into(),
                user: "me".into(),
                hostname: "192.0.2.10".into(),
                port: 2222,
            }
        );
        assert_eq!(
            parse_resolved("box".into(), ""),
            SshHost {
                name: "box".into(),
                user: String::new(),
                hostname: "box".into(),
                port: 22,
            }
        );
    }
}
