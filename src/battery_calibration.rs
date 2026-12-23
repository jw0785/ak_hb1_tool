//! Real battery percentage, from a full discharge logged with --log or --live, or the built-in
//! reference discharge on a computer without one.
//! The HB1's own figure is a lerp from 3.3 V to 4.2 V, which ignores the cell's curve.

use std::fs;
use std::path::Path;

use crate::battery_log;

/// Searched for logged runs, relative to the current directory.
pub const LOG_DIR: &str = "logs";

/// Only seen on USB power: on battery the 2026-12-20 run never read above 4171.
/// A run starts after the last reading at or above this (charger just removed).
pub const CHARGED_MV: u16 = 4200;
/// A run is complete only if it ends at or below this (HB1 shut off).
pub const FLAT_MV: u16 = 3320;
pub const MIN_READINGS: usize = 60;
/// Rolling median half-width, in readings.
const SMOOTH: usize = 5;
/// Gaps longer than this many steps = HB1 off.
const GAP_STEPS: f64 = 3.0;
/// $D$: B-spline control point spacing, mV. On 2026-12-20, 25 left at most 2.1% per 6 mV step
/// (straight lines between hold points: 5.4%; the hold points as control points: 4.1%); 50
/// drifted 4.8% from the hold points instead of 3.4%.
const SPACING_MV: f64 = 25.0;
/// The 2026-12-20 full discharge (LDAC, volume 16, about -44 dBm) as the journal stores it:
/// time from 0 in s, mV.
const REFERENCE: &str = include_str!("reference_discharge.csv");

/// Voltage-to-percentage curve from one reference discharge.
pub struct Calibration {
    /// $T$, seconds.
    total: f64,
    /// $u_1$, mV.
    bottom: f64,
    /// $D'$, mV.
    step: f64,
    /// $z_0, \dots, z_{q+1}$, seconds.
    z: Vec<f64>,
}

/// Newest complete discharge among the .csv files in `dir`.
pub fn load(dir: &Path) -> Option<Calibration> {
    return fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("csv")))
        .filter_map(|p| fs::read_to_string(p).ok())
        .filter_map(|text| from_csv(&text))
        .max_by_key(|(end, _)| *end)
        .map(|(_, calibration)| calibration);
}

/// Curve from the built-in reference discharge, for a computer with no full run of its own.
pub fn reference() -> Calibration {
    let rows: Vec<(f64, u16)> = REFERENCE
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (t, mv) = line.split_once(',')?;
            return Some((t.parse().ok()?, mv.parse().ok()?));
        })
        .collect();
    return from_normalized(&rows).expect("the reference discharge is a full run");
}

impl Calibration {
    /// Percentage left at reading $v$, unrounded.
    ///
    /// $$
    /// \begin{align*}
    /// v & {: \text{reading, mV}}\\
    /// u_1, D', z_0..z_{q+1} & {: \text{B-spline (see spline)}}\\
    /// T & {: \text{reference discharge length, s}}\\
    /// & \text{-----------------}\\
    /// i & = \min(\lfloor (v - u_1) / D' \rfloor + 1,\ q - 1)\\
    /// r & = (v - u_1) / D' - (i - 1)\\
    /// t(v) & = \begin{cases}
    ///     0 & v > u_q\\
    ///     T & v < u_1\\
    ///     \tfrac16 \left[z_{i-1}(1-r)^3 + z_i(3r^3 - 6r^2 + 4) + z_{i+1}(-3r^3 + 3r^2 + 3r + 1) + z_{i+2}\,r^3\right] & \text{otherwise}
    /// \end{cases}\\
    /// p(v) & = 100 \cdot \frac{T - t(v)}{T}
    /// \end{align*}
    /// $$
    pub fn percent(&self, mv: u16) -> f64 {
        let v = f64::from(mv);
        let q = self.z.len() - 2;
        let t = if v > self.bottom + self.step * (q - 1) as f64 {
            0.0
        } else if v < self.bottom {
            self.total
        } else {
            let x = (v - self.bottom) / self.step;
            let i = (x.floor() as usize).min(q - 2);
            let r = x - i as f64;
            let (r2, r3) = (r * r, r * r * r);
            let z = &self.z[i..i + 4];
            (z[0] * (1.0 - r).powi(3) + z[1] * (3.0 * r3 - 6.0 * r2 + 4.0) + z[2] * (-3.0 * r3 + 3.0 * r2 + 3.0 * r + 1.0) + z[3] * r3) / 6.0
        };
        return 100.0 * (self.total - t.clamp(0.0, self.total)) / self.total;
    }
}

/// Newest complete discharge in a --log file, with its end time (to pick the newest).
fn from_csv(text: &str) -> Option<(i64, Calibration)> {
    let rows = battery_log::parse(text);
    let times: Vec<i64> = rows.iter().map(|r| return r.time).collect();
    let mvs: Vec<u16> = rows.iter().map(|r| return r.mv).collect();
    let run = find_run(&times, &mvs)?;
    let calibration = from_run(&run.elapsed, &mvs[run.start..], run.total)?;
    return Some((*times.last()?, calibration));
}

/// The on-battery part of a full discharge: readings `start..` of the log.
pub struct Run {
    pub start: usize,
    /// $e_k$, seconds.
    pub elapsed: Vec<f64>,
    /// $T$, seconds.
    pub total: f64,
}

/// Last full discharge in a log: it starts after the last reading $\ge$ CHARGED_MV and must end
/// $\le$ FLAT_MV.
///
/// $$
/// \begin{align*}
/// \tau_k, v_k & {: \text{clock time (s) and reading (mV) of on-battery reading } k = 1..n}\\
/// \operatorname{sort}(x)_i & {: i\text{-th smallest of } x \text{, counting from 0}}\\
/// & \text{-----------------}\\
/// g_k & = \tau_{k+1} - \tau_k \quad \text{(gaps)}\\
/// s & = \operatorname{sort}(g)_{\lfloor (n-1)/2 \rfloor} \quad \text{(logging step)}\\
/// e_1 & = s / 2\\
/// e_{k+1} & = e_k + \begin{cases} g_k & g_k \le 3s\\ s & g_k > 3s \text{ (HB1 off)} \end{cases} \quad \text{(time on battery)}\\
/// T & = e_n + s / 2
/// \end{align*}
/// $$
pub fn find_run(times: &[i64], mvs: &[u16]) -> Option<Run> {
    let start = mvs.iter().rposition(|&mv| return mv >= CHARGED_MV)? + 1;
    let (times, mvs) = (&times[start..], &mvs[start..]);
    if mvs.len() < MIN_READINGS || *mvs.last()? > FLAT_MV {
        return None;
    }

    let mut gaps: Vec<i64> = times.windows(2).map(|w| return w[1] - w[0]).collect();
    gaps.sort_unstable();
    let s = gaps[gaps.len() / 2] as f64;
    if s <= 0.0 {
        return None;
    }

    let mut elapsed = Vec::with_capacity(times.len());
    let mut t = s / 2.0;
    elapsed.push(t);
    for w in times.windows(2) {
        let g = (w[1] - w[0]) as f64;
        t += if g > GAP_STEPS * s { s } else { g };
        elapsed.push(t);
    }
    return Some(Run { start, elapsed, total: t + s / 2.0 });
}

/// A full discharge stored by the journal: time from 0, gaps already closed.
///
/// $$
/// \begin{align*}
/// \theta_k, v_k & {: \text{stored time (s) and reading (mV), } k = 1..n}\\
/// & \text{-----------------}\\
/// s & = \operatorname{sort}(\theta_{k+1} - \theta_k)_{\lfloor (n-1)/2 \rfloor}\\
/// e_k & = \theta_k + s / 2\\
/// T & = \theta_n + s
/// \end{align*}
/// $$
pub fn from_normalized(rows: &[(f64, u16)]) -> Option<Calibration> {
    if rows.len() < MIN_READINGS {
        return None;
    }
    let mut gaps: Vec<f64> = rows.windows(2).map(|w| return w[1].0 - w[0].0).collect();
    gaps.sort_by(f64::total_cmp);
    let s = gaps[gaps.len() / 2];
    if s <= 0.0 {
        return None;
    }
    let elapsed: Vec<f64> = rows.iter().map(|r| return r.0 + s / 2.0).collect();
    let mvs: Vec<u16> = rows.iter().map(|r| return r.1).collect();
    return from_run(&elapsed, &mvs, rows[rows.len() - 1].0 + s);
}

/// Curve through the middle of each hold of the smoothed, never-rising readings.
///
/// $$
/// \begin{align*}
/// e_k, v_k & {: \text{time on battery (s) and reading (mV), } k = 1..n}\\
/// & \text{-----------------}\\
/// w_k & = (v_{\max(1, k-5)}, \dots, v_{\min(n, k+5)})\\
/// m_k & = \operatorname{sort}(w_k)_{\lfloor |w_k| / 2 \rfloor} \quad \text{(upper median)}\\
/// \ell_k & = \min(m_1, \dots, m_k)\\
/// \{a_h, \dots, b_h\} & = h\text{-th run of equal } \ell_k \text{, } h = 1..H \quad \text{(holds)}\\
/// (t_h, c_h) & = \left(\frac{e_{a_h} + e_{b_h}}{2},\ \ell_{a_h}\right) \quad \text{(mid-hold curve, smoothed by spline)}
/// \end{align*}
/// $$
pub fn from_run(elapsed: &[f64], mvs: &[u16], total: f64) -> Option<Calibration> {
    let v: Vec<f64> = mvs.iter().map(|&mv| return f64::from(mv)).collect();
    let mut low = f64::INFINITY;
    let lows: Vec<(f64, f64)> = (0..v.len())
        .map(|k| {
            let mut w = v[k.saturating_sub(SMOOTH)..(k + SMOOTH + 1).min(v.len())].to_vec();
            w.sort_by(f64::total_cmp);
            low = low.min(w[w.len() / 2]);
            return (elapsed[k], low);
        })
        .collect();
    let curve: Vec<(f64, f64)> = lows
        .chunk_by(|x, y| x.1 == y.1)
        .map(|hold| return ((hold[0].0 + hold[hold.len() - 1].0) / 2.0, hold[0].1))
        .collect();
    if curve.len() < 2 {
        return None;
    }

    let (bottom, step, z) = spline(&curve);
    return Some(Calibration { total, bottom, step, z });
}

/// Control values for a uniform cubic B-spline in mV, taken straight off the mid-hold curve: the
/// spline's own 1/6, 4/6, 1/6 weights smooth it, and it falls wherever the control values fall.
///
/// $$
/// \begin{align*}
/// (t_k, c_k) & {: \text{mid-hold curve, } k = 1..H \text{, } c_k \text{ falling (from\_run)}}\\
/// D & {: \text{SPACING\_MV}}\\
/// & \text{-----------------}\\
/// L(v) & = t_k + (t_{k+1} - t_k) \frac{c_k - v}{c_k - c_{k+1}} \quad (c_{k+1} \le v \le c_k)\\
/// q & = \lceil (c_1 - c_H) / D \rceil + 1\\
/// D' & = (c_1 - c_H) / (q - 1)\\
/// u_i & = c_H + (i - 1)\,D'\\
/// z_i & = L(u_i) \quad (i = 1..q)\\
/// z_0 & = 2z_1 - z_2, \quad z_{q+1} = 2z_q - z_{q-1} \quad \text{(so the ends land on } L\text{)}
/// \end{align*}
/// $$
fn spline(curve: &[(f64, f64)]) -> (f64, f64, Vec<f64>) {
    let (top, bottom) = (curve[0].1, curve[curve.len() - 1].1);
    let lerp = |v: f64| -> f64 {
        let k = curve.windows(2).position(|w| w[1].1 <= v).unwrap_or(curve.len() - 2);
        let ((t0, c0), (t1, c1)) = (curve[k], curve[k + 1]);
        return t0 + (t1 - t0) * (c0 - v) / (c0 - c1);
    };
    let q = ((top - bottom) / SPACING_MV).ceil() as usize + 1;
    let step = (top - bottom) / (q - 1) as f64;
    let mut z: Vec<f64> = (0..q).map(|i| return lerp(bottom + i as f64 * step)).collect();
    z.insert(0, 2.0 * z[0] - z[1]);
    z.push(2.0 * z[q] - z[q - 1]);
    return (bottom, step, z);
}

/// "2026-12-20 14:06:27" as seconds; time zone ignored, only differences are used.
///
/// $$
/// \begin{align*}
/// \text{year}, \dots, \text{second} & {: \text{fields of the stamp}}\\
/// \operatorname{days} & {: \text{days\_from\_civil}}\\
/// & \text{-----------------}\\
/// \text{seconds} & = 86400 \operatorname{days}(\text{year}, \text{month}, \text{day}) + 3600\,\text{hour} + 60\,\text{minute} + \text{second}
/// \end{align*}
/// $$
pub fn parse_time(stamp: &str) -> Option<i64> {
    let (date, time) = stamp.split_once(' ')?;
    let num = |s: Option<&str>| s?.parse::<i64>().ok();
    let mut d = date.split('-');
    let (y, m, day) = (num(d.next())?, num(d.next())?, num(d.next())?);
    let mut t = time.split(':');
    let (h, min, s) = (num(t.next())?, num(t.next())?, num(t.next())?);
    return Some(days_from_civil(y, m, day) * 86_400 + h * 3600 + min * 60 + s);
}

/// Days since 1970-01-01 for a Gregorian date (Howard Hinnant's days_from_civil).
///
/// $$
/// \begin{align*}
/// \text{year}, \text{month}, \text{day} & {: \text{month 1..12, day 1..31}}\\
/// & \text{-----------------}\\
/// \text{year}' & = \text{year} - [\text{month} \le 2] \quad \text{(year from March)}\\
/// \text{era} & = \lfloor \text{year}' / 400 \rfloor\\
/// \text{yoe} & = \text{year}' - 400\,\text{era}\\
/// \text{month}' & = (\text{month} + 9) \bmod 12\\
/// \text{doy} & = \lfloor (153\,\text{month}' + 2) / 5 \rfloor + \text{day} - 1 \quad \text{(from March 1)}\\
/// \text{doe} & = 365\,\text{yoe} + \lfloor \text{yoe} / 4 \rfloor - \lfloor \text{yoe} / 100 \rfloor + \text{doy}\\
/// \operatorname{days} & = 146097\,\text{era} + \text{doe} - 719468
/// \end{align*}
/// $$
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return era * 146_097 + doe - 719_468;
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "time,elapsed_s,reported_pct,mv,volume,codec,rssi_dbm";

    /// Charged reading on `day`, then `n` readings 30 s apart, 4100 mV falling evenly to `end_mv`.
    fn run_csv(day: &str, n: usize, end_mv: u16) -> String {
        let mut csv = format!("{day} 10:00:00,0,100,4250,16,LDAC,-42\n");
        for i in 0..n {
            let secs = 30 * (i + 1);
            let mv = 4100 - (4100 - end_mv as usize) * i / (n - 1);
            csv += &format!("{day} {:02}:{:02}:{:02},0,0,{mv},16,LDAC,-42\n", 10 + secs / 3600, secs / 60 % 60, secs % 60);
        }
        return csv;
    }

    /// 4100 for 10 readings, then 4044 for 10, then down to 3300: like 4004 -> 3948 on 2026-12-20.
    fn jump_csv() -> String {
        let mut csv = String::from("2026-12-20 10:00:00,0,100,4250,16,LDAC,-42\n");
        for i in 0..120usize {
            let secs = 30 * (i + 1);
            let mv = if i < 10 { 4100 } else if i < 20 { 4044 } else { 4044 - (4044 - 3300) * (i - 19) / 100 };
            csv += &format!("2026-12-20 {:02}:{:02}:{:02},0,0,{mv},16,LDAC,-42\n", 10 + secs / 3600, secs / 60 % 60, secs % 60);
        }
        return csv;
    }

    #[test]
    fn complete_run_maps_voltage_to_share_left() {
        let (_, cal) = from_csv(&format!("{HEADER}\n{}", run_csv("2026-12-20", 101, 3300))).expect("complete run");
        // 100 steps of 30 s, plus half a step at each end.
        assert_eq!(cal.total, 3030.0);
        assert_eq!(cal.percent(4200), 100.0);
        assert!((48.0..=52.0).contains(&cal.percent(3700)));
        assert_eq!(cal.percent(3200), 0.0);
        assert!(cal.percent(3900) > cal.percent(3800));
    }

    #[test]
    fn a_jump_after_a_hold_is_spread_over_time() {
        let (_, cal) = from_csv(&format!("{HEADER}\n{}", jump_csv())).expect("complete run");
        // Mid-hold to mid-hold is 56 mV over 300 s, so 28 mV is 150 s on straight lines; the old
        // start-of-hold curve gave it 15 s. The spline also pulls in some of the next lump below.
        let drop = cal.percent(4072) - cal.percent(4044);
        let straight = 100.0 * 150.0 / cal.total;
        assert!(drop > straight / 2.0 && drop < straight * 2.0, "28 mV inside the jump is worth {drop}%");
    }

    #[test]
    fn percent_never_rises_as_the_reading_falls() {
        let (_, cal) = from_csv(&format!("{HEADER}\n{}", jump_csv())).expect("complete run");
        for mv in 3200..4300u16 {
            assert!(cal.percent(mv) >= cal.percent(mv - 1), "{mv}: {} < {}", cal.percent(mv), cal.percent(mv - 1));
        }
    }

    #[test]
    fn run_that_did_not_reach_empty_is_ignored() {
        assert!(from_csv(&format!("{HEADER}\n{}", run_csv("2026-12-20", 101, 3500))).is_none());
    }

    #[test]
    fn long_gap_counts_as_one_step() {
        // Second half shifted 10 minutes later, as if the HB1 was off.
        let csv: String = run_csv("2026-12-20", 101, 3300)
            .lines()
            .enumerate()
            .map(|(i, line)| {
                if i < 51 {
                    return format!("{line}\n");
                }
                let (stamp, rest) = line.split_once(',').unwrap();
                let s = (parse_time(stamp).unwrap() + 600).rem_euclid(86_400);
                return format!("2026-12-20 {:02}:{:02}:{:02},{rest}\n", s / 3600, s / 60 % 60, s % 60);
            })
            .collect();
        let (_, cal) = from_csv(&format!("{HEADER}\n{csv}")).expect("complete run");
        assert_eq!(cal.total, 3030.0);
    }

    #[test]
    fn reference_curve_covers_the_whole_run() {
        let cal = reference();
        assert_eq!(cal.total, 18998.0);
        assert_eq!(cal.percent(4200), 100.0);
        assert_eq!(cal.percent(3200), 0.0);
        for mv in 3200..4300u16 {
            assert!(cal.percent(mv) >= cal.percent(mv - 1), "{mv}");
        }
    }

    #[test]
    fn later_run_in_the_same_file_wins() {
        let csv = format!("{HEADER}\n{}{}", run_csv("2026-12-20", 101, 3300), run_csv("2026-12-21", 121, 3300));
        let (_, cal) = from_csv(&csv).expect("complete run");
        assert_eq!(cal.total, 3630.0);
    }
}
