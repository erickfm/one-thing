//! Deciding when to take Windows' default sound devices back off the
//! virtual cables, and which device to go back to.
//!
//! At sign-in a headset can take a while to connect, and Windows makes
//! whatever is there the default, sometimes a cable. Picking the first real
//! device at once would settle on, say, the monitor's speakers for good. So
//! the usual devices are remembered and waited for.

use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Output, output (media), output (calls), then the same for the microphone.
pub const SLOTS: usize = 6;
/// A device id for each slot.
pub type Slots = [Option<String>; SLOTS];

/// A default has to hold this long to count as the usual device.
const SETTLED: Duration = Duration::from_secs(60);
/// How long to wait for the usual device before using another one.
const WAIT_FOR_USUAL: Duration = Duration::from_secs(60);
/// The same when no usual device is known yet.
const WAIT_UNKNOWN: Duration = Duration::from_secs(20);
/// Time between attempts to change one slot.
const RETRY: Duration = Duration::from_secs(15);

/// The devices there are right now.
pub struct Present<'a> {
    pub current: &'a Slots,
    pub cables: &'a HashSet<String>,
    /// Working devices that are not cables.
    pub outputs: &'a [String],
    pub mics: &'a [String],
}

#[derive(Default)]
pub struct Keeper {
    pub usual: Slots,
    /// Stand-ins this program chose while the usual device was away.
    stand_in: Slots,
    seen: [Option<(String, Instant)>; SLOTS],
    on_cable_since: [Option<Instant>; SLOTS],
    tried: [Option<Instant>; SLOTS],
}

impl Keeper {
    pub fn new(usual: Slots) -> Keeper {
        Keeper { usual, ..Default::default() }
    }

    /// The slots to change now, and to what. `usual` may be updated.
    pub fn step(&mut self, now: Instant, present: &Present) -> Vec<(usize, String)> {
        let mut changes = Vec::new();
        for slot in 0..SLOTS {
            let real = if slot < 3 { present.outputs } else { present.mics };
            let Some(current) = &present.current[slot] else { continue };
            let usual = self.usual[slot].clone().filter(|id| real.contains(id));
            let change = if present.cables.contains(current) {
                self.seen[slot] = None;
                let waited = now - *self.on_cable_since[slot].get_or_insert(now);
                if usual.is_some() {
                    usual
                } else if slot < 3 {
                    let known = self.usual[slot].is_some();
                    let limit = if known { WAIT_FOR_USUAL } else { WAIT_UNKNOWN };
                    let other = real.first().filter(|_| waited >= limit).cloned();
                    if known && other.is_some() {
                        self.stand_in[slot] = other.clone();
                    }
                    other
                } else {
                    // A wrong microphone would go unnoticed, so only an
                    // unmistakable choice is made; otherwise the menu says so.
                    match real {
                        [only] if self.usual[slot].is_none() && waited >= WAIT_UNKNOWN => Some(only.clone()),
                        _ => None,
                    }
                }
            } else {
                self.on_cable_since[slot] = None;
                if self.stand_in[slot].as_ref() == Some(current) {
                    // Go back once the usual device turns up.
                    usual
                } else {
                    self.stand_in[slot] = None;
                    match &self.seen[slot] {
                        Some((id, since)) if id == current => {
                            if now - *since >= SETTLED {
                                self.usual[slot] = Some(current.clone());
                            }
                        }
                        _ => self.seen[slot] = Some((current.clone(), now)),
                    }
                    None
                }
            };
            if let Some(id) = change.filter(|id| id != current) {
                if self.tried[slot].is_none_or(|at| now - at >= RETRY) {
                    self.tried[slot] = Some(now);
                    changes.push((slot, id));
                }
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(out: &str, mic: &str) -> Slots {
        std::array::from_fn(|i| Some(if i < 3 { out } else { mic }.to_string()))
    }

    fn step(k: &mut Keeper, at: Instant, current: &Slots, outs: &[&str], mics: &[&str]) -> Vec<(usize, String)> {
        let cables = HashSet::from(["cable-out".to_string(), "cable-mic".to_string()]);
        let own = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (outputs, mics) = (own(outs), own(mics));
        k.step(at, &Present { current, cables: &cables, outputs: &outputs, mics: &mics })
    }

    #[test]
    fn waits_for_the_headset_instead_of_taking_the_monitor() {
        let t = Instant::now();
        let mut k = Keeper::new(slots("headset", "headset-mic"));
        let on_cable = slots("cable-out", "cable-mic");
        assert!(step(&mut k, t, &on_cable, &["monitor"], &["webcam"]).is_empty());
        assert!(step(&mut k, t + Duration::from_secs(10), &on_cable, &["monitor"], &["webcam"]).is_empty());
        let changes =
            step(&mut k, t + Duration::from_secs(12), &on_cable, &["monitor", "headset"], &["webcam", "headset-mic"]);
        assert_eq!(changes.len(), 6);
        assert!(changes.iter().all(|(slot, id)| id == if *slot < 3 { "headset" } else { "headset-mic" }));
    }

    #[test]
    fn a_stand_in_gives_way_when_the_usual_device_returns() {
        let t = Instant::now();
        let mut k = Keeper::new(slots("headset", "headset-mic"));
        let on_cable = slots("cable-out", "headset-mic");
        step(&mut k, t, &on_cable, &["monitor"], &["headset-mic"]);
        let changes = step(&mut k, t + Duration::from_secs(61), &on_cable, &["monitor"], &["headset-mic"]);
        assert_eq!(changes, (0..3).map(|s| (s, "monitor".to_string())).collect::<Vec<_>>());
        let on_monitor = slots("monitor", "headset-mic");
        // However long it stays, the stand-in never becomes the usual one.
        for secs in [70, 200, 400] {
            assert!(step(&mut k, t + Duration::from_secs(secs), &on_monitor, &["monitor"], &["headset-mic"]).is_empty());
        }
        assert_eq!(k.usual[0].as_deref(), Some("headset"));
        let back = step(&mut k, t + Duration::from_secs(500), &on_monitor, &["monitor", "headset"], &["headset-mic"]);
        assert_eq!(back, (0..3).map(|s| (s, "headset".to_string())).collect::<Vec<_>>());
    }

    #[test]
    fn her_own_choice_is_left_alone_and_remembered() {
        let t = Instant::now();
        let mut k = Keeper::new(slots("headset", "headset-mic"));
        let chosen = slots("speakers", "headset-mic");
        assert!(step(&mut k, t, &chosen, &["speakers", "headset"], &["headset-mic"]).is_empty());
        assert_eq!(k.usual[0].as_deref(), Some("headset"));
        assert!(step(&mut k, t + Duration::from_secs(60), &chosen, &["speakers", "headset"], &["headset-mic"]).is_empty());
        assert_eq!(k.usual[0].as_deref(), Some("speakers"));
    }

    #[test]
    fn only_the_slot_on_the_cable_changes() {
        let t = Instant::now();
        let mut usual = slots("speakers", "mic");
        usual[2] = Some("headset".into());
        let mut k = Keeper::new(usual.clone());
        let mut now = usual;
        now[2] = Some("cable-out".into());
        assert_eq!(step(&mut k, t, &now, &["speakers", "headset"], &["mic"]), vec![(2, "headset".to_string())]);
    }

    #[test]
    fn a_microphone_is_never_guessed() {
        let t = Instant::now();
        let later = t + Duration::from_secs(600);
        let on_cable = slots("speakers", "cable-mic");
        let mut known = Keeper::new(slots("speakers", "mic"));
        step(&mut known, t, &on_cable, &["speakers"], &["webcam"]);
        assert!(step(&mut known, later, &on_cable, &["speakers"], &["webcam"]).is_empty());
        let mut unknown = Keeper::default();
        step(&mut unknown, t, &on_cable, &["speakers"], &["a", "b"]);
        assert!(step(&mut unknown, later, &on_cable, &["speakers"], &["a", "b"]).is_empty());
        assert_eq!(step(&mut unknown, later, &on_cable, &["speakers"], &["a"]).len(), 3);
    }
}
