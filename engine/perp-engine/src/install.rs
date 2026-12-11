// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Following a Windows install: how far it is (from Windows' own restarts)
//! and whether it seems stuck.
//!
//! Setup always shows something moving: a percentage, a spinner, the
//! "Just a moment" dots. A screen that has not changed for a long time
//! while the install runs is most likely an error message waiting for
//! someone. The engine looks at the screen every [`SCREEN_CHECK`] and
//! passes a fingerprint of it here.

use std::time::{Duration, Instant};

use perp_engine_api::{InstallPhase, InstallProgress, InstallStuck};

/// How often the engine looks at the screen during an install.
pub const SCREEN_CHECK: Duration = Duration::from_secs(60);

const STILL_FOR: Duration = Duration::from_secs(InstallStuck::STILL_MINUTES * 60);
const TOO_LONG: Duration = Duration::from_secs(InstallStuck::LONG_MINUTES * 60);

#[derive(Debug)]
pub struct InstallTracker {
    pub started: Instant,
    /// The installer prompt or disc showed up: restarts from here on are
    /// Windows Setup's (the firmware may reset before).
    pub installer_started: bool,
    pub restarts: u32,
    /// The screen's fingerprint and since when it has looked like that.
    screen: Option<(u64, Instant)>,
    /// Time the VM ran since the install started, counted between looks
    /// (a look without a screen means it was paused or suspended).
    running: Duration,
    last_look: Instant,
    stuck: Option<InstallStuck>,
}

impl InstallTracker {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            installer_started: false,
            restarts: 0,
            screen: None,
            running: Duration::ZERO,
            last_look: now,
            stuck: None,
        }
    }

    pub fn progress(&self) -> InstallProgress {
        self.progress_at(Instant::now())
    }

    fn progress_at(&self, now: Instant) -> InstallProgress {
        InstallProgress {
            phase: InstallPhase::after(self.installer_started, self.restarts),
            restarts: self.restarts,
            elapsed_secs: now.duration_since(self.started).as_secs(),
            stuck: self.stuck,
        }
    }

    /// Windows restarted itself: it is moving.
    pub fn restarted(&mut self) {
        self.restarts += 1;
        self.screen = None;
        if self.stuck == Some(InstallStuck::ScreenStill) {
            self.stuck = None;
        }
    }

    /// What the screen looks like now (`None`: the VM is not running, or
    /// the screen could not be read; time not running does not count).
    /// Returns the new verdict when it changes, for the log.
    pub fn look(&mut self, screen: Option<u64>, now: Instant) -> Option<Option<InstallStuck>> {
        if screen.is_some() {
            self.running += now.saturating_duration_since(self.last_look);
        }
        self.last_look = now;
        let still = match (screen, self.screen) {
            (None, _) => {
                self.screen = None;
                false
            }
            (Some(now_seen), Some((seen, since))) if now_seen == seen => {
                now.duration_since(since) >= STILL_FOR
            }
            (Some(now_seen), _) => {
                self.screen = Some((now_seen, now));
                false
            }
        };
        // Only the installer's own screens count: the firmware's may
        // rightly sit still.
        let verdict = if !self.installer_started {
            None
        } else if still {
            Some(InstallStuck::ScreenStill)
        } else if self.running >= TOO_LONG {
            Some(InstallStuck::TooLong)
        } else {
            None
        };
        // A still screen that moves again is fine; "too long" stays.
        let verdict = match (verdict, self.stuck) {
            (None, Some(InstallStuck::TooLong)) => Some(InstallStuck::TooLong),
            (v, _) => v,
        };
        (verdict != self.stuck).then(|| {
            self.stuck = verdict;
            verdict
        })
    }
}

/// A fingerprint of a screenshot file's contents.
pub fn fingerprint(data: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn a_moving_screen_is_fine() {
        let t0 = Instant::now();
        let mut t = InstallTracker::new(t0);
        t.installer_started = true;
        for m in 0..60 {
            assert_eq!(t.look(Some(m), t0 + MIN * m as u32), None);
        }
        assert_eq!(t.progress_at(t0 + MIN * 60).stuck, None);
        assert_eq!(t.progress_at(t0 + MIN * 60).elapsed_secs, 3600);
    }

    #[test]
    fn a_still_screen_is_stuck_until_it_moves() {
        let t0 = Instant::now();
        let mut t = InstallTracker::new(t0);
        t.installer_started = true;
        for m in 0..20 {
            assert_eq!(t.look(Some(7), t0 + MIN * m), None, "minute {m}");
        }
        assert_eq!(
            t.look(Some(7), t0 + MIN * 20),
            Some(Some(InstallStuck::ScreenStill))
        );
        assert_eq!(t.look(Some(7), t0 + MIN * 21), None, "said once");
        assert_eq!(t.progress().stuck, Some(InstallStuck::ScreenStill));
        // Someone clicks the error away, or Setup carries on.
        assert_eq!(t.look(Some(8), t0 + MIN * 22), Some(None));
        assert_eq!(t.progress().stuck, None);
    }

    #[test]
    fn time_paused_or_unread_does_not_count() {
        let t0 = Instant::now();
        let mut t = InstallTracker::new(t0);
        t.installer_started = true;
        t.look(Some(1), t0);
        t.look(None, t0 + MIN * 10); // paused
        t.look(Some(1), t0 + MIN * 40);
        assert_eq!(t.look(Some(1), t0 + MIN * 59), None);
        assert_eq!(
            t.look(Some(1), t0 + MIN * 60),
            Some(Some(InstallStuck::ScreenStill))
        );
        // A restart means progress.
        t.restarted();
        assert_eq!(t.progress().stuck, None);
        assert_eq!(t.progress().restarts, 1);
    }

    #[test]
    fn the_firmware_may_sit_still() {
        let t0 = Instant::now();
        let mut t = InstallTracker::new(t0);
        for m in 0..30 {
            assert_eq!(t.look(Some(1), t0 + MIN * m), None);
        }
    }

    #[test]
    fn says_when_it_takes_far_too_long() {
        let t0 = Instant::now();
        let mut t = InstallTracker::new(t0);
        t.installer_started = true;
        assert_eq!(t.look(Some(1), t0 + MIN * 89), None);
        assert_eq!(
            t.look(Some(2), t0 + MIN * 90),
            Some(Some(InstallStuck::TooLong))
        );
        assert_eq!(t.look(Some(3), t0 + MIN * 91), None);
        // A still screen says more than the time; when it moves again,
        // the install is still overdue.
        for m in 92..=112 {
            t.look(Some(4), t0 + MIN * m);
        }
        assert_eq!(t.progress().stuck, Some(InstallStuck::ScreenStill));
        assert_eq!(
            t.look(Some(5), t0 + MIN * 113),
            Some(Some(InstallStuck::TooLong))
        );
    }

    #[test]
    fn time_paused_is_not_too_long() {
        let t0 = Instant::now();
        let mut t = InstallTracker::new(t0);
        t.installer_started = true;
        let mut m = 0;
        // 50 minutes running, two hours paused (low disk), 39 running.
        for _ in 0..50 {
            m += 1;
            t.look(Some(m.into()), t0 + MIN * m);
        }
        for _ in 0..120 {
            m += 1;
            assert_eq!(t.look(None, t0 + MIN * m), None);
        }
        for _ in 0..39 {
            m += 1;
            assert_eq!(t.look(Some(m.into()), t0 + MIN * m), None, "minute {m}");
        }
        m += 1;
        assert_eq!(
            t.look(Some(m.into()), t0 + MIN * m),
            Some(Some(InstallStuck::TooLong))
        );
    }

    #[test]
    fn fingerprints_differ_with_the_picture() {
        assert_eq!(fingerprint(b"abc"), fingerprint(b"abc"));
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abd"));
    }
}
