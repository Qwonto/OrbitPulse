#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#[cfg(windows)]
mod desktop;
mod hardware;
mod ping;
mod traffic;
use serde::Serialize;

#[derive(Serialize)]
struct Frame {
    ts: i64,
    hardware: hardware::HardwareSample,
    traffic: traffic::TrafficSample,
}
fn frame(hw: &mut hardware::HardwareSampler, nic: &mut traffic::TrafficSampler) -> Frame {
    let now = chrono::Local::now();
    Frame {
        ts: now.timestamp_millis(),
        hardware: hw.sample(),
        traffic: nic.sample(now),
    }
}
fn main() {
    #[cfg(windows)]
    if let Err(e) = desktop::run() {
        desktop::tell(&e.to_string());
    }
    #[cfg(not(windows))]
    {
        let temporary =
            std::env::temp_dir().join(format!("orbit-pulse-{}.json", std::process::id()));
        let mut h = hardware::HardwareSampler::new();
        let mut n = traffic::TrafficSampler::new(temporary.clone());
        let _ = frame(&mut h, &mut n);
        std::thread::sleep(std::time::Duration::from_secs(1));
        println!("{}", serde_json::to_string(&frame(&mut h, &mut n)).unwrap());
        println!("{}", serde_json::to_string(&ping::pending()).unwrap());
        drop(n);
        let _ = std::fs::remove_file(temporary);
    }
}
