//! The stats nook's logic: its settings, CPU load from system times, and the rows it shows.
//! It never reads frame rates, so it never needs admin rights. Nothing here touches Windows; `nookery_win::stats`
//! reads the sensors and draws.

use crate::model::Look;
use serde::{Deserialize, Serialize};

/// The stats nook's own file in the data folder.
pub const FILE_NAME: &str = "stats.json";

/// Which rows show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Rows {
    pub cpu: bool,
    pub gpu: bool,
    pub gpu_temp: bool,
    pub vram: bool,
    pub ram: bool,
}

impl Default for Rows {
    fn default() -> Rows {
        Rows {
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
    /// How full its meter bar is, 0..=1; `None` for no bar.
    pub meter: Option<f64>,
    pub heat: Heat,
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
    let load = |label, v: Option<f64>| Row {
        label,
        value: v.map_or_else(dash, percent),
        meter: v.map(|v| v.clamp(0.0, 1.0)),
        heat: v.map_or(Heat::Cool, |v| heat(v, 0.75, 0.9)),
    };
    let usage = |label, u: Option<Usage>| Row {
        label,
        value: u.map_or_else(dash, gigabytes),
        meter: u.map(|u| u.share()),
        heat: u.map_or(Heat::Cool, |u| heat(u.share(), 0.8, 0.9)),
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
            // 30..=90 °C fills the bar.
            meter: r.gpu_temp.map(|t| ((t - 30.0) / 60.0).clamp(0.0, 1.0)),
            heat: r.gpu_temp.map_or(Heat::Cool, |t| heat(t, 75.0, 83.0)),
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
                ("CPU", "23%"),
                ("GPU", "97%"),
                ("GPU temp", "64°C"),
                ("VRAM", "5.0 / 16 GB"),
                ("RAM", "30.0 / 32 GB"),
            ]
        );
        assert_eq!(rows[1].heat, Heat::Hot);
        assert_eq!(rows[2].heat, Heat::Cool);
        assert_eq!(rows[4].heat, Heat::Hot);
    }

    #[test]
    fn hidden_rows_stay_hidden_and_missing_readings_show_a_dash() {
        let mut r = readings();
        r.gpu_temp = None;
        let show = Rows {
            ram: false,
            vram: false,
            ..Rows::default()
        };
        let rows = rows(&r, &show);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].value, "—");
        assert_eq!(rows[2].meter, None);
    }

    #[test]
    fn settings_read_with_missing_fields() {
        // A file from the FPS build still reads: its `Fps` row is ignored.
        let s: StatsSettings =
            serde_json::from_str(r#"{"On":true,"Rows":{"Ram":false,"Fps":true}}"#).unwrap();
        assert!(s.on);
        assert!(!s.rows.ram);
        assert!(s.rows.cpu);
        assert_eq!(s.look, Look::Neon);
        let back: StatsSettings =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
