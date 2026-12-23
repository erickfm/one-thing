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
    /// False for a process that has exited but is remembered so that its
    /// children can still be traced back to whatever started it.
    pub alive: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Root process ids to capture (each one including its children).
    pub capture: BTreeSet<u32>,
    /// Apps that are playing audio, for the menu (lower-case exe names).
    pub apps: BTreeSet<String>,
    /// Apps left out of the mix because they launched a music app.
    pub skipped: BTreeSet<String>,
    /// Apps left out of the mix because a music app started them.
    pub under_music: BTreeSet<String>,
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
pub fn ancestors(procs: &HashMap<u32, Proc>, pid: u32) -> Vec<u32> {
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
        // Only a running process can be captured.
        if procs[&a].name == me.name && procs[&a].alive {
            root = a;
        } else {
            break;
        }
    }
    root
}

/// Remembers processes that have exited, for as long as something they
/// started is still running. Without this, an app started through a
/// short-lived helper (an updater, say) could not be traced back to whatever
/// launched the helper.
#[derive(Default)]
pub struct History {
    prev: HashMap<u32, Proc>,
    dead: HashMap<u32, Proc>,
}

const MAX_REMEMBERED: usize = 4096;

impl History {
    /// Take the current list of running processes and return it with the
    /// remembered dead ones added (marked `alive: false`).
    pub fn merge(&mut self, live: HashMap<u32, Proc>) -> HashMap<u32, Proc> {
        for (pid, p) in self.prev.drain() {
            if !live.contains_key(&pid) {
                self.dead.insert(pid, Proc { alive: false, ..p });
            }
        }
        // A pid now in use by a running process is no longer the dead one.
        self.dead.retain(|pid, _| !live.contains_key(pid));
        // Forget the dead that nothing descends from any more.
        let is_parent_of = |d: &Proc, x: &Proc| {
            x.ppid == d.pid && (x.created == 0 || d.created == 0 || d.created <= x.created)
        };
        // Repeat until stable so a whole dead branch goes at once.
        loop {
            let keep: Vec<u32> = self
                .dead
                .values()
                .filter(|d| live.values().chain(self.dead.values()).any(|x| is_parent_of(d, x)))
                .map(|d| d.pid)
                .collect();
            if keep.len() == self.dead.len() {
                break;
            }
            self.dead.retain(|pid, _| keep.contains(pid));
        }
        if self.dead.len() > MAX_REMEMBERED {
            self.dead.clear();
        }
        self.prev = live.clone();
        let mut table = live;
        table.extend(self.dead.iter().map(|(pid, p)| (*pid, p.clone())));
        table
    }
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
        if pid == self_pid || !p.alive {
            continue;
        }
        let chain = ancestors(procs, pid);
        let hidden = |q: &Proc| q.pid == self_pid || ignore.contains(&q.name);
        if hidden(p) || chain.iter().any(|a| hidden(&procs[a])) {
            continue;
        }
        out.apps.insert(p.name.clone());
        if banned(p) {
            continue;
        }
        if chain.iter().any(|a| banned(&procs[a])) {
            out.under_music.insert(p.name.clone());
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
                (pid, Proc { pid, ppid, name: name.to_string(), created: pid as u64, alive: true })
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
    fn app_started_by_a_music_app_is_reported() {
        let procs = table(&[(150, 0, "chrome.exe"), (151, 150, "helper.exe")]);
        let p = plan(&procs, &[151], &set(&["chrome.exe"]), &set(&[]), SELF);
        assert!(p.capture.is_empty());
        assert_eq!(p.under_music, BTreeSet::from(["helper.exe".into()]));
    }

    #[test]
    fn remembered_dead_parent_still_links_music_to_its_launcher() {
        // launcher.exe -> update.exe (exited, remembered) -> tidal.exe
        let mut procs = table(&[
            (160, 0, "launcher.exe"),
            (161, 160, "update.exe"),
            (162, 161, "tidal.exe"),
        ]);
        procs.get_mut(&161).unwrap().alive = false;
        let p = plan(&procs, &[160, 162], &set(&["tidal.exe"]), &set(&[]), SELF);
        assert!(p.capture.is_empty(), "launcher's tree contains the music app");
        assert_eq!(p.skipped, BTreeSet::from(["launcher.exe".into()]));
    }

    #[test]
    fn dead_same_named_root_is_never_the_capture_target() {
        let mut procs = table(&[(170, 0, "chrome.exe"), (171, 170, "chrome.exe")]);
        procs.get_mut(&170).unwrap().alive = false;
        let p = plan(&procs, &[171, 170], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([171]));
    }

    #[test]
    fn history_remembers_dead_parents_only_while_needed() {
        let mut h = History::default();
        let all = table(&[(1, 0, "launcher.exe"), (2, 1, "update.exe"), (3, 2, "tidal.exe")]);
        assert_eq!(h.merge(all.clone()).len(), 3);

        // update.exe exits: still remembered, as dead, because tidal lives.
        let mut live = all.clone();
        live.remove(&2);
        let merged = h.merge(live.clone());
        assert!(!merged[&2].alive);
        assert_eq!(ancestors(&merged, 3), vec![2, 1]);
        // ...and stays remembered on later passes.
        assert!(h.merge(live.clone()).contains_key(&2));

        // tidal exits too: nothing descends from update.exe, so forget it.
        live.remove(&3);
        let merged = h.merge(live.clone());
        assert!(!merged.contains_key(&2));
        assert!(!h.merge(live).contains_key(&3));
    }

    #[test]
    fn history_drops_a_dead_process_whose_pid_is_reused() {
        let mut h = History::default();
        let all = table(&[(2, 0, "update.exe"), (3, 2, "tidal.exe")]);
        h.merge(all.clone());
        let mut live = all.clone();
        live.remove(&2);
        h.merge(live.clone());
        live.insert(2, Proc { pid: 2, ppid: 0, name: "new.exe".into(), created: 99, alive: true });
        let merged = h.merge(live);
        assert!(merged[&2].alive);
        assert_eq!(merged[&2].name, "new.exe");
        assert!(ancestors(&merged, 3).is_empty(), "the newcomer is not tidal's parent");
    }

    #[test]
    fn dead_session_pids_are_ignored() {
        let procs = table(&[(140, 0, "game.exe")]);
        let p = plan(&procs, &[140, 999], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([140]));
    }
}
