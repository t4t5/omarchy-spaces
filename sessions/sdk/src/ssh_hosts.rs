//! The hosts named in `~/.ssh/config`, for session providers that connect over
//! SSH (such as `space-rex host discover`). Only `Host` lines name them: this
//! reads those (following `Include`) and asks `ssh -G` what each resolves to,
//! so the rest of the config means what ssh says it does.

use std::env;
use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;

use crate::protocol::DiscoveredHost;

/// How deep `Include`s may nest, as ssh allows.
const MAX_DEPTH: usize = 16;

/// Upper bound on concurrent `ssh -G` probes so large SSH configs don't spawn
/// hundreds of processes at once.
const MAX_CONCURRENCY: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SshHost {
    /// What the config calls it, and what to give `ssh`.
    pub name: String,
    /// Who it logs in as, from `ssh -G`.
    pub user: String,
    /// The address it reaches, from `ssh -G`.
    pub hostname: String,
    pub port: u16,
}

impl SshHost {
    /// Converts this resolved SSH host into a neutral [`DiscoveredHost`] for
    /// Spaces' "Add a host" dialog, leaving out `user@` when it matches
    /// `local_user` and `:port` when it is 22.
    pub fn to_discovered(&self, local_user: &str) -> DiscoveredHost {
        let who = if !self.user.is_empty() && self.user != local_user {
            format!("{}@", self.user)
        } else {
            String::new()
        };
        let host = if self.hostname.is_empty() {
            self.name.as_str()
        } else {
            self.hostname.as_str()
        };
        let port = if self.port != 22 {
            format!(":{}", self.port)
        } else {
            String::new()
        };
        DiscoveredHost {
            name: self.name.clone(),
            target: self.name.clone(),
            detail: format!("{who}{host}{port}"),
        }
    }
}

/// Discovers the hosts in `~/.ssh/config` as neutral [`DiscoveredHost`] entries
/// ready to print as JSON for a provider's `hosts.discover` command.
pub fn discover_ssh_hosts() -> Vec<DiscoveredHost> {
    let local_user = env::var("USER").unwrap_or_default();
    let config = home().join(".ssh/config");
    resolve(names(&config))
        .into_iter()
        .map(|h| h.to_discovered(&local_user))
        .collect()
}

/// The concrete names on `Host` lines in `config` and the files it includes,
/// without patterns (`*`, `?`, `!`) and without repeats.
pub fn names(config: &Path) -> Vec<String> {
    let mut out = Vec::new();
    read(config, 0, &mut out);
    out
}

fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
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
        home().join(rest)
    } else if Path::new(arg).is_absolute() {
        PathBuf::from(arg)
    } else {
        home().join(".ssh").join(arg)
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

/// What each name resolves to, asking `ssh -G` with bounded concurrency and
/// preserving the original order.
pub fn resolve(names: Vec<String>) -> Vec<SshHost> {
    resolve_with(names, MAX_CONCURRENCY, resolve_one)
}

fn resolve_with<F>(names: Vec<String>, max_workers: usize, resolver: F) -> Vec<SshHost>
where
    F: Fn(String) -> SshHost + Sync,
{
    let count = names.len();
    if count == 0 {
        return Vec::new();
    }
    let workers = max_workers.max(1).min(count);
    let next = AtomicUsize::new(0);
    let mut slots: Vec<Option<SshHost>> = vec![None; count];

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let names = &names;
            let next = &next;
            let resolver = &resolver;
            handles.push(scope.spawn(move || {
                let mut results = Vec::new();
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= names.len() {
                        break;
                    }
                    results.push((idx, resolver(names[idx].clone())));
                }
                results
            }));
        }
        for handle in handles {
            if let Ok(results) = handle.join() {
                for (idx, host) in results {
                    slots[idx] = Some(host);
                }
            }
        }
    });

    slots.into_iter().flatten().collect()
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
    fn parses_ssh_g_output_and_formats_discovered_detail() {
        let text = "host vps\nuser me\nhostname 192.0.2.10\nport 2222\nuserknownhostsfile ~/.ssh/known_hosts\n";
        let host = parse_resolved("vps".into(), text);
        assert_eq!(
            host,
            SshHost {
                name: "vps".into(),
                user: "me".into(),
                hostname: "192.0.2.10".into(),
                port: 2222,
            }
        );
        assert_eq!(
            host.to_discovered("me"),
            DiscoveredHost {
                name: "vps".into(),
                target: "vps".into(),
                detail: "192.0.2.10:2222".into(),
            }
        );
        assert_eq!(
            host.to_discovered("other"),
            DiscoveredHost {
                name: "vps".into(),
                target: "vps".into(),
                detail: "me@192.0.2.10:2222".into(),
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

    #[test]
    fn bounded_resolve_preserves_order() {
        let input: Vec<String> = (0..20).map(|i| format!("host-{i}")).collect();
        let out = resolve_with(input.clone(), 4, |name| SshHost {
            hostname: format!("{name}.internal"),
            user: "u".into(),
            port: 22,
            name,
        });
        let got: Vec<String> = out.into_iter().map(|h| h.name).collect();
        assert_eq!(got, input);
    }
}
