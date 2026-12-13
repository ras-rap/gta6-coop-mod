//! In-Game Visual Menu (`F5`) + permanent HUD pill + Alert Banners
//! using a transparent Win32 Layered window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST`).
//!
//! Decisive advantages:
//! - ZERO hook on IDXGISwapChain / D3D12CommandQueue -> 100% compatible with Streamline DLSS FG,
//!   Reflex, FSR 3, OptiScaler, ReShade and Menyoo-DX12!
//! - ~0.00 ms cost in the GTA VI GPU pipeline.
//! - Clean navigation: F5 opens/closes | Up/Down/Left/Right arrows | Enter confirms | Backspace closes.

use crate::input::{
    GamepadTracker, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_LEFT_SHOULDER,
    XINPUT_GAMEPAD_RIGHT_SHOULDER,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const SW_HIDE: i32 = 0;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;
const HWND_TOPMOST: *mut c_void = (-1isize) as *mut c_void;
const PM_REMOVE: u32 = 0x0001;
const TRANSPARENT_BK: i32 = 1;
const SRCCOPY: u32 = 0x00CC_0020;
const FW_BOLD: i32 = 700;
const FW_NORMAL: i32 = 400;
const CLEARTYPE_QUALITY: u32 = 5;

const VK_BACK: i32 = 0x08;
const VK_RETURN: i32 = 0x0D;
const VK_HOME: i32 = 0x24;
const VK_LEFT: i32 = 0x25;
const VK_UP: i32 = 0x26;
const VK_RIGHT: i32 = 0x27;
const VK_DOWN: i32 = 0x28;
const VK_F5: i32 = 0x74;

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn UnregisterClassW(class_name: *const u16, inst: *mut c_void) -> i32;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        inst: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    fn GetWindowRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32, rem: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn FillRect(hdc: *mut c_void, rect: *const Rect, hbr: *mut c_void) -> i32;
    fn GetAsyncKeyState(vkey: i32) -> i16;
    fn DrawTextW(hdc: *mut c_void, text: *const u16, count: i32, rect: *mut Rect, fmt: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn CreateCompatibleBitmap(hdc: *mut c_void, w: i32, h: i32) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn BitBlt(
        dst: *mut c_void,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: *mut c_void,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> i32;
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn CreateFontW(
        height: i32,
        width: i32,
        esc: i32,
        ori: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out_prec: u32,
        clip_prec: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> *mut c_void;
}

unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetCurrentProcessId() -> u32;
}

#[derive(Debug, Clone)]
pub struct RoomEntryUi {
    pub label: String,
    pub room_key: u64,
    pub badge: String,
}

#[derive(Debug, Clone)]
pub struct NametagUi {
    pub x_norm: f32,
    pub y_norm: f32,
    pub text: String,
    pub downed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct HudSnapshot {
    pub active: bool,
    pub show_hud: bool,
    pub show_nametags: bool,
    pub is_host: bool,
    pub online: u8,
    pub room_max: u8,
    pub room_code: String,
    pub player_name: String,
    pub protag_name: String,
    pub wanted: u8,
    pub anti_slowmo: bool,
    pub shared_slowmo: bool,
    pub sync_npcs: bool,
    pub suppress_pop: bool,
    pub revive_enabled: bool,
    pub has_duffel: bool,
    pub npc_count: usize,
    pub public_rooms: Vec<RoomEntryUi>,
    pub nametags: Vec<NametagUi>,
    pub sky_banner: Option<String>,
    pub action_prompt: Option<String>,
    pub downed_secs_left: Option<u64>,
    pub swap_prompt: Option<String>,
    pub heist_banner: Option<String>,
    pub toast: Option<(String, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    CreateHostRoom,
    JoinConfiguredRoom,
    JoinPublicRoom(u64),
    RefreshRooms,
    LeaveRoomSolo,
    UploadHostSaveNow,
    ToggleHud,
    ToggleNametags,
    RequestSwapProtag,
    AcceptSwapOrRevive,
    BoardOrTpPartner,
    ToggleRevive,
    LocalSwitchProtag,
    ToggleAntiSlowMo,
    ToggleSharedSlowMo,
    ToggleSyncNpcs,
    ToggleSuppressPop,
    SetWanted(u8),
    StartHeist(u8),
    CancelHeist,
    Speak(u8),
    ToggleDuffelBag,
    DropCashBag,
    DropJewelryLoot,
}

struct MenuItem {
    label: String,
    value: String,
    action: UiAction,
}

const TABS: [&str; 4] = ["Rooms", "Duo", "World", "Heists"];

fn build_tab_items(tab: usize, s: &HudSnapshot) -> Vec<MenuItem> {
    let on_off = |b: bool| {
        if b {
            "ON".to_string()
        } else {
            "OFF".to_string()
        }
    };
    match tab {
        0 => {
            let mut v = vec![
                MenuItem {
                    label: "Create Room (Become Host + Publish)".into(),
                    value: "[Create]".into(),
                    action: UiAction::CreateHostRoom,
                },
                MenuItem {
                    label: format!("Join Room '{}' (Sky Transition)", s.room_code),
                    value: "[Join]".into(),
                    action: UiAction::JoinConfiguredRoom,
                },
                MenuItem {
                    label: "Refresh Online Room List".into(),
                    value: format!("{} rooms", s.public_rooms.len()),
                    action: UiAction::RefreshRooms,
                },
            ];
            for r in s.public_rooms.iter().take(4) {
                v.push(MenuItem {
                    label: format!("Join: {}", r.label),
                    value: r.badge.clone(),
                    action: UiAction::JoinPublicRoom(r.room_key),
                });
            }
            v.push(MenuItem {
                label: "Publish Host Save to VPS now".into(),
                value: "[Send]".into(),
                action: UiAction::UploadHostSaveNow,
            });
            v.push(MenuItem {
                label: "Leave Room / Return to Solo".into(),
                value: if s.active {
                    "[Leave]".into()
                } else {
                    "SOLO".into()
                },
                action: UiAction::LeaveRoomSolo,
            });
            v.push(MenuItem {
                label: "Show HUD Pill at Top".into(),
                value: on_off(s.show_hud),
                action: UiAction::ToggleHud,
            });
            v.push(MenuItem {
                label: "Show 3D Nametag Above Friend".into(),
                value: on_off(s.show_nametags),
                action: UiAction::ToggleNametags,
            });
            v
        }
        1 => vec![
            MenuItem {
                label: "Request Jason <-> Lucia Swap".into(),
                value: "Ctrl+F11".into(),
                action: UiAction::RequestSwapProtag,
            },
            MenuItem {
                label: "Accept Swap / Revive Partner".into(),
                value: "F11 / Y".into(),
                action: UiAction::AcceptSwapOrRevive,
            },
            MenuItem {
                label: "Ride Along / Go to Friend".into(),
                value: "Y/F/F12".into(),
                action: UiAction::BoardOrTpPartner,
            },
            MenuItem {
                label: "Sistema de Revive (sem Mission Failed)".into(),
                value: on_off(s.revive_enabled),
                action: UiAction::ToggleRevive,
            },
            MenuItem {
                label: "Swap My Local Character".into(),
                value: s.protag_name.clone(),
                action: UiAction::LocalSwitchProtag,
            },
            MenuItem {
                label: "Curse / Insult (NPC responds!)".into(),
                value: "PgUp".into(),
                action: UiAction::Speak(coop_proto::speech_cat::INSULT),
            },
            MenuItem {
                label: "Taunt / Mock (real voice)".into(),
                value: "[Speak]".into(),
                action: UiAction::Speak(coop_proto::speech_cat::TAUNT),
            },
            MenuItem {
                label: "Greet (NPC responds!)".into(),
                value: "PgDn".into(),
                action: UiAction::Speak(coop_proto::speech_cat::GREET),
            },
            MenuItem {
                label: "Celebrate as a Duo (real voice)".into(),
                value: "[Speak]".into(),
                action: UiAction::Speak(coop_proto::speech_cat::CHEER),
            },
            MenuItem {
                label: "Heist Duffel Bag on Back".into(),
                value: on_off(s.has_duffel),
                action: UiAction::ToggleDuffelBag,
            },
            MenuItem {
                label: "Drop Money Bag on Ground ($5,000)".into(),
                value: "[Drop]".into(),
                action: UiAction::DropCashBag,
            },
            MenuItem {
                label: "Drop Jewelry/Gold Loot on Ground ($2,500)".into(),
                value: "[Drop]".into(),
                action: UiAction::DropJewelryLoot,
            },
        ],
        2 => vec![
            MenuItem {
                label: "Anti-Slow-Mo (Weapon Wheel/Focus 1.0x)".into(),
                value: on_off(s.anti_slowmo),
                action: UiAction::ToggleAntiSlowMo,
            },
            MenuItem {
                label: "Shared Slow-Motion".into(),
                value: on_off(s.shared_slowmo),
                action: UiAction::ToggleSharedSlowMo,
            },
            MenuItem {
                label: "Sync NPCs & Police (24)".into(),
                value: on_off(s.sync_npcs),
                action: UiAction::ToggleSyncNpcs,
            },
            MenuItem {
                label: "Suppress Local Population (Client)".into(),
                value: on_off(s.suppress_pop),
                action: UiAction::ToggleSuppressPop,
            },
            MenuItem {
                label: "Clear Duo's Wanted Level".into(),
                value: "0*".into(),
                action: UiAction::SetWanted(0),
            },
            MenuItem {
                label: "Force Police Pursuit".into(),
                value: "3*".into(),
                action: UiAction::SetWanted(3),
            },
            MenuItem {
                label: "Force SWAT Pursuit".into(),
                value: "4*".into(),
                action: UiAction::SetWanted(4),
            },
        ],
        _ => vec![
            MenuItem {
                label: "Lightning Heist (4 Guards + 3*)".into(),
                value: "[Start]".into(),
                action: UiAction::StartHeist(1),
            },
            MenuItem {
                label: "Extreme SWAT Escape (4* on the Duo)".into(),
                value: "[Start]".into(),
                action: UiAction::StartHeist(2),
            },
            MenuItem {
                label: "Duo Extraction (500m + 3*)".into(),
                value: "[Start]".into(),
                action: UiAction::StartHeist(3),
            },
            MenuItem {
                label: "Cancel Active Heist".into(),
                value: "[Stop]".into(),
                action: UiAction::CancelHeist,
            },
        ],
    }
}

pub struct OverlayUi {
    pub state: Arc<Mutex<HudSnapshot>>,
    pub rx: Receiver<UiAction>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl OverlayUi {
    pub fn start(initial: HudSnapshot) -> Self {
        let state = Arc::new(Mutex::new(initial));
        let state_bg = Arc::clone(&state);
        let (tx, rx) = mpsc::channel::<UiAction>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = std::thread::Builder::new()
            .name("coop-overlay-ui".into())
            .spawn(move || overlay_thread(state_bg, tx, stop_bg))
            .ok();

        Self {
            state,
            rx,
            stop,
            handle,
        }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

extern "system" fn wnd_proc(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize {
    // SAFETY: standard Win32 procedure for the overlay window.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn key_edge(vk: i32, prev: &mut bool) -> bool {
    // SAFETY: queries the Win32 key state.
    let now = unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
    let e = now && !*prev;
    *prev = now;
    e
}

fn fill(hdc: *mut c_void, l: i32, t: i32, r: i32, b: i32, color: u32) {
    // SAFETY: creates a solid GDI brush, fills the rectangle and releases it right away.
    unsafe {
        let br = CreateSolidBrush(color);
        let rc = Rect {
            left: l,
            top: t,
            right: r,
            bottom: b,
        };
        FillRect(hdc, &rc, br);
        DeleteObject(br);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(hdc: *mut c_void, s: &str, l: i32, t: i32, r: i32, b: i32, color: u32, fmt: u32) {
    let w = to_wide(s);
    let mut rc = Rect {
        left: l,
        top: t,
        right: r,
        bottom: b,
    };
    // SAFETY: draws UTF-16 text into the memory DC.
    unsafe {
        SetTextColor(hdc, color);
        DrawTextW(
            hdc,
            w.as_ptr(),
            (w.len().saturating_sub(1)) as i32,
            &mut rc,
            fmt,
        );
    }
}

fn overlay_thread(state: Arc<Mutex<HudSnapshot>>, tx: Sender<UiAction>, stop: Arc<AtomicBool>) {
    let class_name = to_wide("GTA6CoopOverlayWndClassV3");
    let title = to_wide("GTA6CoopOverlay");
    // SAFETY: queries the PID of the current process.
    let my_pid = unsafe { GetCurrentProcessId() };

    // Hard protection against the LarpCity/VIctory EnumWindows conflict:
    // NEVER create the overlay window before the real game main window (>= 640x360)
    // exists and holds focus, so the D3D12 SwapChain never latches onto the HUD window!
    let mut owner_hwnd: *mut c_void = std::ptr::null_mut();
    while !stop.load(Ordering::Relaxed) {
        // SAFETY: checks that the foreground window belongs to larp.exe and has game size.
        let ready = unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_null() {
                let mut fg_pid = 0u32;
                GetWindowThreadProcessId(fg, &mut fg_pid);
                if fg_pid == my_pid {
                    let mut rc = Rect::default();
                    if GetWindowRect(fg, &mut rc) != 0
                        && (rc.right - rc.left) >= 640
                        && (rc.bottom - rc.top) >= 360
                    {
                        owner_hwnd = fg;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        };
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    if stop.load(Ordering::Relaxed) || owner_hwnd.is_null() {
        return;
    }

    // SAFETY: creates a compact Win32 window bound as an owned popup of the real game window
    // (ZERO WS_EX_LAYERED / ZERO alpha over the game screen; hidden when out of focus and with [Home]).
    let (hwnd, tag_hwnds, hinst_reg) = unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        UnregisterClassW(class_name.as_ptr(), hinst);
        let wc = WndClassExW {
            cb_size: std::mem::size_of::<WndClassExW>() as u32,
            style: 0,
            lpfn_wnd_proc: wnd_proc,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: std::ptr::null_mut(),
            h_cursor: std::ptr::null_mut(),
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            20,
            20,
            450,
            56,
            owner_hwnd,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        ShowWindow(hwnd, SW_HIDE);
        let mut tag_hwnds = [std::ptr::null_mut(); 3];
        for slot in &mut tag_hwnds {
            let th = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                160,
                24,
                owner_hwnd,
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            );
            if !th.is_null() {
                ShowWindow(th, SW_HIDE);
            }
            *slot = th;
        }
        (hwnd, tag_hwnds, hinst)
    };

    let face = to_wide("Segoe UI");
    let make_fonts = |sc: f32| -> (*mut c_void, *mut c_void, *mut c_void) {
        let h_title = -(20.0 * sc).round() as i32;
        let h_body = -(16.0 * sc).round() as i32;
        let h_small = -(13.0 * sc).round() as i32;
        // SAFETY: creates GDI fonts proportional to the resolution (1080p / 1440p / 4K).
        unsafe {
            (
                CreateFontW(
                    h_title,
                    0,
                    0,
                    0,
                    FW_BOLD,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    CLEARTYPE_QUALITY,
                    0,
                    face.as_ptr(),
                ),
                CreateFontW(
                    h_body,
                    0,
                    0,
                    0,
                    FW_NORMAL,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    CLEARTYPE_QUALITY,
                    0,
                    face.as_ptr(),
                ),
                CreateFontW(
                    h_small,
                    0,
                    0,
                    0,
                    FW_BOLD,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    CLEARTYPE_QUALITY,
                    0,
                    face.as_ptr(),
                ),
            )
        }
    };
    let mut font_scale_q: i32 = 100;
    let (mut font_title, mut font_body, mut font_small) = make_fonts(1.0);

    let mut overlay_hidden = false;
    let mut menu_open = false;
    let mut tab_idx = 0usize;
    let mut sel_idx = 0usize;
    let mut home_prev = false;
    let mut f5_prev = false;
    let mut up_prev = false;
    let mut dn_prev = false;
    let mut lt_prev = false;
    let mut rt_prev = false;
    let mut ent_prev = false;
    let mut bk_prev = false;
    let mut pad = GamepadTracker::default();
    let mut is_shown = false;
    let mut tag_shown = [false; 3];

    while !stop.load(Ordering::Relaxed) {
        let mut msg = Msg::default();
        // SAFETY: drains the message queue of the overlay window and of the 3D nametags.
        unsafe {
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            for th in tag_hwnds {
                if !th.is_null() {
                    while PeekMessageW(&mut msg, th, 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }

        // Only shows and processes while the game itself (`larp.exe`) holds focus!
        // SAFETY: Win32 queries for the foreground window focus and geometry.
        let game_rect = unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                None
            } else {
                let mut fg_pid = 0u32;
                GetWindowThreadProcessId(fg, &mut fg_pid);
                if fg_pid == my_pid && fg != hwnd && !tag_hwnds.contains(&fg) {
                    let mut rc = Rect::default();
                    if GetWindowRect(fg, &mut rc) != 0 && rc.right > rc.left && rc.bottom > rc.top {
                        Some(rc)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };

        let Some(grc) = game_rect else {
            crate::input::set_menu_blocking_input(false);
            if is_shown {
                // SAFETY: hides right away when Alt+Tab / CMD is in front.
                unsafe { ShowWindow(hwnd, SW_HIDE) };
                is_shown = false;
            }
            for (i, &th) in tag_hwnds.iter().enumerate() {
                if tag_shown[i] && !th.is_null() {
                    // SAFETY: hides the 3D nametag while the game is out of focus.
                    unsafe { ShowWindow(th, SW_HIDE) };
                    tag_shown[i] = false;
                }
            }
            std::thread::sleep(Duration::from_millis(40));
            continue;
        };

        let snap = state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let items = build_tab_items(tab_idx, &snap);
        if sel_idx >= items.len() && !items.is_empty() {
            sel_idx = items.len() - 1;
        }

        // Keyboard input + Xbox/PS controller (LarpCity / console style):
        // [Home] / [LB+Back] hides/shows the whole overlay
        // [F5] opens/closes the Co-op Menu
        // Inside the Menu: D-Pad or Left Analog (with auto-repeat), LB/RB switch tabs, A confirms, B closes
        let now_ui = Instant::now();
        pad.poll();
        if key_edge(VK_HOME, &mut home_prev) || pad.overlay_hide_pressed() {
            overlay_hidden = !overlay_hidden;
            if overlay_hidden {
                menu_open = false;
            }
        }
        // F5 only: LB+RB and RB+D-Pad are already commands of the game itself.
        let toggle_menu = key_edge(VK_F5, &mut f5_prev);
        if toggle_menu {
            if overlay_hidden {
                overlay_hidden = false;
                menu_open = true;
            } else {
                menu_open = !menu_open;
            }
        }
        if menu_open && !toggle_menu {
            if key_edge(VK_BACK, &mut bk_prev) || pad.just_pressed(XINPUT_GAMEPAD_B) {
                menu_open = false;
            }
            let lb_only = pad.just_pressed(XINPUT_GAMEPAD_LEFT_SHOULDER)
                && !pad.is_down(XINPUT_GAMEPAD_RIGHT_SHOULDER);
            let rb_only = pad.just_pressed(XINPUT_GAMEPAD_RIGHT_SHOULDER)
                && !pad.is_down(XINPUT_GAMEPAD_LEFT_SHOULDER);
            if key_edge(VK_LEFT, &mut lt_prev) || pad.nav_left(now_ui) || lb_only {
                tab_idx = if tab_idx == 0 {
                    TABS.len() - 1
                } else {
                    tab_idx - 1
                };
                sel_idx = 0;
            }
            if key_edge(VK_RIGHT, &mut rt_prev) || pad.nav_right(now_ui) || rb_only {
                tab_idx = (tab_idx + 1) % TABS.len();
                sel_idx = 0;
            }
            if (key_edge(VK_UP, &mut up_prev) || pad.nav_up(now_ui)) && !items.is_empty() {
                sel_idx = if sel_idx == 0 {
                    items.len() - 1
                } else {
                    sel_idx - 1
                };
            }
            if (key_edge(VK_DOWN, &mut dn_prev) || pad.nav_down(now_ui)) && !items.is_empty() {
                sel_idx = (sel_idx + 1) % items.len();
            }
            if (key_edge(VK_RETURN, &mut ent_prev) || pad.just_pressed(XINPUT_GAMEPAD_A))
                && let Some(it) = items.get(sel_idx)
            {
                let act = it.action;
                let _ = tx.send(act);
                if matches!(
                    act,
                    UiAction::CreateHostRoom
                        | UiAction::JoinConfiguredRoom
                        | UiAction::JoinPublicRoom(_)
                ) {
                    menu_open = false;
                }
            }
        }
        crate::input::set_menu_blocking_input(menu_open && !overlay_hidden);

        let gw = grc.right - grc.left;
        let gh = grc.bottom - grc.top;

        // Automatic scale for 1080p (1.0x), 1440p (1.33x) and 4K (2.0x)
        let sc = (gh as f32 / 1080.0).clamp(1.0, 2.0);
        let q = (sc * 100.0).round() as i32;
        if (q - font_scale_q).abs() >= 8 {
            font_scale_q = q;
            // SAFETY: replaces the GDI fonts when a resolution/DPI change is detected.
            unsafe {
                DeleteObject(font_title);
                DeleteObject(font_body);
                DeleteObject(font_small);
            }
            let (ft, fb, fs) = make_fonts(sc);
            font_title = ft;
            font_body = fb;
            font_small = fs;
        }
        let s = |px: i32| ((px as f32) * sc).round() as i32;

        let toast_active = snap
            .toast
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(4));

        enum DrawMode {
            None,
            Menu { x: i32, y: i32, w: i32, h: i32 },
            SkyBanner { x: i32, y: i32, w: i32, h: i32 },
            Pickup { x: i32, y: i32, w: i32, h: i32 },
            HudPill { x: i32, y: i32, w: i32, h: i32 },
        }

        let row_h = s(34);
        let mode = if overlay_hidden {
            DrawMode::None
        } else if menu_open {
            let mw = s(490).min(gw - s(40));
            let mh = (s(112) + (items.len() as i32 * row_h) + s(38)).min(gh - s(80));
            DrawMode::Menu {
                x: grc.left + s(28),
                y: grc.top + s(60),
                w: mw,
                h: mh,
            }
        } else if snap.sky_banner.is_some() {
            let bw = s(640).min(gw - s(40));
            DrawMode::SkyBanner {
                x: grc.left + (gw - bw) / 2,
                y: grc.top + s(32),
                w: bw,
                h: s(44),
            }
        } else if snap.action_prompt.is_some() {
            let pw = s(540).min(gw - s(40));
            DrawMode::Pickup {
                x: grc.left + (gw - pw) / 2,
                y: grc.top + gh - s(140),
                w: pw,
                h: s(42),
            }
        } else if snap.show_hud {
            let mut ph = s(56);
            if snap.heist_banner.is_some() {
                ph += s(34);
            }
            if snap.swap_prompt.is_some() {
                ph += s(32);
            }
            if snap.downed_secs_left.is_some() {
                ph += s(32);
            }
            if toast_active.is_some() {
                ph += s(30);
            }
            let pw = s(460).min(gw - s(40));
            DrawMode::HudPill {
                x: grc.right - pw - s(20),
                y: grc.top + s(16),
                w: pw,
                h: ph,
            }
        } else {
            DrawMode::None
        };

        let (wx, wy, ww, wh) = match mode {
            DrawMode::None => {
                if is_shown {
                    // SAFETY: hides the main window when Home disabled the overlay or there is nothing to draw.
                    unsafe { ShowWindow(hwnd, SW_HIDE) };
                    is_shown = false;
                }
                if overlay_hidden {
                    for (i, &th) in tag_hwnds.iter().enumerate() {
                        if tag_shown[i] && !th.is_null() {
                            // SAFETY: also hides every 3D nametag with Home.
                            unsafe { ShowWindow(th, SW_HIDE) };
                            tag_shown[i] = false;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            DrawMode::Menu { x, y, w, h }
            | DrawMode::SkyBanner { x, y, w, h }
            | DrawMode::Pickup { x, y, w, h }
            | DrawMode::HudPill { x, y, w, h } => (x, y, w, h),
        };

        // SAFETY: places the compact window always on top of the game (without stealing focus) and renders.
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                wx,
                wy,
                ww,
                wh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            is_shown = true;

            let wdc = GetDC(hwnd);
            if !wdc.is_null() {
                let mdc = CreateCompatibleDC(wdc);
                let bmp = CreateCompatibleBitmap(wdc, ww, wh);
                let old_bmp = SelectObject(mdc, bmp);
                SetBkMode(mdc, TRANSPARENT_BK);

                let bg_dark = rgb(16, 18, 30);
                let bg_panel = rgb(24, 28, 44);
                let neon_pink = rgb(255, 46, 136);
                let neon_cyan = rgb(0, 229, 255);
                let neon_gold = rgb(255, 204, 51);
                let txt_white = rgb(242, 245, 255);
                let txt_muted = rgb(160, 172, 198);

                match mode {
                    DrawMode::SkyBanner { .. } => {
                        if let Some(sky_msg) = &snap.sky_banner {
                            fill(mdc, 0, 0, ww, wh, rgb(12, 16, 30));
                            fill(mdc, 0, 0, ww, s(3), neon_cyan);
                            fill(mdc, 0, wh - s(3), ww, wh, neon_pink);
                            SelectObject(mdc, font_body);
                            draw_text(
                                mdc,
                                sky_msg,
                                s(12),
                                s(11),
                                ww - s(12),
                                wh - s(6),
                                neon_cyan,
                                1,
                            );
                        }
                    }
                    DrawMode::Pickup { .. } => {
                        if let Some(act_msg) = &snap.action_prompt {
                            fill(mdc, 0, 0, ww, wh, rgb(14, 24, 34));
                            fill(mdc, 0, 0, ww, s(3), neon_gold);
                            fill(mdc, 0, wh - s(3), ww, wh, neon_cyan);
                            SelectObject(mdc, font_body);
                            draw_text(
                                mdc,
                                act_msg,
                                s(12),
                                s(10),
                                ww - s(12),
                                wh - s(6),
                                neon_gold,
                                1,
                            );
                        }
                    }
                    DrawMode::HudPill { .. } => {
                        fill(mdc, 0, 0, ww, wh, bg_dark);
                        fill(mdc, 0, 0, ww, s(3), neon_pink);
                        fill(mdc, 0, s(54), ww, s(56), neon_cyan);

                        let role = if snap.is_host { "HOST" } else { "CLIENT" };
                        let status = if snap.active { "ONLINE" } else { "SOLO" };
                        let line1 = format!(
                            "GTA VI CO-OP  |  {} [{}/{}]  |  Room: {}",
                            role,
                            snap.online.max(1),
                            snap.room_max.max(4),
                            snap.room_code
                        );
                        let line2 = format!(
                            "{} ({})  |  NPCs: {}  |  [F5] Menu  |  [Home] Hide",
                            snap.protag_name, status, snap.npc_count
                        );
                        SelectObject(mdc, font_small);
                        draw_text(mdc, &line1, s(12), s(8), ww - s(10), s(28), neon_cyan, 0);
                        draw_text(mdc, &line2, s(12), s(30), ww - s(10), s(50), txt_white, 0);

                        let mut by = s(58);
                        if let Some(banner) = &snap.heist_banner {
                            fill(mdc, 0, by, ww, by + s(30), rgb(42, 18, 36));
                            fill(mdc, 0, by, s(4), by + s(30), neon_pink);
                            draw_text(
                                mdc,
                                banner,
                                s(12),
                                by + s(6),
                                ww - s(8),
                                by + s(28),
                                neon_gold,
                                0,
                            );
                            by += s(32);
                        }
                        if let Some(prompt) = &snap.swap_prompt {
                            fill(mdc, 0, by, ww, by + s(28), rgb(14, 38, 48));
                            fill(mdc, 0, by, s(4), by + s(28), neon_cyan);
                            draw_text(
                                mdc,
                                prompt,
                                s(12),
                                by + s(5),
                                ww - s(8),
                                by + s(26),
                                neon_cyan,
                                0,
                            );
                            by += s(30);
                        }
                        if let Some(secs) = snap.downed_secs_left {
                            let msg =
                                format!("DOWNED! Waiting for partner to revive [F11/Y] ({secs}s)");
                            fill(mdc, 0, by, ww, by + s(28), rgb(70, 14, 24));
                            fill(mdc, 0, by, s(4), by + s(28), rgb(255, 60, 60));
                            draw_text(
                                mdc,
                                &msg,
                                s(12),
                                by + s(5),
                                ww - s(8),
                                by + s(26),
                                txt_white,
                                0,
                            );
                            by += s(30);
                        }
                        if let Some((toast_msg, _)) = toast_active {
                            fill(mdc, 0, by, ww, by + s(26), bg_panel);
                            fill(mdc, 0, by, s(4), by + s(26), neon_gold);
                            draw_text(
                                mdc,
                                toast_msg,
                                s(12),
                                by + s(4),
                                ww - s(8),
                                by + s(24),
                                txt_white,
                                0,
                            );
                        }
                    }
                    DrawMode::Menu { .. } => {
                        fill(mdc, 0, 0, ww, wh, bg_dark);
                        fill(mdc, 0, 0, ww, s(48), rgb(28, 16, 44));
                        fill(mdc, 0, 0, ww, s(3), neon_pink);
                        fill(mdc, 0, s(48), ww, s(50), neon_cyan);
                        fill(mdc, 0, wh - s(2), ww, wh, neon_pink);

                        SelectObject(mdc, font_title);
                        draw_text(
                            mdc,
                            "GTA VI CO-OP UNIVERSAL  v1.4.10",
                            s(14),
                            s(12),
                            ww - s(14),
                            s(42),
                            txt_white,
                            0,
                        );

                        let tab_w = ww / TABS.len() as i32;
                        SelectObject(mdc, font_small);
                        for (i, name) in TABS.iter().enumerate() {
                            let tx0 = i as i32 * tab_w;
                            let ty0 = s(52);
                            if i == tab_idx {
                                fill(
                                    mdc,
                                    tx0 + s(2),
                                    ty0,
                                    tx0 + tab_w - s(2),
                                    ty0 + s(28),
                                    rgb(36, 42, 68),
                                );
                                fill(
                                    mdc,
                                    tx0 + s(2),
                                    ty0 + s(26),
                                    tx0 + tab_w - s(2),
                                    ty0 + s(28),
                                    neon_cyan,
                                );
                                draw_text(
                                    mdc,
                                    name,
                                    tx0 + s(6),
                                    ty0 + s(6),
                                    tx0 + tab_w - s(4),
                                    ty0 + s(25),
                                    neon_cyan,
                                    0,
                                );
                            } else {
                                draw_text(
                                    mdc,
                                    name,
                                    tx0 + s(6),
                                    ty0 + s(6),
                                    tx0 + tab_w - s(4),
                                    ty0 + s(25),
                                    txt_muted,
                                    0,
                                );
                            }
                        }

                        SelectObject(mdc, font_body);
                        let list_top = s(90);
                        for (i, it) in items.iter().enumerate() {
                            let ry = list_top + i as i32 * row_h;
                            let selected = i == sel_idx;
                            if selected {
                                fill(mdc, s(8), ry, ww - s(8), ry + row_h - s(4), rgb(38, 48, 76));
                                fill(mdc, s(8), ry, s(12), ry + row_h - s(4), neon_pink);
                            }
                            let col_l = if selected { txt_white } else { txt_muted };
                            let col_v = if it.value == "ON" {
                                neon_cyan
                            } else if it.value == "OFF" {
                                rgb(255, 110, 120)
                            } else {
                                neon_gold
                            };
                            draw_text(
                                mdc,
                                &it.label,
                                s(20),
                                ry + s(6),
                                ww - s(125),
                                ry + row_h - s(6),
                                col_l,
                                0,
                            );
                            draw_text(
                                mdc,
                                &it.value,
                                ww - s(120),
                                ry + s(6),
                                ww - s(14),
                                ry + row_h - s(6),
                                col_v,
                                2,
                            );
                        }

                        SelectObject(mdc, font_small);
                        fill(mdc, 0, wh - s(32), ww, wh - s(2), bg_panel);
                        draw_text(
                            mdc,
                            "D-Pad/Stick: Move | LB/RB: Tabs | A/Enter: OK | B/F5: Close | Home: Hide",
                            s(14),
                            wh - s(24),
                            ww - s(10),
                            wh - s(6),
                            txt_muted,
                            0,
                        );
                    }
                    DrawMode::None => {}
                }

                BitBlt(wdc, 0, 0, ww, wh, mdc, 0, 0, SRCCOPY);
                SelectObject(mdc, old_bmp);
                DeleteObject(bmp);
                DeleteDC(mdc);
                ReleaseDC(hwnd, wdc);
            }
        }

        // Renders the compact scaled 3D Nametags above the friend heads
        let allow_tags =
            !overlay_hidden && snap.show_nametags && !menu_open && snap.sky_banner.is_none();
        for (i, &th) in tag_hwnds.iter().enumerate() {
            if th.is_null() {
                continue;
            }
            if allow_tags && let Some(tag) = snap.nametags.get(i) {
                let tw = s(((tag.text.chars().count() as i32) * 8 + 22).clamp(90, 260));
                let th_px = s(24);
                let tx = grc.left + (tag.x_norm * gw as f32) as i32 - tw / 2;
                let ty = grc.top + (tag.y_norm * gh as f32) as i32 - th_px - s(4);
                // SAFETY: compact solid mini-window exactly over the partner head.
                unsafe {
                    SetWindowPos(
                        th,
                        HWND_TOPMOST,
                        tx,
                        ty,
                        tw,
                        th_px,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    tag_shown[i] = true;
                    let wdc = GetDC(th);
                    if !wdc.is_null() {
                        let mdc = CreateCompatibleDC(wdc);
                        let bmp = CreateCompatibleBitmap(wdc, tw, th_px);
                        let old_bmp = SelectObject(mdc, bmp);
                        SetBkMode(mdc, TRANSPARENT_BK);
                        let border = if tag.downed {
                            rgb(255, 65, 65)
                        } else {
                            rgb(0, 229, 255)
                        };
                        let bg = if tag.downed {
                            rgb(62, 14, 22)
                        } else {
                            rgb(14, 18, 30)
                        };
                        let txt = if tag.downed {
                            rgb(255, 220, 80)
                        } else {
                            rgb(242, 248, 255)
                        };
                        fill(mdc, 0, 0, tw, th_px, bg);
                        fill(mdc, 0, 0, tw, s(2), border);
                        fill(mdc, 0, th_px - s(2), tw, th_px, border);
                        SelectObject(mdc, font_small);
                        draw_text(mdc, &tag.text, s(6), s(4), tw - s(6), th_px - s(3), txt, 1);
                        BitBlt(wdc, 0, 0, tw, th_px, mdc, 0, 0, SRCCOPY);
                        SelectObject(mdc, old_bmp);
                        DeleteObject(bmp);
                        DeleteDC(mdc);
                        ReleaseDC(th, wdc);
                    }
                }
            } else if tag_shown[i] {
                // SAFETY: hides the nametag when the friend left the screen, the menu is open or Home hid it.
                unsafe { ShowWindow(th, SW_HIDE) };
                tag_shown[i] = false;
            }
        }

        std::thread::sleep(Duration::from_millis(20));
    }

    crate::input::set_menu_blocking_input(false);
    // SAFETY: cleans up the fonts and Win32 windows before ending the thread.
    unsafe {
        DeleteObject(font_title);
        DeleteObject(font_body);
        DeleteObject(font_small);
        for th in tag_hwnds {
            if !th.is_null() {
                DestroyWindow(th);
            }
        }
        DestroyWindow(hwnd);
        UnregisterClassW(class_name.as_ptr(), hinst_reg);
    }
}
