use crate::{frame, hardware, ping, traffic, Frame};
use std::time::{Duration, Instant};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::{
        run_return::EventLoopExtRunReturn,
        windows::{EventLoopBuilderExtWindows, IconExtWindows, WindowBuilderExtWindows},
    },
    window::{Icon, Theme, Window, WindowBuilder},
};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionResponse, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows,
};
include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
#[path = "tray.rs"]
mod tray;

const SCHEME: &str = "orbit-pulse";
const START: &str = "orbit-pulse://localhost/";
const ALLOWED: &str = "https://orbit-pulse.localhost/";
const PROBE_PERIOD: Duration = Duration::from_secs(30);
const BACKGROUND: (u8, u8, u8, u8) = (17, 19, 19, 255);
const CSP: &str = "default-src 'self'; connect-src 'none'; script-src 'self'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; worker-src 'none'; \
    object-src 'none'; base-uri 'none'; frame-src 'none'; form-action 'none'";

#[derive(Default)]
struct ProbeSchedule {
    next: Option<Instant>,
    running: bool,
}

impl ProbeSchedule {
    fn start_if_due(&mut self, now: Instant) -> bool {
        if self.running || self.next.is_some_and(|due| now < due) {
            return false;
        }
        self.running = true;
        // Measure from this actual start, never replay missed ticks after sleep.
        self.next = Some(now + PROBE_PERIOD);
        true
    }

    fn finish(&mut self, now: Instant) {
        self.running = false;
        // A suspended PC can deliver a result much later than its deadline.
        if self.next.is_some_and(|due| now >= due) {
            self.next = Some(now + PROBE_PERIOD);
        }
    }
}

enum Message {
    Ready,
    Tray(tray::Command),
    Frame(Frame),
    Ping(Vec<ping::PingResult>),
}

fn local_page(uri: &str) -> bool {
    // The local page has an in-page accessibility link to the history graph.
    matches!(uri.strip_suffix("#history").unwrap_or(uri), START | ALLOWED)
}

fn trusted_ready(uri: &str, body: &str) -> bool {
    body == "ready" && local_page(uri)
}

fn unavailable_locations() -> Vec<ping::PingResult> {
    let mut locations = ping::pending();
    for location in &mut locations {
        location.state = "unavailable";
    }
    locations
}

fn initial_size(screen: LogicalSize<f64>) -> LogicalSize<f64> {
    // Leave room for non-client borders, the Windows title bar and taskbar.
    LogicalSize::new(
        (screen.width - 64.).clamp(680., 1360.),
        (screen.height - 120.).clamp(480., 870.),
    )
}

fn show(window: &Window) {
    window.set_visible(true);
    if window.is_minimized() {
        window.set_minimized(false);
    }
    window.set_focus();
}

fn foreground(window: &Window) -> bool {
    // Not the same as focus: keep rendering when another app has focus but
    // the dashboard is still visible, e.g. on a second monitor.
    window.is_visible() && !window.is_minimized()
}

fn tell_visibility(web: &WebView, visible: bool) {
    let _ = web.evaluate_script(&format!("window.pulseWindowVisible?.({visible});"));
}

fn sync_visibility(window: &Window, web: &WebView, last: &mut bool) {
    let visible = foreground(window);
    if visible == *last {
        return;
    }
    *last = visible;
    // WebView2's controller must also be hidden to stop drawing frames.
    // Don't suspend its JS context: samples still feed the history buffer.
    if visible {
        let _ = web.set_visible(true);
        tell_visibility(web, true);
    } else {
        tell_visibility(web, false);
        let _ = web.set_visible(false);
    }
}

fn send(web: &WebView, value: &impl serde::Serialize) {
    if let Ok(data) = serde_json::to_string(value) {
        let safe = data
            .replace('<', "\\u003c")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        let _ = web.evaluate_script(&format!(
            "if(typeof window.pulseReceive==='function')window.pulseReceive({safe});"
        ));
    }
}
fn send_ping(web: &WebView, phase: &str, locations: &[ping::PingResult]) {
    send(
        web,
        &serde_json::json!({"type":"ping","phase":phase,"locations":locations}),
    );
}
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        borrow::Cow,
        io,
        os::windows::io::{FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    let _version = wry::webview_version()
        .map_err(|e| io::Error::other(format!("Нужен Microsoft Edge WebView2 Runtime.\n\n{e}")))?;
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| io::Error::other("Не удалось открыть папку локальных данных Windows."))?
        .join("OrbitPulse");
    std::fs::create_dir_all(&dir)?;
    let mutex = unsafe {
        windows_sys::Win32::System::Threading::CreateMutexW(
            std::ptr::null(),
            0,
            windows_sys::w!("Local\\Qwan.OrbitPulse.Stats.v1"),
        )
    };
    let err = unsafe { GetLastError() };
    if mutex.is_null() {
        return Err(io::Error::other("Не удалось запустить блокировку статистики.").into());
    }
    let _stats_lock = unsafe { OwnedHandle::from_raw_handle(mutex) };
    if err == ERROR_ALREADY_EXISTS {
        if tray::open_existing() {
            return Ok(());
        }
        return Err(io::Error::other("Orbit Pulse уже запущен.").into());
    }
    let mut event_loop = EventLoopBuilder::<Message>::with_user_event()
        .with_theme(Some(Theme::Dark))
        .build();
    let proxy = event_loop.create_proxy();
    let ipc_proxy = proxy.clone();
    let load_proxy = proxy.clone();
    let size = event_loop
        .primary_monitor()
        .map(|monitor| initial_size(monitor.size().to_logical(monitor.scale_factor())))
        .unwrap_or_else(|| LogicalSize::new(1360., 870.));
    let window = WindowBuilder::new()
        .with_title("Orbit Pulse")
        .with_window_classname(tray::CLASS)
        .with_theme(Some(Theme::Dark))
        .with_background_color(BACKGROUND)
        .with_window_icon(Icon::from_resource(tray::RESOURCE, Some((16, 16).into())).ok())
        .with_taskbar_icon(Icon::from_resource(tray::RESOURCE, None).ok())
        .with_inner_size(size)
        .with_min_inner_size(LogicalSize::new(680., 480.))
        .with_visible(false)
        .build(&event_loop)?;
    let mut context = WebContext::new(Some(dir.join("WebView")));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_https_scheme(true)
        .with_background_color(BACKGROUND)
        .with_custom_protocol(SCHEME.to_owned(), |_, request| {
            let item =
                if request.method() == wry::http::Method::GET && request.uri().query().is_none() {
                    asset(request.uri().path())
                } else {
                    None
                };
            let (code, mime, body) = match item {
                Some((mime, bytes)) => (200, mime, Cow::Borrowed(bytes)),
                None => (
                    404,
                    "text/plain; charset=utf-8",
                    Cow::Borrowed(b"Not found".as_slice()),
                ),
            };
            wry::http::Response::builder()
                .status(code)
                .header("Content-Type", mime)
                .header("X-Content-Type-Options", "nosniff")
                .header("Cache-Control", "no-store")
                .header("Content-Security-Policy", CSP)
                .body(body)
                .expect("fixed response")
        })
        .with_navigation_handler(|url| local_page(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_default_context_menus(false)
        .with_browser_accelerator_keys(false)
        .with_devtools(false)
        .with_ipc_handler(move |req| {
            if trusted_ready(&req.uri().to_string(), req.body()) {
                let _ = ipc_proxy.send_event(Message::Ready);
            }
        })
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Finished) && local_page(&url) {
                let _ = load_proxy.send_event(Message::Ready);
            }
        })
        .with_url(START)
        .build(&window)?;
    let mut tray = tray::Tray::install(&window, proxy.clone());
    let (wake, stop) = std::sync::mpsc::channel::<()>();
    let stats = proxy.clone();
    let monitor = std::thread::spawn(move || {
        let mut h = hardware::HardwareSampler::new();
        let mut t = traffic::TrafficSampler::new(dir.join("traffic-v1.json"));
        loop {
            let _ = stats.send_event(Message::Frame(frame(&mut h, &mut t)));
            if !matches!(
                stop.recv_timeout(Duration::from_secs(1)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                break;
            }
        }
    });
    let mut ready = false;
    let mut latest = None;
    let mut locations = ping::pending();
    // A fixed host-owned list. Globe selection and page messages cannot change it.
    let ids: Vec<_> = locations.iter().map(|location| location.id).collect();
    let mut probes = ProbeSchedule::default();
    window.set_visible(true);
    let mut rendering = true;
    event_loop.run_return(|event, _, flow| {
        use tray::Command as Tray;
        *flow = ControlFlow::Wait;
        let mut tick = false;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if tray.ensure() {
                    window.set_visible(false);
                } else {
                    *flow = ControlFlow::Exit;
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Destroyed,
                ..
            }
            | Event::UserEvent(Message::Tray(Tray::Exit)) => *flow = ControlFlow::Exit,
            Event::UserEvent(Message::Tray(Tray::Open)) => show(&window),
            Event::UserEvent(Message::Tray(Tray::Menu(x, y))) => {
                tray.menu(x, y);
            }
            Event::UserEvent(Message::Tray(Tray::ExplorerRestarted)) => {
                if !tray.ensure() && !window.is_visible() {
                    show(&window);
                }
            }
            Event::MainEventsCleared => {
                // Wait until WM_SIZE has completed, rather than trying to hide
                // the window in the middle of Windows' minimize transition.
                if rendering && window.is_minimized() && window.is_visible() && tray.ensure() {
                    window.set_visible(false);
                }
                sync_visibility(&window, &view, &mut rendering);
            }
            Event::UserEvent(Message::Ready) => {
                // Both page-load and IPC can report ready. Only the first starts a scan.
                tick = !ready;
                ready = true;
                tell_visibility(&view, foreground(&window));
                if let Some(ref f) = latest {
                    send(&view, &serde_json::json!({"type":"frame","frame":f}));
                }
                send_ping(
                    &view,
                    if probes.running { "running" } else { "ready" },
                    &locations,
                );
            }
            Event::UserEvent(Message::Frame(f)) => {
                // Native 1s telemetry continues in the tray, independently of WebView rendering.
                tick = ready;
                if !tray.refresh(&f) && !window.is_visible() {
                    show(&window);
                }
                if ready {
                    send(&view, &serde_json::json!({"type":"frame","frame":f}));
                }
                latest = Some(f);
            }
            Event::UserEvent(Message::Ping(p)) => {
                probes.finish(Instant::now());
                locations = p;
                if ready {
                    send_ping(&view, "ready", &locations);
                }
            }
            _ => {}
        }
        if tick && probes.start_if_due(Instant::now()) {
            send_ping(&view, "running", &locations);
            let tx = proxy.clone();
            let batch = ids.clone();
            let worker = std::thread::Builder::new()
                .name("orbit-ping".into())
                .spawn(move || {
                    let results = std::panic::catch_unwind(|| ping::probe_selected(&batch))
                        .unwrap_or_else(|_| unavailable_locations());
                    let _ = tx.send_event(Message::Ping(results));
                });
            if worker.is_err() {
                probes.finish(Instant::now());
                locations = unavailable_locations();
                send_ping(&view, "ready", &locations);
            }
        }
    });
    // One teardown path for tray Exit, window destruction and WM_QUIT.
    // TrafficSampler's Drop flushes the ledger before the mutex is released.
    drop(tray);
    let _ = wake.send(());
    monitor
        .join()
        .map_err(|_| io::Error::other("Ошибка при завершении мониторинга."))?;
    Ok(())
}
pub fn tell(message: &str) {
    use windows::core::{w, HSTRING};
    unsafe {
        let _ = MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("Orbit Pulse"),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_trusted_fixed_ipc_messages() {
        assert!(trusted_ready(START, "ready"));
        assert!(trusted_ready(ALLOWED, "ready"));
        assert!(trusted_ready(&format!("{ALLOWED}#history"), "ready"));
        for (u, m) in [
            ("https://anything.com", "ready"),
            ("https://anything.com/#history", "ready"),
            (ALLOWED, "probe"),
            (ALLOWED, "hide"),
            (ALLOWED, "exit"),
            (ALLOWED, "pause"),
            (ALLOWED, "demo"),
            ("https://orbit-pulse.localhost/?injection", "ready"),
            (ALLOWED, "https://external"),
            (ALLOWED, "probe-other"),
        ] {
            assert!(!trusted_ready(u, m));
        }
    }

    #[test]
    fn immediate_then_every_thirty_seconds_even_after_failure() {
        let start = Instant::now();
        let mut clock = ProbeSchedule::default();
        for i in 0..4 {
            let t = start + Duration::from_secs(i * 30);
            assert!(clock.start_if_due(t));
            assert!(!clock.start_if_due(t));
            clock.finish(t + Duration::from_millis(if i == 0 { 0 } else { 1900 }));
            assert!(!clock.start_if_due(t + Duration::from_millis(29_999)));
        }
    }

    #[test]
    fn no_overlapping_batches_or_resume_bursts() {
        let t = Instant::now();
        let mut clock = ProbeSchedule::default();
        assert!(clock.start_if_due(t));
        let late = t + Duration::from_secs(300);
        assert!(!clock.start_if_due(late));
        clock.finish(late);
        assert!(!clock.start_if_due(late + Duration::from_secs(1)));
        assert!(clock.start_if_due(late + PROBE_PERIOD));
        clock.finish(late + PROBE_PERIOD);
        let resumed = late + Duration::from_secs(1000);
        assert!(clock.start_if_due(resumed));
        clock.finish(resumed);
        assert!(!clock.start_if_due(resumed));
    }

    #[test]
    fn initial_window_fits_logical_monitor_size() {
        assert_eq!(
            initial_size(LogicalSize::new(1920., 1080.)),
            LogicalSize::new(1360., 870.)
        );
        assert_eq!(
            initial_size(LogicalSize::new(1366., 768.)),
            LogicalSize::new(1302., 648.)
        );
        assert_eq!(
            initial_size(LogicalSize::new(1024., 640.)),
            LogicalSize::new(960., 520.)
        );
    }
}
