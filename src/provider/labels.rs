//! Keeps session provider labels in sync with what each space is called
//! (`live::Row::label`: its custom name, or else its anchor terminal's folder).
//!
//! Spaces is the single source of truth (one-way sync): whenever a space's
//! label changes, `space watch` pushes the new label to its session provider on
//! a dedicated worker thread so a slow or unreachable daemon never stalls the
//! bar or sidebar. Failed pushes are retried with capped backoff until they
//! succeed or the space closes.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use anyhow::Result;

use super::by_name;

/// Initial retry wait after a failed provider rename.
const RETRY_MIN: Duration = Duration::from_secs(2);
/// Cap on retry backoff when a provider stays down or a session is gone.
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Desired provider label for one space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub provider: String,
    pub label: String,
}

/// Desired provider labels for all spaces backed by a non-local session
/// provider, by space id.
pub type Spaces = HashMap<String, Wanted>;

/// The watch's handle to the background label-sync worker. The worker thread
/// is spawned lazily on the first non-empty update, so `local` users pay zero
/// overhead.
#[derive(Default)]
pub struct Labels {
    send: Option<Sender<Spaces>>,
    last: Spaces,
}

impl Labels {
    /// Updates what each provider space should be called. No-op if unchanged.
    pub fn set(&mut self, spaces: Spaces) {
        if spaces == self.last {
            return;
        }
        let send = self.send.get_or_insert_with(spawn_worker);
        // If the worker exited, leave labels alone rather than crashing watch.
        let _ = send.send(spaces.clone());
        self.last = spaces;
    }
}

fn spawn_worker() -> Sender<Spaces> {
    let (send, receive) = mpsc::channel::<Spaces>();
    std::thread::spawn(move || {
        let mut sync = Sync::default();
        let mut retry = RETRY_MIN;
        let mut push = |space_id: &str, wanted: &Wanted| {
            by_name(&wanted.provider)?.space_rename(space_id, Some(&wanted.label))
        };
        loop {
            let received = if sync.behind() {
                receive.recv_timeout(retry)
            } else {
                receive.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            let mut latest = match received {
                Ok(spaces) => Some(spaces),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // Coalesce bursty updates and only push the newest snapshot.
            for newer in receive.try_iter() {
                latest = Some(newer);
            }
            if let Some(spaces) = latest {
                sync.want(spaces);
                retry = RETRY_MIN;
            }
            sync.catch_up(&mut push);
            retry = if sync.behind() {
                retry.saturating_mul(2).min(RETRY_MAX)
            } else {
                RETRY_MIN
            };
        }
    });
    send
}

/// Tracks what each space should be called vs. what was last pushed to its
/// provider.
#[derive(Default)]
struct Sync {
    wanted: Spaces,
    pushed: Spaces,
    warned: HashSet<String>,
}

impl Sync {
    fn want(&mut self, spaces: Spaces) {
        self.pushed.retain(|id, _| spaces.contains_key(id));
        self.warned.retain(|id| spaces.contains_key(id));
        self.wanted = spaces;
    }

    fn behind(&self) -> bool {
        self.wanted
            .iter()
            .any(|(id, wanted)| self.pushed.get(id) != Some(wanted))
    }

    fn catch_up(&mut self, push: &mut impl FnMut(&str, &Wanted) -> Result<()>) {
        for (id, wanted) in &self.wanted {
            if self.pushed.get(id) == Some(wanted) {
                continue;
            }
            match push(id, wanted) {
                Ok(()) => {
                    self.pushed.insert(id.clone(), wanted.clone());
                    self.warned.remove(id);
                }
                Err(e) => {
                    if self.warned.insert(id.clone()) {
                        eprintln!(
                            "space: warning: can't rename {id} on {}: {e:#}",
                            wanted.provider
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    fn wanted(provider: &str, label: &str) -> Wanted {
        Wanted {
            provider: provider.into(),
            label: label.into(),
        }
    }

    fn spaces(items: Vec<(&str, Wanted)>) -> Spaces {
        items
            .into_iter()
            .map(|(id, w)| (id.to_string(), w))
            .collect()
    }

    fn catch_up(sync: &mut Sync) -> Vec<String> {
        let mut calls = Vec::new();
        sync.catch_up(&mut |id: &str, w: &Wanted| {
            calls.push(format!("{id}({}):{}", w.provider, w.label));
            Ok(())
        });
        calls.sort();
        calls
    }

    #[test]
    fn pushes_only_changed_labels_per_provider() {
        let mut sync = Sync::default();
        sync.want(spaces(vec![
            ("s1", wanted("alpha", "web")),
            ("s2", wanted("beta", "api")),
        ]));
        assert_eq!(catch_up(&mut sync), ["s1(alpha):web", "s2(beta):api"]);
        assert!(!sync.behind());
        assert!(catch_up(&mut sync).is_empty());

        // Only s1 changed (e.g. shell cd'd to a new project).
        sync.want(spaces(vec![
            ("s1", wanted("alpha", "rencal")),
            ("s2", wanted("beta", "api")),
        ]));
        assert!(sync.behind());
        assert_eq!(catch_up(&mut sync), ["s1(alpha):rencal"]);
        assert!(!sync.behind());
    }

    #[test]
    fn retries_failed_push_and_prunes_closed_spaces() {
        let mut sync = Sync::default();
        sync.want(spaces(vec![
            ("s1", wanted("alpha", "web")),
            ("s2", wanted("alpha", "api")),
        ]));
        sync.catch_up(&mut |id: &str, _: &Wanted| {
            if id == "s1" {
                bail!("provider is down");
            }
            Ok(())
        });
        assert!(sync.behind());
        assert!(sync.warned.contains("s1"));
        assert!(!sync.warned.contains("s2"));

        // Retry only re-sends s1, and clears its warning on success.
        assert_eq!(catch_up(&mut sync), ["s1(alpha):web"]);
        assert!(!sync.behind());
        assert!(sync.warned.is_empty());

        // Closed space is forgotten cleanly.
        sync.want(spaces(vec![("s2", wanted("alpha", "api"))]));
        assert!(!sync.behind());
        assert!(!sync.pushed.contains_key("s1"));
    }
}
