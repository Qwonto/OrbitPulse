//! Win32 notification icon. All shell calls and the subclass run on Tao's UI
//! thread. No WebView or borrowed Rust state is exposed to the window procedure.
use super::{Frame, Message};
use std::{
    cell::OnceCell,
    mem::size_of,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use tao::{event_loop::EventLoopProxy, platform::windows::WindowExtWindows, window::Window};
use windows_sys::{
    w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

pub const CLASS: &str = "Qwan.OrbitPulse.Main.v2";
pub const RESOURCE: u16 = 1;
const ICON_ID: u32 = 1;
const CALLBACK: u32 = WM_APP + 0x401;
const SHOW: u32 = WM_APP + 0x402;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const SUBCLASS: usize = CALLBACK as usize;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    Exit,
    Menu(i32, i32),
    ExplorerRestarted,
}

// The process has one window and one event loop. This avoids passing a raw
// pointer through SetWindowSubclass, including during reentrant shell calls.
thread_local! {
    static EVENTS: OnceCell<EventLoopProxy<Message>> = const { OnceCell::new() };
}
fn send(command: Command) {
    let _ = EVENTS.try_with(|events| {
        if let Some(proxy) = events.get() {
            let _ = proxy.send_event(Message::Tray(command));
        }
    });
}

pub fn open_existing() -> bool {
    // A second launch is also a way back from the overflow area in the tray.
    let name = CLASS.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        let hwnd = FindWindowW(name.as_ptr(), null());
        !hwnd.is_null() && PostMessageW(hwnd, SHOW, 0, 0) != 0
    }
}

fn notification(wp: WPARAM, lp: LPARAM) -> Option<Command> {
    // On v4 the icon id is in HIWORD(lParam), and wParam contains a
    // signed screen position. Older shells pass the id in wParam instead.
    let v4 = (lp as u32 >> 16) == ICON_ID;
    if !v4 && wp != ICON_ID as usize {
        return None;
    }
    match (lp as u32 & 0xffff, v4) {
        (NIN_SELECT | NIN_KEYSELECT, true) | (WM_LBUTTONUP, false) | (WM_LBUTTONDBLCLK, _) => {
            Some(Command::Open)
        }
        (WM_CONTEXTMENU, true) => Some(Command::Menu(wp as i16 as i32, (wp >> 16) as i16 as i32)),
        (WM_RBUTTONUP, false) => Some(Command::Menu(-1, -1)),
        _ => None,
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    taskbar_created: usize,
) -> LRESULT {
    match msg {
        CALLBACK => {
            if let Some(command) = notification(wp, lp) {
                send(command);
            }
            return 0;
        }
        SHOW => {
            send(Command::Open);
            return 0;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(subclass), id);
        }
        _ if taskbar_created != 0 && msg as usize == taskbar_created => {
            send(Command::ExplorerRestarted);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

fn percent(v: Option<f64>) -> String {
    v.filter(|p| p.is_finite())
        .map_or_else(|| "—".to_owned(), |p| format!("{p:.0}%"))
}

fn tooltip(frame: &Frame) -> String {
    let hw = &frame.hardware;
    let ram = (hw.ram_total_bytes != 0)
        .then(|| hw.ram_used_bytes as f64 * 100.0 / hw.ram_total_bytes as f64);
    format!(
        "Orbit Pulse\nЦП {}   ОЗУ {}   GPU {}",
        percent(hw.cpu_pct),
        percent(ram),
        percent(hw.gpu_pct)
    )
}

pub struct Tray {
    data: NOTIFYICONDATAW,
    hooked: bool,
    last_tip: Option<Instant>,
}

impl Tray {
    pub fn install(window: &Window, proxy: EventLoopProxy<Message>) -> Self {
        let hwnd = window.hwnd() as HWND;
        let mut tray = unsafe {
            let created = RegisterWindowMessageW(w!("TaskbarCreated"));
            let hooked = EVENTS.with(|events| events.set(proxy).is_ok())
                && SetWindowSubclass(hwnd, Some(subclass), SUBCLASS, created as usize) != 0;
            // LR_SHARED and LoadIconW handles belong to Windows, not the application.
            let mut icon = LoadImageW(
                GetModuleHandleW(null()),
                RESOURCE as usize as *const u16,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            );
            if icon.is_null() {
                icon = LoadIconW(null_mut(), IDI_APPLICATION);
            }
            Self {
                data: NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: ICON_ID,
                    uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP,
                    uCallbackMessage: CALLBACK,
                    hIcon: icon,
                    ..Default::default()
                },
                hooked,
                last_tip: None,
            }
        };
        tray.set_tip("Orbit Pulse");
        tray.ensure();
        tray
    }

    fn set_tip(&mut self, text: &str) {
        let mut tip = [0; 128];
        for (slot, unit) in tip[..127].iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
        self.data.szTip = tip;
    }

    /// Validate the return path immediately before ever hiding the window.
    /// Explorer can die while the app is running and lose its registered icons.
    pub fn ensure(&self) -> bool {
        if !self.hooked || self.data.hIcon.is_null() {
            return false;
        }
        unsafe {
            if Shell_NotifyIconW(NIM_MODIFY, &self.data) != 0 {
                return true;
            }
            if Shell_NotifyIconW(NIM_ADD, &self.data) == 0 {
                return false;
            }
            let mut version = self.data;
            version.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &version);
            true
        }
    }

    /// Also repairs missing icons if the restart broadcast was missed.
    pub fn refresh(&mut self, frame: &Frame) -> bool {
        if self
            .last_tip
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            return true;
        }
        self.last_tip = Some(Instant::now());
        self.set_tip(&tooltip(frame));
        self.ensure()
    }

    pub fn menu(&self, x: i32, y: i32) {
        const OPEN: usize = 1;
        const EXIT: usize = 3;
        unsafe {
            let mut at = POINT { x, y };
            if (x, y) == (-1, -1) {
                GetCursorPos(&mut at);
            }
            let menu = CreatePopupMenu();
            if menu.is_null() {
                send(Command::Open);
                return;
            }
            AppendMenuW(menu, MF_STRING, OPEN, w!("Открыть Orbit Pulse"));
            SetMenuDefaultItem(menu, OPEN as u32, 0);
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, EXIT, w!("Выход"));
            let hwnd = self.data.hWnd;
            SetForegroundWindow(hwnd);
            let choice = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RIGHTALIGN,
                at.x,
                at.y,
                0,
                hwnd,
                null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            match choice as usize {
                OPEN => send(Command::Open),
                EXIT => send(Command::Exit),
                _ => {
                    Shell_NotifyIconW(NIM_SETFOCUS, &self.data);
                }
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if self.hooked {
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &self.data);
                RemoveWindowSubclass(self.data.hWnd, Some(subclass), SUBCLASS);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_mouse_and_fallback_shell() {
        let v4 = |event| ((ICON_ID << 16) | event) as isize;
        for event in [NIN_SELECT, NIN_KEYSELECT, WM_LBUTTONDBLCLK] {
            assert_eq!(notification(0, v4(event)), Some(Command::Open));
        }
        assert_eq!(notification(1, WM_LBUTTONUP as isize), Some(Command::Open));
        assert_eq!(
            notification(1, WM_RBUTTONUP as isize),
            Some(Command::Menu(-1, -1))
        );
        assert_eq!(notification(1, v4(WM_RBUTTONUP)), None);
        assert_eq!(notification(2, WM_LBUTTONUP as isize), None);
        assert_eq!(notification(0, v4(WM_MOUSEMOVE)), None);
    }

    #[test]
    fn tray_menu_honors_negative_monitor_coordinates() {
        assert_eq!(
            notification(0xfffe_fff0, ((ICON_ID << 16) | WM_CONTEXTMENU) as isize),
            Some(Command::Menu(-16, -2))
        );
    }
}
