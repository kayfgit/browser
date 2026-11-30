//! Auto-sleep for background web tabs, in two steps, like Edge and Chrome:
//!
//! 1. **Sleep** (`tabs.sleep`, after [`DEFAULT_SLEEP_MINS`]): a tab that hasn't been
//!    on screen for a while is suspended — its scripts and timers stop and its engine
//!    drops caches. Nothing is lost: showing it again wakes it exactly as it was.
//! 2. **Unload** (`tabs.unload`, after [`DEFAULT_UNLOAD_MINS`]): a tab hidden much
//!    longer gives its view back entirely (its page process exits) and becomes the
//!    same [`TabContent::Unloaded`] placeholder a restored session uses, so it
//!    reloads from its address the next time you look at it.
//!
//! Only tabs that aren't in any pane count as hidden. Minimizing the window or
//! switching to another app never sleeps the page you were looking at. Tabs playing
//! sound never sleep, and private tabs are never unloaded (that could end their
//! private session), only slept.
//!
//! The clock per tab lives here, keyed by [`TabId`], and is fed by
//! [`App::refresh_visibility`], which every tab switch and layout change goes
//! through. The event loop wakes only when a tab is due ([`App::next_sleep_check`]),
//! so an idle browser stays idle.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::layout::TabId;
use crate::tabs::TabContent;
use crate::App;

/// Minutes a tab stays off screen before it sleeps, unless `[tabs] sleep_after` says otherwise.
pub(crate) const DEFAULT_SLEEP_MINS: u32 = 5;
/// Minutes a tab stays off screen before it's unloaded, unless `[tabs] unload_after` says otherwise.
pub(crate) const DEFAULT_UNLOAD_MINS: u32 = 120;
/// A tab that's due but held awake (it's playing sound) is looked at again this often,
/// not on every loop turn.
const RECHECK: Duration = Duration::from_secs(30);

/// When each hidden web tab left the screen, and which of them are asleep now.
#[derive(Default)]
pub(crate) struct SleepClock {
    hidden_since: HashMap<TabId, Instant>,
    asleep: HashSet<TabId>,
}

/// The thresholds in force, from the config.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Policy {
    /// `None` when `tabs.sleep` is off.
    pub(crate) sleep_after: Option<Duration>,
    /// `None` when `tabs.unload` is off.
    pub(crate) unload_after: Option<Duration>,
}

/// What one hidden tab needs now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Sleep,
    Unload,
}

/// What a hidden tab can be put through.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Facts {
    /// Hidden this long.
    pub(crate) hidden_for: Duration,
    /// Already suspended.
    pub(crate) asleep: bool,
    /// Playing sound: stays fully awake.
    pub(crate) audible: bool,
    /// Private: may sleep, never unloads.
    pub(crate) private: bool,
}

/// The step a hidden tab is due for, if any. Unloading wins over sleeping once both
/// are due, so a tab hidden past both thresholds unloads straight away.
pub(crate) fn decide(policy: Policy, f: Facts) -> Option<Step> {
    if f.audible {
        return None;
    }
    if !f.private
        && policy
            .unload_after
            .is_some_and(|after| f.hidden_for >= after)
    {
        return Some(Step::Unload);
    }
    if !f.asleep
        && policy
            .sleep_after
            .is_some_and(|after| f.hidden_for >= after)
    {
        return Some(Step::Sleep);
    }
    None
}

/// How long until this hidden tab's next step, or `None` when nothing more will
/// happen to it. Zero means due now.
pub(crate) fn time_to_next(policy: Policy, f: Facts) -> Option<Duration> {
    let sleep = policy
        .sleep_after
        .filter(|_| !f.asleep)
        .map(|after| after.saturating_sub(f.hidden_for));
    let unload = policy
        .unload_after
        .filter(|_| !f.private)
        .map(|after| after.saturating_sub(f.hidden_for));
    match (sleep, unload) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The policy a config asks for. A threshold of 0 minutes is taken as 1, so a
/// typo can't sleep a tab the instant you switch away from it.
pub(crate) fn policy(config: &crate::config::Config) -> Policy {
    if let Some(p) = test_override() {
        return p;
    }
    let mins = |m: Option<u32>, default: u32| {
        Duration::from_secs(u64::from(m.unwrap_or(default).max(1)) * 60)
    };
    Policy {
        sleep_after: config
            .setting("tabs.sleep")
            .then(|| mins(config.tabs.sleep_after, DEFAULT_SLEEP_MINS)),
        unload_after: config
            .setting("tabs.unload")
            .then(|| mins(config.tabs.unload_after, DEFAULT_UNLOAD_MINS)),
    }
}

/// `BROWSER_TAB_SLEEP_SECS=<sleep>,<unload>` (seconds; 0 switches a step off) replaces
/// the config's thresholds, so a test run can watch tabs sleep without waiting minutes
/// or editing the shared `config.toml`.
fn test_override() -> Option<Policy> {
    static CACHE: std::sync::OnceLock<Option<Policy>> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| parse_override(&std::env::var("BROWSER_TAB_SLEEP_SECS").ok()?))
}

fn parse_override(text: &str) -> Option<Policy> {
    let (sleep, unload) = text.split_once(',')?;
    let secs = |t: &str| -> Option<Option<Duration>> {
        let n: u64 = t.trim().parse().ok()?;
        Some((n > 0).then(|| Duration::from_secs(n)))
    };
    Some(Policy {
        sleep_after: secs(sleep)?,
        unload_after: secs(unload)?,
    })
}

impl SleepClock {
    /// Start or stop each web tab's clock from what's on screen now (`shown` holds the
    /// ids of the tabs in a pane). Returns the tabs that were asleep and are back on
    /// screen, to be woken. Clocks of tabs that closed or stopped being web pages
    /// (`web` holds the ids of the live web tabs) are dropped.
    pub(crate) fn update(&mut self, web: &[TabId], shown: &[TabId], now: Instant) -> Vec<TabId> {
        self.hidden_since.retain(|id, _| web.contains(id));
        self.asleep.retain(|id| web.contains(id));
        let mut woken = Vec::new();
        for id in web {
            if shown.contains(id) {
                self.hidden_since.remove(id);
                if self.asleep.remove(id) {
                    woken.push(*id);
                }
            } else {
                self.hidden_since.entry(*id).or_insert(now);
            }
        }
        woken
    }

    pub(crate) fn hidden_for(&self, id: TabId, now: Instant) -> Option<Duration> {
        self.hidden_since
            .get(&id)
            .map(|since| now.saturating_duration_since(*since))
    }

    pub(crate) fn is_asleep(&self, id: TabId) -> bool {
        self.asleep.contains(&id)
    }

    fn mark_asleep(&mut self, id: TabId) {
        self.asleep.insert(id);
    }

    fn forget(&mut self, id: TabId) {
        self.hidden_since.remove(&id);
        self.asleep.remove(&id);
    }
}

impl App {
    /// The ids of the live web tabs, and of the tabs on screen now.
    fn sleep_inputs(&self) -> (Vec<TabId>, Vec<TabId>) {
        let web = self
            .tabs
            .iter()
            .filter(|t| t.webview().is_some())
            .map(|t| t.id)
            .collect();
        let (panes, _) = self.pane_layout();
        // On screen in another window counts as on screen.
        let shown = panes
            .iter()
            .map(|(i, _)| *i)
            .chain(self.shown_in_other_frames())
            .filter_map(|i| self.tabs.get(i).map(|t| t.id))
            .collect();
        (web, shown)
    }

    /// Restart the clocks after a layout change (from `refresh_visibility`), and wake
    /// any sleeping tab that's back on screen.
    pub(crate) fn track_tab_sleep(&mut self) {
        if self.frozen {
            return;
        }
        let (web, shown) = self.sleep_inputs();
        let woken = self.sleep_clock.update(&web, &shown, Instant::now());
        for id in woken {
            let view = self
                .tabs
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| t.webview());
            if let Some(view) = view {
                let _ = view.wake();
                crate::journal::log("tabs", format!("woke tab {id:?}"));
            }
        }
    }

    fn facts(&self, i: usize, now: Instant) -> Option<Facts> {
        let tab = self.tabs.get(i)?;
        tab.webview()?;
        Some(Facts {
            hidden_for: self.sleep_clock.hidden_for(tab.id, now)?,
            asleep: self.sleep_clock.is_asleep(tab.id),
            audible: tab.page_state().is_some_and(|p| p.audible()),
            private: tab.private,
        })
    }

    /// Sleep or unload every hidden tab that's due (from the event-loop timer).
    pub(crate) fn sleep_idle_tabs(&mut self) {
        if self.frozen {
            return;
        }
        let policy = policy(&self.config);
        let now = Instant::now();
        let mut unloaded = false;
        for i in 0..self.tabs.len() {
            let Some(facts) = self.facts(i, now) else {
                continue;
            };
            match decide(policy, facts) {
                Some(Step::Sleep) => {
                    let tab = &self.tabs[i];
                    if let Some(view) = tab.webview() {
                        let _ = view.suspend();
                    }
                    let id = tab.id;
                    self.sleep_clock.mark_asleep(id);
                    crate::journal::log(
                        "tabs",
                        format!("tab {i} asleep (hidden {:?})", facts.hidden_for),
                    );
                }
                Some(Step::Unload) => {
                    self.unload_tab(i);
                    unloaded = true;
                    crate::journal::log(
                        "tabs",
                        format!("tab {i} unloaded (hidden {:?})", facts.hidden_for),
                    );
                }
                None => {}
            }
        }
        if unloaded {
            // The last unloaded view may have been the engine's last: let it exit.
            self.window.request_redraw();
        }
    }

    /// Drop tab `i`'s view, keeping its live address, so it reloads when next shown.
    fn unload_tab(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        let Some(view) = tab.webview() else { return };
        let url = view.url().ok().filter(|u| !u.is_empty());
        let provider = view.identity().provider.clone();
        if let Some(url) = url {
            tab.url = url;
        }
        tab.content = TabContent::Unloaded { provider };
        let id = tab.id;
        self.sleep_clock.forget(id);
    }

    /// When the event loop should next look for tabs to sleep, or `None` when no tab
    /// is on the way (no wakeups at all then).
    pub(crate) fn next_sleep_check(&self) -> Option<Instant> {
        if self.frozen {
            return None;
        }
        let policy = policy(&self.config);
        let now = Instant::now();
        (0..self.tabs.len())
            .filter_map(|i| {
                let f = self.facts(i, now)?;
                let wait = time_to_next(policy, f)?;
                // Due but held awake (playing sound): look again later, not in a spin.
                Some(if wait.is_zero() && decide(policy, f).is_none() {
                    RECHECK
                } else {
                    wait
                })
            })
            .min()
            .map(|wait| now + wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    fn both() -> Policy {
        Policy {
            sleep_after: Some(5 * MIN),
            unload_after: Some(120 * MIN),
        }
    }

    fn hidden(mins: u64) -> Facts {
        Facts {
            hidden_for: MIN * mins as u32,
            ..Facts::default()
        }
    }

    #[test]
    fn a_tab_sleeps_then_unloads() {
        assert_eq!(decide(both(), hidden(4)), None);
        assert_eq!(decide(both(), hidden(5)), Some(Step::Sleep));
        let asleep = Facts {
            asleep: true,
            ..hidden(60)
        };
        assert_eq!(decide(both(), asleep), None);
        assert_eq!(
            decide(
                both(),
                Facts {
                    asleep: true,
                    ..hidden(120)
                }
            ),
            Some(Step::Unload)
        );
    }

    #[test]
    fn past_both_thresholds_unloads_straight_away() {
        assert_eq!(decide(both(), hidden(500)), Some(Step::Unload));
    }

    #[test]
    fn a_tab_playing_sound_stays_awake() {
        let f = Facts {
            audible: true,
            ..hidden(500)
        };
        assert_eq!(decide(both(), f), None);
    }

    #[test]
    fn a_private_tab_sleeps_but_never_unloads() {
        let f = Facts {
            private: true,
            ..hidden(500)
        };
        assert_eq!(decide(both(), f), Some(Step::Sleep));
        assert_eq!(decide(both(), Facts { asleep: true, ..f }), None);
        assert_eq!(time_to_next(both(), Facts { asleep: true, ..f }), None);
    }

    #[test]
    fn switched_off_steps_never_happen() {
        let off = Policy {
            sleep_after: None,
            unload_after: None,
        };
        assert_eq!(decide(off, hidden(10_000)), None);
        assert_eq!(time_to_next(off, hidden(10_000)), None);
        let sleep_only = Policy {
            unload_after: None,
            ..both()
        };
        assert_eq!(decide(sleep_only, hidden(10_000)), Some(Step::Sleep));
    }

    #[test]
    fn time_to_next_counts_down_to_the_nearest_step() {
        assert_eq!(time_to_next(both(), hidden(2)), Some(3 * MIN));
        let asleep = Facts {
            asleep: true,
            ..hidden(20)
        };
        assert_eq!(time_to_next(both(), asleep), Some(100 * MIN));
        assert_eq!(time_to_next(both(), hidden(9)), Some(Duration::ZERO));
    }

    #[test]
    fn policy_reads_switches_and_minutes_from_the_config() {
        let mut c = crate::config::Config::default();
        assert_eq!(policy(&c), both());
        c.tabs.sleep_after = Some(0);
        c.tabs.unload_after = Some(30);
        let p = policy(&c);
        assert_eq!(p.sleep_after, Some(MIN), "0 minutes is taken as 1");
        assert_eq!(p.unload_after, Some(30 * MIN));
        c.set_setting("tabs.unload", Some(false)).unwrap();
        assert_eq!(policy(&c).unload_after, None);
        c.set_setting("tabs.sleep", Some(false)).unwrap();
        assert_eq!(policy(&c).sleep_after, None);
    }

    #[test]
    fn the_test_override_takes_seconds() {
        let p = parse_override("20, 0").unwrap();
        assert_eq!(p.sleep_after, Some(Duration::from_secs(20)));
        assert_eq!(p.unload_after, None);
        assert_eq!(parse_override("20"), None);
        assert_eq!(parse_override("a,b"), None);
    }

    #[test]
    fn the_clock_runs_only_while_a_tab_is_off_screen() {
        let (a, b) = (TabId::test(1), TabId::test(2));
        let mut clock = SleepClock::default();
        let t0 = Instant::now();
        assert!(clock.update(&[a, b], &[a], t0).is_empty());
        assert_eq!(clock.hidden_for(a, t0 + MIN), None, "on screen: no clock");
        assert_eq!(clock.hidden_for(b, t0 + MIN), Some(MIN));
        // A later layout change doesn't restart a running clock.
        clock.update(&[a, b], &[a], t0 + MIN);
        assert_eq!(clock.hidden_for(b, t0 + 2 * MIN), Some(2 * MIN));
        // Asleep, then shown again: woken, and its clock stops.
        clock.mark_asleep(b);
        assert_eq!(clock.update(&[a, b], &[b], t0 + 3 * MIN), vec![b]);
        assert!(!clock.is_asleep(b));
        assert_eq!(clock.hidden_for(b, t0 + 4 * MIN), None);
        assert_eq!(clock.hidden_for(a, t0 + 4 * MIN), Some(MIN));
        // A closed tab's clock goes away.
        clock.update(&[b], &[b], t0 + 5 * MIN);
        assert_eq!(clock.hidden_for(a, t0 + 6 * MIN), None);
    }
}
