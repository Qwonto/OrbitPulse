//! Low-overhead, local-only hardware telemetry. Keep one sampler per app.
//! No process list, sensors requiring kernel drivers, subprocesses or network IO.
use serde::{Deserialize, Serialize};
use std::time::Instant;
use sysinfo::{MemoryRefreshKind, System, MINIMUM_CPU_UPDATE_INTERVAL};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HardwareSample {
    pub cpu_pct: Option<f64>,
    pub ram_used_bytes: u64,
    pub ram_total_bytes: u64,
    pub gpu_pct: Option<f64>,
    pub gpu_name: Option<String>,
}

pub struct HardwareSampler {
    system: System,
    cpu_since: Instant,
    last_cpu: Option<f64>,
    #[cfg(windows)]
    native_cpu: bool,
    #[cfg(windows)]
    cpu_times: Option<CpuTimes>,
    #[cfg(windows)]
    gpu: win::GpuFeed,
}

impl Default for HardwareSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareSampler {
    pub fn new() -> Self {
        let mut system = System::new();
        // GetSystemTimes includes only one processor group on very large systems.
        // Fall back to the system-wide performance counter on those machines.
        #[cfg(windows)]
        let native_cpu = win::single_processor_group();
        #[cfg(not(windows))]
        let native_cpu = false;
        if !native_cpu {
            system.refresh_cpu_usage();
        }
        Self {
            system,
            last_cpu: None,
            cpu_since: Instant::now(),
            #[cfg(windows)]
            native_cpu,
            #[cfg(windows)]
            cpu_times: win::cpu_times(),
            #[cfg(windows)]
            gpu: win::GpuFeed::start(),
        }
    }

    fn cpu_usage(&mut self) -> Option<f64> {
        #[cfg(windows)]
        if self.native_cpu {
            let previous = self.cpu_times;
            self.cpu_times = win::cpu_times();
            return self.cpu_times?.busy_since(previous?);
        }
        self.system.refresh_cpu_usage();
        let pct = f64::from(self.system.global_cpu_usage());
        (!self.system.cpus().is_empty() && pct.is_finite()).then(|| pct.clamp(0.0, 100.0))
    }

    pub fn sample(&mut self) -> HardwareSample {
        // Never block the caller to obtain a second CPU reading. A first
        // sample (or failed reading) is unknown, not an idle machine.
        if self.cpu_since.elapsed() >= MINIMUM_CPU_UPDATE_INTERVAL {
            self.last_cpu = self.cpu_usage();
            self.cpu_since = Instant::now();
        }
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let total = self.system.total_memory();
        #[cfg(windows)]
        let (gpu_pct, gpu_name) = self.gpu.latest();
        #[cfg(not(windows))]
        let (gpu_pct, gpu_name) = (None, None);
        HardwareSample {
            cpu_pct: self.last_cpu,
            ram_used_bytes: self.system.used_memory().min(total),
            ram_total_bytes: total,
            gpu_pct,
            gpu_name,
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
struct CpuTimes {
    idle: u64,
    kernel: u64,
    user: u64,
}

#[cfg(any(windows, test))]
impl CpuTimes {
    fn busy_since(self, prior: Self) -> Option<f64> {
        // Windows kernel time already includes idle time.
        let idle = self.idle.checked_sub(prior.idle)?;
        let kernel = self.kernel.checked_sub(prior.kernel)?;
        let user = self.user.checked_sub(prior.user)?;
        let total = kernel.checked_add(user)?;
        if total == 0 || idle > kernel {
            return None;
        }
        Some(100.0 * (total - idle) as f64 / total as f64)
    }
}

#[cfg(any(windows, test))]
mod engines {
    use std::collections::BTreeMap;

    // GPU Engine instance: pid_N_luid_0xHHHHHHHH_0xLLLLLLLL_phys_N_eng_N_engtype_...
    // The local adapter ID is shared with DXGI. Keep engines, adapters and
    // physical nodes separate; only the processes using the same engine add up.
    type EngineKey = (u64, u32, u32);
    fn parse(name: &str) -> Option<EngineKey> {
        let mut fields = name.split_once("_luid_")?.1.split('_');
        let hex = |v: &str| u32::from_str_radix(v.strip_prefix("0x")?, 16).ok();
        let high = hex(fields.next()?)?;
        let low = hex(fields.next()?)?;
        if fields.next()? != "phys" {
            return None;
        }
        let physical = fields.next()?.parse().ok()?;
        if fields.next()? != "eng" {
            return None;
        }
        let engine = fields.next()?.parse().ok()?;
        Some(((u64::from(high) << 32) | u64::from(low), physical, engine))
    }

    #[derive(Default)]
    pub(super) struct Load(BTreeMap<EngineKey, f64>);
    impl Load {
        pub(super) fn record(&mut self, name: &str, pct: f64) {
            if !pct.is_finite() || pct < 0.0 {
                return;
            }
            if let Some(key) = parse(name) {
                let sum = self.0.entry(key).or_default();
                *sum = (*sum + pct).min(100.0);
            }
        }

        // Like Task Manager, use the busiest hardware engine, not the sum
        // across independent 3D / copy / video processing engines.
        pub(super) fn busiest(&self, eligible: impl Fn(u64) -> bool) -> Option<(u64, f64)> {
            self.0
                .iter()
                .filter(|((id, _, _), _)| eligible(*id))
                .map(|(&(id, _, _), &value)| (id, value))
                .max_by(|a, b| a.1.total_cmp(&b.1))
        }
    }
}

#[cfg(windows)]
mod win {
    use super::{engines::Load, CpuTimes};
    use std::{
        collections::BTreeMap,
        mem::size_of,
        sync::{mpsc, Arc, Mutex},
        thread,
        time::{Duration, Instant},
    };
    use windows::{
        core::{w, PCWSTR},
        Win32::{
            Foundation::FILETIME,
            Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE},
            System::{
                Performance::{
                    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
                    PdhGetFormattedCounterArrayW, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA,
                    PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
                    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
                },
                Threading::{GetActiveProcessorGroupCount, GetSystemTimes},
            },
        },
    };

    pub(super) fn single_processor_group() -> bool {
        // SAFETY: this API takes no parameters and has no preconditions.
        unsafe { GetActiveProcessorGroupCount() == 1 }
    }

    pub(super) fn cpu_times() -> Option<CpuTimes> {
        fn ticks(time: FILETIME) -> u64 {
            (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
        }
        let (mut idle, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: the three output pointers are writable and distinct.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        Some(CpuTimes {
            idle: ticks(idle),
            kernel: ticks(kernel),
            user: ticks(user),
        })
    }

    fn adapter_names() -> BTreeMap<u64, String> {
        let mut names = BTreeMap::new();
        // SAFETY: DXGI returns owned interfaces, released here on this thread.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
            return names;
        };
        for index in 0..64 {
            // SAFETY: factory and adapter are live, and enumeration ends on error.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
                break;
            };
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let luid = desc.AdapterLuid;
            let key = (u64::from(luid.HighPart as u32) << 32) | u64::from(luid.LowPart);
            let end = desc
                .Description
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(desc.Description.len());
            names.insert(
                key,
                String::from_utf16_lossy(&desc.Description[..end])
                    .trim()
                    .to_owned(),
            );
        }
        names
    }

    type Item = PDH_FMT_COUNTERVALUE_ITEM_W;
    struct Query {
        handle: PDH_HQUERY,
        counter: PDH_HCOUNTER,
        buffer: Vec<Item>,
    }

    impl Drop for Query {
        fn drop(&mut self) {
            // SAFETY: this object exclusively owns the query and its counter.
            unsafe {
                PdhCloseQuery(self.handle);
            }
        }
    }

    impl Query {
        fn open() -> Option<Self> {
            let mut handle = PDH_HQUERY::default();
            // SAFETY: null source means live, local counters. Output is writable.
            if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) } != 0 {
                return None;
            }
            let mut query = Self {
                handle,
                counter: PDH_HCOUNTER::default(),
                buffer: Vec::new(),
            };
            // SAFETY: English path works on localized Windows versions. PDH owns
            // the counter until Drop closes the query. Prime the first observation.
            unsafe {
                if PdhAddEnglishCounterW(
                    handle,
                    w!(r"\GPU Engine(*)\Utilization Percentage"),
                    0,
                    &mut query.counter,
                ) != 0
                    || PdhCollectQueryData(handle) != 0
                {
                    return None;
                }
            }
            Some(query)
        }

        fn read(&mut self) -> Option<Load> {
            // SAFETY: the query and reusable counter never leave this thread.
            if unsafe { PdhCollectQueryData(self.handle) } != 0 {
                return None;
            }
            // Re-size when process/engine count changes. Use typed storage to
            // guarantee alignment for both the structures and UTF-16 names.
            for _ in 0..3 {
                let mut bytes = 0u32;
                let mut count = 0u32;
                // SAFETY: first call asks for bytes, writing no array.
                let status = unsafe {
                    PdhGetFormattedCounterArrayW(
                        self.counter,
                        PDH_FMT_DOUBLE,
                        &mut bytes,
                        &mut count,
                        None,
                    )
                };
                if status != PDH_MORE_DATA || bytes == 0 || bytes > 16 * 1024 * 1024 {
                    return None;
                }
                let needed = (bytes as usize).div_ceil(size_of::<Item>());
                if self.buffer.len() < needed {
                    self.buffer.resize(needed, Item::default());
                }
                // SAFETY: capacity is at least the requested byte count. The
                // API puts names in the same allocation as the returned records.
                let status = unsafe {
                    PdhGetFormattedCounterArrayW(
                        self.counter,
                        PDH_FMT_DOUBLE,
                        &mut bytes,
                        &mut count,
                        Some(self.buffer.as_mut_ptr()),
                    )
                };
                if status == PDH_MORE_DATA {
                    continue;
                }
                if status != 0 || count as usize > needed {
                    return None;
                }
                let mut result = Load::default();
                for item in &self.buffer[..count as usize] {
                    if !matches!(
                        item.FmtValue.CStatus,
                        PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                    ) || item.szName.is_null()
                    {
                        continue;
                    }
                    // SAFETY: successful array result, valid counter status, and
                    // PDH_FMT_DOUBLE above select the double member of the union.
                    // Copy the name while this native array is still alive.
                    let Ok(name) = (unsafe { item.szName.to_string() }) else {
                        continue;
                    };
                    result.record(&name, unsafe { item.FmtValue.Anonymous.doubleValue });
                }
                return Some(result);
            }
            None
        }
    }

    #[derive(Default)]
    struct Reading {
        updated: Option<Instant>,
        pct: Option<f64>,
        name: Option<String>,
    }

    pub(super) struct GpuFeed {
        // Dropping this sender wakes and terminates the worker. No unbounded
        // queue, no polling of external programs, no join on the UI thread.
        _stop: mpsc::Sender<()>,
        data: Arc<Mutex<Reading>>,
    }
    impl GpuFeed {
        pub(super) fn start() -> Self {
            let (stop, signal) = mpsc::channel::<()>();
            let data = Arc::new(Mutex::new(Reading::default()));
            let feed = Self {
                _stop: stop,
                data: Arc::clone(&data),
            };
            // A disabled performance service or unavailable adapter degrades
            // to null, without blocking CPU, RAM or the rest of the app.
            let _ = thread::Builder::new()
                .name("pulse-gpu".into())
                .spawn(move || {
                    loop {
                        let names = adapter_names();
                        // Even when counters are disabled, the one physical
                        // adapter can still be identified without guessing.
                        let only_name = if names.len() == 1 {
                            names.values().next().filter(|s| !s.is_empty()).cloned()
                        } else {
                            None
                        };
                        if let Ok(mut next) = data.lock() {
                            *next = Reading {
                                name: only_name,
                                ..Reading::default()
                            };
                        }
                        let Some(mut query) = Query::open() else {
                            if !matches!(
                                signal.recv_timeout(Duration::from_secs(20)),
                                Err(mpsc::RecvTimeoutError::Timeout)
                            ) {
                                return;
                            }
                            continue;
                        };
                        let mut misses = 0;
                        // Publish slightly ahead of each one-second UI frame and
                        // don't let query duration accumulate into clock drift.
                        let mut deadline = Instant::now() + Duration::from_millis(850);
                        loop {
                            if !matches!(
                                signal.recv_timeout(
                                    deadline.saturating_duration_since(Instant::now())
                                ),
                                Err(mpsc::RecvTimeoutError::Timeout)
                            ) {
                                return;
                            }
                            let top = query.read().and_then(|values| {
                                values.busiest(|id| names.is_empty() || names.contains_key(&id))
                            });
                            let name = match top {
                                Some((id, _)) => names.get(&id),
                                None if names.len() == 1 => names.values().next(),
                                _ => None,
                            };
                            if let Ok(mut next) = data.lock() {
                                *next = Reading {
                                    updated: Some(Instant::now()),
                                    pct: top.map(|(_, v)| v),
                                    name: name.filter(|s| !s.is_empty()).cloned(),
                                };
                            }
                            if top.is_some() {
                                misses = 0;
                            } else {
                                misses += 1;
                            }
                            if misses >= 10 {
                                break;
                            }
                            deadline += Duration::from_secs(1);
                            let now = Instant::now();
                            if deadline <= now {
                                // No burst of catch-up queries after a suspend.
                                deadline = now + Duration::from_secs(1);
                            }
                        }
                    }
                });
            feed
        }

        pub(super) fn latest(&self) -> (Option<f64>, Option<String>) {
            let Ok(value) = self.data.try_lock() else {
                return (None, None);
            };
            let fresh = value
                .updated
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
            (if fresh { value.pct } else { None }, value.name.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{engines::Load, CpuTimes, HardwareSampler};

    #[test]
    fn cpu_accounts_for_idle_embedded_in_kernel_time() {
        let before = CpuTimes {
            idle: 5,
            kernel: 10,
            user: 2,
        };
        let after = CpuTimes {
            idle: 35,
            kernel: 50,
            user: 12,
        };
        assert_eq!(after.busy_since(before), Some(40.0));
        assert_eq!(before.busy_since(before), None);
        assert_eq!(before.busy_since(after), None);
        assert_eq!(
            CpuTimes {
                idle: 36,
                kernel: 40,
                user: 21
            }
            .busy_since(before),
            None
        );
    }

    #[test]
    fn gpu_uses_busiest_engine_not_sum_of_unrelated_work() {
        let mut load = Load::default();
        load.record(
            "pid_11_luid_0x00000000_0x0000febb_phys_0_eng_0_engtype_3D",
            21.,
        );
        load.record(
            "pid_13_luid_0x00000000_0x0000febb_phys_0_eng_0_engtype_3D",
            36.,
        );
        load.record(
            "pid_11_luid_0x00000000_0x0000febb_phys_0_eng_1_engtype_Copy",
            40.,
        );
        load.record(
            "pid_13_luid_0x00000000_0x0000febb_phys_1_eng_0_engtype_3D",
            50.,
        );
        load.record(
            "pid_14_luid_0x00000001_0x0000febb_phys_0_eng_0_engtype_3D",
            82.,
        );
        assert_eq!(load.busiest(|_| true), Some((0x1_0000_febb, 82.)));
        assert_eq!(load.busiest(|id| id == 0xfebb), Some((0xfebb, 57.)));
        assert_eq!(load.busiest(|_| false), None);
    }

    #[test]
    fn missing_gpu_counter_is_not_zero_and_real_zero_is_preserved() {
        let mut load = Load::default();
        const GOOD: &str = "pid_11_luid_0x0_0x0b_phys_0_eng_0_engtype_3D";
        load.record("corrupt", 50.);
        load.record("pid_3_luid_0x0_0x1_phys_0_not_engine_0", 44.);
        load.record(GOOD, f64::NAN);
        load.record(GOOD, -1.);
        assert_eq!(load.busiest(|_| true), None);
        load.record(GOOD, 0.);
        assert_eq!(load.busiest(|_| true), Some((11, 0.)));
        load.record(GOOD, 65.);
        load.record(GOOD, 50.);
        assert_eq!(load.busiest(|_| true), Some((11, 100.)));
    }

    #[test]
    fn unavailable_hardware_serializes_as_null_not_fabricated_zero() {
        let data = serde_json::to_value(super::HardwareSample::default()).unwrap();
        for field in ["cpu_pct", "gpu_pct", "gpu_name"] {
            assert!(data.get(field).unwrap().is_null());
        }
        assert_eq!(data.as_object().unwrap().len(), 5);
    }

    #[test]
    fn sampler_is_send_and_ram_count_fits_in_total() {
        fn assert_send<T: Send>() {}
        assert_send::<HardwareSampler>();
        let mut sampler = HardwareSampler::new();
        let first = sampler.sample();
        assert!(first.ram_used_bytes <= first.ram_total_bytes);
        if cfg!(target_os = "linux") || cfg!(windows) {
            assert!(first.ram_total_bytes > 0);
        }
        #[cfg(not(windows))]
        assert_eq!((first.gpu_name, first.gpu_pct), (None, None));
    }
}
