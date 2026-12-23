//! Decides which processes to capture.
//!
//! Measured on Windows (see the self-test): capturing a process covers that
//! process and the processes it started directly, including ones started
//! after the capture began. It does NOT cover anything those children start.
//!
//! So each capture target covers itself and its direct children, and the
//! rules here are:
//! * never pick a main-mix target that is a music app or has a music app as a
//!   direct child, even if that costs the target's own audio;
//! * make sure every other app with audio is covered exactly once;
//! * music apps, and whatever they started, are covered exactly once by a
//!   separate set of targets that feed the music mix.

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
    /// Processes to capture (each one covering its direct children too).
    pub capture: BTreeSet<u32>,
    /// Processes to capture for the music mix, on the same terms.
    pub music_capture: BTreeSet<u32>,
    /// Apps that are playing audio, for the menu (lower-case exe names).
    pub apps: BTreeSet<String>,
    /// Apps left out of the mix because they launched a music app.
    pub skipped: BTreeSet<String>,
    /// Apps that count as music because a music app started them.
    pub under_music: BTreeSet<String>,
}

const MAX_DEPTH: usize = 64;

/// The parent of `pid`, if it is still alive and really is the parent. Windows
/// reuses process ids, so a "parent" created after its child is an impostor.
fn parent(procs: &HashMap<u32, Proc>, pid: u32) -> Option<&Proc> {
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
    let hidden = |p: &Proc| p.pid == self_pid || ignore.contains(&p.name);
    let is_music = |p: &Proc| music.contains(&p.name);

    // A process must not be captured if it has a direct child that must stay
    // out: that child would come along with it.
    let mut tainted: HashSet<u32> = HashSet::new();
    // Parents of this program or the streaming app: never captured at all.
    let mut tainted_hidden: HashSet<u32> = HashSet::new();
    for p in procs.values().filter(|p| hidden(p) || is_music(p)) {
        if let Some(parent) = parent(procs, p.pid) {
            tainted.insert(parent.pid);
            if hidden(p) {
                tainted_hidden.insert(parent.pid);
            }
        }
    }

    let has_session: HashSet<u32> = session_pids.iter().copied().collect();
    // Shallowest first, so a parent is settled before its children.
    let mut order: Vec<(usize, u32)> = has_session
        .iter()
        .filter(|pid| procs.contains_key(pid))
        .map(|&pid| (ancestors(procs, pid).len(), pid))
        .collect();
    order.sort_unstable();

    let mut out = Plan::default();
    for (_, pid) in order {
        let p = &procs[&pid];
        let chain = ancestors(procs, pid);
        // The streaming app, this program, and anything they started are
        // neither captured nor listed.
        if hidden(p) || chain.iter().any(|a| hidden(&procs[a])) {
            continue;
        }
        out.apps.insert(p.name.clone());
        // Anything a music app started counts as that music app.
        let under_music = chain.iter().any(|a| is_music(&procs[a]));
        if is_music(p) || under_music {
            if !is_music(p) {
                out.under_music.insert(p.name.clone());
            }
            let targets = &out.music_capture;
            let parent_now = parent(procs, pid);
            let covered =
                targets.contains(&pid) || parent_now.is_some_and(|q| targets.contains(&q.pid));
            if covered || tainted_hidden.contains(&pid) {
                continue;
            }
            // As below: prefer a music parent, which also covers sibling
            // helpers and a helper that restarts, unless that would capture
            // something twice.
            let via_parent = parent_now.filter(|q| {
                is_music(q)
                    && !tainted_hidden.contains(&q.pid)
                    && !parent(procs, q.pid).is_some_and(|g| targets.contains(&g.pid))
                    && !targets.iter().any(|t| parent(procs, *t).is_some_and(|x| x.pid == q.pid))
            });
            let target = via_parent.map(|q| q.pid).unwrap_or(pid);
            out.music_capture.insert(target);
            continue;
        }

        let parent_pid = parent(procs, pid).map(|q| q.pid);
        let covered = out.capture.contains(&pid)
            || parent_pid.is_some_and(|q| out.capture.contains(&q));
        if covered {
            continue;
        }

        // Prefer capturing from a same-named parent: browsers and similar
        // apps play audio from a helper process, and capturing the parent
        // also covers sibling helpers and a helper that restarts. Not if that
        // would capture something twice: the parent's own audio (already
        // captured through its parent) or a sibling that is already a target.
        let via_parent = parent(procs, pid).filter(|q| {
            q.name == p.name
                && !tainted.contains(&q.pid)
                && !(has_session.contains(&q.pid)
                    && parent(procs, q.pid).is_some_and(|g| out.capture.contains(&g.pid)))
                && !out
                    .capture
                    .iter()
                    .any(|t| parent(procs, *t).is_some_and(|x| x.pid == q.pid))
        });
        if let Some(q) = via_parent {
            out.capture.insert(q.pid);
        } else if !tainted.contains(&pid) {
            out.capture.insert(pid);
        } else {
            out.skipped.insert(p.name.clone());
        }
    }
    out
}

/// How many capture targets cover `pid`, for checking a plan.
#[cfg(test)]
fn covered_by(procs: &HashMap<u32, Proc>, targets: &BTreeSet<u32>, pid: u32) -> usize {
    let own = targets.contains(&pid) as usize;
    let via_parent = parent(procs, pid).is_some_and(|q| targets.contains(&q.pid)) as usize;
    own + via_parent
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

    /// Every listed pid is captured exactly once.
    fn assert_once(procs: &HashMap<u32, Proc>, p: &Plan, pids: &[u32]) {
        for &pid in pids {
            assert_eq!(covered_by(procs, &p.capture, pid), 1, "pid {pid} with {:?}", p.capture);
        }
    }

    /// None of the listed pids is captured at all.
    fn assert_never(procs: &HashMap<u32, Proc>, p: &Plan, pids: &[u32]) {
        for &pid in pids {
            assert_eq!(covered_by(procs, &p.capture, pid), 0, "pid {pid} with {:?}", p.capture);
        }
    }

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
        assert_never(&procs, &p, &[20, 21]);
        assert_eq!(
            p.apps,
            BTreeSet::from(["game.exe".into(), "spotify.exe".into(), "discord.exe".into()])
        );
        assert!(p.skipped.is_empty());
    }

    #[test]
    fn helper_processes_are_captured_through_their_same_named_parent() {
        let procs = table(&[
            (1, 0, "explorer.exe"),
            (40, 1, "chrome.exe"),
            (41, 40, "chrome.exe"),
            (42, 40, "chrome.exe"),
        ]);
        let p = plan(&procs, &[41, 42], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([40]));
        assert_once(&procs, &p, &[41, 42]);
    }

    #[test]
    fn a_capture_does_not_reach_grandchildren() {
        // steam.exe -> steamwebhelper.exe -> steamwebhelper.exe (audio).
        // Capturing steam.exe would not include the grandchild.
        let procs = table(&[
            (50, 0, "steam.exe"),
            (51, 50, "steamwebhelper.exe"),
            (52, 51, "steamwebhelper.exe"),
        ]);
        let p = plan(&procs, &[50, 52], &set(&[]), &set(&[]), SELF);
        assert_once(&procs, &p, &[50, 52]);
        assert_eq!(p.capture, BTreeSet::from([50, 51]));
    }

    #[test]
    fn a_chain_with_audio_at_every_level_is_covered_once_each() {
        let procs = table(&[(60, 0, "app.exe"), (61, 60, "app.exe"), (62, 61, "app.exe")]);
        let p = plan(&procs, &[60, 61, 62], &set(&[]), &set(&[]), SELF);
        assert_once(&procs, &p, &[60, 61, 62]);
    }

    #[test]
    fn sibling_already_captured_is_not_captured_again_through_the_parent() {
        // c.exe -> b.exe (audio) and c.exe -> c.exe (audio).
        let procs = table(&[(1, 0, "c.exe"), (2, 1, "b.exe"), (3, 1, "c.exe")]);
        let p = plan(&procs, &[2, 3], &set(&[]), &set(&[]), SELF);
        assert_once(&procs, &p, &[2, 3]);
    }

    #[test]
    fn child_app_is_covered_by_its_launcher_when_both_play() {
        let procs = table(&[(90, 0, "steam.exe"), (91, 90, "game.exe")]);
        let p = plan(&procs, &[90, 91], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([90]));
        assert_once(&procs, &p, &[90, 91]);
    }

    #[test]
    fn child_app_is_captured_itself_when_its_launcher_is_silent() {
        let procs = table(&[(90, 0, "steam.exe"), (91, 90, "game.exe")]);
        let p = plan(&procs, &[91], &set(&[]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([91]));
    }

    #[test]
    fn music_helper_process_is_excluded_by_its_parent_name() {
        let procs = table(&[(50, 0, "tidal.exe"), (51, 50, "tidalplayer.exe")]);
        let p = plan(&procs, &[51], &set(&["tidal.exe"]), &set(&[]), SELF);
        assert!(p.capture.is_empty());
        assert_eq!(p.under_music, BTreeSet::from(["tidalplayer.exe".into()]));
    }

    #[test]
    fn deep_descendant_of_a_music_app_is_excluded() {
        let procs = table(&[
            (150, 0, "chrome.exe"),
            (151, 150, "chrome.exe"),
            (152, 151, "helper.exe"),
        ]);
        let p = plan(&procs, &[152], &set(&["chrome.exe"]), &set(&[]), SELF);
        assert!(p.capture.is_empty());
        assert_eq!(p.under_music, BTreeSet::from(["helper.exe".into()]));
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
    fn launcher_two_levels_above_a_music_app_is_fine() {
        // launcher.exe -> updater.exe -> tidal.exe: capturing launcher.exe
        // reaches updater.exe but not tidal.exe.
        let procs = table(&[
            (160, 0, "launcher.exe"),
            (161, 160, "updater.exe"),
            (162, 161, "tidal.exe"),
        ]);
        let p = plan(&procs, &[160, 162], &set(&["tidal.exe"]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([160]));
        assert_never(&procs, &p, &[162]);
    }

    #[test]
    fn helper_is_captured_alone_when_its_parent_also_launched_music() {
        // launcher.exe -> launcher.exe (audio) and launcher.exe -> spotify.exe
        let procs = table(&[
            (80, 0, "launcher.exe"),
            (81, 80, "launcher.exe"),
            (82, 80, "spotify.exe"),
        ]);
        let p = plan(&procs, &[81], &set(&["spotify.exe"]), &set(&[]), SELF);
        assert_eq!(p.capture, BTreeSet::from([81]));
        assert_never(&procs, &p, &[82]);
    }

    #[test]
    fn ignored_apps_and_self_are_hidden_and_never_covered() {
        let procs = table(&[
            (100, 0, "streamlabs obs.exe"),
            (101, 100, "obs64.exe"),
            (1, 0, "explorer.exe"),
            (SELF, 1, "one-thing.exe"),
            (110, 1, "game.exe"),
        ]);
        let p = plan(
            &procs,
            &[100, 101, SELF, 110, 1],
            &set(&[]),
            &set(&["streamlabs obs.exe"]),
            SELF,
        );
        assert_eq!(p.capture, BTreeSet::from([110]));
        assert_never(&procs, &p, &[100, 101, SELF]);
        assert_eq!(p.apps, BTreeSet::from(["game.exe".into(), "explorer.exe".into()]));
        // explorer.exe started this program, so capturing it would capture us.
        assert_eq!(p.skipped, BTreeSet::from(["explorer.exe".into()]));
    }

    #[test]
    fn reused_parent_pid_is_not_a_parent() {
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

    /// Random process tables: music is never covered, and everything else
    /// with audio is covered exactly once unless it was reported as skipped.
    #[test]
    fn random_tables_never_cover_music_and_never_double_cover() {
        let names = ["a.exe", "b.exe", "music.exe", "c.exe"];
        let mut seed = 12345u64;
        let mut next = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..3000 {
            let count = 2 + next(9) as u32;
            let rows: Vec<(u32, u32, &str)> = (1..=count)
                .map(|pid| (pid, next(pid as u64) as u32, names[next(4) as usize]))
                .collect();
            let procs = table(&rows);
            let sessions: Vec<u32> = (1..=count).filter(|_| next(2) == 0).collect();
            let music = set(&["music.exe"]);
            let p = plan(&procs, &sessions, &music, &set(&[]), SELF);

            for &pid in &sessions {
                let chain: Vec<u32> = std::iter::once(pid).chain(ancestors(&procs, pid)).collect();
                let is_music = chain.iter().any(|a| procs[a].name == "music.exe");
                let n = covered_by(&procs, &p.capture, pid);
                if is_music {
                    assert_eq!(n, 0, "music pid {pid} covered: {rows:?} {sessions:?} {p:?}");
                } else if p.skipped.contains(&procs[&pid].name) {
                    assert!(n <= 1, "pid {pid} doubled: {rows:?} {sessions:?} {p:?}");
                } else {
                    assert_eq!(n, 1, "pid {pid} covered {n}x: {rows:?} {sessions:?} {p:?}");
                }
            }
            // The music mix: music (and what it started) exactly once,
            // nothing else at all.
            for &pid in &sessions {
                let chain: Vec<u32> = std::iter::once(pid).chain(ancestors(&procs, pid)).collect();
                let is_music = chain.iter().any(|a| procs[a].name == "music.exe");
                let n = covered_by(&procs, &p.music_capture, pid);
                assert_eq!(n, is_music as usize, "music mix, pid {pid}: {rows:?} {sessions:?} {p:?}");
            }
            // No music process is reachable from any target, session or not.
            for proc in procs.values().filter(|q| q.name == "music.exe") {
                assert_eq!(covered_by(&procs, &p.capture, proc.pid), 0, "{rows:?} {p:?}");
            }
        }
    }
}
