//! Native PC mouse camera look, scroll wheel, and button support mapped cleanly
//! into the stand-in Xbox controller's right stick and triggers.
//!
//! Raw mouse deltas (`WM_INPUT`, `RIM_TYPEMOUSE`) are pushed lock-free from the
//! window thread (`lifecycle::window_proc` / `host::window_proc`), with an
//! automatic `GetCursorPos`/`SetCursorPos` center-warp fallback if `WM_INPUT`
//! is ever suppressed. The 125 Hz input poll thread in `victory_hle::gameinput`
//! drains deltas through a frame-rate-independent deadzone-compensated filter
//! so turning feels crisp and responsive at 20-60+ FPS.
//!
//! Controls:
//!   - Click inside the game window to capture & hide the mouse cursor.
//!   - Move mouse to look around smoothly (360° infinite rotation).
//!   - Left Click = RT (fire / attack / gas), Right Click = LT (aim / focus),
//!     Middle Click = RS (look behind / zoom).
//!   - Press `F2` (or `F1` menu / `Alt+Tab`) to release or re-lock the cursor.
//!   - While the `F1` menu is open, the cursor is freed and clicks/scrolls
//!     directly control the settings menu.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicUsize, Ordering};

/// Whether mouse camera look is enabled (`VICTORY_MOUSE_LOOK`, ON by default; `=0` off).
static ENABLED: OnceLock<AtomicBool> = OnceLock::new();
/// Mouse sensitivity percentage (`VICTORY_MOUSE_SENS`, default `150` = 1.50x, range 25..=500).
static SENS_PCT: OnceLock<AtomicU32> = OnceLock::new();
/// Whether vertical mouse Y axis is inverted (`VICTORY_MOUSE_INVERT=1`).
static INVERT_Y: OnceLock<AtomicBool> = OnceLock::new();

/// Whether the mouse cursor is currently locked & hidden inside our game window.
static CAPTURED: AtomicBool = AtomicBool::new(false);
/// Whether the user explicitly toggled mouse capture off via `F2`.
static USER_RELEASED: AtomicBool = AtomicBool::new(false);
/// Handle (`HWND as usize`) of the currently captured window, for safe release.
static CAPTURED_HWND: AtomicUsize = AtomicUsize::new(0);
/// Cursor hide count applied on the window thread (balanced on release).
static HIDDEN_COUNT: AtomicI32 = AtomicI32::new(0);
/// Packed `(cx, cy)` screen-space center of the captured client rect for fallback warp.
static WINDOW_CENTER: AtomicI64 = AtomicI64::new(0);
/// Set true as soon as real `WM_INPUT` relative motion is observed.
static RAW_INPUT_SEEN: AtomicBool = AtomicBool::new(false);

/// Accumulated raw mouse deltas since the last input poll.
static RAW_DX: AtomicI32 = AtomicI32::new(0);
static RAW_DY: AtomicI32 = AtomicI32::new(0);
/// Accumulated mouse wheel delta (in `WHEEL_DELTA = 120` units) for the F1 menu.
static WHEEL_DELTA: AtomicI32 = AtomicI32::new(0);

/// Custom window message posted to sync cursor clip/visibility on the owner thread.
pub const WM_APP_SYNC_MOUSE: u32 = 0x8000 + 0x42;
/// Custom window message posted to toggle borderless fullscreen safely on the owner thread
/// (calling `SetWindowLongW`/`SetWindowPos` directly from the presenter thread can deadlock).
pub const WM_APP_SET_FULLSCREEN: u32 = 0x8000 + 0x43;

/// Posts a non-blocking borderless fullscreen toggle to the window's owner thread.
#[cfg(windows)]
pub fn post_fullscreen(hwnd: *mut std::ffi::c_void, fullscreen: bool) {
    if !hwnd.is_null() {
        // SAFETY: `PostMessageW` is asynchronous and thread-safe on valid window handles.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                hwnd,
                WM_APP_SET_FULLSCREEN,
                usize::from(fullscreen),
                0,
            );
        }
    }
}

fn enabled_cell() -> &'static AtomicBool {
    ENABLED.get_or_init(|| {
        let on = std::env::var_os("VICTORY_MOUSE_LOOK").is_none_or(|v| v != "0");
        AtomicBool::new(on)
    })
}

fn sens_cell() -> &'static AtomicU32 {
    SENS_PCT.get_or_init(|| {
        let v = std::env::var("VICTORY_MOUSE_SENS")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(|n| n.clamp(25, 500))
            .unwrap_or(150);
        AtomicU32::new(v)
    })
}

fn invert_cell() -> &'static AtomicBool {
    INVERT_Y.get_or_init(|| {
        let inv = std::env::var_os("VICTORY_MOUSE_INVERT").is_some_and(|v| v == "1");
        AtomicBool::new(inv)
    })
}

pub fn enabled() -> bool {
    enabled_cell().load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    enabled_cell().store(on, Ordering::Relaxed);
    if !on {
        RAW_DX.store(0, Ordering::Relaxed);
        RAW_DY.store(0, Ordering::Relaxed);
    }
}

pub fn sensitivity() -> f32 {
    sens_cell().load(Ordering::Relaxed) as f32 / 100.0
}

pub fn set_sensitivity_pct(pct: u32) {
    sens_cell().store(pct.clamp(25, 500), Ordering::Relaxed);
}

pub fn invert_y() -> bool {
    invert_cell().load(Ordering::Relaxed)
}

pub fn set_invert_y(inv: bool) {
    invert_cell().store(inv, Ordering::Relaxed);
}

pub fn captured() -> bool {
    CAPTURED.load(Ordering::Relaxed)
}

pub fn user_released() -> bool {
    USER_RELEASED.load(Ordering::Relaxed)
}

pub fn toggle_user_release() -> bool {
    let was = USER_RELEASED.fetch_xor(true, Ordering::Relaxed);
    !was
}

pub fn clear_user_release() {
    USER_RELEASED.store(false, Ordering::Relaxed);
}

/// Whether mouse look should actively drive the camera & mouse triggers right now.
pub fn active() -> bool {
    enabled() && captured() && !crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
}

/// Pushes a mouse-wheel delta (`WM_MOUSEWHEEL`) for scrolling the F1 settings menu.
pub fn push_wheel_delta(delta: i32) {
    if delta != 0 && crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed) {
        WHEEL_DELTA.fetch_add(delta, Ordering::Relaxed);
    }
}

/// Drains accumulated mouse-wheel delta (in standard 120-unit notches).
pub fn take_wheel_delta() -> i32 {
    WHEEL_DELTA.swap(0, Ordering::Relaxed)
}

/// Pushes raw relative mouse delta from `WM_INPUT` (`RIM_TYPEMOUSE`).
pub fn push_raw_delta(dx: i32, dy: i32) {
    if !active() || (dx == 0 && dy == 0) {
        return;
    }
    if !RAW_INPUT_SEEN.swap(true, Ordering::Relaxed) {
        tracing::info!(dx, dy, "mouse look: raw input active");
    }
    RAW_DX.fetch_add(dx, Ordering::Relaxed);
    RAW_DY.fetch_add(dy, Ordering::Relaxed);
}

fn pack_center(x: i32, y: i32) -> i64 {
    ((x as i64) << 32) | (y as u32 as i64)
}

fn unpack_center(v: i64) -> (i32, i32) {
    ((v >> 32) as i32, v as i32)
}

/// Atomically drains accumulated raw mouse delta since the previous poll.
/// Automatically falls back to center-warped cursor deltas if `WM_INPUT` has
/// not delivered motion while captured.
pub fn take_raw_delta() -> (i32, i32) {
    let dx = RAW_DX.swap(0, Ordering::Relaxed);
    let dy = RAW_DY.swap(0, Ordering::Relaxed);
    if dx != 0 || dy != 0 || RAW_INPUT_SEEN.load(Ordering::Relaxed) || !active() {
        return (dx, dy);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};
        let packed = WINDOW_CENTER.load(Ordering::Relaxed);
        if packed != 0 {
            let (cx, cy) = unpack_center(packed);
            let mut pt = POINT::default();
            // SAFETY: plain cursor position query & center warp while captured.
            unsafe {
                if GetCursorPos(&mut pt) != 0 {
                    let fdx = pt.x - cx;
                    let fdy = pt.y - cy;
                    if fdx != 0 || fdy != 0 {
                        let _ = SetCursorPos(cx, cy);
                        return (fdx, fdy);
                    }
                }
            }
        }
    }
    (0, 0)
}

/// Whether time-constant velocity-smoothed mouse look is enabled
/// (`VICTORY_MOUSE_SMOOTH=1`, off by default). Filters raw mouse velocity with
/// a 20 ms exponential time constant before clamping so bursts never lose
/// motion and turning stays smooth across variable 10-60 FPS frame times.
fn smooth_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MOUSE_SMOOTH").is_some_and(|v| v == "1"))
}

/// Whether frame-locked mouse look is enabled (`VICTORY_MOUSE_FRAME_LOCK=1`,
/// off by default). Accumulates raw mouse deltas until the title actually polls
/// the pad once, then clears them so swipes are never lost between 15-30 FPS
/// frames and never bleed sluggishly into the following frame.
fn frame_lock_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MOUSE_FRAME_LOCK").is_some_and(|v| v == "1"))
}

static MOUSE_EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
static PAD_FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PAD_LAST_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PAD_DT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(33_333);

fn mouse_now_us() -> u64 {
    MOUSE_EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// Called from `gameinput::current_reading` whenever the title polls a gamepad
/// reading, advancing the frame-locked mouse counter once per title frame.
pub fn note_pad_frame() {
    const SAME_FRAME_US: u64 = 4_000;
    const MIN_DT_US: u64 = 10_000;
    const MAX_DT_US: u64 = 80_000;
    let now_us = mouse_now_us();
    let prev = PAD_LAST_US.load(Ordering::Relaxed);
    if prev == 0 {
        PAD_LAST_US.store(now_us, Ordering::Relaxed);
        PAD_FRAME.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let gap = now_us.saturating_sub(prev);
    if gap < SAME_FRAME_US {
        return;
    }
    PAD_LAST_US.store(now_us, Ordering::Relaxed);
    PAD_DT_US.store(gap.clamp(MIN_DT_US, MAX_DT_US), Ordering::Relaxed);
    PAD_FRAME.fetch_add(1, Ordering::Relaxed);
}

/// Smooths raw mouse deltas into console right-stick axes `[-1.0, 1.0]` with
/// frame-rate-resilient hold (or time-constant velocity smoothing when
/// `VICTORY_MOUSE_SMOOTH=1`, or frame-locked accumulation when
/// `VICTORY_MOUSE_FRAME_LOCK=1`) and radial deadzone compensation.
#[derive(Default)]
pub struct StickFilter {
    vx: f32,
    vy: f32,
    idle_ticks: u8,
    last_frame: u64,
    last_motion_us: u64,
    acc_dx: i32,
    acc_dy: i32,
    vel_x: f32,
    vel_y: f32,
    smooth_last_step_us: Option<u64>,
    smooth_last_motion_us: Option<u64>,
}

impl StickFilter {
    pub fn reset(&mut self) {
        self.vx = 0.0;
        self.vy = 0.0;
        self.idle_ticks = 0;
        self.acc_dx = 0;
        self.acc_dy = 0;
        self.last_motion_us = 0;
        self.last_frame = PAD_FRAME.load(Ordering::Relaxed);
        self.vel_x = 0.0;
        self.vel_y = 0.0;
        self.smooth_last_step_us = None;
        self.smooth_last_motion_us = None;
    }

    /// Steps the filter for one 8 ms input poll tick and returns `(right_x, right_y)`.
    pub fn step(&mut self, dx: i32, dy: i32, sens: f32, invert_y: bool) -> (f32, f32) {
        if smooth_enabled() {
            return self.step_smooth(mouse_now_us(), dx, dy, sens, invert_y);
        }
        if frame_lock_enabled() {
            return self.step_frame_locked(
                mouse_now_us(),
                PAD_FRAME.load(Ordering::Relaxed),
                PAD_DT_US.load(Ordering::Relaxed),
                dx,
                dy,
                sens,
                invert_y,
            );
        }
        const INPUT_GAIN: f32 = 0.095;
        if dx != 0 || dy != 0 {
            self.idle_ticks = 0;
            // Blend new motion swiftly without over-damping quick swipes.
            self.vx = self.vx * 0.45 + (dx as f32) * INPUT_GAIN * sens;
            self.vy = self.vy * 0.45 + (dy as f32) * INPUT_GAIN * sens;
        } else {
            self.idle_ticks = self.idle_ticks.saturating_add(1);
            if self.idle_ticks >= 6 {
                // ~48 ms of complete stillness -> snap cleanly to 0 (no camera drift!).
                self.vx = 0.0;
                self.vy = 0.0;
            } else {
                // Hold momentum gently across a 20-30 FPS game frame (~40 ms) so
                // every frame reliably captures the user's swipe.
                self.vx *= 0.85;
                self.vy *= 0.85;
            }
        }

        // Xbox Right Stick: +X right, +Y up (Windows mouse +Y is down, so negate unless inverted).
        let sx = self.vx;
        let sy = if invert_y { self.vy } else { -self.vy };
        let mag = sx.hypot(sy);
        if mag <= 0.008 {
            return (0.0, 0.0);
        }

        // Console inner deadzone jump (~0.22) + smooth progressive curve up to 1.0.
        const DEADZONE: f32 = 0.22;
        let norm = (mag / (1.0 + 0.28 * mag)).min(1.0);
        let out_mag = (DEADZONE + (1.0 - DEADZONE) * norm).min(1.0);
        let scale = out_mag / mag;
        ((sx * scale).clamp(-1.0, 1.0), (sy * scale).clamp(-1.0, 1.0))
    }

    /// Frame-locked camera look (ported from hotscarlett's `FrameLook`): holds
    /// accumulated raw mouse counts until the title reads a new pad frame, then
    /// zeroes immediately so low-FPS frames never drop swipes or bleed motion.
    fn step_frame_locked(
        &mut self,
        now_us: u64,
        frame: u64,
        dt_us: u64,
        dx: i32,
        dy: i32,
        sens: f32,
        invert_y: bool,
    ) -> (f32, f32) {
        const CAM_FULL_SPEED: f32 = 1400.0;
        const CAM_DEAD_ZONE: f32 = 0.13;
        const CAM_CURVE_EXP: f32 = 0.62;
        const MIN_DT_US: u64 = 10_000;
        const MAX_DT_US: u64 = 80_000;
        const IDLE_RESET_US: u64 = 150_000;

        if frame != self.last_frame {
            self.last_frame = frame;
            self.acc_dx = 0;
            self.acc_dy = 0;
        } else if (self.acc_dx != 0 || self.acc_dy != 0)
            && now_us.saturating_sub(self.last_motion_us) > IDLE_RESET_US
        {
            self.acc_dx = 0;
            self.acc_dy = 0;
        }
        if dx != 0 || dy != 0 {
            self.acc_dx = self.acc_dx.saturating_add(dx);
            self.acc_dy = self.acc_dy.saturating_add(dy);
            self.last_motion_us = now_us;
        }
        let x = self.acc_dx as f32;
        let y = if invert_y { self.acc_dy as f32 } else { -(self.acc_dy as f32) };
        let length = x.hypot(y);
        if length == 0.0 {
            return (0.0, 0.0);
        }
        let dt_s = (dt_us.clamp(MIN_DT_US, MAX_DT_US) as f32) * 1e-6;
        let speed = (length / (dt_s * CAM_FULL_SPEED)) * sens;
        let curved = speed.min(1.0).powf(CAM_CURVE_EXP);
        let push = (CAM_DEAD_ZONE + (1.0 - CAM_DEAD_ZONE) * curved).min(1.0);
        ((x / length * push).clamp(-1.0, 1.0), (y / length * push).clamp(-1.0, 1.0))
    }

    /// Time-constant exponential velocity filter (`VICTORY_MOUSE_SMOOTH=1`,
    /// tuned for 10-60 FPS console-pad emulation). Holds velocity across brief
    /// 16 ms gaps between USB mouse packets (no heavy drag on alternating empty
    /// 8 ms polls), stays above GTA VI's ~0.23 right-stick deadzone for a full
    /// 70 ms (~14 FPS) frame so every swipe registers, and snaps cleanly to
    /// zero at 90 ms of stillness.
    fn step_smooth(
        &mut self,
        now_us: u64,
        dx: i32,
        dy: i32,
        sens: f32,
        invert_y: bool,
    ) -> (f32, f32) {
        const TAU_ACTIVE_S: f32 = 0.016;
        const TAU_DECAY_S: f32 = 0.028;
        const DEFAULT_DT_S: f32 = 0.008;
        const MIN_DT_S: f32 = 0.002;
        const MAX_DT_S: f32 = 0.050;
        // 16 ms hold grace bridges empty 8 ms polls between 125 Hz mouse reports
        // without dragging velocity down; 90 ms idle cutoff ensures 12-15 FPS
        // frames (~65-85 ms) never miss a swipe before snapping cleanly to zero.
        const HOLD_GRACE_US: u64 = 16_000;
        const IDLE_STOP_US: u64 = 90_000;
        const VEL_GAIN: f32 = 0.0028;
        const MAX_VEL: f32 = 1.25;
        const DEADZONE: f32 = 0.25;
        const CURVE_EXP: f32 = 0.80;

        let dt_s = match self.smooth_last_step_us {
            Some(prev) => ((now_us.saturating_sub(prev) as f32) * 1e-6).clamp(MIN_DT_S, MAX_DT_S),
            None => DEFAULT_DT_S,
        };
        self.smooth_last_step_us = Some(now_us);

        let moved = dx != 0 || dy != 0;
        if moved {
            self.smooth_last_motion_us = Some(now_us);
        }
        let since_motion = match self.smooth_last_motion_us {
            Some(t) => now_us.saturating_sub(t),
            None => IDLE_STOP_US,
        };
        if since_motion >= IDLE_STOP_US {
            self.vel_x = 0.0;
            self.vel_y = 0.0;
            return (0.0, 0.0);
        }

        if moved {
            let weight = 1.0 - (-dt_s / TAU_ACTIVE_S).exp();
            let target_x = (dx as f32) * sens * VEL_GAIN / dt_s;
            let dy_signed = if invert_y { dy as f32 } else { -(dy as f32) };
            let target_y = dy_signed * sens * VEL_GAIN / dt_s;
            self.vel_x += weight * (target_x - self.vel_x);
            self.vel_y += weight * (target_y - self.vel_y);
        } else if since_motion > HOLD_GRACE_US {
            // Smoothly decay only after real stillness (>16 ms), not between USB packets.
            let decay = (-dt_s / TAU_DECAY_S).exp();
            self.vel_x *= decay;
            self.vel_y *= decay;
        }

        let mut length = self.vel_x.hypot(self.vel_y);
        if length > MAX_VEL {
            let cap = MAX_VEL / length;
            self.vel_x *= cap;
            self.vel_y *= cap;
            length = MAX_VEL;
        }
        if length <= 0.002 {
            return (0.0, 0.0);
        }
        let curved = length.min(1.0).powf(CURVE_EXP);
        let gain = (DEADZONE + (1.0 - DEADZONE) * curved) / length;
        ((self.vel_x * gain).clamp(-1.0, 1.0), (self.vel_y * gain).clamp(-1.0, 1.0))
    }
}

/// Registers raw mouse input (`RIM_TYPEMOUSE`) on `hwnd` (call on the window's owner thread).
#[cfg(windows)]
pub fn register_raw_input(hwnd: *mut std::ffi::c_void) {
    use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RegisterRawInputDevices};
    if hwnd.is_null() {
        return;
    }
    let rid = RAWINPUTDEVICE {
        usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
        usUsage: 0x02,     // HID_USAGE_GENERIC_MOUSE
        dwFlags: 0,        // Only while window has focus
        hwndTarget: hwnd,
    };
    // SAFETY: valid struct pointer and size.
    let ok = unsafe { RegisterRawInputDevices(&rid, 1, size_of::<RAWINPUTDEVICE>() as u32) };
    if ok == 0 {
        tracing::warn!("RegisterRawInputDevices for mouse look failed; using center-warp cursor delta");
    }
}

/// Handles a `WM_INPUT` message on the window thread and accumulates relative mouse deltas.
#[cfg(windows)]
pub fn handle_wm_input(lparam: isize) {
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTHEADER, RID_INPUT, RIM_TYPEMOUSE,
    };
    if !active() {
        return;
    }
    let mut size: u32 = 0;
    let hraw = lparam as HRAWINPUT;
    // SAFETY: queries required buffer size.
    let query = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            std::ptr::null_mut(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if query != 0 || size == 0 || size as usize > size_of::<RAWINPUT>() + 64 {
        return;
    }
    let mut buf = [0u64; 16];
    if (size as usize) > size_of_val(&buf) {
        return;
    }
    // SAFETY: aligned buffer large enough for `size` bytes.
    let read = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            buf.as_mut_ptr().cast(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if read == u32::MAX || (read as usize) < size_of::<RAWINPUTHEADER>() {
        return;
    }
    // SAFETY: `GetRawInputData` populated a valid `RAWINPUT` header + mouse union.
    let raw = unsafe { &*(buf.as_ptr().cast::<RAWINPUT>()) };
    if raw.header.dwType == RIM_TYPEMOUSE {
        // SAFETY: `dwType == RIM_TYPEMOUSE` selects the `mouse` union arm.
        let mouse = unsafe { &raw.data.mouse };
        if (mouse.usFlags & MOUSE_MOVE_ABSOLUTE as u16) == 0 {
            push_raw_delta(mouse.lLastX, mouse.lLastY);
        }
    }
}

/// Applies or releases cursor clipping & visibility on the window's owner thread.
#[cfg(windows)]
pub fn sync_window_capture(hwnd: *mut std::ffi::c_void, want_capture: bool) {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ClipCursor, GetClientRect, GetForegroundWindow, IsIconic, SetCursorPos, ShowCursor,
    };

    if hwnd.is_null() {
        return;
    }
    // SAFETY: called on the window's own thread with a valid HWND.
    unsafe {
        let focused = GetForegroundWindow() == hwnd && IsIconic(hwnd) == 0;
        let should_lock = want_capture
            && enabled()
            && focused
            && !user_released()
            && !crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed);

        if !should_lock {
            if CAPTURED.swap(false, Ordering::AcqRel) || CAPTURED_HWND.load(Ordering::Relaxed) == hwnd as usize {
                ClipCursor(std::ptr::null());
                let hidden = HIDDEN_COUNT.swap(0, Ordering::Relaxed);
                for _ in 0..hidden {
                    ShowCursor(1);
                }
                CAPTURED_HWND.store(0, Ordering::Relaxed);
                WINDOW_CENTER.store(0, Ordering::Relaxed);
                RAW_DX.store(0, Ordering::Relaxed);
                RAW_DY.store(0, Ordering::Relaxed);
            }
            return;
        }

        let (mut rc, mut origin) = (RECT::default(), POINT::default());
        if GetClientRect(hwnd, &mut rc) == 0
            || ClientToScreen(hwnd, &mut origin) == 0
            || rc.right <= 0
            || rc.bottom <= 0
        {
            return;
        }
        let cx = origin.x + rc.right / 2;
        let cy = origin.y + rc.bottom / 2;
        WINDOW_CENTER.store(pack_center(cx, cy), Ordering::Relaxed);
        rc.left += origin.x;
        rc.right += origin.x;
        rc.top += origin.y;
        rc.bottom += origin.y;
        if ClipCursor(&rc) == 0 {
            return;
        }
        if !CAPTURED.swap(true, Ordering::AcqRel) {
            let mut count = 1;
            let mut cur = ShowCursor(0);
            while cur >= 0 && count < 16 {
                cur = ShowCursor(0);
                count += 1;
            }
            HIDDEN_COUNT.store(count, Ordering::Relaxed);
            let _ = SetCursorPos(cx, cy);
            RAW_DX.store(0, Ordering::Relaxed);
            RAW_DY.store(0, Ordering::Relaxed);
        }
        CAPTURED_HWND.store(hwnd as usize, Ordering::Relaxed);
    }
}

/// Posts a non-blocking capture-sync message to `hwnd` when F1/F2/settings change.
#[cfg(windows)]
pub fn post_sync(hwnd: *mut std::ffi::c_void, want: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
    if hwnd.is_null() {
        return;
    }
    // SAFETY: asynchronous message post to our window.
    unsafe {
        let _ = PostMessageW(hwnd, WM_APP_SYNC_MOUSE, usize::from(want), 0);
    }
}

/// Checks for an edge press of `F2` while our process owns the foreground window.
#[cfg(windows)]
pub fn poll_f2_toggle(hwnd: *mut std::ffi::c_void) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F2};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    static WAS_DOWN: AtomicBool = AtomicBool::new(false);
    // SAFETY: plain key query.
    let down = unsafe { GetAsyncKeyState(i32::from(VK_F2)) } < 0;
    if WAS_DOWN.swap(down, Ordering::Relaxed) || !down {
        return;
    }
    let mut pid = 0u32;
    // SAFETY: plain query.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
    if pid != std::process::id() {
        return;
    }
    let released = toggle_user_release();
    post_sync(hwnd, !released);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stick_filter_holds_across_25fps_frame_scales_with_sens_and_snaps_to_zero() {
        let mut lo = StickFilter::default();
        let mut hi = StickFilter::default();
        let (rx_lo, _) = lo.step(6, 0, 0.5, false);
        let (rx_hi, _) = hi.step(6, 0, 3.0, false);
        assert!(rx_lo > 0.22, "small swipe clears console deadzone: {rx_lo}");
        assert!(rx_hi > rx_lo, "higher sensitivity yields stronger turn: lo={rx_lo} hi={rx_hi}");

        // Swipe stays responsive across 4 idle ticks (32 ms) so 20-30 FPS frames read it cleanly.
        let mut held = (0.0, 0.0);
        for _ in 0..4 {
            held = hi.step(0, 0, 3.0, false);
        }
        assert!(held.0 > 0.22, "swipe should survive 32 ms across slow frame: {:?}", held);

        // After ~48 ms of stillness it snaps cleanly to (0, 0) with zero drift.
        for _ in 0..3 {
            hi.step(0, 0, 3.0, false);
        }
        assert_eq!(hi.step(0, 0, 3.0, false), (0.0, 0.0));

        // Inverted Y flips vertical axis.
        let mut fi = StickFilter::default();
        let (_, ryi) = fi.step(0, -10, 1.5, true);
        assert!(ryi < -0.22, "invert_y should flip vertical stick: {ryi}");
    }

    #[test]
    fn smooth_filter_tracks_velocity_survives_slow_frame_and_stops_cleanly() {
        let mut f = StickFilter::default();
        // Idle at start stays zero.
        assert_eq!(f.step_smooth(0, 0, 0, 1.25, false), (0.0, 0.0));

        // Even a tiny 1-2 px nudge clears GTA VI's ~0.23 right-stick deadzone immediately.
        let (rx1, ry1) = f.step_smooth(8_000, 2, 0, 1.25, false);
        assert!(rx1 > 0.25 && rx1 < 0.9, "gentle pan should clear deadzone smoothly: {rx1}");
        assert_eq!(ry1, 0.0);

        // An empty 8 ms poll between USB mouse packets does NOT drag velocity down.
        let (rx_gap, _) = f.step_smooth(16_000, 0, 0, 1.25, false);
        assert!((rx_gap - rx1).abs() < 1e-5, "8 ms USB gap should hold steady velocity: rx1={rx1} rx_gap={rx_gap}");

        // Sustained steady pan smoothly increases and stays within [-1, 1].
        let (rx2, _) = f.step_smooth(24_000, 5, 0, 1.25, false);
        assert!(rx2 > rx1 && rx2 <= 1.0, "sustained pan should build smoothly: rx1={rx1} rx2={rx2}");

        // Survives a full 72 ms (~14 FPS) frame without dropping below GTA VI's deadzone.
        let mut held = (0.0, 0.0);
        for tick in 1..=9 {
            held = f.step_smooth(24_000 + tick * 8_000, 0, 0, 1.25, false);
        }
        assert!(held.0 > 0.25, "motion must survive a 72 ms slow frame: {:?}", held);

        // At 90 ms of stillness it snaps cleanly to (0, 0) with zero drift.
        assert_eq!(f.step_smooth(114_000, 0, 0, 1.25, false), (0.0, 0.0));

        // Vertical axis: default mouse-down (+dy) pitches stick down (-ry); invert_y flips it.
        let mut fv = StickFilter::default();
        let (_, ry_norm) = fv.step_smooth(8_000, 0, 4, 1.25, false);
        assert!(ry_norm < -0.25, "mouse down should pitch down: {ry_norm}");
        let mut fi = StickFilter::default();
        let (_, ry_inv) = fi.step_smooth(8_000, 0, 4, 1.25, true);
        assert!(ry_inv > 0.25, "invert_y should flip vertical pitch: {ry_inv}");
    }
}
