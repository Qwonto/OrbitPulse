//! One IPv4 echo per selected public test point per host-controlled tick.
//! The caller supplies only IDs, never a hostname, IP address or timeout.
//! Run on a background scheduler, never on the window thread.

use serde::Serialize;
use std::{
    net::{Ipv4Addr, SocketAddr, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const DNS_BUDGET: Duration = Duration::from_millis(700);
const ATTEMPT_TIMEOUT: Duration = Duration::from_millis(1_100);
const ROUND_BUDGET: Duration = Duration::from_millis(1_900);

#[derive(Clone, Debug, Serialize)]
pub struct PingResult {
    pub id: &'static str,
    pub city: &'static str,
    pub country: &'static str,
    pub host: &'static str,
    pub lat: f64,
    pub lon: f64,
    pub median_ms: Option<f64>,
    pub loss_pct: Option<f64>,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_method: Option<&'static str>,
}

const fn location(
    id: &'static str,
    city: &'static str,
    country: &'static str,
    host: &'static str,
    lat: f64,
    lon: f64,
) -> PingResult {
    PingResult {
        id,
        city,
        country,
        host,
        lat,
        lon,
        median_ms: None,
        loss_pct: None,
        state: "pending",
        probe_method: None,
    }
}

// Approximate city centres, not the user's location or exact server coordinates.
#[rustfmt::skip]
const TARGETS: [PingResult; 5] = [
    location("warsaw",    "Варшава",   "Польша",         "waw-pl-ping.vultr.com",          52.230,  21.012),
    location("amsterdam", "Амстердам", "Нидерланды",     "ams-nl-ping.vultr.com",          52.368,   4.904),
    location("london",    "Лондон",    "Великобритания", "speedtest.london.linode.com",    51.507,  -0.128),
    location("stockholm", "Стокгольм", "Швеция",         "speedtest.stockholm.linode.com", 59.329,  18.069),
    location("singapore", "Сингапур",  "Сингапур",       "speedtest.singapore.linode.com",  1.352, 103.820),
];

/// Metadata only. Building the initial globe never opens the network.
pub fn pending() -> Vec<PingResult> {
    TARGETS.to_vec()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Echo {
    Reply(f64),
    Timeout,
    Unverified,
    Unavailable,
}

// This is the latest echo, not a smoothed value. Keep the existing wire
// name median_ms: the median of one sample is the sample itself. Clear both
// values on an error, even if a caller reuses the result of a previous tick.
fn record(node: &mut PingResult, echo: Echo) {
    node.probe_method = Some("icmp");
    (node.state, node.median_ms, node.loss_pct) = match echo {
        Echo::Reply(ms) if ms > 0.0 && ms <= ATTEMPT_TIMEOUT.as_secs_f64() * 1_000.0 => {
            ("ok", Some(ms), Some(0.0))
        }
        Echo::Reply(_) | Echo::Unverified => ("invalid", None, None),
        Echo::Timeout => ("timeout", None, Some(100.0)),
        Echo::Unavailable => ("unavailable", None, None),
    };
}

// Fail closed if captive-portal DNS or a hosts file returns a LAN, development,
// documentation, benchmarking, multicast, reserved or otherwise local address.
fn publicly_routable(ip: Ipv4Addr) -> bool {
    !matches!(
        ip.octets(),
        [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}

fn resolve(host: &'static str) -> Option<Ipv4Addr> {
    (host, 0)
        .to_socket_addrs()
        .ok()?
        .find_map(|addr| match addr {
            SocketAddr::V4(v4) if publicly_routable(*v4.ip()) => Some(*v4.ip()),
            _ => None,
        })
}

// DNS resolution uses the operating system and can outlast the caller. A slot
// remains held until that particular worker exits, even after the UI timeout.
// A stuck resolver can never accumulate more than one worker per destination.
struct Slot(&'static AtomicBool);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn acquire(slot: &'static AtomicBool) -> Option<Slot> {
    slot.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .ok()
        .map(|_| Slot(slot))
}

// Each channel belongs to exactly one tick. Addresses are used only inside
// this module, and a delayed worker cannot update a later tick.
enum Event {
    Resolved(Ipv4Addr),
    Finished(Echo),
}

type Slots = [AtomicBool; TARGETS.len()];

/// Selected rows are returned once, in fixed map order. Empty, unknown and
/// repeated IDs cannot generate extra lookups or additional echo requests.
pub fn probe_selected(ids: &[&str]) -> Vec<PingResult> {
    static BUSY: Slots = [const { AtomicBool::new(false) }; TARGETS.len()];
    run_tick(ids, &BUSY, resolve, echo_once)
}

fn run_tick(
    ids: &[&str],
    slots: &'static Slots,
    lookup: fn(&'static str) -> Option<Ipv4Addr>,
    ping: fn(Ipv4Addr, Duration) -> Echo,
) -> Vec<PingResult> {
    let start = Instant::now();
    let mut rows = Vec::with_capacity(TARGETS.len());
    let (tx, rx) = mpsc::channel();

    for (index, node) in TARGETS.iter().enumerate() {
        if !ids.contains(&node.id) {
            continue;
        }
        let row = rows.len();
        rows.push(node.clone());
        // Always lock by the original target index, not its position in a
        // variable subset. A blocked system resolver keeps its slot.
        rows[row].state = "unavailable";
        let Some(slot) = acquire(&slots[index]) else {
            continue;
        };
        let queue = tx.clone();
        let host = node.host;
        let worker = thread::Builder::new()
            .name(format!("ping-{}", node.id))
            .spawn(move || {
                let _guard = slot;
                // DNS failure is not an observed dropped packet. Do not send
                // late requests, or send anything to a non-public address.
                let Some(ip) = lookup(host).filter(|ip| publicly_routable(*ip)) else {
                    return;
                };
                if start.elapsed() >= DNS_BUDGET || queue.send((row, Event::Resolved(ip))).is_err()
                {
                    return;
                }
                let echo = ping(ip, ATTEMPT_TIMEOUT);
                let _ = queue.send((row, Event::Finished(echo)));
            });
        if worker.is_ok() {
            rows[row].state = "dns";
        }
    }
    drop(tx);
    collect_results(&mut rows, rx, start + ROUND_BUDGET);
    rows
}

fn collect_results(rows: &mut [PingResult], rx: mpsc::Receiver<(usize, Event)>, deadline: Instant) {
    let mut addresses = [None; TARGETS.len()];
    while let Ok((index, event)) =
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        match event {
            Event::Resolved(ip) => {
                addresses[index] = Some(ip);
                rows[index].state = "unavailable";
            }
            Event::Finished(echo) => record(&mut rows[index], echo),
        }
    }
    reject_ambiguous(rows, &addresses);
}

fn reject_ambiguous(rows: &mut [PingResult], addresses: &[Option<Ipv4Addr>]) {
    // All five test points are distinct unicast destinations. A shared
    // address, or a pair of impossible RTTs, may be a DNS sinkhole or local
    // echo interception. Don't guess which one is genuine. Evaluate all
    // pairs before clearing results, so an intercepted batch cannot leave
    // one false "winner". Equal values alone are NOT evidence of a fault.
    let mut invalid = [false; TARGETS.len()];
    for (i, a) in rows.iter().enumerate() {
        for (j, b) in rows.iter().enumerate().skip(i + 1) {
            let same_ip = addresses[i].is_some() && addresses[i] == addresses[j];
            // Even in vacuum (300 km/ms), the sum of two RTTs must
            // cover twice the distance between the cities. For this fixed
            // list the closest pair is >340 km apart, and Singapore is
            // >9,000 km from all four European cities. Allow a generous
            // margin for approximate site locations and timer precision.
            let impossible = match (a.median_ms, b.median_ms) {
                (Some(x), Some(y)) => {
                    (x < 1.0 && y < 1.0)
                        || ((a.id == "singapore" || b.id == "singapore") && x + y < 50.0)
                }
                _ => false,
            };
            if same_ip || impossible {
                invalid[i] = true;
                invalid[j] = true;
            }
        }
    }
    for (row, bad) in rows.iter_mut().zip(invalid) {
        if bad && row.median_ms.is_some() {
            record(row, Echo::Unverified);
        }
    }
}

// Both ICMP_ECHO_REPLY and ICMP_ECHO_REPLY32 have the same first 16 bytes.
// The remainder holds ABI-dependent pointers, options and inline echo data.
// Never dereference a returned pointer or assume the width of those fields.
#[cfg(any(windows, test))]
#[repr(C, align(8))]
struct WinReply {
    address: u32,
    status: u32,
    rtt_ms: u32,
    data_size: u16,
    reserved: u16,
    // Two full native reply headers, option space and duplicate echo data
    // fit even with eight-byte native pointers. The ABI can also use 32-bit
    // fields on x64; the leading offsets are identical.
    rest: [u8; 160],
}

#[cfg(any(windows, test))]
impl WinReply {
    fn classify(
        &self,
        count: u32,
        destination: u32,
        payload: &[u8; 16],
        elapsed: Duration,
    ) -> Echo {
        #[cfg(windows)]
        use windows_sys::Win32::NetworkManagement::IpHelper::{IP_REQ_TIMED_OUT, IP_SUCCESS};
        // Win32 status codes for deterministic, network-free tests on Linux.
        #[cfg(not(windows))]
        const IP_REQ_TIMED_OUT: u32 = 11010;
        #[cfg(not(windows))]
        const IP_SUCCESS: u32 = 0;

        if self.status == IP_REQ_TIMED_OUT {
            return Echo::Timeout;
        }
        if count == 0 || self.status != IP_SUCCESS {
            return Echo::Unavailable;
        }
        // IcmpSendEcho returns the *number* of replies, not a byte count
        // or Boolean. A duplicated packet can still have a valid first RTT.
        // The narrowest ICMP_ECHO_REPLY header is 28 B; skip at least the
        // reply table. Do not follow returned pointers or assume 32/64-bit
        // packing when checking the nonce echoed in the inline data.
        let min_header = 28;
        let prefix = std::mem::offset_of!(WinReply, rest);
        let table_end = (count as usize).saturating_mul(min_header);
        let Some(body) = self.rest.get(table_end - prefix..) else {
            return Echo::Unverified;
        };
        if self.address != destination
            || usize::from(self.data_size) != payload.len()
            || !body.windows(payload.len()).any(|data| data == payload)
            || self.rtt_ms > ATTEMPT_TIMEOUT.as_millis() as u32
        {
            return Echo::Unverified;
        }
        // Win32's RTT is an integer in milliseconds. Use a high-resolution
        // clock only when the successful synchronous echo *also* finished in
        // less than 1 ms. Never use thread runtime as a distant server's RTT.
        match self.rtt_ms {
            0 if !elapsed.is_zero() && elapsed < Duration::from_millis(1) => {
                Echo::Reply(elapsed.as_secs_f64() * 1_000.0)
            }
            0 => Echo::Unverified,
            ms => Echo::Reply(f64::from(ms)),
        }
    }
}

#[cfg(windows)]
fn echo_once(ip: Ipv4Addr, timeout: Duration) -> Echo {
    use std::{mem, sync::atomic::AtomicU32};
    use windows_sys::Win32::{
        Foundation::{GetLastError, INVALID_HANDLE_VALUE},
        NetworkManagement::IpHelper::{
            IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY,
        },
    };

    // Keep ABI and buffer requirements checked by the Windows cross-build.
    // https://learn.microsoft.com/windows/win32/api/icmpapi/nf-icmpapi-icmpsendecho
    const _: () = {
        assert!(mem::align_of::<WinReply>() >= mem::align_of::<ICMP_ECHO_REPLY>());
        assert!(mem::size_of::<WinReply>() >= 2 * mem::size_of::<ICMP_ECHO_REPLY>() + 40 + 32 + 8);
        assert!(mem::offset_of!(WinReply, address) == mem::offset_of!(ICMP_ECHO_REPLY, Address));
        assert!(mem::offset_of!(WinReply, status) == mem::offset_of!(ICMP_ECHO_REPLY, Status));
        assert!(
            mem::offset_of!(WinReply, rtt_ms) == mem::offset_of!(ICMP_ECHO_REPLY, RoundTripTime)
        );
        assert!(mem::offset_of!(WinReply, data_size) == mem::offset_of!(ICMP_ECHO_REPLY, DataSize));
    };
    // Distinguish stale echoes with a per-process sequence, not a PC identifier.
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let mut payload = *b"0123456789ABCDEF";
    payload[12..].copy_from_slice(&NEXT.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    let mut buffer = WinReply {
        address: 0,
        status: 0,
        rtt_ms: 0,
        data_size: 0,
        reserved: 0,
        rest: [0; 160],
    };
    // IPAddr is stored in network byte order.
    let address = u32::from_ne_bytes(ip.octets());
    // SAFETY: IcmpSendEcho is synchronous, takes no borrowed data beyond the
    // call and gets initialized, aligned buffers with their exact byte sizes.
    // The valid handle is closed exactly once, including on an error result.
    let (count, elapsed) = unsafe {
        let handle = IcmpCreateFile();
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Echo::Unavailable;
        }
        let sent = Instant::now();
        let count = IcmpSendEcho(
            handle,
            address,
            payload.as_ptr().cast(),
            payload.len() as u16,
            std::ptr::null(),
            std::ptr::from_mut(&mut buffer).cast(),
            mem::size_of::<WinReply>() as u32,
            timeout.as_millis() as u32,
        );
        if count == 0 {
            // Read before even the clock or CloseHandle can alter last error.
            buffer.status = GetLastError();
        }
        let elapsed = sent.elapsed();
        IcmpCloseHandle(handle);
        (count, elapsed)
    };
    buffer.classify(count, address, &payload, elapsed)
}

// The development build can use iputils on Linux. No shell, PATH lookup or
// untrusted string interpolation. Missing ping/permissions are not packet loss.
#[cfg(target_os = "linux")]
fn echo_once(ip: Ipv4Addr, _: Duration) -> Echo {
    let output = std::process::Command::new("/usr/bin/ping")
        .env("LC_ALL", "C")
        .args(["-4", "-n", "-c", "1", "-W", "1", "-w", "1"])
        .arg(ip.to_string())
        .output();
    match output {
        Ok(result) if result.status.success() => {
            parse_iputils(&String::from_utf8_lossy(&result.stdout))
        }
        Ok(result) if result.status.code() == Some(1) && result.stderr.is_empty() => Echo::Timeout,
        _ => Echo::Unavailable,
    }
}

#[cfg(target_os = "linux")]
fn parse_iputils(stdout: &str) -> Echo {
    let sample = stdout
        .lines()
        .find(|line| line.contains("ttl="))
        .and_then(|line| line.split_once("time="))
        .and_then(|(_, tail)| tail.split_whitespace().next())
        .and_then(|ms| ms.parse::<f64>().ok());
    match sample {
        Some(ms) if ms.is_finite() && ms > 0.0 => Echo::Reply(ms),
        Some(_) => Echo::Unverified,
        None => Echo::Unavailable,
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn echo_once(_: Ipv4Addr, _: Duration) -> Echo {
    Echo::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;
    use Echo::*;

    #[test]
    fn only_fixed_geographically_distinct_targets() {
        let initial = pending();
        assert_eq!(initial.len(), 5);
        for (index, target) in initial.iter().enumerate() {
            assert_eq!(target.state, "pending");
            assert!(target.median_ms.is_none() && target.loss_pct.is_none());
            assert!(target.probe_method.is_none());
            assert!(target.lat.abs() <= 90.0 && target.lon.abs() <= 180.0);
            assert!(target.host.ends_with(".vultr.com") || target.host.ends_with(".linode.com"));
            assert!(initial[..index]
                .iter()
                .all(|other| other.country != target.country
                    && other.id != target.id
                    && other.host != target.host));
        }
    }

    #[test]
    fn ids_are_allowlisted_deduplicated_and_ordered() {
        use std::sync::atomic::AtomicUsize;
        static BUSY: Slots = [const { AtomicBool::new(false) }; TARGETS.len()];
        static LOOKUPS: AtomicUsize = AtomicUsize::new(0);
        static PACKETS: AtomicUsize = AtomicUsize::new(0);
        let fake = |ids: &[&str]| {
            run_tick(
                ids,
                &BUSY,
                |host| {
                    LOOKUPS.fetch_add(1, Ordering::Relaxed);
                    if host == TARGETS[0].host {
                        Some(Ipv4Addr::new(1, 1, 1, 1))
                    } else if host == TARGETS[4].host {
                        Some(Ipv4Addr::new(8, 8, 8, 8))
                    } else {
                        None
                    }
                },
                |ip, timeout| {
                    assert_eq!(timeout, ATTEMPT_TIMEOUT);
                    PACKETS.fetch_add(1, Ordering::Relaxed);
                    if ip.octets()[0] == 1 {
                        Reply(6.0)
                    } else {
                        Reply(240.0)
                    }
                },
            )
        };
        assert!(probe_selected(&[]).is_empty());
        assert!(fake(&["127.0.0.1", "extra", "8.8.8.8"]).is_empty());
        let res = fake(&["singapore", "unknown", "warsaw", "singapore"]);
        assert_eq!(res.len(), 2);
        assert_eq!((res[0].id, res[0].median_ms), ("warsaw", Some(6.0)));
        assert_eq!((res[1].id, res[1].median_ms), ("singapore", Some(240.0)));
        assert_eq!(LOOKUPS.load(Ordering::Relaxed), 2);
        assert_eq!(PACKETS.load(Ordering::Relaxed), 2);
        let json = serde_json::to_string(&res).unwrap();
        assert!(
            !json.contains("address") && !json.contains("1.1.1.1") && !json.contains("8.8.8.8")
        );
    }

    #[test]
    fn missing_private_busy_and_timeout_are_not_confused() {
        static BUSY: Slots = [const { AtomicBool::new(false) }; TARGETS.len()];
        let lock = acquire(&BUSY[4]).unwrap();
        let fake = || {
            run_tick(
                &["london", "stockholm", "singapore"],
                &BUSY,
                |host| {
                    if host == TARGETS[2].host {
                        Some(Ipv4Addr::LOCALHOST)
                    } else if host == TARGETS[3].host {
                        None
                    } else {
                        Some(Ipv4Addr::new(1, 1, 1, 1))
                    }
                },
                |ip, _| {
                    assert!(publicly_routable(ip));
                    Timeout
                },
            )
        };
        let busy = fake();
        assert_eq!(busy.len(), 3);
        assert_eq!(
            (busy[0].state, busy[1].state, busy[2].state),
            ("dns", "dns", "unavailable")
        );
        assert!(busy
            .iter()
            .all(|n| n.median_ms.is_none() && n.loss_pct.is_none()));
        drop(lock);
        let done = fake();
        assert_eq!(done[2].state, "timeout");
        assert_eq!(done[2].loss_pct, Some(100.0));
        assert!(done[2].median_ms.is_none());
    }

    #[test]
    fn one_sample_is_live_and_a_failure_clears_the_previous_value() {
        let mut row = TARGETS[4].clone();
        for bad in [
            Reply(-1.0),
            Reply(0.0),
            Reply(f64::NAN),
            Reply(f64::INFINITY),
            Reply(1101.0),
            Unverified,
            Unavailable,
        ] {
            record(&mut row, Reply(210.0));
            assert_eq!(
                (row.state, row.median_ms, row.loss_pct, row.probe_method),
                ("ok", Some(210.0), Some(0.0), Some("icmp"))
            );
            record(&mut row, bad);
            assert_eq!(
                row.state,
                if bad == Unavailable {
                    "unavailable"
                } else {
                    "invalid"
                }
            );
            assert_eq!((row.median_ms, row.loss_pct), (None, None));
        }
    }

    fn reply_fixture(rtt_ms: u32) -> (WinReply, [u8; 16]) {
        let payload = *b"1234567890abcdef";
        let mut reply = WinReply {
            address: u32::from_ne_bytes([203, 0, 113, 1]),
            status: 0,
            rtt_ms,
            data_size: 16,
            reserved: 0,
            rest: [0; 160],
        };
        reply.rest[24..40].copy_from_slice(&payload);
        (reply, payload)
    }

    #[test]
    fn win_zero_requires_independent_sub_ms_timing() {
        let (reply, payload) = reply_fixture(0);
        let sample = |elapsed| reply.classify(1, reply.address, &payload, elapsed);
        assert_eq!(sample(Duration::ZERO), Unverified);
        assert_eq!(sample(Duration::from_micros(250)), Reply(0.25));
        assert_eq!(sample(Duration::from_millis(1)), Unverified);
        assert_eq!(sample(Duration::from_millis(230)), Unverified);
        let (reply, payload) = reply_fixture(213);
        // A scheduled-out caller does not inflate a positive Win32 RTT.
        assert_eq!(
            reply.classify(1, reply.address, &payload, Duration::from_millis(250)),
            Reply(213.0)
        );
    }

    #[test]
    fn win_requires_actual_matching_echo_and_distinguishes_timeout() {
        let (mut reply, payload) = reply_fixture(31);
        let destination = reply.address;
        let sample = |reply: &WinReply, count| {
            reply.classify(count, destination, &payload, Duration::from_millis(33))
        };
        assert_eq!(sample(&reply, 0), Unavailable);
        assert_eq!(sample(&reply, 2), Unverified);
        reply.status = 11010;
        assert_eq!(sample(&reply, 0), Timeout);
        assert_eq!(sample(&reply, 1), Timeout);
        reply.status = 11003;
        assert_eq!(sample(&reply, 1), Unavailable);
        reply.status = 0;
        reply.address ^= 1;
        assert_eq!(sample(&reply, 1), Unverified);
        reply.address = destination;
        reply.data_size = 0;
        assert_eq!(sample(&reply, 1), Unverified);
        reply.data_size = 16;
        reply.rest[39] ^= 1; // stale payload
        assert_eq!(sample(&reply, 1), Unverified);
    }

    #[test]
    fn win_duplicate_success_and_native_layouts_keep_valid_rtt() {
        let (mut reply, payload) = reply_fixture(235);
        for (count, data_offset) in [(1, 28), (1, 40), (1, 80), (2, 56), (2, 80)] {
            reply.rest.fill(0);
            // Garbage ABI pointers never get dereferenced.
            reply.rest[..8].fill(0xff);
            let body = data_offset - 16;
            reply.rest[body..body + payload.len()].copy_from_slice(&payload);
            assert_eq!(
                reply.classify(count, reply.address, &payload, Duration::from_millis(244)),
                Reply(235.0)
            );
        }
        for count in [6, 10, u32::MAX] {
            assert_eq!(
                reply.classify(count, reply.address, &payload, Duration::from_millis(244)),
                Unverified
            );
        }
        reply.rtt_ms = u32::MAX;
        assert_eq!(
            reply.classify(1, reply.address, &payload, Duration::from_millis(244)),
            Unverified
        );
    }

    #[test]
    fn rejects_intercepted_world_tour_not_ordinary_ties() {
        let batch = |values: [f64; 5]| {
            let mut rows = pending();
            for (row, ms) in rows.iter_mut().zip(values) {
                record(row, Reply(ms));
            }
            reject_ambiguous(&mut rows, &[None; 5]);
            rows
        };
        for values in [[0.0; 5], [0.24; 5], [6.0; 5]] {
            assert!(batch(values).iter().all(|row| row.state == "invalid"
                && row.median_ms.is_none()
                && row.loss_pct.is_none()));
        }
        let good = batch([0.3, 21.0, 21.0, 21.0, 204.0]);
        assert!(good.iter().all(|r| r.state == "ok"));
        let near = batch([220.0, 213.0, 212.0, 245.0, 0.4]);
        assert_eq!(near[4].median_ms, Some(0.4));
        let mixed = batch([0.3, 0.4, 39.0, 44.0, 238.0]);
        assert!(mixed[0].median_ms.is_none() && mixed[1].median_ms.is_none());
        assert_eq!(mixed[2].median_ms, Some(39.0));
        assert_eq!(mixed[4].median_ms, Some(238.0));
    }

    #[test]
    fn unrelated_cities_resolving_to_one_ip_are_not_separate_results() {
        let mut rows = pending();
        for row in &mut rows {
            record(row, Reply(60.0));
        }
        let ip = Some(Ipv4Addr::new(1, 1, 1, 1));
        reject_ambiguous(&mut rows, &[ip, None, ip, None, ip]);
        for i in [0, 2, 4] {
            assert_eq!((rows[i].state, rows[i].median_ms), ("invalid", None));
        }
        assert_eq!(rows[1].median_ms, Some(60.0));
        assert_eq!(rows[3].median_ms, Some(60.0));
    }

    #[test]
    fn captive_portals_and_internal_addresses_are_excluded() {
        for ip in [
            "0.0.0.0",
            "127.0.0.1",
            "10.1.1.2",
            "172.20.1.2",
            "192.168.10.1",
            "169.254.1.1",
            "100.72.1.1",
            "192.0.2.18",
            "203.0.113.17",
            "198.18.6.1",
            "224.1.1.1",
            "255.255.255.255",
        ] {
            assert!(!publicly_routable(ip.parse().unwrap()), "{ip}");
        }
        assert!(publicly_routable(Ipv4Addr::new(1, 1, 1, 1)));
    }

    #[test]
    fn busy_worker_slot_blocks_reentrancy_and_is_reusable() {
        static BUSY: AtomicBool = AtomicBool::new(false);
        let lock = acquire(&BUSY).unwrap();
        assert!(acquire(&BUSY).is_none());
        drop(lock);
        assert!(acquire(&BUSY).is_some());
    }

    #[test]
    fn out_of_order_workers_keep_the_map_stable_and_late_workers_cannot_mutate_it() {
        let (tx, rx) = mpsc::channel();
        for i in [3, 0, 2] {
            tx.send((i, Event::Finished(Reply(20.0 + i as f64))))
                .unwrap();
        }
        // A live sender simulates a stuck resolver. No clocks or network
        // needed to make the receiver's common deadline expire.
        let mut results = pending();
        for row in &mut results {
            row.state = "unavailable";
        }
        collect_results(&mut results, rx, Instant::now());
        assert_eq!(results.len(), TARGETS.len());
        for (i, row) in results.iter().enumerate() {
            assert_eq!(row.id, TARGETS[i].id);
            if [3, 0, 2].contains(&i) {
                assert_eq!(row.median_ms, Some(20.0 + i as f64));
            } else {
                assert_eq!(
                    (row.state, row.median_ms, row.loss_pct),
                    ("unavailable", None, None)
                );
            }
        }
        assert!(tx.send((1, Event::Finished(Reply(20.0)))).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_parser_never_displays_the_summary_runtime_as_rtt() {
        assert_eq!(
            parse_iputils("64 bytes from test: icmp_seq=1 ttl=52 time=0.0 ms"),
            Unverified
        );
        assert_eq!(parse_iputils("64 bytes from test: icmp_seq=1 ttl=52 time=25.3 ms\n1 packets transmitted, 1 received, 0% packet loss, time 0ms"), Reply(25.3));
        assert_eq!(
            parse_iputils("1 packets transmitted, 0 received, 100% packet loss, time 0ms"),
            Unavailable
        );
    }
}
