//! Local interface byte meters. A day/month contains only traffic observed while
//! Pulse was running; this includes LAN traffic and is not an ISP billing meter.
//! A sample spanning a date boundary is booked to its ending local calendar day.
//! We never persist a boot counter, NIC name, address, packet or remote host.

use chrono::{DateTime, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_GAP: Duration = Duration::from_secs(15);
const SAVE_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, Serialize)]
pub struct TrafficSample {
    /// Bytes per second, not bits/s. The UI can multiply by 8 for bit rates.
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub day_rx_bytes: u64,
    pub day_tx_bytes: u64,
    pub month_rx_bytes: u64,
    pub month_tx_bytes: u64,
    /// None means there is no usable interface; don't present that as 0 Mbps.
    pub interface: Option<String>,
    /// False means in-memory statistics only (I/O error or unknown schema).
    pub storage_ok: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Bytes {
    rx: u64,
    tx: u64,
}

impl Bytes {
    fn add(&mut self, other: Self) {
        self.rx = self.rx.saturating_add(other.rx);
        self.tx = self.tx.saturating_add(other.tx);
    }

    fn bps(self, elapsed: Duration) -> Self {
        let rate = |n: u64| (n as f64 / elapsed.as_secs_f64()).round() as u64;
        Self {
            rx: rate(self.rx),
            tx: rate(self.tx),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
struct Ledger {
    days: BTreeMap<String, Bytes>,
}

impl Ledger {
    fn load(path: &Path) -> io::Result<Self> {
        use std::io::Read;
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        // A 62-day ledger is <5 KiB; bound reads of damaged or unexpected files.
        const LIMIT: u64 = 32 * 1024;
        let mut data = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut data)?;
        if data.len() as u64 > LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "traffic ledger too large",
            ));
        }
        let ledger: Self = serde_json::from_slice(&data)?;
        if ledger
            .days
            .keys()
            .any(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").is_err())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid traffic date",
            ));
        }
        Ok(ledger)
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // Never truncate the last good ledger: build the replacement beside it.
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            Local::now().timestamp_micros()
        ));
        let tmp = PathBuf::from(name);
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        let result = (|| {
            f.write_all(&serde_json::to_vec(self)?)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    fn record(&mut self, day: &str, delta: Bytes) {
        self.days.entry(day.to_owned()).or_default().add(delta);
        // Keep the entire current month and recent dates across timezone shifts.
        while self.days.len() > 62 {
            self.days.pop_first();
        }
    }

    fn totals(&self, day: &str) -> (Bytes, Bytes) {
        let date = self.days.get(day).copied().unwrap_or_default();
        let mut month = Bytes::default();
        for (key, bytes) in self.days.range(..=day.to_owned()).rev() {
            if !key.starts_with(&day[..7]) {
                break;
            }
            month.add(*bytes);
        }
        (date, month)
    }
}

/// A single counter source is selected. Never add a VPN tunnel to its uplink.
#[derive(Clone, Debug)]
struct Meter {
    key: String,
    name: String,
    bytes: Bytes,
    hardware: bool,
    default_route: bool,
}

fn select(candidates: impl Iterator<Item = Meter>, previous: Option<&str>) -> Option<Meter> {
    candidates
        .filter(|m| m.hardware || m.default_route)
        .max_by_key(|m| {
            (
                m.hardware,
                m.default_route,
                previous == Some(m.key.as_str()),
                m.bytes.rx.saturating_add(m.bytes.tx),
            )
        })
}

#[cfg(windows)]
mod platform {
    use super::{select, Bytes, Meter};
    use windows_sys::Win32::NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp};

    #[derive(Default)]
    pub(super) struct Source;

    impl Source {
        pub(super) fn read(&mut self, previous: Option<&str>) -> Option<Meter> {
            // Route lookup only. The TEST-NET-1 address is never contacted.
            let mut index = 0u32;
            let routed =
                unsafe { GetBestInterface(u32::from_ne_bytes([192, 0, 2, 1]), &mut index) == 0 };
            let mut raw = std::ptr::null_mut();
            // SAFETY: IP Helper allocates a MIB_IF_TABLE2 with NumEntries rows.
            // Keep ownership until after we have copied the selected counters.
            if unsafe { GetIfTable2(&mut raw) } != 0 || raw.is_null() {
                return None;
            }
            struct Guard(*mut MIB_IF_TABLE2);
            impl Drop for Guard {
                fn drop(&mut self) {
                    // SAFETY: the unique successful GetIfTable2 allocation.
                    unsafe { FreeMibTable(self.0.cast()) };
                }
            }
            let _table = Guard(raw);
            // SAFETY: Table is the first element of a native flexible array.
            // No Rust reference to a one-row table is used for later rows.
            let rows = unsafe {
                std::slice::from_raw_parts(
                    std::ptr::addr_of!((*raw).Table).cast::<MIB_IF_ROW2>(),
                    (*raw).NumEntries as usize,
                )
            };
            let meters = rows.iter().filter_map(|row| {
                let flags = row.InterfaceAndOperStatusFlags._bitfield;
                if row.OperStatus != IfOperStatusUp
                    || flags & 0x02 != 0
                    || !matches!(
                        row.Type,
                        IF_TYPE_ETHERNET_CSMACD
                            | IF_TYPE_IEEE80211
                            | IF_TYPE_WWANPP
                            | IF_TYPE_WWANPP2
                    )
                {
                    return None;
                }
                let end = row
                    .Alias
                    .iter()
                    .position(|u| *u == 0)
                    .unwrap_or(row.Alias.len());
                let name = String::from_utf16_lossy(&row.Alias[..end]);
                // A GUID is stable when the same interface has a new display name;
                // it is only kept in process, never serialized to disk or the UI.
                let guid = row.InterfaceGuid;
                let key = format!(
                    "{:x}:{:x}:{:x}:{:x?}",
                    guid.data1, guid.data2, guid.data3, guid.data4
                );
                Some(Meter {
                    key,
                    name,
                    bytes: Bytes {
                        rx: row.InOctets,
                        tx: row.OutOctets,
                    },
                    hardware: flags & 0x01 != 0,
                    default_route: routed && row.InterfaceIndex == index,
                })
            });
            select(meters, previous)
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{select, Bytes, Meter};
    use std::{fs, path::Path};

    #[derive(Default)]
    pub(super) struct Source(sysinfo::Networks);

    impl Source {
        pub(super) fn read(&mut self, previous: Option<&str>) -> Option<Meter> {
            self.0.refresh(true);
            let route = fs::read_to_string("/proc/net/route").unwrap_or_default();
            let default = route
                .lines()
                .filter_map(|line| {
                    let cols: Vec<_> = line.split_whitespace().collect();
                    if cols.len() < 8
                        || cols[1] != "00000000"
                        || cols[7] != "00000000"
                        || u32::from_str_radix(cols[3], 16).ok()? & 1 == 0
                    {
                        return None;
                    }
                    Some((cols[6].parse::<u32>().ok()?, cols[0]))
                })
                .min()
                .map(|(_, name)| name);
            let meters = self.0.iter().filter_map(|(name, data)| {
                if [
                    "lo",
                    "tun",
                    "tap",
                    "wg",
                    "veth",
                    "docker",
                    "br-",
                    "utun",
                    "tailscale",
                ]
                .iter()
                .any(|p| name.starts_with(p))
                {
                    return None;
                }
                let sys = Path::new("/sys/class/net").join(name);
                if fs::read_to_string(sys.join("operstate")).is_ok_and(|s| s.trim() == "down") {
                    return None;
                }
                Some(Meter {
                    key: name.clone(),
                    name: name.clone(),
                    bytes: Bytes {
                        rx: data.total_received(),
                        tx: data.total_transmitted(),
                    },
                    hardware: sys.join("device").exists(),
                    default_route: default == Some(name.as_str()),
                })
            });
            select(meters, previous)
        }
    }
}

struct Reading {
    meter: Meter,
    wall_ms: i64,
    tick: Instant,
}

impl Reading {
    fn diff(&self, old: &Self) -> Option<(Bytes, Duration)> {
        let elapsed = self.tick.checked_duration_since(old.tick)?;
        let wall = self.wall_ms.checked_sub(old.wall_ms)?;
        if self.meter.key != old.meter.key
            || elapsed.is_zero()
            || elapsed > MAX_GAP
            || wall < 0
            || wall > MAX_GAP.as_millis() as i64
        {
            return None;
        }
        // A backwards counter is a reset/wrap, never a gigantic transfer.
        let bytes = Bytes {
            rx: self.meter.bytes.rx.checked_sub(old.meter.bytes.rx)?,
            tx: self.meter.bytes.tx.checked_sub(old.meter.bytes.tx)?,
        };
        Some((bytes, elapsed))
    }
}

pub struct TrafficSampler {
    source: platform::Source,
    ledger: Ledger,
    path: PathBuf,
    previous: Option<Reading>,
    last_save: Option<Instant>,
    dirty: bool,
    read_ok: bool,
    storage_ok: bool,
}

impl TrafficSampler {
    /// Path to a private per-user JSON file, e.g. data_dir/traffic-v1.json.
    pub fn new(path: PathBuf) -> Self {
        let loaded = Ledger::load(&path);
        // An unknown or damaged state file must not be silently overwritten.
        let read_ok = loaded.is_ok();
        Self {
            source: platform::Source::default(),
            ledger: loaded.unwrap_or_default(),
            path,
            previous: None,
            last_save: None,
            dirty: false,
            read_ok,
            storage_ok: read_ok,
        }
    }

    pub fn sample(&mut self, now: DateTime<Local>) -> TrafficSample {
        let meter = self
            .source
            .read(self.previous.as_ref().map(|p| p.meter.key.as_str()));
        self.ingest(meter, now, Instant::now())
    }

    fn ingest(
        &mut self,
        meter: Option<Meter>,
        now: DateTime<Local>,
        tick: Instant,
    ) -> TrafficSample {
        let day = now.date_naive().to_string();
        let next = meter.map(|meter| Reading {
            meter,
            wall_ms: now.timestamp_millis(),
            tick,
        });
        let mut speed = Bytes::default();
        if let Some((bytes, elapsed)) = next
            .as_ref()
            .zip(self.previous.as_ref())
            .and_then(|(new, old)| new.diff(old))
        {
            speed = bytes.bps(elapsed);
            if bytes != Bytes::default() {
                self.ledger.record(&day, bytes);
                self.dirty = true;
            }
        }
        self.previous = next;
        if self
            .last_save
            .is_none_or(|t| tick.saturating_duration_since(t) >= SAVE_EVERY)
        {
            self.flush(tick);
        }
        let (today, month) = self.ledger.totals(&day);
        TrafficSample {
            rx_bps: speed.rx,
            tx_bps: speed.tx,
            day_rx_bytes: today.rx,
            day_tx_bytes: today.tx,
            month_rx_bytes: month.rx,
            month_tx_bytes: month.tx,
            interface: self.previous.as_ref().map(|v| v.meter.name.clone()),
            storage_ok: self.storage_ok,
        }
    }

    fn flush(&mut self, tick: Instant) {
        if self.dirty && self.read_ok {
            self.last_save = Some(tick);
            self.storage_ok = self.ledger.save(&self.path).is_ok();
            self.dirty = !self.storage_ok;
        }
    }
}

impl Drop for TrafficSampler {
    fn drop(&mut self) {
        self.flush(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn file() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "pulse-traffic-test-{}-{}-{}.json",
            std::process::id(),
            Local::now().timestamp_micros(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn meter(name: &str, rx: u64, tx: u64) -> Meter {
        Meter {
            key: name.to_string(),
            name: name.to_string(),
            bytes: Bytes { rx, tx },
            hardware: true,
            default_route: true,
        }
    }

    #[test]
    fn prefer_one_physical_uplink_over_vpn_and_bridge() {
        let wifi = meter("WiFi", 10_000, 1_000);
        let mut lan = meter("Ethernet", 90_000, 500);
        lan.default_route = false;
        let mut vpn = meter("VPN", 5_000_000, 40_000);
        vpn.hardware = false;
        let mut bridge = vpn.clone();
        bridge.default_route = false;
        assert!(select(std::iter::once(bridge), None).is_none());
        let chosen = select([vpn.clone(), lan, wifi].into_iter(), Some("Ethernet")).unwrap();
        assert_eq!(chosen.name, "WiFi");
        assert_eq!(chosen.bytes.rx, 10_000);
        assert!(select(std::iter::once(vpn), None).is_some()); // routed VM fallback
    }

    #[test]
    fn cold_start_uses_deltas_and_measured_time_not_boot_totals() {
        let path = file();
        let now = Local.with_ymd_and_hms(2026, 12, 15, 12, 0, 0).unwrap();
        let tick = Instant::now();
        let mut s = TrafficSampler::new(path.clone());
        let first = s.ingest(Some(meter("WiFi", 9_000, 5_000)), now, tick);
        assert_eq!((first.rx_bps, first.day_rx_bytes), (0, 0));
        let next = s.ingest(
            Some(meter("WiFi", 10_000, 5_750)),
            now + chrono::Duration::milliseconds(1250),
            tick + Duration::from_millis(1250),
        );
        assert_eq!((next.rx_bps, next.tx_bps), (800, 600));
        assert_eq!((next.day_rx_bytes, next.day_tx_bytes), (1_000, 750));
        assert_eq!((next.month_rx_bytes, next.month_tx_bytes), (1_000, 750));
        assert!(next.storage_ok);
        drop(s);
        let mut restarted = TrafficSampler::new(path.clone());
        let fresh = restarted.ingest(Some(meter("WiFi", 90_000, 90_000)), now, tick);
        assert_eq!((fresh.rx_bps, fresh.tx_bps), (0, 0));
        assert_eq!((fresh.day_rx_bytes, fresh.day_tx_bytes), (1_000, 750));
        assert!(!fs::read_to_string(&path).unwrap().contains("WiFi"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reset_reconnect_interface_change_and_sleep_rebaseline() {
        let path = file();
        let mut s = TrafficSampler::new(path.clone());
        let now = Local.with_ymd_and_hms(2026, 12, 15, 12, 0, 0).unwrap();
        let start = Instant::now();
        for (sec, value) in [
            (0, Some(meter("WiFi", 500, 300))),
            (1, Some(meter("WiFi", 4, 1))),
            (2, Some(meter("Ethernet", 10_000, 600))),
            (3, None),
            (4, Some(meter("Ethernet", 20_000, 900))),
            (50, Some(meter("Ethernet", 30_000, 1_000))),
        ] {
            let present = value.is_some();
            let x = s.ingest(
                value,
                now + chrono::Duration::seconds(sec),
                start + Duration::from_secs(sec as u64),
            );
            assert_eq!(x.interface.is_some(), present);
            assert_eq!((x.rx_bps, x.day_rx_bytes, x.day_tx_bytes), (0, 0, 0));
        }
        let x = s.ingest(
            Some(meter("Ethernet", 30_050, 1_500)),
            now + chrono::Duration::seconds(51),
            start + Duration::from_secs(51),
        );
        assert_eq!((x.rx_bps, x.tx_bps), (50, 500));
        let x = s.ingest(
            Some(meter("Ethernet", 80_000, 80_000)),
            now + chrono::Duration::hours(3),
            start + Duration::from_secs(52),
        );
        assert_eq!((x.rx_bps, x.day_rx_bytes), (0, 50));
        drop(s);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn local_calendar_month_rolls_over_at_midnight_without_losing_previous_days() {
        let path = file();
        let mut s = TrafficSampler::new(path.clone());
        let now = Local.with_ymd_and_hms(2026, 12, 31, 23, 59, 58).unwrap();
        let start = Instant::now();
        s.ledger.record("2026-12-30", Bytes { rx: 100, tx: 50 });
        let mut step = |n: u64| {
            s.ingest(
                Some(meter("WiFi", 10 * n, 5 * n)),
                now + chrono::Duration::seconds(n as i64),
                start + Duration::from_secs(n),
            )
        };
        step(0);
        let before = step(1);
        assert_eq!((before.day_rx_bytes, before.month_rx_bytes), (10, 110));
        let after = step(2);
        assert_eq!((after.day_rx_bytes, after.month_rx_bytes), (10, 10));
        assert_eq!((after.day_tx_bytes, after.month_tx_bytes), (5, 5));
        drop(s);
        let ledger = Ledger::load(&path).unwrap();
        assert_eq!(ledger.totals("2026-12-31").1.rx, 110);
        assert_eq!(ledger.totals("2027-01-01").1.rx, 10);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn corrupt_state_is_left_intact_and_signalled_to_ui() {
        let path = file();
        fs::write(&path, "broken").unwrap();
        let mut s = TrafficSampler::new(path.clone());
        let now = Local::now();
        let start = Instant::now();
        s.ingest(Some(meter("WiFi", 1, 1)), now, start);
        let x = s.ingest(
            Some(meter("WiFi", 5, 5)),
            now + chrono::Duration::seconds(1),
            start + Duration::from_secs(1),
        );
        assert!(!x.storage_ok);
        assert_eq!(x.day_rx_bytes, 4);
        drop(s);
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn local_sampling_and_wire_format_do_not_require_a_connected_adapter() {
        let path = file();
        let mut s = TrafficSampler::new(path.clone());
        let payload = serde_json::to_value(s.sample(Local::now())).unwrap();
        assert_eq!(payload["rx_bps"], 0);
        assert!(payload.get("interface").is_some());
        assert_eq!(payload["month_tx_bytes"], 0);
        assert!(payload["storage_ok"].as_bool().unwrap());
        drop(s);
        assert!(!path.exists());
    }
}
