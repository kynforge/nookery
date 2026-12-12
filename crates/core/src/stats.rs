//! The stats nook's logic: its settings, frame rates from present times, CPU load from
//! system times, and the rows it shows. Nothing here touches Windows; `nookery_win::stats`
//! reads the sensors and draws.

use crate::model::Look;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

/// The stats nook's own file in the data folder.
pub const FILE_NAME: &str = "stats.json";

/// Which rows show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Rows {
    pub fps: bool,
    pub cpu: bool,
    pub gpu: bool,
    pub gpu_temp: bool,
    pub vram: bool,
    pub ram: bool,
}

impl Default for Rows {
    fn default() -> Rows {
        Rows {
            fps: true,
            cpu: true,
            gpu: true,
            gpu_temp: true,
            vram: true,
            ram: true,
        }
    }
}

/// Where the stats nook sits: its top-left corner in physical pixels on the virtual screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Spot {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct StatsSettings {
    /// Whether the stats nook shows. Nookery starts it at sign-in while this is on.
    pub on: bool,
    /// `None` until it is first placed or moved: then it starts at the top right of the
    /// primary monitor's work area.
    pub spot: Option<Spot>,
    pub look: Look,
    /// Percent, as a nook's transparency (0..=90, steps of 5).
    pub transparency: u8,
    /// Locked: clicks pass through to whatever is under it, so it never gets in a game's way.
    pub locked: bool,
    pub rows: Rows,
}

impl Default for StatsSettings {
    fn default() -> StatsSettings {
        StatsSettings {
            on: false,
            spot: None,
            look: Look::Neon,
            transparency: 20,
            locked: false,
            rows: Rows::default(),
        }
    }
}

// ---- frame rates ---------------------------------------------------------------------------

/// How long present times are kept: the 1% low is worked out over this.
pub const LOW_WINDOW_SECS: f64 = 10.0;
/// The frame rate is the average over this.
pub const FPS_WINDOW_SECS: f64 = 1.0;
/// With no present for this long an app is taken to have stopped drawing.
pub const STALE_SECS: f64 = 2.0;

/// One swap chain's present times, in seconds on one clock, oldest first.
#[derive(Debug, Default, Clone)]
pub struct FrameWindow {
    times: VecDeque<f64>,
}

impl FrameWindow {
    pub fn push(&mut self, t: f64) {
        // Events can arrive slightly out of order; keep the list sorted.
        if self.times.back().is_some_and(|&last| t < last) {
            let at = self.times.partition_point(|&x| x <= t);
            self.times.insert(at, t);
        } else {
            self.times.push_back(t);
        }
    }

    /// Drops times older than the 1% low's window.
    pub fn prune(&mut self, now: f64) {
        while self
            .times
            .front()
            .is_some_and(|&t| t < now - LOW_WINDOW_SECS)
        {
            self.times.pop_front();
        }
    }

    /// Presents in the last second.
    pub fn recent(&self, now: f64) -> usize {
        self.times
            .iter()
            .rev()
            .take_while(|&&t| t > now - FPS_WINDOW_SECS)
            .count()
    }

    /// Whether the last present is older than [`STALE_SECS`] (or there is none).
    pub fn is_stale(&self, now: f64) -> bool {
        self.times.back().is_none_or(|&t| now - t > STALE_SECS)
    }

    /// Frames a second over the last second: the gaps between its presents, averaged.
    /// `None` with fewer than two presents in it, or when the app has stopped drawing.
    pub fn fps(&self, now: f64) -> Option<f64> {
        if self.is_stale(now) {
            return None;
        }
        let mut last: Vec<f64> = self
            .times
            .iter()
            .rev()
            .take_while(|&&t| t > now - FPS_WINDOW_SECS)
            .copied()
            .collect();
        if last.len() < 2 {
            return None;
        }
        last.reverse();
        let span = last[last.len() - 1] - last[0];
        (span > 0.0).then(|| (last.len() - 1) as f64 / span)
    }

    /// The 1% low: the frame rate of the slowest 1% of frames in the last ten seconds (at
    /// least the one slowest), from the average of their gaps. `None` when stopped or with
    /// fewer than two presents.
    pub fn low_1pct(&self, now: f64) -> Option<f64> {
        if self.is_stale(now) || self.times.len() < 2 {
            return None;
        }
        let mut gaps: Vec<f64> = self
            .times
            .iter()
            .zip(self.times.iter().skip(1))
            .map(|(a, b)| b - a)
            .filter(|g| *g > 0.0)
            .collect();
        if gaps.is_empty() {
            return None;
        }
        gaps.sort_by(|a, b| b.total_cmp(a));
        let n = (gaps.len() / 100).max(1);
        let mean = gaps[..n].iter().sum::<f64>() / n as f64;
        Some(1.0 / mean)
    }
}

/// Present times for every process and swap chain seen.
#[derive(Debug, Default)]
pub struct PresentLog {
    chains: HashMap<(u32, u64), FrameWindow>,
}

impl PresentLog {
    pub fn push(&mut self, pid: u32, chain: u64, t: f64) {
        self.chains.entry((pid, chain)).or_default().push(t);
    }

    /// Drops old times, and chains that have stopped.
    pub fn prune(&mut self, now: f64) {
        self.chains.retain(|_, w| {
            w.prune(now);
            !w.is_stale(now)
        });
    }

    /// The process's busiest swap chain in the last second: an app with a launcher, an
    /// overlay or a second window has more than one, and the game is the busy one.
    pub fn for_process(&self, pid: u32, now: f64) -> Option<&FrameWindow> {
        self.chains
            .iter()
            .filter(|((p, _), w)| *p == pid && !w.is_stale(now))
            .max_by_key(|(_, w)| w.recent(now))
            .map(|(_, w)| w)
    }

    pub fn len(&self) -> usize {
        self.chains.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chains.is_empty()
    }
}

// ---- CPU -----------------------------------------------------------------------------------

/// `GetSystemTimes`' three counters, in 100 ns ticks. Kernel time includes idle time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SystemTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

/// The share of CPU time spent busy between two readings, 0..=1. `None` if no time passed.
pub fn cpu_load(before: SystemTimes, after: SystemTimes) -> Option<f64> {
    let idle = after.idle.wrapping_sub(before.idle);
    let total = after
        .kernel
        .wrapping_sub(before.kernel)
        .wrapping_add(after.user.wrapping_sub(before.user));
    if total == 0 || idle > total {
        return None;
    }
    Some((total - idle) as f64 / total as f64)
}

// ---- rows ----------------------------------------------------------------------------------

/// Why there is no frame rate to show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FpsState {
    /// Windows won't let this account read present times: it needs admin or membership of
    /// Performance Log Users.
    NeedsPermission,
    /// The present counter couldn't start for another reason.
    Unavailable,
    /// The app in front isn't drawing frames (the desktop, say).
    Idle,
    /// The app in front's frame rate.
    Frames { fps: f64, low_1pct: Option<f64> },
}

/// Bytes in use and in all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub used: u64,
    pub total: u64,
}

impl Usage {
    pub fn share(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.used as f64 / self.total as f64).clamp(0.0, 1.0)
        }
    }
}

/// One reading of everything. `None` for a reading this PC can't give.
#[derive(Debug, Clone, PartialEq)]
pub struct Readings {
    pub fps: FpsState,
    /// 0..=1.
    pub cpu: Option<f64>,
    /// 0..=1.
    pub gpu: Option<f64>,
    /// Degrees Celsius.
    pub gpu_temp: Option<f64>,
    pub vram: Option<Usage>,
    pub ram: Option<Usage>,
}

/// How hard a reading says the PC is working: the stats nook colors a warm reading amber
/// and a hot one red-orange.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Heat {
    Cool,
    Warm,
    Hot,
}

fn heat(v: f64, warm: f64, hot: f64) -> Heat {
    if v >= hot {
        Heat::Hot
    } else if v >= warm {
        Heat::Warm
    } else {
        Heat::Cool
    }
}

/// One line of the stats nook.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub label: &'static str,
    pub value: String,
    /// A small line under the value (the frame time and 1% low), if any.
    pub detail: Option<String>,
    /// How full its meter bar is, 0..=1; `None` for no bar.
    pub meter: Option<f64>,
    pub heat: Heat,
    /// The big row at the top: the frame rate.
    pub hero: bool,
}

const GB: f64 = 1024.0 * 1024.0 * 1024.0;

fn gigabytes(u: Usage) -> String {
    format!(
        "{:.1} / {:.0} GB",
        u.used as f64 / GB,
        (u.total as f64 / GB).round()
    )
}

fn percent(v: f64) -> String {
    format!("{:.0}%", (v * 100.0).clamp(0.0, 100.0))
}

/// The rows to show, in order, for `show`. A reading this PC can't give shows a dash, so
/// the nook keeps its shape.
pub fn rows(r: &Readings, show: &Rows) -> Vec<Row> {
    let mut out = Vec::new();
    let dash = || "—".to_owned();
    if show.fps {
        let (value, detail, h) = match r.fps {
            FpsState::Frames { fps, low_1pct } => {
                let ms = 1000.0 / fps;
                let detail = match low_1pct {
                    Some(low) => format!("{ms:.1} ms · 1% low {low:.0}"),
                    None => format!("{ms:.1} ms"),
                };
                (format!("{fps:.0}"), Some(detail), heat(-fps, -60.0, -30.0))
            }
            // Two hyphens: a lone dash in the big monospaced digits reads as a line.
            FpsState::Idle => (
                "--".to_owned(),
                Some("No game drawing".to_owned()),
                Heat::Cool,
            ),
            FpsState::NeedsPermission => (
                "--".to_owned(),
                Some("Turn on FPS in the menu".to_owned()),
                Heat::Cool,
            ),
            FpsState::Unavailable => (
                "--".to_owned(),
                Some("FPS unavailable".to_owned()),
                Heat::Cool,
            ),
        };
        out.push(Row {
            label: "FPS",
            value,
            detail,
            meter: None,
            heat: h,
            hero: true,
        });
    }
    let load = |label, v: Option<f64>| Row {
        label,
        value: v.map_or_else(dash, percent),
        detail: None,
        meter: v.map(|v| v.clamp(0.0, 1.0)),
        heat: v.map_or(Heat::Cool, |v| heat(v, 0.75, 0.9)),
        hero: false,
    };
    let usage = |label, u: Option<Usage>| Row {
        label,
        value: u.map_or_else(dash, gigabytes),
        detail: None,
        meter: u.map(|u| u.share()),
        heat: u.map_or(Heat::Cool, |u| heat(u.share(), 0.8, 0.9)),
        hero: false,
    };
    if show.cpu {
        out.push(load("CPU", r.cpu));
    }
    if show.gpu {
        out.push(load("GPU", r.gpu));
    }
    if show.gpu_temp {
        out.push(Row {
            label: "GPU temp",
            value: r.gpu_temp.map_or_else(dash, |t| format!("{t:.0}°C")),
            detail: None,
            // 30..=90 °C fills the bar.
            meter: r.gpu_temp.map(|t| ((t - 30.0) / 60.0).clamp(0.0, 1.0)),
            heat: r.gpu_temp.map_or(Heat::Cool, |t| heat(t, 75.0, 83.0)),
            hero: false,
        });
    }
    if show.vram {
        out.push(usage("VRAM", r.vram));
    }
    if show.ram {
        out.push(usage("RAM", r.ram));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steady(fps: f64, from: f64, to: f64) -> FrameWindow {
        let mut w = FrameWindow::default();
        let mut t = from;
        while t <= to {
            w.push(t);
            t += 1.0 / fps;
        }
        w
    }

    #[test]
    fn a_steady_144_reads_144() {
        let w = steady(144.0, 0.0, 5.0);
        let fps = w.fps(5.0).unwrap();
        assert!((fps - 144.0).abs() < 0.5, "{fps}");
    }

    #[test]
    fn one_long_frame_drags_the_1pct_low_down() {
        let mut w = steady(100.0, 0.0, 3.0);
        // A 100 ms hitch, then steady again.
        let mut t = 3.1;
        while t <= 6.0 {
            w.push(t);
            t += 0.01;
        }
        let low = w.low_1pct(6.0).unwrap();
        // ~600 gaps: the slowest 6 are the hitch and five 10 ms gaps, so 1/(0.15/6) = 40.
        assert!(low < 50.0, "{low}");
        assert!(w.fps(6.0).unwrap() > 95.0);
    }

    #[test]
    fn an_app_that_stopped_drawing_has_no_rate() {
        let w = steady(60.0, 0.0, 1.0);
        assert!(w.fps(1.5).is_some());
        assert_eq!(w.fps(3.5), None);
        assert_eq!(w.low_1pct(3.5), None);
    }

    #[test]
    fn out_of_order_presents_are_kept_sorted() {
        let mut w = FrameWindow::default();
        for t in [0.0, 0.2, 0.1, 0.3] {
            w.push(t);
        }
        assert_eq!(w.times, [0.0, 0.1, 0.2, 0.3]);
    }

    #[test]
    fn prune_keeps_ten_seconds() {
        let mut w = steady(10.0, 0.0, 20.0);
        w.prune(20.0);
        assert!(w.times.front().unwrap() >= &10.0);
    }

    #[test]
    fn the_busiest_swap_chain_of_the_process_wins() {
        let mut log = PresentLog::default();
        for i in 0..120 {
            log.push(7, 1, 1.0 + i as f64 / 120.0);
        }
        for i in 0..10 {
            log.push(7, 2, 1.0 + i as f64 / 10.0);
            log.push(9, 3, 1.0 + i as f64 / 10.0);
        }
        let w = log.for_process(7, 2.0).unwrap();
        assert!(w.fps(2.0).unwrap() > 100.0);
        assert!(log.for_process(8, 2.0).is_none());
    }

    #[test]
    fn prune_drops_stopped_chains() {
        let mut log = PresentLog::default();
        log.push(1, 1, 0.0);
        log.push(1, 1, 0.1);
        log.push(2, 1, 9.9);
        log.prune(10.0);
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn cpu_load_is_busy_over_total() {
        let a = SystemTimes {
            idle: 100,
            kernel: 300,
            user: 100,
        };
        let b = SystemTimes {
            idle: 850,
            kernel: 1100,
            user: 300,
        };
        // total = 800 + 200 = 1000, idle 750: 25% busy.
        assert_eq!(cpu_load(a, b), Some(0.25));
        assert_eq!(cpu_load(a, a), None);
    }

    fn readings() -> Readings {
        Readings {
            fps: FpsState::Frames {
                fps: 143.6,
                low_1pct: Some(98.2),
            },
            cpu: Some(0.231),
            gpu: Some(0.97),
            gpu_temp: Some(64.0),
            vram: Some(Usage {
                used: 5 * 1024 * 1024 * 1024,
                total: 16 * 1024 * 1024 * 1024,
            }),
            ram: Some(Usage {
                used: 30 * 1024 * 1024 * 1024,
                total: 32 * 1024 * 1024 * 1024,
            }),
        }
    }

    #[test]
    fn rows_read_as_a_gamer_expects() {
        let rows = rows(&readings(), &Rows::default());
        let text: Vec<(&str, &str)> = rows.iter().map(|r| (r.label, r.value.as_str())).collect();
        assert_eq!(
            text,
            [
                ("FPS", "144"),
                ("CPU", "23%"),
                ("GPU", "97%"),
                ("GPU temp", "64°C"),
                ("VRAM", "5.0 / 16 GB"),
                ("RAM", "30.0 / 32 GB"),
            ]
        );
        assert_eq!(rows[0].detail.as_deref(), Some("7.0 ms · 1% low 98"));
        assert!(rows[0].hero);
        assert_eq!(rows[2].heat, Heat::Hot);
        assert_eq!(rows[3].heat, Heat::Cool);
        assert_eq!(rows[5].heat, Heat::Hot);
    }

    #[test]
    fn hidden_rows_stay_hidden_and_missing_readings_show_a_dash() {
        let mut r = readings();
        r.gpu_temp = None;
        r.fps = FpsState::NeedsPermission;
        let show = Rows {
            ram: false,
            vram: false,
            ..Rows::default()
        };
        let rows = rows(&r, &show);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].value, "--");
        assert_eq!(rows[0].detail.as_deref(), Some("Turn on FPS in the menu"));
        assert_eq!(rows[3].value, "—");
        assert_eq!(rows[3].meter, None);
    }

    #[test]
    fn low_fps_runs_hot() {
        let mut r = readings();
        r.fps = FpsState::Frames {
            fps: 25.0,
            low_1pct: None,
        };
        assert_eq!(rows(&r, &Rows::default())[0].heat, Heat::Hot);
    }

    #[test]
    fn settings_read_with_missing_fields() {
        let s: StatsSettings = serde_json::from_str(r#"{"On":true,"Rows":{"Ram":false}}"#).unwrap();
        assert!(s.on);
        assert!(!s.rows.ram);
        assert!(s.rows.fps);
        assert_eq!(s.look, Look::Neon);
        let back: StatsSettings =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
