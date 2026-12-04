//! Pomodoro: four rounds of work and short breaks, a long break after the
//! last round. Every phase is set up front as a reminder whose text starts
//! with [`PREFIX`] and is marked as a phase, so `pomodoro stop` finds exactly those. Also the tray's
//! countdown line for timers and the pomodoro.

use std::time::Duration;

use crate::reminders::{duration_text, Reminder};

/// The text of every pomodoro reminder starts with this.
pub const PREFIX: &str = "Pomodoro: ";
pub const ROUNDS: u32 = 4;
pub const WORK_MIN: u64 = 25;
pub const BREAK_MIN: u64 = 5;
/// The long break is this many short breaks.
const LONG: u64 = 3;
/// Longest work and break lengths, in minutes.
pub const MAX_WORK: u64 = 180;
pub const MAX_BREAK: u64 = 60;

/// Lengths in minutes: work, short break.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lengths {
    pub work: u64,
    pub brk: u64,
}

impl Default for Lengths {
    fn default() -> Self {
        Self { work: WORK_MIN, brk: BREAK_MIN }
    }
}

impl Lengths {
    pub fn long(self) -> u64 {
        self.brk * LONG
    }

    /// From start to the end of the long break.
    pub fn total(self) -> Duration {
        let min = self.work * u64::from(ROUNDS) + self.brk * u64::from(ROUNDS - 1) + self.long();
        Duration::from_secs(min * 60)
    }
}

/// `50/10` (work/break in minutes, each 1 up to the maximum); `None` otherwise.
pub fn parse_lengths(s: &str) -> Option<Lengths> {
    let (work, brk) = s.trim().split_once('/')?;
    let work: u64 = work.trim().trim_end_matches("min").trim_end_matches('m').parse().ok()?;
    let brk: u64 = brk.trim().trim_end_matches("min").trim_end_matches('m').parse().ok()?;
    ((1..=MAX_WORK).contains(&work) && (1..=MAX_BREAK).contains(&brk)).then_some(Lengths { work, brk })
}

/// Every phase change after the start: when (from the start) and the
/// reminder text, in order.
pub fn schedule(l: Lengths) -> Vec<(Duration, String)> {
    let min = |m: u64| Duration::from_secs(m * 60);
    let mut out = Vec::new();
    for round in 1..=u64::from(ROUNDS) {
        let work_end = round * l.work + (round - 1) * l.brk;
        if round < u64::from(ROUNDS) {
            out.push((min(work_end), format!("{PREFIX}break ({} min)", l.brk)));
            out.push((min(work_end + l.brk), format!("{PREFIX}back to work (round {} of {ROUNDS})", round + 1)));
        } else {
            out.push((min(work_end), format!("{PREFIX}long break ({} min)", l.long())));
            out.push((min(work_end + l.long()), format!("{PREFIX}done")));
        }
    }
    out
}

pub fn is_pomodoro(r: &Reminder) -> bool {
    r.pomodoro
}

/// What the phase reminder starts: `break`, `long break`, `work` or `done`.
fn phase(r: &Reminder) -> &'static str {
    let rest = r.text.strip_prefix(PREFIX).unwrap_or("");
    if rest.starts_with("long break") {
        "long break"
    } else if rest.starts_with("break") {
        "break"
    } else if rest.starts_with("back to work") {
        "work"
    } else {
        "done"
    }
}

/// `12 min`, `1 h 5 min`: whole minutes, rounded up.
fn minutes_left(secs: i64) -> String {
    let min = (secs.max(0) as u64).div_ceil(60).max(1);
    duration_text(Duration::from_secs(min * 60))
}

/// The tray's countdown for running timers and the pomodoro, e.g. `break in
/// 12 min` or `timer in 3 min (+1 more)`; `None` when neither runs. The
/// pomodoro counts once, by its next phase; plain reminders don't count.
pub fn tray_line(pending: &[Reminder], now: i64) -> Option<String> {
    let timers: Vec<&Reminder> = pending.iter().filter(|r| r.timer).collect();
    let next_phase = pending.iter().filter(|r| is_pomodoro(r)).min_by_key(|r| r.due);
    let mut runs: Vec<(i64, String)> = timers.iter().map(|r| (r.due, "timer".to_string())).collect();
    if let Some(p) = next_phase {
        let what = match phase(p) {
            "done" => "pomodoro done".to_string(),
            other => other.to_string(),
        };
        runs.push((p.due, what));
    }
    let (due, what) = runs.iter().min_by_key(|(due, _)| *due)?.clone();
    let more = runs.len() - 1;
    let tail = if more > 0 { format!(" (+{more} more)") } else { String::new() };
    Some(format!("{what} in {}{tail}", minutes_left(due - now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rem(id: u64, due: i64, text: &str, timer: bool) -> Reminder {
        Reminder { id, due, text: text.into(), timer, pomodoro: !timer && text.starts_with(PREFIX) }
    }

    #[test]
    fn default_schedule_is_four_rounds_with_a_long_break() {
        let s = schedule(Lengths::default());
        let got: Vec<(u64, &str)> = s.iter().map(|(d, t)| (d.as_secs() / 60, t.as_str())).collect();
        assert_eq!(
            got,
            [
                (25, "Pomodoro: break (5 min)"),
                (30, "Pomodoro: back to work (round 2 of 4)"),
                (55, "Pomodoro: break (5 min)"),
                (60, "Pomodoro: back to work (round 3 of 4)"),
                (85, "Pomodoro: break (5 min)"),
                (90, "Pomodoro: back to work (round 4 of 4)"),
                (115, "Pomodoro: long break (15 min)"),
                (130, "Pomodoro: done"),
            ]
        );
        assert_eq!(Lengths::default().total(), Duration::from_secs(130 * 60));
    }

    #[test]
    fn custom_lengths() {
        let l = parse_lengths("50/10").unwrap();
        assert_eq!(l, Lengths { work: 50, brk: 10 });
        let s = schedule(l);
        assert_eq!(s[0], (Duration::from_secs(50 * 60), "Pomodoro: break (10 min)".into()));
        assert_eq!(s[1].0, Duration::from_secs(60 * 60));
        assert_eq!(s[6], (Duration::from_secs(230 * 60), "Pomodoro: long break (30 min)".into()));
        assert_eq!(s[7].0, Duration::from_secs(260 * 60));
        assert_eq!(l.total(), Duration::from_secs(260 * 60));
        assert_eq!(parse_lengths(" 45m / 15min "), Some(Lengths { work: 45, brk: 15 }));
        for bad in ["", "50", "50/", "/10", "0/5", "25/0", "181/5", "25/61", "a/b", "25/5/5", "-5/5"] {
            assert_eq!(parse_lengths(bad), None, "{bad}");
        }
    }

    #[test]
    fn tray_line_for_none_one_and_several() {
        assert_eq!(tray_line(&[], 0), None);
        // A plain reminder is not a countdown.
        assert_eq!(tray_line(&[rem(1, 600, "pizza", false)], 0), None);
        assert_eq!(tray_line(&[rem(1, 180, "Timer 3 min", true)], 0).as_deref(), Some("timer in 3 min"));
        // Rounded up to whole minutes, never "0 min".
        assert_eq!(tray_line(&[rem(1, 61, "Timer", true)], 0).as_deref(), Some("timer in 2 min"));
        assert_eq!(tray_line(&[rem(1, 5, "Timer", true)], 0).as_deref(), Some("timer in 1 min"));
        assert_eq!(tray_line(&[rem(1, 3900, "Timer", true)], 0).as_deref(), Some("timer in 1 h 5 min"));
        let pomo: Vec<Reminder> = schedule(Lengths::default())
            .into_iter()
            .enumerate()
            .map(|(i, (d, t))| rem(i as u64 + 10, d.as_secs() as i64, &t, false))
            .collect();
        assert_eq!(tray_line(&pomo, 13 * 60).as_deref(), Some("break in 12 min"));
        assert_eq!(tray_line(&pomo[1..], 26 * 60).as_deref(), Some("work in 4 min"));
        assert_eq!(tray_line(&pomo[6..], 100 * 60).as_deref(), Some("long break in 15 min"));
        assert_eq!(tray_line(&pomo[7..], 120 * 60).as_deref(), Some("pomodoro done in 10 min"));
        // Several: the soonest, and how many more; the pomodoro counts once.
        let mut all = pomo.clone();
        all.push(rem(1, 120, "Timer 2 min", true));
        all.push(rem(2, 4000, "Timer", true));
        all.push(rem(3, 50, "pizza", false));
        assert_eq!(tray_line(&all, 0).as_deref(), Some("timer in 2 min (+2 more)"));
        // A user's own "Pomodoro: ..." reminder is not a phase.
        let own = Reminder { pomodoro: false, ..rem(4, 1, "Pomodoro: x", false) };
        assert_eq!(tray_line(&[own], 0), None);
    }
}
