//! Decides which processes to capture.
//!
//! Windows can only capture "this process and everything it launched". So the
//! rule that keeps music out is: never capture a process tree that contains a
//! music app, even if that costs the audio of the app that launched it.

use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    /// Executable file name, lower case, e.g. `spotify.exe`.
    pub name: String,
    /// Creation time; 0 when it could not be read.
    pub created: u64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Root process ids to capture (each one including its children).
    pub capture: BTreeSet<u32>,
    /// Apps that are playing audio, for the menu (lower-case exe names).
    pub apps: BTreeSet<String>,
    /// Apps left out of the mix because they launched a music app.
    pub skipped: BTreeSet<String>,
}

const MAX_DEPTH: usize = 64;

/// The parent of `pid`, if it is still alive and really is the parent. Windows
/// reuses process ids, so a "parent" created after its child is an impostor.
fn parent<'a>(procs: &'a HashMap<u32, Proc>, pid: u32) -> Option<&'a Proc> {
    let me = procs.get(&pid)?;
    if me.ppid == 0 || me.ppid == pid {
        return None;
    }
    let p = procs.get(&me.ppid)?;
    if p.created != 0 && me.created != 0 && p.created > me.created {
        return None;
    }
    Some(p)
}

/// `pid`'s ancestors, nearest first.
fn ancestors(procs: &HashMap<u32, Proc>, pid: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut current = pid;
    while let Some(p) = parent(procs, current) {
        if chain.contains(&p.pid) || p.pid == pid || chain.len() >= MAX_DEPTH {
            break;
        }
        chain.push(p.pid);
        current = p.pid;
    }
    chain
}

/// The top of the run of same-named processes above `pid`. Browsers and
/// Electron apps play audio from a helper process; capturing from the top
/// process covers every helper, including ones started later.
fn app_root(procs: &HashMap<u32, Proc>, pid: u32) -> u32 {
    let Some(me) = procs.get(&pid) else { return pid };
    let mut root = pid;
    for a in ancestors(procs, pid) {
        if procs[&a].name == me.name {
            root = a;
        } else {
            break;
        }
    }
    root
}

/// Work out what to capture.
///
/// * `session_pids`: processes that currently have an audio session.
/// * `music`: exe names the user marked as music.
/// * `ignore`: exe names never captured and never listed (the streaming app).
/// * `self_pid`: this program, which must never capture itself.
pub fn plan(
    procs: &HashMap<u32, Proc>,
    session_pids: &[u32],
    music: &HashSet<String>,
    ignore: &HashSet<String>,
    self_pid: u32,
) -> Plan {
    let banned = |p: &Proc| p.pid == self_pid || music.contains(&p.name) || ignore.contains(&p.name);

    // Every ancestor of a banned process is "tainted": capturing its tree
    // would capture the banned process too.
    let mut tainted: HashSet<u32> = HashSet::new();
    for p in procs.values().filter(|p| banned(p)) {
        tainted.extend(ancestors(procs, p.pid));
    }

    let mut out = Plan::default();
    let mut roots: BTreeSet<u32> = BTreeSet::new();

    for &pid in session_pids {
        let Some(p) = procs.get(&pid) else { continue };
        if pid == self_pid {
            continue;
        }
        let chain = ancestors(procs, pid);
        let hidden = |q: &Proc| q.pid == self_pid || ignore.contains(&q.name);
        if hidden(p) || chain.iter().any(|a| hidden(&procs[a])) {
            continue;
        }
        out.apps.insert(p.name.clone());
        if banned(p) || chain.iter().any(|a| banned(&procs[a])) {
            continue;
        }
        let root = app_root(procs, pid);
        if tainted.contains(&root) {
            // Fall back to the process itself if that is safe.
            if tainted.contains(&pid) {
                out.skipped.insert(p.name.clone());
            } else {
                roots.insert(pid);
            }
        } else {
            roots.insert(root);
        }
    }

    // Drop roots already covered by another root above them.
    for &r in &roots {
        if !ancestors(procs, r).iter().any(|a| roots.contains(a)) {
            out.capture.insert(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(u32, u32, &str)]) -> HashMap<u32, Proc> {
        rows.iter()
            .map(|&(pid, ppid, name)| {
                (pid, Proc { pid, ppid, name: name.to_string(), created: pid as u64 })
            })
            .collect()
    }

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    const SELF: u32 = 9000;

    #[test]
    fn captures_ordinary_apps_and_skips_music() {
        let procs = table(&[
            (1, 0, "explorer.exe"),
            (10, 1, "game.exe"),
            (20, 1, "spotify.exe"),
            (21, 20, "spotify.exe"),
            (30, 1, "discord.exe"),
        ]);
        let p = plan(&procs, &[10, 21, 30], &set(&["spotify.exe"]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([10, 30]));
        assert_eq!(
            p.apps,
            BTreeSet::from(["game.exe".into(), "spotify.exe".into(), "discord.exe".into()])
        );
        assert!(p.skipped.is_empty());
    }

    #[test]
    fn captures_from_top_of_same_named_run() {
        let procs = table(&[
            (1, 0, "explorer.exe"),
            (40, 1, "chrome.exe"),
            (41, 40, "chrome.exe"),
            (42, 40, "chrome.exe"),
        ]);
        let p = plan(&procs, &[41, 42], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([40]));
    }

    #[test]
    fn music_helper_process_is_excluded_by_its_parent_name() {
        let procs = table(&[(50, 0, "tidal.exe"), (51, 50, "tidalplayer.exe")]);
        let p = plan(&procs, &[51], &set(&["tidal.exe"]), &set(&[]), SELF);
        assert!(p.capture.is_empty());
    }

    #[test]
    fn launcher_of_a_music_app_is_skipped() {
        // streamdeck.exe launched spotify.exe and also plays its own sounds.
        let procs = table(&[
            (60, 0, "streamdeck.exe"),
            (61, 60, "spotify.exe"),
            (70, 0, "game.exe"),
        ]);
        let p = plan(&procs, &[60, 61, 70], &set(&["spotify.exe"]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([70]));
        assert_eq!(p.skipped, BTreeSet::from(["streamdeck.exe".into()]));
    }

    #[test]
    fn launcher_is_skipped_even_when_music_app_is_silent() {
        let procs = table(&[(60, 0, "streamdeck.exe"), (61, 60, "spotify.exe")]);
        let p = plan(&procs, &[60], &set(&["spotify.exe"]), &set(&[]), SELF);
        assert!(p.capture.is_empty());
    }

    #[test]
    fn child_under_tainted_same_named_root_is_captured_alone() {
        // launcher.exe -> launcher.exe (audio) and launcher.exe -> spotify.exe
        let procs = table(&[
            (80, 0, "launcher.exe"),
            (81, 80, "launcher.exe"),
            (82, 80, "spotify.exe"),
        ]);
        let p = plan(&procs, &[81], &set(&["spotify.exe"]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([81]));
    }

    #[test]
    fn nested_apps_are_captured_once() {
        let procs = table(&[(90, 0, "steam.exe"), (91, 90, "game.exe")]);
        let p = plan(&procs, &[90, 91], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([90]));
    }

    #[test]
    fn ignored_apps_and_self_are_hidden() {
        let procs = table(&[
            (100, 0, "streamlabs obs.exe"),
            (101, 100, "obs64.exe"),
            (SELF, 0, "one-thing.exe"),
            (110, 0, "game.exe"),
        ]);
        let p = plan(
            &procs,
            &[100, 101, SELF, 110],
            &set(&[]),
            &set(&["streamlabs obs.exe"]),
            SELF,
        );
        assert_eq!(p.capture, BTreeSet::from([110]));
        assert_eq!(p.apps, BTreeSet::from(["game.exe".into()]));
    }

    #[test]
    fn reused_parent_pid_is_not_an_ancestor() {
        // 120's recorded parent id is 500, but the process now holding 500 was
        // created later, so it is unrelated.
        let mut procs = table(&[(120, 500, "game.exe"), (500, 0, "spotify.exe")]);
        procs.get_mut(&120).unwrap().created = 10;
        procs.get_mut(&500).unwrap().created = 99;
        let p = plan(&procs, &[120], &set(&["spotify.exe"]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([120]));
    }

    #[test]
    fn parent_cycles_terminate() {
        // Cannot really happen, but unknown creation times must not hang us.
        let mut procs = table(&[(130, 131, "a.exe"), (131, 130, "b.exe")]);
        for p in procs.values_mut() {
            p.created = 0;
        }
        let p = plan(&procs, &[130, 131], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.apps.len(), 2);
    }

    #[test]
    fn dead_session_pids_are_ignored() {
        let procs = table(&[(140, 0, "game.exe")]);
        let p = plan(&procs, &[140, 999], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([140]));
    }
}
