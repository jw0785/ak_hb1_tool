//! Time to empty or to full: percentage ÷ (Δpercentage / Δtime), pooled over this setup's saved
//! logs (see journal) and this session's, each log weighted by its length.
//!
//! $$
//! \begin{align*}
//! \tau, T & {: \text{reference time, length, s}}\\
//! c(\tau) & {: \text{reference curve, mV}}\\
//! v & {: \text{reading, mV}}\\
//! t & {: \text{live time, s}}\\
//! \tau_0 & {: \tau \text{ at } t = 0}\\
//! \alpha & {: \text{load} \div \text{reference load}}\\
//! L & {: \text{this setup's logs: 2 full runs, } \le 10 \text{ fragments, this session}}\\
//! t_l, t'_l & {: \text{first and last reading change of log } l\text{, s}}\\
//! \sigma & {: \text{timing error of one reading change, s}}\\
//! & \text{-----------------}\\
//! p(v) & = 100\,(T - c^{-1}(v)) / T \quad \text{(calibrated \%)}\\
//! v(t) = c(\tau_0 + \alpha t) & \Rightarrow p(v(t)) = p(v(0)) - \rho\,t \quad \text{(straight at every stage)}\\
//! \rho & = 100\,\alpha / T\\
//! E & = p / \rho \quad \text{(time to empty)}\\
//! \rho & = \frac{\sum_L p(v(t_l)) - p(v(t'_l))}{\sum_L t'_l - t_l} \quad \text{(each log weighted by its length)}\\
//! \frac{\delta\rho}{\rho} & \approx \frac{\sigma \sqrt{2 |L|}}{\sum_L t'_l - t_l} \quad \text{(only the ends of a log carry timing error)}
//! \end{align*}
//! $$
//!
//! 2026-12-20 discharge through the B-spline curve, live mode started every 2.5 min along it, no
//! saved logs:
//!
//! | Reading changes | Shown after | Miss, median | Miss, worst tenth |
//! |-----------------|-------------|--------------|-------------------|
//! | 2               | 6.2 min     | 77%          | 205%              |
//! | 4               | 14.7 min    | 33%          | 60%               |
//! | 9               | 37.7 min    | 15%          | 27%               |
//! | 17              | 73.2 min    | 9%           | 18%               |
//! | 25              | 109.7 min   | 8%           | 15%               |

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::battery_calibration::{CHARGED_MV, FLAT_MV, MIN_READINGS};
use crate::journal::{self, Setup, Status};

/// Live mode polls this often.
pub const INTERVAL: Duration = Duration::from_secs(10);
/// $N$: reading changes before the first number when the setup has no saved logs, and the
/// fewest a log is saved with (see the module table above).
const NEED_CHANGES: usize = 4;
/// $C$: rising this long without a fall means charging; on battery the reading never rose in 5 h.
const CHARGE_RISE: Duration = Duration::from_secs(3 * 60);
/// $J$: a jump this big is the charger going on or off: unplugging dropped 98 mV at once;
/// ordinary steps were at most 34 mV.
const JUMP_MV: u16 = 50;
/// $Z$: no reading change this long means the reading is stale: the longest hold on battery was
/// 15.5 min; on USB with Charging Mode off it froze 20 min while the cell kept discharging.
const FROZEN: Duration = Duration::from_secs(20 * 60);
/// Percent at or above this while charging shows as almost full.
const ALMOST_FULL_PCT: f64 = 99.5;
/// $B$: a new volume or signal must hold this many polls in a row to start a new log; if it
/// doesn't, its polls go to neither log.
const DEBOUNCE: usize = 3;
/// $W$: after an unplug a saved fragment starts this much later: on 2026-12-20 the reading
/// settled 4171 -> 4074 mV in 4 min with little charge used.
const SETTLE: Duration = Duration::from_secs(5 * 60);
/// Signal this far from the log's median, dB, is another setup.
const SIGNAL_SPAN: f64 = 6.0;

pub enum Estimate {
    /// Waiting for reading changes: `have` of `need`.
    Measuring { have: usize, need: usize },
    Empty(Duration),
    /// Time to empty from saved logs while this session has `have` of `need` reading changes.
    EmptySaved { left: Duration, have: usize, need: usize },
    /// The reading isn't the cell: on USB with Charging Mode off, or unchanged longer than any
    /// hold on battery.
    Stale,
    /// Charging, before enough reading changes.
    Charging,
    Full(Duration),
    AlmostFull,
}

/// One poll.
pub struct Reading {
    pub mv: u16,
    /// Calibrated.
    pub pct: f64,
    pub codec: String,
    pub volume: u8,
    pub rssi: i8,
    pub charge_mode: bool,
    /// Local time, "2026-12-21 10:00:00".
    pub clock: String,
}

/// A finished log that passed the checks, for the journal.
pub struct Closed {
    pub setup: Setup,
    pub status: Status,
    /// Clock time of its first row.
    pub stamp: String,
    /// (time from its start in s, mV, percent).
    pub rows: Vec<(f64, u16, f64)>,
    pub full: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Discharging,
    Charging,
    /// Not logged: on USB with Charging Mode off, or stale.
    Void,
}

struct Row {
    t: f64,
    mv: u16,
    pct: f64,
    rssi: i8,
    clock: String,
}

/// This session's current log, in memory until cut.
struct Segment {
    kind: Kind,
    codec: String,
    volume: u8,
    rows: Vec<Row>,
    /// A saved fragment keeps rows from here on.
    settle_until: f64,
    /// The reading just before this log.
    before: Option<u16>,
}

impl Segment {
    fn signal(&self) -> f64 {
        let mut s: Vec<i8> = self.rows.iter().map(|r| return r.rssi).collect();
        s.sort_unstable();
        return s.get(s.len() / 2).map_or(0.0, |&x| return f64::from(x));
    }

    fn setup(&self) -> Setup {
        return Setup::new(&self.codec, self.volume, self.signal());
    }

    /// Rows where the reading changed.
    fn changes(&self) -> Vec<usize> {
        return (1..self.rows.len()).filter(|&i| return self.rows[i].mv != self.rows[i - 1].mv).collect();
    }

    /// The saved form of this log, if it qualifies.
    fn close(self) -> Option<Closed> {
        let status = match self.kind {
            Kind::Discharging => Status::Discharging,
            Kind::Charging => Status::Charging,
            Kind::Void => return None,
        };
        let setup = self.setup();
        let end = self.rows.last()?.mv;
        let full = status == Status::Discharging
            && self.before.is_some_and(|b| return b >= CHARGED_MV)
            && end <= FLAT_MV
            && self.rows.len() >= MIN_READINGS;
        if full {
            let times: Vec<f64> = self.rows.iter().map(|r| return r.t).collect();
            let mvs: Vec<u16> = self.rows.iter().map(|r| return r.mv).collect();
            let rows = journal::normalize_full(&times, &mvs);
            return Some(Closed { setup, status, stamp: self.rows[0].clock.clone(), rows, full });
        }

        let kept: Vec<&Row> = self.rows.iter().filter(|r| return r.t >= self.settle_until).collect();
        let monotone = kept.windows(2).all(|w| {
            return if status == Status::Discharging { w[1].mv <= w[0].mv } else { w[1].mv >= w[0].mv };
        });
        let changes: Vec<usize> = (1..kept.len()).filter(|&i| return kept[i].mv != kept[i - 1].mv).collect();
        if !monotone || changes.len() < NEED_CHANGES {
            return None;
        }
        let (a, b) = (changes[0], changes[changes.len() - 1]);
        let rows = kept[a..=b].iter().map(|r| return (r.t - kept[a].t, r.mv, r.pct)).collect();
        return Some(Closed { setup, status, stamp: kept[a].clock.clone(), rows, full });
    }
}

/// Cuts this session into logs and estimates from them and the saved ones.
///
/// $$
/// \begin{align*}
/// t & {: \text{now, s}}\\
/// v, v^- & {: \text{reading now, before, mV}}\\
/// t_0 & {: \text{start of this log, s}}\\
/// M & {: \text{Charging Mode on}}\\
/// t_u & {: \text{last HB1 event 06 (USB in or out), s}}\\
/// N, C, J, Z, B, W & {: \text{NEED\_CHANGES, CHARGE\_RISE, JUMP\_MV, FROZEN, DEBOUNCE, SETTLE}}\\
/// V_c, V_f & {: \text{CHARGED\_MV, FLAT\_MV}}\\
/// \Sigma_p, \Sigma_t & {: \text{this setup's saved logs (journal::sums)}}\\
/// & \text{-----------------}\\
/// t_f & = \max\{t : v < v^-\}\\
/// t_c & = \max\{t : v \ne v^-\}\\
/// t_a & = \min\{t > t_0 : v \ne v^-\}\\
/// n & = |\{t > t_0 : v \ne v^-\}|\\
/// s & = \begin{cases}
///     0 & \lnot M \land (t_u > t_f \lor v \ge V_c) \ \lor\ t - t_c > Z\\
///     +1 & v \text{ rose and never fell over the last } C\text{, until it falls}\\
///     -1 & \text{otherwise}
/// \end{cases}\\
/// t_0 & \leftarrow t \quad \text{if event 06} \lor |v - v^-| \ge J \lor s \text{ or codec changed} \lor (s = -1 \land v > v^-)\\
/// t_0 & \leftarrow \text{first of } B \text{ polls in a row at another volume, or signal} > 6 \text{ dB off the log's median}\\
/// w & = W \text{ if } s = -1 \text{ and } t_0 \text{ came from event 06, a jump or another } s \text{, else } 0\\
/// \text{full} & = (s = -1) \land v^-(t_0) \ge V_c \land v \le V_f\\
/// \text{saved} & = \text{full} \lor \big(s \ne 0 \land v \text{ monotone on } [t_0 + w, t] \land \ge N \text{ changes there}\big)\\
/// \Delta_p & = |p(v(t_a)) - p(v(t_c))|\\
/// \Delta_t & = t_c - t_a\\
/// E & = \max\left(p(v(t_c))\,\frac{\Sigma_t + \Delta_t}{\Sigma_p + \Delta_p} - (t - t_c),\ 0\right) \quad (s = -1,\ \Sigma_t > 0 \lor n \ge N \text{; shown with } n/N \text{ while } n < N)\\
/// F & = \max\left((100 - p(v(t_c)))\,\frac{\Delta_t}{\Delta_p} - (t - t_c),\ 0\right) \quad (s = +1,\ n \ge N)
/// \end{align*}
/// $$
pub struct TimeLeft {
    start: Instant,
    /// $(t, v)$ of the latest reading.
    last: Option<(f64, u16)>,
    last_pct: f64,
    /// $t_c$, or the first reading.
    since: Option<f64>,
    /// Start or last jump: the rise window can't reach back past it.
    first: Option<f64>,
    /// Readings over the last $C$: s, mV.
    recent: VecDeque<(f64, u16)>,
    /// $s = +1$.
    charging: bool,
    /// $t_u > t_f$.
    usb: bool,
    /// Event 06 since the last reading.
    usb_event: bool,
    /// $M$; on until read.
    charge_mode: bool,
    segment: Option<Segment>,
    /// Polls at a new volume or signal, not yet $B$ in a row.
    pending: Vec<(Row, u8)>,
    /// $(\Sigma_p, \Sigma_t)$.
    pool: (f64, f64),
    closed: VecDeque<Closed>,
}

impl TimeLeft {
    pub fn new() -> TimeLeft {
        return TimeLeft {
            start: Instant::now(),
            last: None,
            last_pct: 0.0,
            since: None,
            first: None,
            recent: VecDeque::new(),
            charging: false,
            usb: false,
            usb_event: false,
            charge_mode: true,
            segment: None,
            pending: Vec::new(),
            pool: (0.0, 0.0),
            closed: VecDeque::new(),
        };
    }

    /// HB1 event 06. Call before adding the reading taken after it.
    pub fn usb_changed(&mut self) {
        self.usb = true;
        self.usb_event = true;
    }

    /// $(\Sigma_p, \Sigma_t)$ of the current setup.
    pub fn set_pool(&mut self, pool: (f64, f64)) {
        self.pool = pool;
    }

    /// The setup of the current log, if it is discharging, and its median signal.
    pub fn setup(&self) -> Option<(Setup, f64)> {
        return self.segment.as_ref().filter(|s| return s.kind == Kind::Discharging).map(|s| return (s.setup(), s.signal()));
    }

    /// Battery Time from one reading and saved logs only, for the status without --live; None
    /// without saved logs.
    pub fn once(r: Reading, pool: (f64, f64)) -> Option<Estimate> {
        let mut est = TimeLeft::new();
        est.set_pool(pool);
        est.add(est.start, r);
        return match est.estimate() {
            Estimate::Measuring { .. } => None,
            Estimate::EmptySaved { left, .. } => Some(Estimate::Empty(left)),
            e => Some(e),
        };
    }

    /// Logs cut so far that qualify, oldest first.
    pub fn take_closed(&mut self) -> Vec<Closed> {
        return self.closed.drain(..).collect();
    }

    /// Ends the current log: q, Esc, or the HB1 stopped answering.
    pub fn finish(&mut self) {
        self.pending.clear();
        self.since = None;
        self.first = None;
        self.recent.clear();
        if let Some(closed) = self.segment.take().and_then(Segment::close) {
            self.closed.push_back(closed);
        }
    }

    pub fn add(&mut self, at: Instant, r: Reading) {
        let t = at.duration_since(self.start).as_secs_f64();
        let prev = self.last.map(|(_, v)| return v);
        let fell = prev.is_some_and(|p| return r.mv < p);
        let rose = prev.is_some_and(|p| return r.mv > p);
        let jumped = prev.is_some_and(|p| return p.abs_diff(r.mv) >= JUMP_MV);
        self.last = Some((t, r.mv));
        self.last_pct = r.pct;
        self.charge_mode = r.charge_mode;
        if fell {
            self.usb = false;
        }
        if self.since.is_none() || prev != Some(r.mv) {
            self.since = Some(t);
        }
        if jumped {
            self.first = None;
            self.recent.clear();
        }
        self.first.get_or_insert(t);
        self.recent.push_back((t, r.mv));
        while self.recent.front().is_some_and(|&(ti, _)| return t - ti > CHARGE_RISE.as_secs_f64()) {
            self.recent.pop_front();
        }
        if self.charging && fell {
            self.charging = false;
        }
        if !jumped && !self.charging && self.rising() {
            self.charging = true;
        }

        let stale = t - self.since.unwrap_or(t) > FROZEN.as_secs_f64();
        let kind = if (!r.charge_mode && (self.usb || r.mv >= CHARGED_MV)) || stale {
            Kind::Void
        } else if self.charging {
            Kind::Charging
        } else {
            Kind::Discharging
        };
        let usb_event = std::mem::take(&mut self.usb_event);
        let row = Row { t, mv: r.mv, pct: r.pct, rssi: r.rssi, clock: r.clock };

        let Some(seg) = &self.segment else {
            self.start_segment(vec![row], kind, r.codec, r.volume, prev, false);
            return;
        };
        if usb_event || jumped || seg.kind != kind || seg.codec != r.codec || (kind == Kind::Discharging && rose) {
            let unplug = kind == Kind::Discharging && (usb_event || jumped || seg.kind != Kind::Discharging);
            self.pending.clear();
            self.start_segment(vec![row], kind, r.codec, r.volume, prev, unplug);
            return;
        }
        let other = r.volume != seg.volume || (f64::from(r.rssi) - seg.signal()).abs() > SIGNAL_SPAN;
        if !other {
            self.pending.clear();
            if let Some(seg) = self.segment.as_mut() {
                seg.rows.push(row);
            }
            return;
        }
        if self.pending.last().is_some_and(|(_, volume)| return *volume != r.volume) {
            self.pending.clear();
        }
        self.pending.push((row, r.volume));
        if self.pending.len() >= DEBOUNCE {
            let before = seg.rows.last().map(|x| return x.mv);
            let rows = self.pending.drain(..).map(|(row, _)| return row).collect();
            self.start_segment(rows, kind, r.codec, r.volume, before, false);
        }
    }

    /// Closes the current log and starts the next with `rows`.
    fn start_segment(&mut self, rows: Vec<Row>, kind: Kind, codec: String, volume: u8, before: Option<u16>, unplug: bool) {
        if let Some(closed) = self.segment.take().and_then(Segment::close) {
            self.closed.push_back(closed);
        }
        let t0 = rows.first().map_or(0.0, |r| return r.t);
        let settle_until = if unplug { t0 + SETTLE.as_secs_f64() } else { t0 };
        self.segment = Some(Segment { kind, codec, volume, rows, settle_until, before });
    }

    pub fn estimate(&self) -> Estimate {
        let need = NEED_CHANGES;
        let (Some((t, v)), Some(seg)) = (self.last, &self.segment) else {
            return Estimate::Measuring { have: 0, need };
        };
        if !self.charge_mode && (self.usb || v >= CHARGED_MV) {
            return Estimate::Stale;
        }
        if t - self.since.unwrap_or(t) > FROZEN.as_secs_f64() {
            return if v >= CHARGED_MV { Estimate::AlmostFull } else { Estimate::Stale };
        }

        let changes = seg.changes();
        let n = changes.len();
        let first = changes.first().map(|&i| return &seg.rows[i]);
        let last = changes.last().map(|&i| return &seg.rows[i]);
        let (dp, dt) = match (first, last) {
            (Some(a), Some(b)) => ((a.pct - b.pct).abs(), b.t - a.t),
            _ => (0.0, 0.0),
        };
        let held = last.map_or(0.0, |b| return t - b.t);
        let p = last.map_or(self.last_pct, |b| return b.pct);

        match seg.kind {
            Kind::Void => return Estimate::Stale,
            Kind::Charging => {
                if n < need {
                    return if v >= CHARGED_MV { Estimate::AlmostFull } else { Estimate::Charging };
                }
                if p >= ALMOST_FULL_PCT || dp <= 0.0 {
                    return Estimate::AlmostFull;
                }
                return Estimate::Full(Duration::from_secs_f64(((100.0 - p) * dt / dp - held).max(0.0)));
            }
            Kind::Discharging => {
                // Only seen on USB power, with Charging Mode on here.
                if v >= CHARGED_MV {
                    return Estimate::AlmostFull;
                }
                let (sp, st) = (self.pool.0 + dp, self.pool.1 + dt);
                if (self.pool.1 <= 0.0 && n < need) || sp <= 0.0 || st <= 0.0 {
                    return Estimate::Measuring { have: n.min(need - 1), need };
                }
                let left = Duration::from_secs_f64((p * st / sp - held).max(0.0));
                if n < need {
                    return Estimate::EmptySaved { left, have: n, need };
                }
                return Estimate::Empty(left);
            }
        }
    }

    /// Readings over the last CHARGE_RISE never fell and ended higher than they started.
    fn rising(&self) -> bool {
        let (Some(t0), Some(&(tn, vn)), Some(&(_, vu))) = (self.first, self.recent.back(), self.recent.front()) else {
            return false;
        };
        if tn - t0 < CHARGE_RISE.as_secs_f64() {
            return false;
        }
        let rising = self.recent.iter().zip(self.recent.iter().skip(1)).all(|(x, y)| return y.1 >= x.1);
        return rising && vn > vu;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `i` times 10 s after start.
    fn at(est: &TimeLeft, i: u32) -> Instant {
        return est.start + Duration::from_secs(10 * u64::from(i));
    }

    fn reading(pct: f64, mv: u16) -> Reading {
        return Reading { mv, pct, codec: "LDAC".into(), volume: 16, rssi: -44, charge_mode: true, clock: "2027-01-01 10:00:00".into() };
    }

    fn add(est: &mut TimeLeft, i: u32, pct: f64, mv: u16) {
        est.add(at(est, i), reading(pct, mv));
    }

    fn empty_secs(est: &TimeLeft) -> f64 {
        return match est.estimate() {
            Estimate::Empty(d) | Estimate::EmptySaved { left: d, .. } => d.as_secs_f64(),
            _ => panic!("expected time to empty"),
        };
    }

    /// One reading change every 100 s, 1 mV and 0.5% each: 0.005 % per s.
    fn staircase(est: &mut TimeLeft, from: u32, to: u32) {
        for i in from..=to {
            add(est, i, 50.0 - 0.5 * f64::from(i / 10), 3800 - (i / 10) as u16);
        }
    }

    #[test]
    fn measuring_until_the_fourth_change() {
        let mut est = TimeLeft::new();
        for (to, have) in [(9, 0), (19, 1), (29, 2), (39, 3)] {
            staircase(&mut est, to - 9, to);
            assert!(matches!(est.estimate(), Estimate::Measuring { have: h, need: 4 } if h == have));
        }
        staircase(&mut est, 40, 40);
        // At the change: 48% at 0.005 % per s.
        assert!((empty_secs(&est) - 9600.0).abs() < 1e-6);
    }

    #[test]
    fn counts_down_through_a_hold() {
        let mut est = TimeLeft::new();
        staircase(&mut est, 0, 125);
        // Last change at 1200 s with 44%: 8800 s then, 50 s ago.
        assert!((empty_secs(&est) - 8750.0).abs() < 1e-6);
    }

    #[test]
    fn rate_is_total_change_over_total_time() {
        let mut est = TimeLeft::new();
        add(&mut est, 0, 50.0, 3800);
        add(&mut est, 10, 49.5, 3799);
        add(&mut est, 20, 49.0, 3798);
        add(&mut est, 50, 48.5, 3797);
        add(&mut est, 60, 48.0, 3796);
        // 1.5% from 100 s to 600 s: 0.003 % per s.
        assert!((empty_secs(&est) - 48.0 / 0.003).abs() < 1e-6);
    }

    #[test]
    fn saved_logs_give_a_number_at_once_and_pool_with_this_one() {
        let mut est = TimeLeft::new();
        est.set_pool((10.0, 2000.0));
        add(&mut est, 0, 50.0, 3800);
        assert!(matches!(est.estimate(), Estimate::EmptySaved { have: 0, need: 4, .. }));
        assert!((empty_secs(&est) - 50.0 / 0.005).abs() < 1e-6);
        staircase(&mut est, 1, 30);
        assert!(matches!(est.estimate(), Estimate::EmptySaved { have: 3, need: 4, .. }));
        // (10 + 1)% over (2000 + 200) s, from 48.5% at the last change, 0 s ago.
        assert!((empty_secs(&est) - 48.5 * 2200.0 / 11.0).abs() < 1e-6);
    }

    #[test]
    fn usb_with_charging_on_keeps_estimating_from_saved_logs() {
        let mut est = TimeLeft::new();
        est.set_pool((10.0, 2000.0));
        staircase(&mut est, 0, 50);
        est.usb_changed();
        add(&mut est, 51, 45.0, 3795);
        assert!(matches!(est.estimate(), Estimate::EmptySaved { have: 0, .. }));
    }

    #[test]
    fn frozen_reading_is_na() {
        let mut est = TimeLeft::new();
        staircase(&mut est, 0, 50);
        // Last change at 500 s; stale past 1200 s after it.
        for i in 51..=170u32 {
            add(&mut est, i, 45.0, 3795);
        }
        assert!(matches!(est.estimate(), Estimate::Empty(_)));
        add(&mut est, 171, 45.0, 3795);
        assert!(matches!(est.estimate(), Estimate::Stale));
    }

    #[test]
    fn flat_from_the_start_is_na_after_twenty_minutes() {
        let mut est = TimeLeft::new();
        for i in 0..=120u32 {
            add(&mut est, i, 98.0, 4187);
        }
        assert!(matches!(est.estimate(), Estimate::Measuring { have: 0, need: 4 }));
        add(&mut est, 121, 98.0, 4187);
        assert!(matches!(est.estimate(), Estimate::Stale));
    }

    #[test]
    fn on_the_charger_at_the_top_is_almost_full() {
        let mut est = TimeLeft::new();
        add(&mut est, 0, 100.0, 4258);
        assert!(matches!(est.estimate(), Estimate::AlmostFull));
        est.set_pool((10.0, 2000.0));
        assert!(matches!(est.estimate(), Estimate::AlmostFull));
    }

    #[test]
    fn one_reading_uses_saved_logs_only() {
        let pool = (10.0, 2000.0);
        match TimeLeft::once(reading(50.0, 3800), pool) {
            Some(Estimate::Empty(d)) => assert!((d.as_secs_f64() - 50.0 / 0.005).abs() < 1e-6),
            _ => panic!("expected time to empty"),
        }
        assert!(TimeLeft::once(reading(50.0, 3800), (0.0, 0.0)).is_none());
        assert!(matches!(TimeLeft::once(reading(100.0, 4258), pool), Some(Estimate::AlmostFull)));
        let mut off = reading(100.0, 4237);
        off.charge_mode = false;
        assert!(matches!(TimeLeft::once(off, (0.0, 0.0)), Some(Estimate::Stale)));
    }

    #[test]
    fn rise_on_battery_starts_over() {
        let mut est = TimeLeft::new();
        staircase(&mut est, 0, 50);
        add(&mut est, 51, 45.5, 3799);
        assert!(matches!(est.estimate(), Estimate::Measuring { have: 0, need: 4 }));
    }

    #[test]
    fn charger_jump_restarts_measuring() {
        let mut est = TimeLeft::new();
        staircase(&mut est, 0, 50);
        add(&mut est, 51, 30.0, 3700);
        assert!(matches!(est.estimate(), Estimate::Measuring { have: 0, need: 4 }));
    }

    #[test]
    fn rising_three_minutes_is_charging_then_full_in() {
        let mut est = TimeLeft::new();
        // Up 1 mV and 0.6% every 30 s: 0.02 % per s.
        let up = |est: &mut TimeLeft, i: u32| add(est, i, 40.0 + 0.6 * f64::from(i / 3), 3900 + (i / 3) as u16);
        for i in 0..=29u32 {
            up(&mut est, i);
        }
        assert!(matches!(est.estimate(), Estimate::Charging));
        for i in 30..=31u32 {
            up(&mut est, i);
        }
        // Charging from 180 s; 4th change after that at 300 s with 46%: 54 / 0.02 = 2700 s, 10 s ago.
        match est.estimate() {
            Estimate::Full(d) => assert!((d.as_secs_f64() - 2690.0).abs() < 1e-6),
            _ => panic!("expected time to full"),
        }
    }

    #[test]
    fn charging_flat_at_the_top_then_a_fall_ends_it() {
        let mut est = TimeLeft::new();
        for i in 0..=18u32 {
            add(&mut est, i, 95.0 + 0.25 * f64::from(i), 4200 + i as u16);
        }
        for i in 19..=60u32 {
            add(&mut est, i, 100.0, 4218);
        }
        assert!(matches!(est.estimate(), Estimate::AlmostFull));
        add(&mut est, 61, 100.0, 4210);
        assert!(!est.charging);
    }

    #[test]
    fn usb_with_charging_off_is_na_until_a_fall() {
        let mut est = TimeLeft::new();
        let off = |est: &mut TimeLeft, i: u32, pct: f64, mv: u16| {
            let mut r = reading(pct, mv);
            r.charge_mode = false;
            est.add(at(est, i), r);
        };
        for i in 0..=50u32 {
            off(&mut est, i, 50.0 - 0.5 * f64::from(i / 10), 3800 - (i / 10) as u16);
        }
        assert!(matches!(est.estimate(), Estimate::Empty(_)));
        // Plugged in at 3795 mV: one step up, then flat (as on 2026-12-20).
        est.usb_changed();
        off(&mut est, 51, 45.5, 3797);
        off(&mut est, 52, 45.5, 3797);
        assert!(matches!(est.estimate(), Estimate::Stale));
        // Unplugged: the reading falls in the same poll.
        est.usb_changed();
        off(&mut est, 53, 44.5, 3793);
        assert!(!matches!(est.estimate(), Estimate::Stale));
    }

    #[test]
    fn above_any_battery_reading_with_charging_off_is_na() {
        let mut est = TimeLeft::new();
        let mut r = reading(100.0, 4237);
        r.charge_mode = false;
        est.add(at(&est, 0), r);
        assert!(matches!(est.estimate(), Estimate::Stale));
    }

    #[test]
    fn a_qualified_session_is_saved_from_first_to_last_change() {
        let mut est = TimeLeft::new();
        staircase(&mut est, 0, 55);
        est.finish();
        let closed = est.take_closed();
        assert_eq!(closed.len(), 1);
        let c = &closed[0];
        assert!(c.status == Status::Discharging && !c.full);
        assert_eq!(c.setup, Setup::new("LDAC", 16, -44.0));
        // Changes at 100..500 s.
        assert_eq!((c.rows[0].0, c.rows[0].1), (0.0, 3799));
        assert_eq!((c.rows[c.rows.len() - 1].0, c.rows[c.rows.len() - 1].1), (400.0, 3795));
    }

    #[test]
    fn a_short_session_is_not_saved() {
        let mut est = TimeLeft::new();
        staircase(&mut est, 0, 35);
        est.finish();
        assert!(est.take_closed().is_empty());
    }

    #[test]
    fn a_new_volume_must_hold_three_polls() {
        let mut est = TimeLeft::new();
        staircase(&mut est, 0, 50);
        // Two polls at volume 20, then back to 16: same log, those two polls dropped.
        for i in 51..=52u32 {
            let mut r = reading(45.0, 3795);
            r.volume = 20;
            est.add(at(&est, i), r);
        }
        staircase(&mut est, 53, 60);
        assert!(est.take_closed().is_empty());
        assert_eq!(est.segment.as_ref().map(|s| return s.rows.len()), Some(51 + 8));
        // Three polls at volume 20: the volume 16 log is cut and saved.
        for i in 61..=63u32 {
            let mut r = reading(44.5, 3794);
            r.volume = 20;
            est.add(at(&est, i), r);
        }
        let closed = est.take_closed();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].setup.volume, 16);
        assert_eq!(est.segment.as_ref().map(|s| return (s.volume, s.rows.len())), Some((20, 3)));
    }

    #[test]
    fn after_an_unplug_the_fragment_starts_five_minutes_later() {
        let mut est = TimeLeft::new();
        add(&mut est, 0, 90.0, 4100);
        est.usb_changed();
        // Unplugged: falls, then a change every 100 s for 20 min.
        for i in 1..=120u32 {
            add(&mut est, i, 89.0 - 0.5 * f64::from(i / 10), 4090 - (i / 10) as u16);
        }
        est.finish();
        let closed = est.take_closed();
        assert_eq!(closed.len(), 1);
        // Kept from 10 + 300 s; the first change after that is at 400 s.
        assert_eq!(closed[0].rows[0].1, 4090 - 4);
    }

    #[test]
    fn charger_to_shutoff_is_a_full_run() {
        let mut est = TimeLeft::new();
        add(&mut est, 0, 100.0, 4258);
        add(&mut est, 1, 99.0, 4160);
        for i in 2..=80u32 {
            add(&mut est, i, 99.0 - f64::from(i), 4160 - 11 * i as u16);
        }
        est.finish();
        let closed = est.take_closed();
        assert_eq!(closed.len(), 1);
        assert!(closed[0].full);
        assert_eq!(closed[0].rows[0].1, 4160);
    }

    #[test]
    fn charging_is_saved_from_detection_on() {
        let mut est = TimeLeft::new();
        for i in 0..=90u32 {
            add(&mut est, i, 40.0 + 0.6 * f64::from(i / 3), 3900 + (i / 3) as u16);
        }
        est.finish();
        let closed: Vec<Closed> = est.take_closed().into_iter().filter(|c| return c.status == Status::Charging).collect();
        assert_eq!(closed.len(), 1);
        // Charging from 180 s at 3906 mV; its first change after that is at 210 s.
        assert_eq!(closed[0].rows[0].1, 3907);
    }
}
