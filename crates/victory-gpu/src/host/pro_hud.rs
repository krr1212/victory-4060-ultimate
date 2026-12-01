//! The `F3` hardware card: a translucent glass stats panel in the top-left
//! corner.
//!
//! Shows, top to bottom: the frame rate and its frametime, the GPU's
//! temperature, shared memory, clock and VRAM, the CPU's clock and RAM, and the
//! frame rate again as a large footer. Toggled by `F3` or `VICTORY_HUD`
//! (`pro` / `tech` / `fps` / `off`); the `F1` menu writes the same setting.
//!
//! The CPU paints its own small RGBA image directly into an upload heap twice
//! a second. It crosses to one texture on the card once, then an alpha-blended
//! quad reads that texture while the back buffer stays on the card. No title
//! bytes are copied or read back for the overlay.
//!
//! Every value is read from a source the tree already had. CPU %, RAM and the
//! CPU name and base clock come from `GetSystemTimes` / `GlobalMemoryStatusEx`
//! and the registry; GPU %, temperature, clock and name come from `nvml.dll`
//! when it is installed; VRAM and shared usage come from `Host::video_memory()`.
//! They are sampled on the `victory-pro-hud` thread every 500 ms, never on a
//! title or render thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

use super::font::{glyph, pixel_bytes};
use super::{Host, HostList, transition};

/// Overlay mode selected by `VICTORY_HUD`, `F3`, or the `F1` menu.
pub(super) const HUD_PRO: u8 = 0;
pub(super) const HUD_TECH: u8 = 1;
pub(super) const HUD_FPS: u8 = 2;
pub(super) const HUD_OFF: u8 = 3;

static HUD_MODE: OnceLock<AtomicU8> = OnceLock::new();

pub(super) fn hud_mode() -> u8 {
    HUD_MODE
        .get_or_init(|| {
            let m = match std::env::var("VICTORY_HUD").unwrap_or_default().to_ascii_lowercase().as_str() {
                "tech" | "panel" => HUD_TECH,
                "fps" | "simple" => HUD_FPS,
                "off" | "0" | "none" => HUD_OFF,
                "pro" | "rtx" | "1" => HUD_PRO,
                _ => {
                    // Honor legacy VICTORY_PANEL=1 if VICTORY_HUD wasn't explicitly set.
                    if crate::switch::on("VICTORY_PANEL") {
                        HUD_TECH
                    } else {
                        HUD_PRO
                    }
                }
            };
            AtomicU8::new(m)
        })
        .load(Ordering::Relaxed)
}

pub(super) fn set_hud_mode(mode: u8) {
    let m = mode.min(HUD_OFF);
    let _ = hud_mode();
    if let Some(cell) = HUD_MODE.get() {
        cell.store(m, Ordering::Relaxed);
    }
    super::panel::shown().store(m == HUD_TECH, Ordering::Relaxed);
}

pub(super) fn set_hud_mode_str(s: &str) {
    let m = match s.to_ascii_lowercase().as_str() {
        "tech" | "panel" => HUD_TECH,
        "fps" | "simple" => HUD_FPS,
        "off" | "0" | "none" => HUD_OFF,
        _ => HUD_PRO,
    };
    set_hud_mode(m);
}

pub(super) fn cycle_hud_mode() {
    let next = match hud_mode() {
        HUD_PRO => HUD_TECH,
        HUD_TECH => HUD_FPS,
        HUD_FPS => HUD_OFF,
        _ => HUD_PRO,
    };
    set_hud_mode(next);
}

// ---------------------------------------------------------------------------
// Live hardware telemetry poller (runs on a 500 ms background thread — 0 ms main-thread cost)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Telemetry {
    gpu_brand: String,
    gpu_model: String,
    gpu_util: Option<u32>,
    gpu_temp: Option<u32>,
    gpu_clock_mhz: Option<u32>,
    cpu_brand: String,
    cpu_model: String,
    cpu_clock_mhz: u32,
    cpu_util: u32,
    ram_used_mb: u64,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self {
            gpu_brand: "GEFORCE RTX".to_owned(),
            gpu_model: "GPU".to_owned(),
            gpu_util: None,
            gpu_temp: None,
            gpu_clock_mhz: None,
            cpu_brand: "CPU".to_owned(),
            cpu_model: "HOST".to_owned(),
            cpu_clock_mhz: 0,
            cpu_util: 0,
            ram_used_mb: 0,
        }
    }
}

static TELEMETRY: OnceLock<Mutex<Telemetry>> = OnceLock::new();

fn telemetry() -> &'static Mutex<Telemetry> {
    TELEMETRY.get_or_init(|| {
        let (cpu_brand, cpu_model) = read_cpu_names();
        let initial = Telemetry {
            cpu_brand,
            cpu_model,
            cpu_clock_mhz: read_cpu_base_mhz(),
            ..Telemetry::default()
        };
        let lock = Mutex::new(initial);
        let _ = std::thread::Builder::new()
            .name("victory-pro-hud".into())
            .spawn(telemetry_thread);
        lock
    })
}

/// "GeForce RTX 4060" -> ("GEFORCE RTX", "4060"); the short model the card
/// header shows.
fn split_gpu_name(full: &str) -> (String, String) {
    let cleaned = full
        .trim()
        .trim_start_matches("NVIDIA ")
        .trim_start_matches("AMD ")
        .trim();
    let upper = cleaned.to_ascii_uppercase();
    for prefix in ["GEFORCE RTX ", "GEFORCE GTX ", "RADEON RX ", "ARC "] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let model = rest
                .replace(" SUPER", "S")
                .replace(" LAPTOP GPU", "")
                .replace(' ', "");
            return (prefix.trim().to_owned(), model.chars().take(10).collect());
        }
    }
    let parts: Vec<&str> = upper.split_whitespace().collect();
    if parts.len() >= 2 {
        (parts[0].to_owned(), parts[1..].join("").chars().take(10).collect())
    } else {
        ("GPU".to_owned(), upper.chars().take(10).collect())
    }
}

/// "AMD Ryzen 7 9800X3D 8-Core Processor" -> ("RYZEN 7", "9800X3D").
fn split_cpu_name(full: &str) -> (String, String) {
    let upper = full.to_ascii_uppercase();
    if let Some(idx) = upper.find("RYZEN ") {
        let rest = &upper[idx..];
        let words: Vec<&str> = rest.split_whitespace().collect();
        if words.len() >= 3 {
            return (format!("{} {}", words[0], words[1]), words[2].chars().take(10).collect());
        }
    }
    for token in upper.split_whitespace() {
        if let Some((prefix, model)) = token.split_once('-')
            && matches!(prefix, "I3" | "I5" | "I7" | "I9")
        {
            return (format!("CORE {prefix}"), model.chars().take(10).collect());
        }
    }
    ("CPU".to_owned(), upper.split_whitespace().take(2).collect::<Vec<_>>().join(" ").chars().take(10).collect())
}

fn read_cpu_names() -> (String, String) {
    let subkey: Vec<u16> = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0\0".encode_utf16().collect();
    let value: Vec<u16> = "ProcessorNameString\0".encode_utf16().collect();
    let mut buf = [0u16; 128];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: stack buffer + NUL-terminated UTF-16 registry names.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if rc == 0 {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..end]);
        return split_cpu_name(&name);
    }
    ("CPU".to_owned(), "HOST".to_owned())
}

fn read_cpu_base_mhz() -> u32 {
    let subkey: Vec<u16> = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0\0".encode_utf16().collect();
    let value: Vec<u16> = "~MHz\0".encode_utf16().collect();
    let mut mhz = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: plain DWORD query.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut mhz as *mut u32).cast(),
            &mut bytes,
        )
    };
    if rc == 0 { mhz } else { 0 }
}

fn read_ram_used_mb() -> u64 {
    let mut st = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: sized MEMORYSTATUSEX struct.
    if unsafe { GlobalMemoryStatusEx(&mut st) } != 0 && st.ullTotalPhys >= st.ullAvailPhys {
        (st.ullTotalPhys - st.ullAvailPhys) >> 20
    } else {
        0
    }
}

fn filetime_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

struct Nvml {
    device: *mut c_void,
    get_util: Option<unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32>,
    get_temp: Option<unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32>,
    get_clock: Option<unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32>,
    name: Option<(String, String)>,
}

impl Nvml {
    fn load() -> Option<Self> {
        let wide: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
        // SAFETY: loads standard NVIDIA Management Library if present on the system.
        let lib = unsafe { LoadLibraryW(wide.as_ptr()) };
        if lib.is_null() {
            return None;
        }
        unsafe fn sym<T>(lib: *mut c_void, name: &[u8]) -> Option<T> {
            // SAFETY: caller passes a NUL-terminated ASCII symbol name matching `T`.
            let p = unsafe { GetProcAddress(lib, name.as_ptr()) }?;
            Some(unsafe { std::mem::transmute_copy(&p) })
        }
        // SAFETY: standard NVML C ABI signatures.
        unsafe {
            let init: unsafe extern "C" fn() -> i32 = sym(lib, b"nvmlInit_v2\0").or_else(|| sym(lib, b"nvmlInit\0"))?;
            if init() != 0 {
                return None;
            }
            let get_handle: unsafe extern "C" fn(u32, *mut *mut c_void) -> i32 =
                sym(lib, b"nvmlDeviceGetHandleByIndex_v2\0")
                    .or_else(|| sym(lib, b"nvmlDeviceGetHandleByIndex\0"))?;
            let mut dev: *mut c_void = std::ptr::null_mut();
            if get_handle(0, &mut dev) != 0 || dev.is_null() {
                return None;
            }
            let name = sym::<unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> i32>(lib, b"nvmlDeviceGetName\0").and_then(|f| {
                let mut buf = [0u8; 96];
                if f(dev, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    Some(split_gpu_name(&String::from_utf8_lossy(&buf[..len])))
                } else {
                    None
                }
            });
            Some(Nvml {
                device: dev,
                get_util: sym(lib, b"nvmlDeviceGetUtilizationRates\0"),
                get_temp: sym(lib, b"nvmlDeviceGetTemperature\0"),
                get_clock: sym(lib, b"nvmlDeviceGetClockInfo\0"),
                name,
            })
        }
    }

    fn poll(&self, out: &mut Telemetry) {
        // SAFETY: valid NVML device handle and output pointers.
        unsafe {
            if let Some(f) = self.get_util {
                let mut u = NvmlUtilization { gpu: 0, memory: 0 };
                if f(self.device, &mut u) == 0 {
                    out.gpu_util = Some(u.gpu.min(100));
                }
            }
            if let Some(f) = self.get_temp {
                let mut t = 0u32;
                // NVML temperature is in Celsius.
                if f(self.device, 0, &mut t) == 0 {
                    out.gpu_temp = Some(t);
                }
            }
            if let Some(f) = self.get_clock {
                let mut mhz = 0u32;
                // NVML_CLOCK_GRAPHICS = 0.
                if f(self.device, 0, &mut mhz) == 0 {
                    out.gpu_clock_mhz = Some(mhz);
                }
            }
        }
    }
}

fn telemetry_thread() {
    let nvml = Nvml::load();
    if let Some(ref n) = nvml
        && let Some((brand, model)) = &n.name
    {
        let mut t = telemetry().lock().unwrap_or_else(|e| e.into_inner());
        t.gpu_brand = brand.clone();
        t.gpu_model = model.clone();
    }
    let mut prev_idle = 0u64;
    let mut prev_kernel = 0u64;
    let mut prev_user = 0u64;
    loop {
        let mut idle = Default::default();
        let mut kernel = Default::default();
        let mut user = Default::default();
        let mut cpu_pct = 0u32;
        // SAFETY: plain output FILETIME structs.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0 {
            let (i, k, u) = (filetime_u64(idle), filetime_u64(kernel), filetime_u64(user));
            if prev_kernel != 0 {
                let di = i.saturating_sub(prev_idle);
                let dt = k.saturating_sub(prev_kernel) + u.saturating_sub(prev_user);
                if dt > 0 {
                    cpu_pct = (((dt.saturating_sub(di)) * 100) / dt).min(100) as u32;
                }
            }
            (prev_idle, prev_kernel, prev_user) = (i, k, u);
        }

        let ram_mb = read_ram_used_mb();
        {
            let mut t = telemetry().lock().unwrap_or_else(|e| e.into_inner());
            t.cpu_util = cpu_pct;
            t.ram_used_mb = ram_mb;
            if let Some(ref n) = nvml {
                n.poll(&mut t);
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

// ---------------------------------------------------------------------------
// Software RGB canvas and the vertical card layout
// ---------------------------------------------------------------------------

const CARD_W: u32 = 320;
const CARD_H: u32 = 260;
const MARGIN: u32 = 12;
const UPLOADS: usize = 4;

const GLASS: (u8, u8, u8) = (8, 11, 14);
const GLASS_ALPHA: u8 = 217;
const BORDER: (u8, u8, u8) = (45, 54, 60);
const GREEN: (u8, u8, u8) = (82, 242, 116);
const GOLD: (u8, u8, u8) = (245, 205, 95);
const WHITE: (u8, u8, u8) = (238, 242, 247);
const DIVIDER: (u8, u8, u8) = (76, 88, 92);

const BODY_X: i32 = 4;
const BODY_Y: i32 = 5;
const BODY_W: u32 = CARD_W - 8;
const BODY_H: u32 = CARD_H - 9;
const RADIUS: i32 = 10;
const LEFT: i32 = 16;
const RIGHT: i32 = CARD_W as i32 - 16;
const INDENT: i32 = 30;

#[derive(Clone, Copy, Default)]
struct Pixel {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Pixel {
    const fn new((r, g, b): (u8, u8, u8), a: u8) -> Self {
        Self { r, g, b, a }
    }
}

struct Canvas {
    w: u32,
    h: u32,
    pixels: Vec<Pixel>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        Self { w, h, pixels: vec![Pixel::default(); (w * h) as usize] }
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, c: (u8, u8, u8)) {
        self.put_alpha(x, y, c, u8::MAX);
    }

    #[inline]
    fn put_alpha(&mut self, x: i32, y: i32, c: (u8, u8, u8), alpha: u8) {
        if x >= 0 && y >= 0 && (x as u32) < self.w && (y as u32) < self.h {
            self.pixels[(y as u32 * self.w + x as u32) as usize] = Pixel::new(c, alpha);
        }
    }

    /// Alpha-composites a decoration over the glass already in the canvas.
    fn blend(&mut self, x: i32, y: i32, c: (u8, u8, u8), alpha: u8) {
        if x < 0 || y < 0 || (x as u32) >= self.w || (y as u32) >= self.h || alpha == 0 {
            return;
        }
        let at = (y as u32 * self.w + x as u32) as usize;
        let d = self.pixels[at];
        let sa = u32::from(alpha);
        let da = u32::from(d.a);
        let out_a = sa * 255 + da * (255 - sa);
        if out_a == 0 {
            return;
        }
        let channel = |src: u8, dst: u8| {
            ((u32::from(src) * sa * 255 + u32::from(dst) * da * (255 - sa) + out_a / 2) / out_a) as u8
        };
        self.pixels[at] = Pixel {
            r: channel(c.0, d.r),
            g: channel(c.1, d.g),
            b: channel(c.2, d.b),
            a: ((out_a + 127) / 255) as u8,
        };
    }

    fn fill_rect(&mut self, x: u32, y: u32, w: u32, h: u32, c: (u8, u8, u8)) {
        self.fill_rect_alpha(x, y, w, h, c, u8::MAX);
    }

    fn fill_rect_alpha(&mut self, x: u32, y: u32, w: u32, h: u32, c: (u8, u8, u8), alpha: u8) {
        let x1 = (x + w).min(self.w);
        let y1 = (y + h).min(self.h);
        for py in y..y1 {
            let row = (py * self.w) as usize;
            for px in x..x1 {
                self.pixels[row + px as usize] = Pixel::new(c, alpha);
            }
        }
    }

    fn hline(&mut self, x: u32, y: u32, w: u32, c: (u8, u8, u8)) {
        self.fill_rect(x, y, w, 1, c);
    }

    fn rounded_rect(&mut self, x: i32, y: i32, w: u32, h: u32, radius: i32, c: (u8, u8, u8), alpha: u8) {
        let right = x + w as i32;
        let bottom = y + h as i32;
        for py in y..bottom {
            for px in x..right {
                if rounded_contains(px, py, x, y, w, h, radius) {
                    self.put_alpha(px, py, c, alpha);
                }
            }
        }
    }

    fn paint_glass(&mut self) {
        // The outer glow is transparent; the game remains visible around the
        // rounded body. The top halo is strongest immediately above the rim.
        for (y, alpha) in [(0, 8), (1, 15), (2, 28), (3, 48), (4, 76)] {
            self.fill_rect_alpha(14, y, CARD_W - 28, 1, GREEN, alpha);
        }
        for y in BODY_Y..BODY_Y + 52 {
            let alpha = ((BODY_Y + 52 - y) * 34 / 52) as u8;
            self.put_alpha(BODY_X - 2, y, GREEN, alpha / 3);
            self.put_alpha(BODY_X - 1, y, GREEN, alpha);
            self.put_alpha(BODY_X + BODY_W as i32, y, GREEN, alpha);
            self.put_alpha(BODY_X + BODY_W as i32 + 1, y, GREEN, alpha / 3);
        }

        self.rounded_rect(BODY_X, BODY_Y, BODY_W, BODY_H, RADIUS, BORDER, 238);
        self.rounded_rect(BODY_X + 1, BODY_Y + 1, BODY_W - 2, BODY_H - 2, RADIUS - 1, GLASS, GLASS_ALPHA);

        // A restrained 24 px grid sits in the glass itself. Its low alpha lets
        // both the pattern and the frame behind the 85% black remain visible.
        for y in (BODY_Y + 12..BODY_Y + BODY_H as i32 - 5).step_by(24) {
            for x in BODY_X + 2..BODY_X + BODY_W as i32 - 2 {
                if rounded_contains(x, y, BODY_X + 1, BODY_Y + 1, BODY_W - 2, BODY_H - 2, RADIUS - 1) {
                    self.blend(x, y, (44, 62, 58), 18);
                }
            }
        }
        for x in (BODY_X + 12..BODY_X + BODY_W as i32 - 5).step_by(24) {
            for y in BODY_Y + 2..BODY_Y + BODY_H as i32 - 2 {
                if rounded_contains(x, y, BODY_X + 1, BODY_Y + 1, BODY_W - 2, BODY_H - 2, RADIUS - 1) {
                    self.blend(x, y, (44, 62, 58), 14);
                }
            }
        }

        // A narrow reflection below the neon rim and a softer green falloff
        // supply the upper-edge glass highlight without blurring the text.
        for x in BODY_X + RADIUS..BODY_X + BODY_W as i32 - RADIUS {
            self.put(x, BODY_Y, GREEN);
            self.blend(x, BODY_Y + 1, GREEN, 150);
            self.blend(x, BODY_Y + 2, GREEN, 65);
            self.blend(x, BODY_Y + 3, GREEN, 25);
            self.blend(x, BODY_Y + 5, WHITE, 10);
        }
    }

    fn text_width(s: &str, scale: u32) -> u32 {
        let n = s.len() as u32;
        if n == 0 { 0 } else { n * 6 * scale - scale }
    }

    fn draw_text(&mut self, x: i32, y: i32, s: &str, scale: u32, c: (u8, u8, u8)) {
        let step = (6 * scale) as i32;
        for (idx, b) in s.bytes().enumerate() {
            let g = glyph(b);
            let gx = x + idx as i32 * step;
            for row in 0..7u32 {
                let bits = g[row as usize];
                if bits == 0 {
                    continue;
                }
                for col in 0..5u32 {
                    if (bits >> (4 - col)) & 1 != 0 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                self.put(gx + (col * scale + sx) as i32, y + (row * scale + sy) as i32, c);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Draw `s` so its right edge lands on `right_x`.
    fn draw_right(&mut self, right_x: i32, y: i32, s: &str, scale: u32, c: (u8, u8, u8)) {
        let w = Self::text_width(s, scale) as i32;
        self.draw_text(right_x - w, y, s, scale, c);
    }

    fn encode_into(&self, ui_scale: u32, pitch: usize, out: &mut [u8]) {
        let out_h = (self.h * ui_scale) as usize;
        if out.len() < pitch * out_h {
            return;
        }
        out[..pitch * out_h].fill(0);
        for y in 0..self.h {
            let row_top = pitch * (y * ui_scale) as usize;
            let src_row = (y * self.w) as usize;
            for x in 0..self.w {
                let p = self.pixels[src_row + x as usize];
                let dst_base = row_top + (x * ui_scale) as usize * 4;
                for s in 0..ui_scale as usize {
                    let at = dst_base + s * 4;
                    out[at..at + 4].copy_from_slice(&[p.r, p.g, p.b, p.a]);
                }
            }
            for s in 1..ui_scale as usize {
                out.copy_within(row_top..row_top + pitch, row_top + s * pitch);
            }
        }
    }
}

fn rounded_contains(px: i32, py: i32, x: i32, y: i32, w: u32, h: u32, radius: i32) -> bool {
    let right = x + w as i32 - 1;
    let bottom = y + h as i32 - 1;
    if px < x || py < y || px > right || py > bottom {
        return false;
    }
    let cx = if px < x + radius {
        x + radius
    } else if px > right - radius {
        right - radius
    } else {
        px
    };
    let cy = if py < y + radius {
        y + radius
    } else if py > bottom - radius {
        bottom - radius
    } else {
        py
    };
    let (dx, dy) = (px - cx, py - cy);
    dx * dx + dy * dy <= radius * radius
}

struct Buffers {
    format: DXGI_FORMAT,
    ui_scale: u32,
    w: u32,
    h: u32,
    pitch: u32,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    turn: usize,
    fresh: bool,
    used: bool,
}

// SAFETY: free-threaded D3D12 resources, only written under the presenter's lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, ui_scale: u32) -> Option<Self> {
        let bpp = pixel_bytes(format)? as u32;
        let w = CARD_W * ui_scale;
        let h = CARD_H * ui_scale;
        let pitch = (w * bpp).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(h);
        let uploads = (0..UPLOADS).map(|_| host.upload_buffer(bytes)).collect::<Option<Vec<_>>>()?;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain committed buffer creation.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
                .ok()?;
        }
        Some(Self { format, ui_scale, w, h, pitch, uploads, card: card?, turn: 0, fresh: false, used: false })
    }

    fn write(&mut self, canvas: &Canvas) {
        let encoded = canvas.encode(self.format, self.ui_scale, self.pitch as usize);
        if encoded.is_empty() {
            return;
        }
        self.turn = (self.turn + 1) % UPLOADS;
        // SAFETY: upload buffer was allocated for `pitch * self.h` bytes, and
        // the encoded canvas is at most `self.w` by `self.h` at `self.ui_scale`.
        unsafe {
            std::ptr::copy_nonoverlapping(encoded.as_ptr(), self.uploads[self.turn].1, encoded.len());
        }
        self.fresh = true;
    }
}

pub(super) struct ProHud {
    last_paint: Instant,
    fps_since: Instant,
    fps_frames: u32,
    fps_real: f64,
    buffers: Option<Buffers>,
    failed: bool,
    gpu_name_from_dxgi: Option<(String, String)>,
}

impl ProHud {
    pub(super) fn new() -> Self {
        let _ = telemetry();
        let now = Instant::now();
        Self {
            last_paint: now - Duration::from_secs(1),
            fps_since: now,
            fps_frames: 0,
            fps_real: 0.0,
            buffers: None,
            failed: false,
            gpu_name_from_dxgi: None,
        }
    }

    pub(super) fn frame(&mut self) {
        let now = Instant::now();
        self.fps_frames += 1;
        let elapsed = now - self.fps_since;
        if elapsed >= Duration::from_millis(350) {
            self.fps_real = f64::from(self.fps_frames) / elapsed.as_secs_f64();
            self.fps_frames = 0;
            self.fps_since = now;
        }
    }

    fn render_canvas(&mut self, host: &Host) -> Canvas {
        if self.gpu_name_from_dxgi.is_none()
            && let Some(name) = dxgi_name(host)
        {
            self.gpu_name_from_dxgi = Some(split_gpu_name(&name));
        }
        let snap = telemetry().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let [_, own_used, _, shared_used] = host.video_memory().unwrap_or_default();

        let (gpu_brand, gpu_model) = if snap.gpu_model != "GPU" {
            (snap.gpu_brand.as_str(), snap.gpu_model.as_str())
        } else if let Some((b, m)) = &self.gpu_name_from_dxgi {
            (b.as_str(), m.as_str())
        } else {
            ("GEFORCE RTX", "GPU")
        };
        let _ = gpu_brand;

        let fps = self.fps_real;
        let fps_str = if fps > 0.0 { format!("{}", fps.round() as u32) } else { "--".to_owned() };
        let ms_str = if fps > 0.0 {
            format!("({:.1} MS)", 1000.0 / fps)
        } else {
            "(.. MS)".to_owned()
        };

        let mut c = Canvas::new(CARD_W, CARD_H);
        c.fill_rect(0, 0, CARD_W, CARD_H, BG);
        // 3 px accent bar across the top, then a 1 px border on the other edges.
        c.fill_rect(0, 0, CARD_W, 3, ACCENT);
        for y in 3..CARD_H {
            c.put(0, y as i32, BORDER);
            c.put(CARD_W as i32 - 1, y as i32, BORDER);
        }
        c.hline(0, CARD_H - 1, CARD_W, BORDER);

        // Top row: "<fps> FPS" green left, "(<ms> MS)" white right-aligned.
        let header = format!("{} FPS", fps_str);
        c.draw_text(LEFT, 14, &header, 2, GREEN);
        c.draw_right(RIGHT, 14, &ms_str, 2, WHITE);

        let divider = |c: &mut Canvas, y: u32| c.fill_rect(LEFT as u32, y, (RIGHT - LEFT) as u32, 1, DIVIDER);

        // GPU section.
        c.draw_text(LEFT, 44, &format!("GPU: {gpu_model}"), 2, GREEN);
        let gpu_temp = snap.gpu_temp.map_or_else(|| "--".to_owned(), |t| format!("{t}C"));
        let gpu_clock = snap.gpu_clock_mhz.map_or_else(|| "--".to_owned(), |m| format!("{m} MHz"));
        row(&mut c, 68, "TEMP", &gpu_temp);
        row(&mut c, 88, "SHARED", &format!("{} MB", shared_used >> 20));
        row(&mut c, 108, "CLOCK", &gpu_clock);
        row(&mut c, 128, "VRAM", &format!("{} MB", own_used >> 20));

        divider(&mut c, 144);

        // CPU section.
        c.draw_text(LEFT, 154, &format!("CPU: {}", snap.cpu_model), 2, GREEN);
        let cpu_clock = if snap.cpu_clock_mhz > 0 { format!("{} MHz", snap.cpu_clock_mhz) } else { "--".to_owned() };
        row(&mut c, 178, "CLOCK", &cpu_clock);
        row(&mut c, 198, "RAM", &format!("{} MB", snap.ram_used_mb));

        divider(&mut c, 218);

        // Footer: large "FPS:" green left, large "<fps>" gold right.
        c.draw_text(LEFT, 228, "FPS:", 3, GREEN);
        c.draw_right(RIGHT, 228, &fps_str, 3, GOLD);

        c
    }

    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        if hud_mode() != HUD_PRO || self.failed {
            return;
        }
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();

        let ui_scale = (height / 1080).max(1);
        let need_rebuild = self
            .buffers
            .as_ref()
            .is_none_or(|b| (b.format, b.ui_scale) != (format, ui_scale));
        if need_rebuild {
            std::mem::forget(self.buffers.take());
            self.buffers = Buffers::new(host, format, ui_scale);
            self.failed = self.buffers.is_none();
        }
        let canvas = if need_rebuild || self.last_paint.elapsed() >= Duration::from_millis(500) {
            self.last_paint = Instant::now();
            Some(self.render_canvas(host))
        } else {
            None
        };
        let Some(buffers) = &mut self.buffers else { return };

        if let Some(canvas) = canvas {
            buffers.write(&canvas);
        }

        let w = (CARD_W * ui_scale).min(width);
        let h = (CARD_H * ui_scale).min(height);
        let margin = MARGIN * ui_scale;
        let x = margin.min(width.saturating_sub(w));
        let y = margin.min(height.saturating_sub(h));

        let list = &list.list;
        // SAFETY: open command list and live D3D12 resources; the copied box
        // starts inside the card texture and fits inside the backbuffer.
        unsafe {
            if std::mem::take(&mut buffers.fresh) {
                if std::mem::replace(&mut buffers.used, true) {
                    list.ResourceBarrier(&[transition(
                        &buffers.card,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                }
                list.CopyResource(&buffers.card, &buffers.uploads[buffers.turn].0);
                list.ResourceBarrier(&[transition(
                    &buffers.card,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffers.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: buffers.w,
                            Height: buffers.h,
                            Depth: 1,
                            RowPitch: buffers.pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
            list.CopyTextureRegion(&to, x, y, 0, &from, Some(&part));
        }
    }
}

/// The adapter's name from DXGI, used only when `nvml.dll` gave none.
fn dxgi_name(host: &Host) -> Option<String> {
    let adapter = host.adapter.as_ref()?;
    // SAFETY: a plain DXGI description query on our live adapter.
    let desc = unsafe { adapter.GetDesc1() }.ok()?;
    let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
    Some(String::from_utf16_lossy(&desc.Description[..end]))
}

/// One indented row: green label on the left, right-aligned gold value.
fn row(c: &mut Canvas, y: i32, label: &str, value: &str) {
    c.draw_text(INDENT, y, label, 2, GREEN);
    c.draw_right(RIGHT, y, value, 2, GOLD);
}
