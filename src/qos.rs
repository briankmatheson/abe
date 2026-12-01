//! QoS arbiter: shares the drive between the exported volumes, in IOPS and
//! in bytes per second.
//!
//! Every volume abe exports sits on the same drive as whatever else the host
//! runs (on an xdebbie hub: the VMs' own disks, etcd among them). Left alone,
//! one busy volume can take the whole drive. abe sees every volume's live
//! load, so it decides how much each may have; the initiators enforce it
//! (abe-csi writes cgroup `io.max` from `GET /qos/<id>`).
//!
//! Each dimension (IOPS, bytes/s) is shared the same way, every
//! `ABE_QOS_INTERVAL_SECS` (5), with C the drive's capacity in it:
//!
//! - **guarantee** g, the same for every active volume: at most
//!   `ABE_QOS_GUARANTEE_IOPS` (250) / `ABE_QOS_GUARANTEE_BPS` (5 MB/s),
//!   lowered to half its fair share of the ceiling and so that the
//!   guarantees together never pass `ABE_QOS_GUARANTEE_PCT` (33) of C:
//!   `g = min(G, T / n / 2, C * 33% / n)`, n the active volumes, T the
//!   total below.
//! - **per-volume ceiling** at most `ABE_QOS_CEILING_PCT` (80) of C -- in
//!   bytes/s too: 80% of the measured line rate (the user, 2026-12-01), not
//!   a fixed figure -- so one volume can burst to most of the drive while
//!   the others are quiet. `ABE_QOS_MAX_BPS` (unset: none) can cap bytes/s
//!   lower still.
//! - **total**: the volumes together get at most T = 80% of C. While their
//!   demand is under 90% of T nothing is shaped (every ceiling is the
//!   per-volume maximum); past that the ceilings are water-filled: each
//!   active volume gets g, then the rest of T goes out max-min fair by
//!   demand, never above the per-volume maximum. An idle volume keeps g, so
//!   it can start at once; it gets more as soon as it shows demand.
//!
//! cgroup `io.max` limits reads and writes separately, so each ceiling is
//! also split by the volume's read/write mix (`read_ceiling_*`,
//! `write_ceiling_*`): each direction gets what it did plus headroom, the
//! rest goes half and half, and neither direction drops below g. A volume
//! can therefore do up to its ceiling plus g in total, never less than g
//! either way.
//!
//! Demand is read from the kernel's per-device counters
//! (`/sys/block/dm-N/stat`: reads, writes and sectors of each) of each
//! exported LV. A volume is active when it did any I/O in the last
//! `ACTIVE_WINDOW` samples.
//!
//! The drive's capacity: `ABE_IOPS_CAPACITY` and `ABE_BPS_CAPACITY`, else
//! what abe measured on its first run and recorded (`ABE_QOS_RECORD`,
//! /var/lib/abe/drive.json): fio on a scratch LV, 4k random writes at
//! iodepth 32 from 4 jobs (IOPS), then 1M sequential writes at iodepth 16
//! (bytes/s), 10 s each, only while the drive is quiet (it retries every
//! 10 min). Delete the record to measure again; `ABE_QOS_MEASURE=0` never
//! measures. A record from before bandwidth was measured has no bytes/s:
//! set `ABE_BPS_CAPACITY` or delete it. While a capacity is unknown that
//! dimension is not shaped (only `ABE_QOS_MAX_BPS`, if set, applies).

use log::{info, warn};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::env::var;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Samples a volume must have been idle for to stop counting as active.
const ACTIVE_WINDOW: usize = 12;
/// Below this much of the total, demand is not shaped at all.
const UNCONTENDED: f64 = 0.9;
/// A busy volume's ceiling is its demand plus this much headroom, so a
/// volume that is growing is not pinned to what it did last interval.
const HEADROOM: f64 = 1.25;
/// Bytes per sector in /sys/block/*/stat.
const SECTOR: f64 = 512.0;

/// One resource the arbiter shares out (IOPS, or bytes per second).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dim {
    /// what the drive does; None: not known, only `cap` applies
    pub capacity: Option<f64>,
    /// the most any volume is guaranteed
    pub guarantee: f64,
    pub guarantee_pct: f64,
    pub ceiling_pct: f64,
    /// fixed per-volume maximum (INFINITY: none)
    pub cap: f64,
}

impl Dim {
    fn total(&self) -> Option<f64> {
        self.capacity.map(|c| c * self.ceiling_pct / 100.0)
    }
    fn per_volume_max(&self) -> f64 {
        self.total().unwrap_or(f64::INFINITY).min(self.cap)
    }
    /// Shaped at all: there is a capacity to share or a fixed cap.
    fn shapes(&self) -> bool {
        self.per_volume_max().is_finite()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub iops: Dim,
    pub bps: Dim,
}

fn env_num(k: &str) -> Option<f64> {
    var(k)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| *v > 0.0)
}

/// A byte rate: `200M`/`200MB` (10^6), `200MiB` (2^20), `5G`, plain bytes.
/// `None` for `0`, `off`, `max`, `none` or nonsense.
pub fn parse_bytes(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches("/s").trim();
    if matches!(
        s.to_ascii_lowercase().as_str(),
        "" | "0" | "off" | "max" | "none"
    ) {
        return None;
    }
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (n, unit) = s.split_at(split);
    let n: f64 = n.parse().ok()?;
    let mult = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "ki" | "kib" => 1024.0,
        "mi" | "mib" => 1024.0 * 1024.0,
        "gi" | "gib" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some(n * mult).filter(|v| *v > 0.0)
}

/// A byte-rate variable: unset → `default`; set to 0/off/max → no limit.
fn env_bytes(k: &str, default: f64) -> f64 {
    match var(k) {
        Ok(v) => parse_bytes(&v).unwrap_or(f64::INFINITY),
        Err(_) => default,
    }
}

impl Params {
    /// The policy from the environment, with whatever capacities are known.
    pub fn with_capacity(iops: Option<f64>, bps: Option<f64>) -> Self {
        let guarantee_pct = env_num("ABE_QOS_GUARANTEE_PCT").unwrap_or(33.0).min(100.0);
        let ceiling_pct = env_num("ABE_QOS_CEILING_PCT").unwrap_or(80.0).min(100.0);
        Self {
            iops: Dim {
                capacity: iops,
                guarantee: env_num("ABE_QOS_GUARANTEE_IOPS").unwrap_or(250.0),
                guarantee_pct,
                ceiling_pct,
                cap: f64::INFINITY,
            },
            bps: Dim {
                capacity: bps,
                guarantee: env_bytes("ABE_QOS_GUARANTEE_BPS", 5e6),
                guarantee_pct,
                ceiling_pct,
                cap: env_bytes("ABE_QOS_MAX_BPS", f64::INFINITY),
            },
        }
    }
}

/// One volume's load over the last interval, per direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    pub read_iops: f64,
    pub write_iops: f64,
    pub read_bps: f64,
    pub write_bps: f64,
}

impl Load {
    fn iops(&self) -> f64 {
        self.read_iops + self.write_iops
    }
    fn bps(&self) -> f64 {
        self.read_bps + self.write_bps
    }
}

/// One volume's share, as `/qos` reports it. A ceiling of `None` is
/// unlimited.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Alloc {
    /// the most this volume may do now (read + write IOPS)
    pub ceiling_iops: Option<u64>,
    /// that, split by the read/write mix (for io.max riops/wiops)
    pub read_ceiling_iops: Option<u64>,
    pub write_ceiling_iops: Option<u64>,
    /// what it gets however busy the others are
    pub guarantee_iops: Option<u64>,
    /// what it did over the last interval
    pub demand_iops: u64,
    /// the same in bytes per second (io.max rbps/wbps)
    pub ceiling_bps: Option<u64>,
    pub read_ceiling_bps: Option<u64>,
    pub write_ceiling_bps: Option<u64>,
    pub guarantee_bps: Option<u64>,
    pub demand_bps: u64,
    pub active: bool,
}

/// One dimension's outcome: every volume's ceiling, the guarantee, and
/// whether the volumes are contending in it.
struct Shares {
    ceiling: BTreeMap<String, f64>,
    guarantee: f64,
    contended: bool,
}

/// Share one dimension. `demand` holds every exported volume's use of it
/// over the last interval; `active` those that did any I/O recently.
fn share(d: &Dim, demand: &BTreeMap<String, f64>, active: &BTreeSet<String>) -> Shares {
    let n = active.len().max(1) as f64;
    let vmax = d.per_volume_max();
    let Some((total, capacity)) = d.total().zip(d.capacity) else {
        // Nothing to share out: everyone just gets the fixed cap.
        return Shares {
            ceiling: demand.keys().map(|id| (id.clone(), vmax)).collect(),
            guarantee: d.guarantee.min(vmax),
            contended: false,
        };
    };
    let g = d
        .guarantee
        .min(total / n / 2.0)
        .min(capacity * d.guarantee_pct / 100.0 / n)
        .min(vmax);
    let busy: f64 = demand
        .iter()
        .filter(|(id, _)| active.contains(*id))
        .map(|(_, d)| *d)
        .sum();

    let contended = busy > total * UNCONTENDED;
    let mut ceiling: BTreeMap<String, f64> = BTreeMap::new();
    if !contended {
        for id in demand.keys() {
            ceiling.insert(id.clone(), vmax);
        }
    } else {
        // Everyone starts at the guarantee; the rest of the total goes to
        // the active volumes, max-min fair by what they want.
        let mut want: Vec<(String, f64)> = demand
            .iter()
            .filter(|(id, _)| active.contains(*id))
            .map(|(id, d)| (id.clone(), (d * HEADROOM).clamp(g, vmax) - g))
            .collect();
        want.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut rest = (total - g * want.len() as f64).max(0.0);
        let mut left = want.len();
        for (id, w) in want {
            let share = rest / left as f64;
            let give = w.min(share);
            ceiling.insert(id, g + give);
            rest -= give;
            left -= 1;
        }
        for id in demand.keys() {
            ceiling.entry(id.clone()).or_insert(g);
        }
    }
    for c in ceiling.values_mut() {
        *c = c.max(g);
    }
    Shares {
        ceiling,
        guarantee: g,
        contended,
    }
}

/// Split ceiling `c` between reads and writes: each direction gets what it
/// did (plus headroom), scaled down if that is more than `c`; what is left
/// goes half to each. Neither direction gets less than `g`.
pub fn split(c: f64, g: f64, read: f64, write: f64) -> (f64, f64) {
    if !c.is_finite() {
        return (c, c);
    }
    let (r, w) = (read.max(0.0) * HEADROOM, write.max(0.0) * HEADROOM);
    let (r, w) = if r + w >= c {
        (c * r / (r + w), c * w / (r + w))
    } else {
        let spare = (c - r - w) / 2.0;
        (r + spare, w + spare)
    };
    (r.max(g), w.max(g))
}

fn whole(x: f64) -> Option<u64> {
    x.is_finite().then(|| x.round() as u64)
}

/// The ceilings for this interval, and whether either dimension is
/// contended. `load` holds every exported volume's load over the last
/// interval; `active` those that did any I/O recently.
pub fn allocate(
    p: &Params,
    load: &BTreeMap<String, Load>,
    active: &BTreeSet<String>,
) -> (BTreeMap<String, Alloc>, bool) {
    let di: BTreeMap<String, f64> = load.iter().map(|(k, l)| (k.clone(), l.iops())).collect();
    let db: BTreeMap<String, f64> = load.iter().map(|(k, l)| (k.clone(), l.bps())).collect();
    let si = share(&p.iops, &di, active);
    let sb = share(&p.bps, &db, active);
    let gi = p.iops.shapes().then_some(si.guarantee);
    let gb = p.bps.shapes().then_some(sb.guarantee);
    let out = load
        .iter()
        .map(|(id, l)| {
            let ci = si.ceiling[id];
            let cb = sb.ceiling[id];
            let (ri, wi) = split(ci, si.guarantee, l.read_iops, l.write_iops);
            let (rb, wb) = split(cb, sb.guarantee, l.read_bps, l.write_bps);
            (
                id.clone(),
                Alloc {
                    ceiling_iops: whole(ci),
                    read_ceiling_iops: whole(ri),
                    write_ceiling_iops: whole(wi),
                    guarantee_iops: gi.and_then(whole),
                    demand_iops: l.iops().round() as u64,
                    ceiling_bps: whole(cb),
                    read_ceiling_bps: whole(rb),
                    write_ceiling_bps: whole(wb),
                    guarantee_bps: gb.and_then(whole),
                    demand_bps: l.bps().round() as u64,
                    active: active.contains(id),
                },
            )
        })
        .collect();
    (out, si.contended || sb.contended)
}

// ---------- sampling ----------

/// The cumulative counters of one device: reads, sectors read, writes,
/// sectors written.
type Counters = [u64; 4];

struct Sampler {
    last: BTreeMap<String, (Counters, Instant)>,
    recent: BTreeMap<String, VecDeque<bool>>,
}

/// Parse a /sys/block/*/stat line.
fn parse_stat(stat: &str) -> Option<Counters> {
    let f: Vec<u64> = stat
        .split_whitespace()
        .filter_map(|x| x.parse().ok())
        .collect();
    Some([*f.first()?, *f.get(2)?, *f.get(4)?, *f.get(6)?])
}

/// The counters of the device behind `lv` (an LV path).
fn counters(lv: &str) -> Option<Counters> {
    let dev = fs::canonicalize(lv).ok()?;
    let name = dev.file_name()?.to_str()?.to_string();
    parse_stat(&fs::read_to_string(format!("/sys/block/{name}/stat")).ok()?)
}

/// The exported volumes and their backing devices, from nvmet's configfs:
/// subsystem name == volume id, namespace 1's device_path == the LV.
fn exported(nvmet: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(rd) = fs::read_dir(format!("{nvmet}/subsystems")) else {
        return out;
    };
    for e in rd.flatten() {
        let id = e.file_name().to_string_lossy().to_string();
        let ns = e.path().join("namespaces");
        let Ok(nss) = fs::read_dir(&ns) else { continue };
        for n in nss.flatten() {
            if let Ok(p) = fs::read_to_string(n.path().join("device_path")) {
                let p = p.trim().to_string();
                if !p.is_empty() && Path::new(&p).exists() {
                    out.insert(id.clone(), p);
                    break;
                }
            }
        }
    }
    out
}

/// The rates between two samples `dt` seconds apart (zero if a counter
/// went backwards: the device was replaced).
fn rates(c0: &Counters, c: &Counters, dt: f64) -> Load {
    if dt <= 0.0 || c.iter().zip(c0).any(|(a, b)| a < b) {
        return Load::default();
    }
    let r = |i: usize| (c[i] - c0[i]) as f64 / dt;
    Load {
        read_iops: r(0),
        read_bps: r(1) * SECTOR,
        write_iops: r(2),
        write_bps: r(3) * SECTOR,
    }
}

impl Sampler {
    fn tick(
        &mut self,
        devices: &BTreeMap<String, String>,
    ) -> (BTreeMap<String, Load>, BTreeSet<String>) {
        let now = Instant::now();
        let mut load = BTreeMap::new();
        let mut active = BTreeSet::new();
        for (id, lv) in devices {
            let Some(c) = counters(lv) else { continue };
            let l = match self.last.get(id) {
                Some((c0, t0)) => rates(c0, &c, now.duration_since(*t0).as_secs_f64()),
                None => Load::default(),
            };
            self.last.insert(id.clone(), (c, now));
            let r = self.recent.entry(id.clone()).or_default();
            r.push_back(l.iops() >= 1.0);
            while r.len() > ACTIVE_WINDOW {
                r.pop_front();
            }
            if r.iter().any(|b| *b) {
                active.insert(id.clone());
            }
            load.insert(id.clone(), l);
        }
        self.last.retain(|id, _| devices.contains_key(id));
        self.recent.retain(|id, _| devices.contains_key(id));
        (load, active)
    }
}

// ---------- shared state and the task ----------

#[derive(Serialize, Clone, Default)]
pub struct Report {
    /// false: the arbiter is not running (yet), nothing is shaped
    pub enabled: bool,
    /// null while not known: that dimension is not shared out
    pub capacity_iops: Option<u64>,
    pub capacity_bps: Option<u64>,
    /// where the capacities came from: "ABE_IOPS_CAPACITY", "measured <when>"
    pub capacity_source: String,
    pub total_ceiling_iops: Option<u64>,
    pub total_ceiling_bps: Option<u64>,
    pub contended: bool,
    pub volumes: BTreeMap<String, Alloc>,
}

fn state() -> &'static Mutex<Report> {
    static S: OnceLock<Mutex<Report>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Report::default()))
}

pub fn report() -> Report {
    state().lock().unwrap().clone()
}

// ---------- the drive's capacity ----------

/// What the drive does, as measured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub iops: f64,
    pub bps: f64,
}

/// The capacities found so far and where they came from.
#[derive(Clone, Default)]
struct Caps {
    iops: Option<f64>,
    bps: Option<f64>,
    source: String,
}

fn caps() -> &'static Mutex<Caps> {
    static C: OnceLock<Mutex<Caps>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Caps::default()))
}

/// Where the first-run measurement is kept (ABE_QOS_RECORD).
fn record_path() -> String {
    var("ABE_QOS_RECORD")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/var/lib/abe/drive.json".into())
}

#[derive(Serialize, serde::Deserialize)]
struct Record {
    capacity_iops: f64,
    /// absent in records from before 0.8
    #[serde(default)]
    capacity_bps: Option<f64>,
    measured_at: String,
    how: String,
}

fn load_record() -> Option<Record> {
    serde_json::from_str(&fs::read_to_string(record_path()).ok()?).ok()
}

fn save_record(m: Measured) -> std::io::Result<Record> {
    let r = Record {
        capacity_iops: m.iops.round(),
        capacity_bps: Some(m.bps.round()),
        measured_at: chrono::Utc::now().to_rfc3339(),
        how: "fio, direct, on a scratch LV: 4k random writes, iodepth 32, 4 jobs (IOPS); \
              1M sequential writes, iodepth 16 (bytes/s)"
            .into(),
    };
    let p = record_path();
    if let Some(d) = Path::new(&p).parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(&p, serde_json::to_vec_pretty(&r)?)?;
    Ok(r)
}

/// The drive's capacities: ABE_IOPS_CAPACITY / ABE_BPS_CAPACITY, else the
/// recorded first-run measurement, else measure now (once, then recorded)
/// unless ABE_QOS_MEASURE=0. Delete the record to measure again.
async fn capacity(measure: fn() -> std::io::Result<Measured>) -> Option<Caps> {
    let env_iops = env_num("ABE_IOPS_CAPACITY");
    let env_bps = var("ABE_BPS_CAPACITY").ok().and_then(|v| parse_bytes(&v));
    if let (Some(i), Some(b)) = (env_iops, env_bps) {
        return Some(Caps {
            iops: Some(i),
            bps: Some(b),
            source: "ABE_IOPS_CAPACITY, ABE_BPS_CAPACITY".into(),
        });
    }
    if let Some(r) = load_record() {
        if r.capacity_bps.is_none() && env_bps.is_none() {
            warn!(
                "qos: {} has no bandwidth (recorded before abe measured it): bytes/s is not \
                 shaped; set ABE_BPS_CAPACITY or delete the record to measure again",
                record_path()
            );
        }
        return Some(Caps {
            iops: env_iops.or(Some(r.capacity_iops)),
            bps: env_bps.or(r.capacity_bps),
            source: format!("measured {}", r.measured_at),
        });
    }
    if var("ABE_QOS_MEASURE").is_ok_and(|v| v == "0") {
        info!("qos: no recorded capacity and ABE_QOS_MEASURE=0: only what ABE_*_CAPACITY sets is shared out");
        return Some(Caps {
            iops: env_iops,
            bps: env_bps,
            source: "ABE_IOPS_CAPACITY/ABE_BPS_CAPACITY (partial)".into(),
        });
    }
    // Measure, on a quiet drive: measure_drive refuses while the drive is
    // busy; try again every ABE_QOS_RETRY_SECS (600) until it works.
    let retry = var("ABE_QOS_RETRY_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(600);
    loop {
        match tokio::task::spawn_blocking(measure).await {
            Ok(Ok(m)) if m.iops > 0.0 && m.bps > 0.0 => {
                let source = match save_record(m) {
                    Ok(r) => {
                        info!(
                            "qos: the drive does {:.0} IOPS and {:.0} MB/s; recorded in {}",
                            m.iops,
                            m.bps / 1e6,
                            record_path()
                        );
                        format!("measured {}", r.measured_at)
                    }
                    Err(e) => {
                        warn!("qos: measured the drive but could not record it in {}: {e}", record_path());
                        "measured (not recorded)".into()
                    }
                };
                return Some(Caps {
                    iops: env_iops.or(Some(m.iops.round())),
                    bps: env_bps.or(Some(m.bps.round())),
                    source,
                });
            }
            Ok(Ok(_)) => warn!("qos: the measurement came back empty"),
            Ok(Err(e)) => warn!(
                "qos: not measuring the drive yet: {e}; again in {retry}s (or set ABE_IOPS_CAPACITY and ABE_BPS_CAPACITY)"
            ),
            Err(e) => warn!("qos: measurement task: {e}"),
        }
        tokio::time::sleep(std::time::Duration::from_secs(retry)).await;
    }
}

/// Start the arbiter. It shares the drive out as soon as its capacity is
/// known (measuring it on the first run); until then only ABE_QOS_MAX_BPS,
/// if set, caps a volume.
pub fn spawn(nvmet: String, measure: fn() -> std::io::Result<Measured>) {
    tokio::spawn(async move {
        if let Some(c) = capacity(measure).await {
            *caps().lock().unwrap() = c;
        }
    });
    tokio::spawn(run(nvmet));
}

fn fmt_cap(c: Option<f64>, unit: &str, div: f64) -> String {
    c.map(|c| format!("{:.0} {unit}", c / div))
        .unwrap_or_else(|| format!("? {unit}"))
}

async fn run(nvmet: String) {
    let secs = var("ABE_QOS_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(5);
    let mut s = Sampler {
        last: BTreeMap::new(),
        recent: BTreeMap::new(),
    };
    let mut was_contended = false;
    let mut seen: Option<(Option<f64>, Option<f64>)> = None;
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(secs));
    loop {
        tick.tick().await;
        let c = caps().lock().unwrap().clone();
        let p = Params::with_capacity(c.iops, c.bps);
        if seen != Some((c.iops, c.bps)) {
            info!(
                "qos: drive {} and {} ({}); volumes together at most {}%, each at most {}%{}, \
                 guarantee {} IOPS and {} each, together at most {}%; every {secs}s",
                fmt_cap(c.iops, "IOPS", 1.0),
                fmt_cap(c.bps, "MB/s", 1e6),
                if c.source.is_empty() {
                    "capacity not known yet"
                } else {
                    &c.source
                },
                p.iops.ceiling_pct,
                p.iops.ceiling_pct,
                Some(p.bps.cap)
                    .filter(|x| x.is_finite())
                    .map(|c| format!(" and {}", fmt_cap(Some(c), "MB/s", 1e6)))
                    .unwrap_or_default(),
                p.iops.guarantee,
                fmt_cap(Some(p.bps.guarantee).filter(|x| x.is_finite()), "MB/s", 1e6),
                p.iops.guarantee_pct
            );
            seen = Some((c.iops, c.bps));
        }
        let nv = nvmet.clone();
        let devices = match tokio::task::spawn_blocking(move || exported(&nv)).await {
            Ok(d) => d,
            Err(e) => {
                warn!("qos: reading exports: {e}");
                continue;
            }
        };
        let (load, active) = s.tick(&devices);
        let (volumes, contended) = allocate(&p, &load, &active);
        if contended != was_contended {
            let (bi, bb) = load
                .iter()
                .filter(|(i, _)| active.contains(*i))
                .fold((0.0, 0.0), |(i, b), (_, l)| (i + l.iops(), b + l.bps()));
            info!(
                "qos: {} ({:.0} IOPS, {:.0} MB/s across {} active volume(s))",
                if contended { "shaping" } else { "not shaping" },
                bi,
                bb / 1e6,
                active.len(),
            );
            was_contended = contended;
        }
        *state().lock().unwrap() = Report {
            enabled: true,
            capacity_iops: c.iops.map(|x| x.round() as u64),
            capacity_bps: c.bps.map(|x| x.round() as u64),
            capacity_source: c.source.clone(),
            total_ceiling_iops: p.iops.total().and_then(whole),
            total_ceiling_bps: p.bps.total().and_then(whole),
            contended,
            volumes,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dim(capacity: f64) -> Dim {
        Dim {
            capacity: Some(capacity),
            guarantee: f64::INFINITY,
            guarantee_pct: 33.0,
            ceiling_pct: 80.0,
            cap: f64::INFINITY,
        }
    }
    /// IOPS as before; bandwidth unknown and uncapped, so it stays out of
    /// the way of the IOPS tests.
    fn p() -> Params {
        Params {
            iops: dim(32000.0),
            bps: Dim {
                capacity: None,
                ..dim(0.0)
            },
        }
    }
    /// Loads that are all writes, in IOPS.
    fn vols(d: &[(&str, f64)]) -> (BTreeMap<String, Load>, BTreeSet<String>) {
        let load = d
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    Load {
                        write_iops: *v,
                        ..Load::default()
                    },
                )
            })
            .collect();
        let active = d
            .iter()
            .filter(|(_, v)| *v > 0.0)
            .map(|(k, _)| k.to_string())
            .collect();
        (load, active)
    }
    fn alloc(p: &Params, d: &[(&str, f64)]) -> BTreeMap<String, Alloc> {
        let (l, a) = vols(d);
        allocate(p, &l, &a).0
    }

    #[test]
    fn quiet_drive_is_not_shaped() {
        let r = alloc(&p(), &[("a", 500.0), ("b", 300.0), ("c", 0.0)]);
        assert!(r.values().all(|x| x.ceiling_iops == Some(25600)), "{r:?}");
        assert!(r.values().all(|x| x.ceiling_bps.is_none()), "{r:?}");
    }

    #[test]
    fn guarantee_is_half_the_fair_share_or_the_33_percent_split() {
        // 30 active: fair 25600/30 = 853, half 427; 33% of 32000 / 30 = 352.
        let d: Vec<(String, f64)> = (0..30).map(|i| (format!("v{i}"), 10.0)).collect();
        let d: Vec<(&str, f64)> = d.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(alloc(&p(), &d)["v0"].guarantee_iops, Some(352));
        // few active: 2 → fair 12800, half 6400; 33% split 5280.
        assert_eq!(
            alloc(&p(), &[("a", 1.0), ("b", 1.0)])["a"].guarantee_iops,
            Some(5280)
        );
    }

    #[test]
    fn guarantee_is_at_most_the_fixed_iops() {
        let mut q = p();
        q.iops.guarantee = 250.0;
        assert_eq!(
            alloc(&q, &[("a", 1.0), ("b", 1.0)])["a"].guarantee_iops,
            Some(250)
        );
        // many volumes: the percentage split is lower still and wins.
        let d: Vec<(String, f64)> = (0..60).map(|i| (format!("v{i}"), 10.0)).collect();
        let d: Vec<(&str, f64)> = d.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(alloc(&q, &d)["v0"].guarantee_iops, Some(176));
    }

    #[test]
    fn contended_drive_stays_under_the_total_and_keeps_guarantees() {
        // three volumes want far more than the drive has; one is light.
        let r = alloc(
            &p(),
            &[("a", 30000.0), ("b", 30000.0), ("c", 30000.0), ("d", 100.0)],
        );
        let g = r["a"].guarantee_iops.unwrap();
        let c = |id: &str| r[id].ceiling_iops.unwrap();
        let sum: u64 = r.values().map(|x| x.ceiling_iops.unwrap()).sum();
        assert!(sum <= 25600 + 4, "sum {sum} {r:?}");
        assert!(r.values().all(|x| x.ceiling_iops.unwrap() >= g));
        // the light one wants less than its guarantee, so it gets the guarantee
        assert_eq!(c("d"), g);
        // the heavy ones split the rest evenly
        assert!(c("a").abs_diff(c("b")) <= 1);
        assert!(r.values().all(|x| x.ceiling_iops.unwrap() <= 25600));
    }

    #[test]
    fn an_idle_volume_keeps_its_guarantee_under_contention() {
        let r = alloc(&p(), &[("a", 40000.0), ("b", 0.0)]);
        assert_eq!(r["b"].ceiling_iops, r["b"].guarantee_iops);
        assert!(!r["b"].active);
        assert_eq!(r["a"].ceiling_iops, Some(25600));
    }

    #[test]
    fn unknown_capacity_leaves_iops_unshaped() {
        let mut q = p();
        q.iops.capacity = None;
        let r = alloc(&q, &[("a", 40000.0)]);
        assert_eq!(r["a"].ceiling_iops, None);
        assert_eq!(r["a"].guarantee_iops, None);
        assert_eq!(r["a"].write_ceiling_iops, None);
    }

    // ---------- bandwidth ----------

    const MB: f64 = 1e6;

    /// A 2 GB/s drive, the defaults: 80% of it (1600 MB/s) per volume, no
    /// fixed cap, 5 MB/s floor.
    fn pb() -> Params {
        Params {
            iops: Dim {
                capacity: None,
                ..dim(0.0)
            },
            bps: Dim {
                capacity: Some(2000.0 * MB),
                guarantee: 5.0 * MB,
                cap: f64::INFINITY,
                ..dim(0.0)
            },
        }
    }
    fn bw(d: &[(&str, f64, f64)]) -> (BTreeMap<String, Load>, BTreeSet<String>) {
        let load = d
            .iter()
            .map(|(k, r, w)| {
                (
                    k.to_string(),
                    Load {
                        read_bps: r * MB,
                        write_bps: w * MB,
                        read_iops: r * 10.0,
                        write_iops: w * 10.0,
                    },
                )
            })
            .collect();
        let active = d
            .iter()
            .filter(|(_, r, w)| r + w > 0.0)
            .map(|(k, ..)| k.to_string())
            .collect();
        (load, active)
    }

    #[test]
    fn one_volume_is_capped_at_80_percent_of_the_measured_rate() {
        let (l, a) = bw(&[("a", 0.0, 500.0), ("b", 1.0, 1.0)]);
        let (r, contended) = allocate(&pb(), &l, &a);
        assert!(!contended);
        assert!(
            r.values().all(|x| x.ceiling_bps == Some(1_600_000_000)),
            "{r:?}"
        );
        assert_eq!(r["a"].guarantee_bps, Some(5_000_000));
    }

    #[test]
    fn no_bandwidth_cap_until_the_rate_is_known() {
        let mut q = pb();
        q.bps.capacity = None;
        let (l, a) = bw(&[("a", 0.0, 500.0)]);
        let r = allocate(&q, &l, &a).0;
        assert_eq!(r["a"].ceiling_bps, None, "{r:?}");
    }

    #[test]
    fn abe_qos_max_bps_still_caps_without_a_known_rate() {
        let mut q = pb();
        q.bps.capacity = None;
        q.bps.cap = 200.0 * MB;
        let (l, a) = bw(&[("a", 0.0, 500.0)]);
        let r = allocate(&q, &l, &a).0;
        assert_eq!(r["a"].ceiling_bps, Some(200_000_000));
        assert_eq!(r["a"].guarantee_bps, Some(5_000_000));
        // all writes: writes get nearly all of it, reads keep the floor
        assert!(r["a"].write_ceiling_bps.unwrap() >= 195_000_000, "{r:?}");
        assert_eq!(r["a"].read_ceiling_bps, Some(5_000_000));
    }

    #[test]
    fn contended_bandwidth_keeps_every_volume_at_least_5_mb_s() {
        // twelve volumes each want 250 MB/s from 1600 MB/s; one trickles.
        let names: Vec<String> = (0..12).map(|i| format!("v{i}")).collect();
        let mut d: Vec<(&str, f64, f64)> =
            names.iter().map(|n| (n.as_str(), 100.0, 150.0)).collect();
        d.push(("quiet", 0.1, 0.1));
        let (l, a) = bw(&d);
        let (r, contended) = allocate(&pb(), &l, &a);
        assert!(contended);
        let sum: u64 = r.values().map(|x| x.ceiling_bps.unwrap()).sum();
        assert!(sum <= 1_600_000_000 + 13, "sum {sum}");
        for x in r.values() {
            assert!(x.ceiling_bps.unwrap() >= 5_000_000, "{x:?}");
            assert!(x.ceiling_bps.unwrap() <= 1_600_000_000, "{x:?}");
            assert!(x.read_ceiling_bps.unwrap() >= 5_000_000, "{x:?}");
            assert!(x.write_ceiling_bps.unwrap() >= 5_000_000, "{x:?}");
        }
        assert_eq!(r["quiet"].ceiling_bps, Some(5_000_000));
    }

    #[test]
    fn floor_shrinks_when_many_volumes_share_a_slow_drive() {
        // 200 MB/s drive, 40 active: 33% of 200 / 40 = 1.65 MB/s.
        let mut q = pb();
        q.bps.capacity = Some(200.0 * MB);
        let names: Vec<String> = (0..40).map(|i| format!("v{i}")).collect();
        let d: Vec<(&str, f64, f64)> = names.iter().map(|n| (n.as_str(), 1.0, 1.0)).collect();
        let (l, a) = bw(&d);
        assert_eq!(allocate(&q, &l, &a).0["v0"].guarantee_bps, Some(1_650_000));
    }

    #[test]
    fn split_follows_the_mix_and_keeps_the_floor() {
        // idle: half each
        assert_eq!(split(200.0, 5.0, 0.0, 0.0), (100.0, 100.0));
        // under the ceiling: demand plus headroom, the rest halved
        assert_eq!(split(200.0, 5.0, 40.0, 80.0), (75.0, 125.0));
        // over it: proportional
        assert_eq!(split(200.0, 5.0, 100.0, 300.0), (50.0, 150.0));
        // never under the floor
        assert_eq!(split(200.0, 5.0, 0.0, 1000.0), (5.0, 200.0));
        // unlimited stays unlimited
        assert!(split(f64::INFINITY, 5.0, 1.0, 1.0).0.is_infinite());
    }

    #[test]
    fn rates_from_stat_counters() {
        let a = parse_stat("   10 0  2000 0   20 0  4000 0 0 0 0").unwrap();
        let b = parse_stat("   20 0  4048 0   40 0  8096 0 0 0 0").unwrap();
        let l = rates(&a, &b, 2.0);
        assert_eq!(l.read_iops, 5.0);
        assert_eq!(l.write_iops, 10.0);
        assert_eq!(l.read_bps, 1024.0 * SECTOR);
        assert_eq!(l.write_bps, 2048.0 * SECTOR);
        // a counter went backwards (new device): no rate
        assert_eq!(rates(&b, &a, 2.0), Load::default());
    }

    #[test]
    fn byte_rates_parse() {
        assert_eq!(parse_bytes("200M"), Some(200e6));
        assert_eq!(parse_bytes("200MB/s"), Some(200e6));
        assert_eq!(parse_bytes("5 MiB"), Some(5.0 * 1048576.0));
        assert_eq!(parse_bytes("1.5G"), Some(1.5e9));
        assert_eq!(parse_bytes("4096"), Some(4096.0));
        assert_eq!(parse_bytes("0"), None);
        assert_eq!(parse_bytes("max"), None);
        assert_eq!(parse_bytes("lots"), None);
    }

    #[test]
    fn old_records_have_no_bandwidth() {
        let r: Record =
            serde_json::from_str(r#"{"capacity_iops": 180000, "measured_at": "x", "how": "y"}"#)
                .unwrap();
        assert_eq!(r.capacity_bps, None);
    }
}
