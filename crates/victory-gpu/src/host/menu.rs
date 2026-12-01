//! The F1 settings menu — controllable with BOTH Mouse (hover, Left/Right click,
//! scroll wheel) AND Keyboard (Up/Down/Left/Right/Enter/F5/Esc), featuring explicit
//! `[ APPLY ]` and `[ REVERT ]` buttons.
//!
//! Almost every setting applies **LIVE without restarting the game** when you click
//! `[ APPLY CHANGES (LIVE - NO RESTART) ]`: DLSS Upscaler ON/OFF, DLSS Model Preset
//! (K/J/M/L/Default), Frame Generation (2X/OFF/3X/4X), Frame Rate Cap, Borderless
//! Fullscreen, Lighting/Reflections/Fog Estimate, Mouse Camera Look, 11-step Mouse
//! Sensitivity, Invert Y, HUD Overlay Mode, and all keybinds!
//! Only boot-time engine switches (DLSS Render Scale, Native Ray Tracing, Console
//! Profile) require `[ APPLY + RESTART GAME ]` (or F5).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DOWN, VK_ESCAPE, VK_F1, VK_F5, VK_LBUTTON, VK_LEFT, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId,
};

use super::font::{encode_rgb, glyph, pixel_bytes};
use super::{Host, HostList, transition};
use crate::keybinds::{self, BINDS};

const GLYPH: (u32, u32) = (5, 7);
const CELL: (u32, u32) = (6, 9);
const COLUMNS: u32 = 64;
/// Visible rows inside the menu window (title + help + blank + ROWS + blank + note).
const ROWS: usize = 20;
const LINES: u32 = ROWS as u32 + 5;
const RIM: u32 = 5;
const UPLOADS: usize = 4;

// Modern dark RTX slate palette matching the Pro RTX HUD.
const BG_CARD: (u8, u8, u8) = (13, 17, 23);
const BG_HEADER: (u8, u8, u8) = (20, 28, 22);
const BG_SELECTED: (u8, u8, u8) = (26, 46, 30);
const BG_APPLY: (u8, u8, u8) = (22, 62, 32);
const BG_REVERT: (u8, u8, u8) = (64, 28, 24);
const BG_ACTION: (u8, u8, u8) = (44, 34, 16);
const BORDER_COL: (u8, u8, u8) = (48, 56, 68);
const NV_GREEN: (u8, u8, u8) = (142, 214, 46);
const TEXT_WHITE: (u8, u8, u8) = (232, 238, 245);
const TEXT_MUTED: (u8, u8, u8) = (138, 152, 170);
const TEXT_AMBER: (u8, u8, u8) = (246, 184, 66);
const TEXT_CYAN: (u8, u8, u8) = (72, 198, 248);
const TEXT_CORAL: (u8, u8, u8) = (248, 118, 102);

struct Item {
    var: &'static str,
    label: &'static str,
    values: &'static [(&'static str, &'static str)],
    live: bool,
}

const ON_UNSET: &[(&str, &str)] = &[("1", "ON"), ("", "OFF")];
const UNSET_ON: &[(&str, &str)] = &[("", "OFF"), ("1", "ON")];
const STAGES: &[(&str, &str)] = &[("2", "2"), ("1", "1"), ("0", "0 OFF")];

#[rustfmt::skip]
const ITEMS: &[Item] = &[
    // --- Page 1: Primary Graphics, Display, Lighting & Mouse (14 rows, 12 LIVE!) ---
    Item { var: "VICTORY_DLSS_LIVE", label: "DLSS UPSCALER", values: &[("1", "ON (DLSS)"), ("0", "OFF (FSR)")], live: false },
    Item { var: "VICTORY_DLSS_PRESET", label: "DLSS MODEL", values: &[("k", "PRESET K (DLSS 4)"), ("j", "PRESET J"), ("m", "PRESET M"), ("l", "PRESET L"), ("", "DEFAULT")], live: false },
    Item { var: "VICTORY_MENU_DLSS", label: "DLSS SCALE", values: &[("balanced", "BALANCED (58%)"), ("quality", "QUALITY (67%)"), ("performance", "PERF (50%)"), ("dlaa", "DLAA (100%)"), ("off", "OFF")], live: false },
    Item { var: "VICTORY_MENU_FRAMEGEN", label: "FRAME GENERATION", values: &[("2", "2X"), ("0", "OFF"), ("3", "3X"), ("4", "4X")], live: false },
    Item { var: "VICTORY_MENU_RT", label: "RAY TRACING (NATIVE)", values: &[("0", "OFF (FAST)"), ("1", "ON (RTX RT)")], live: false },
    Item { var: "VICTORY_MENU_FPS", label: "FRAME RATE CAP", values: &[("1000", "NONE"), ("120", "120"), ("60", "60"), ("45", "45"), ("30", "30")], live: true },
    Item { var: "VICTORY_FULLSCREEN", label: "FULLSCREEN BORDERLESS", values: UNSET_ON, live: true },
    Item { var: "VICTORY_AMBIENT", label: "LIGHT ESTIMATE", values: &[("0.8", "0.8"), ("1", "1.0"), ("0.5", "0.5"), ("", "OFF")], live: false },
    Item { var: "VICTORY_AMBIENT_SPECULAR", label: "REFLECTION ESTIMATE", values: ON_UNSET, live: false },
    Item { var: "VICTORY_AMBIENT_AIR", label: "FOG CAP", values: &[("1.5", "1.5"), ("1", "1.0"), ("2", "2.0"), ("", "NONE")], live: false },
    Item { var: "VICTORY_MOUSE_LOOK", label: "MOUSE CAMERA LOOK (F2)", values: &[("1", "ON"), ("0", "OFF")], live: true },
    Item {
        var: "VICTORY_MOUSE_SENS",
        label: "MOUSE SENSITIVITY",
        values: &[
            ("25", "0.25 VERY LOW"),
            ("50", "0.50 LOW"),
            ("75", "0.75"),
            ("100", "1.00 NORMAL"),
            ("125", "1.25"),
            ("150", "1.50 MEDIUM"),
            ("200", "2.00 HIGH"),
            ("250", "2.50 FAST"),
            ("300", "3.00 VERY FAST"),
            ("400", "4.00 ULTRA"),
            ("500", "5.00 MAX"),
        ],
        live: true,
    },
    Item { var: "VICTORY_MOUSE_INVERT", label: "MOUSE INVERT Y", values: &[("0", "OFF"), ("1", "ON")], live: true },
    Item { var: "VICTORY_HUD", label: "HUD OVERLAY (F3)", values: &[("pro", "PRO RTX"), ("tech", "TECH PANEL"), ("fps", "FPS ONLY"), ("off", "OFF")], live: true },
    // --- Page 2+: Advanced System / Engine ---
    Item { var: "VICTORY_IME_ENGLISH", label: "ENGLISH KEYBOARD", values: UNSET_ON, live: false },
    Item { var: "VICTORY_HDR", label: "HDR10 (WINDOWS HDR ON)", values: UNSET_ON, live: false },
    Item { var: "VICTORY_HDR_WHITE", label: "HDR PAPER WHITE (NITS)", values: &[("", "203"), ("120", "120"), ("160", "160"), ("250", "250"), ("300", "300")], live: false },
    Item { var: "VICTORY_MENU_CONSOLE", label: "CONSOLE PROFILE", values: &[("series-s", "SERIES S (1080P)"), ("series-x", "SERIES X (1440P)")], live: false },
    Item { var: "VICTORY_WATER_LIGHT", label: "WATER LIGHT", values: &[("", "OFF (CLEAN)"), ("1", "ON")], live: false },
    Item { var: "VICTORY_LEAVE_OUT", label: "HAZE / WATER FIX", values: &[("02384a60fda6f2d0,731a39171b568298,5dc3b25986622949,6f225b641c5b0708", "CLEAN"), ("", "STOCK")], live: false },
    Item { var: "VICTORY_EARLY_DEPTH", label: "EARLY DEPTH TEST", values: ON_UNSET, live: false },
    Item { var: "VICTORY_WC_NO_BACK", label: "SKIP BIG COPY-BACKS", values: ON_UNSET, live: false },
    Item { var: "VICTORY_SOFT_VIEWS", label: "SOFT VIEWS (NO FREEZES)", values: &[("copies", "ON"), ("", "OFF")], live: false },
    Item { var: "VICTORY_TEXTURE_NO_WAIT", label: "TEXTURE NO WAIT", values: ON_UNSET, live: false },
    Item { var: "VICTORY_RELAY", label: "RELAY STAGE", values: STAGES, live: false },
    Item { var: "VICTORY_CARD_STEPS", label: "CARD STEPS", values: STAGES, live: false },
    Item { var: "VICTORY_INDIRECT_BATCH", label: "INDIRECT BATCH", values: STAGES, live: false },
];

const PRIMARY_COUNT: usize = 14;
const ACTIONS: [&str; 5] = [
    "[ APPLY CHANGES (LIVE - NO RESTART) ]",
    "[ REVERT UNSAVED CHANGES ]",
    "[ APPLY + RESTART GAME (SCALE / RT) (F5) ]",
    "[ RESET ALL TO DEFAULTS ]",
    "[ CLOSE MENU (F1 / ESC) ]",
];

/// Posts a non-blocking borderless fullscreen toggle to the window's owner thread
/// (avoids cross-thread `SetWindowPos` deadlock on the presenter thread!).
fn apply_live_fullscreen(hwnd: windows::Win32::Foundation::HWND, fullscreen: bool) {
    crate::mouse::post_fullscreen(hwnd.0.cast(), fullscreen);
}

fn get(var: &str) -> String {
    let v = std::env::var(var).unwrap_or_default();
    if !v.is_empty() {
        return v;
    }
    match var {
        "VICTORY_DLSS_LIVE" => {
            if std::env::var_os("VICTORY_DLSS").is_some_and(|x| x == "1") { "1" } else { "0" }.to_owned()
        }
        "VICTORY_MOUSE_LOOK" => if crate::mouse::enabled() { "1" } else { "0" }.to_owned(),
        "VICTORY_MOUSE_SENS" => ((crate::mouse::sensitivity() * 100.0).round() as u32).to_string(),
        "VICTORY_MOUSE_INVERT" => if crate::mouse::invert_y() { "1" } else { "0" }.to_owned(),
        "VICTORY_HUD" => match super::pro_hud::hud_mode() {
            super::pro_hud::HUD_TECH => "tech",
            super::pro_hud::HUD_FPS => "fps",
            super::pro_hud::HUD_OFF => "off",
            _ => "pro",
        }
        .to_owned(),
        "VICTORY_MENU_RT" => {
            if std::env::var_os("VICTORY_RT_NATIVE").is_some_and(|x| x == "1") { "1" } else { "0" }.to_owned()
        }
        _ => v,
    }
}

fn live(item: &Item) -> bool {
    item.live
        || match item.var {
            "VICTORY_MENU_FRAMEGEN" => crate::streamline::framegen_live(),
            "VICTORY_DLSS_LIVE" | "VICTORY_DLSS_PRESET" => crate::streamline::dlss_live(),
            "VICTORY_AMBIENT" | "VICTORY_AMBIENT_SPECULAR" | "VICTORY_AMBIENT_AIR" => {
                crate::ambient::live_capable()
            }
            _ => false,
        }
}

fn fps_line() -> Option<String> {
    if super::pro_hud::hud_mode() != super::pro_hud::HUD_FPS {
        return None;
    }
    let fps = f64::from(super::METER_FPS_TENTHS.load(Ordering::Relaxed)) / 10.0;
    if fps <= 0.0 {
        return None;
    }
    // the minimal corner box: fps and its frametime, then the card's own
    // memory and the PC memory shared with it, in MB. the numbers come from
    // the frame-rate line and dxgi's own counters, so this adds no work of
    // its own beyond the two lines of text already painted twice a second.
    let frame_ms = 1000.0 / fps;
    let [_, vram, _, shared] = super::host().and_then(|h| h.video_memory()).unwrap_or_default();
    let mut line = match crate::streamline::shown_per_frame() {
        1 => format!("FPS: {fps:.1}  FRAME: {frame_ms:.1} MS"),
        per => format!("FPS: {fps:.1}  FG: {:.1}  FRAME: {frame_ms:.1} MS", fps * f64::from(per)),
    };
    line.push_str(&format!("\nVRAM: {} MB  SHARED: {} MB", vram >> 20, shared >> 20));
    let making = crate::pipeline::making();
    if making > 0 {
        line.push_str(&format!("\nSHADERS: {making}"));
    }
    line.push_str(&crate::loading::lines());
    Some(line)
}

fn index_of(item: &Item, value: &str) -> Option<usize> {
    item.values.iter().position(|(v, _)| *v == value)
}

static CAPTURE: AtomicBool = AtomicBool::new(false);
const CAPTURED: u16 = 0x100;

fn keys() -> &'static Mutex<Vec<u16>> {
    static KEYS: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let _ = std::thread::Builder::new().name("settings menu keys".into()).spawn(|| {
            const WATCHED: [u16; 8] = [VK_F1, VK_F5, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_ESCAPE];
            let mut was = [false; WATCHED.len()];
            let mut all_was = [false; 256];
            let mut scanning = false;
            loop {
                std::thread::sleep(Duration::from_millis(10));
                let mut process = 0;
                // SAFETY: plain queries; room for the answer.
                unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
                let ours = process == std::process::id();
                for (i, &vk) in WATCHED.iter().enumerate() {
                    // SAFETY: a plain query.
                    let down = ours && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                    if down && !was[i] {
                        keys().lock().unwrap_or_else(|e| e.into_inner()).push(vk);
                    }
                    was[i] = down;
                }
                if ours && CAPTURE.load(Ordering::Relaxed) {
                    for vk in (0x08..=0xFE_u8).filter(|&vk| keybinds::usable(vk) || vk == 0x1B) {
                        // SAFETY: a plain query.
                        let down = unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                        if scanning && down && !all_was[usize::from(vk)] {
                            keys().lock().unwrap_or_else(|e| e.into_inner()).push(CAPTURED | u16::from(vk));
                        }
                        all_was[usize::from(vk)] = down;
                    }
                    scanning = true;
                } else {
                    scanning = false;
                }
            }
        });
        Mutex::new(Vec::new())
    })
}

const fn size(scale: u32) -> (u32, u32) {
    ((COLUMNS * CELL.0 + 2 * RIM) * scale, (LINES * CELL.1 + 2 * RIM) * scale)
}

#[derive(Clone, Copy)]
enum RowKind {
    Header,
    Help,
    Blank,
    Normal,
    Selected,
    ApplyBtn(bool),
    RevertBtn(bool),
    Action(bool),
    Note,
}

fn painted_colored(lines: &[(String, RowKind)], scale: u32, format: DXGI_FORMAT, pitch: usize) -> Vec<u8> {
    let Some(bpp) = pixel_bytes(format) else {
        return Vec::new();
    };
    let (width, height) = size(scale);
    let mut out = vec![0u8; pitch * height as usize];
    let mut px = [0u8; 8];
    let logical_w = width / scale;
    let logical_h = height / scale;

    for y in 0..logical_h {
        let top = pitch * (y * scale) as usize;
        let line_idx = y.checked_sub(RIM).map(|ry| (ry / CELL.1) as usize);
        let row_kind = line_idx
            .and_then(|i| lines.get(i))
            .map_or(RowKind::Blank, |(_, k)| *k);

        let bg = match row_kind {
            RowKind::Header => BG_HEADER,
            RowKind::Selected => BG_SELECTED,
            RowKind::ApplyBtn(true) => BG_APPLY,
            RowKind::RevertBtn(true) => BG_REVERT,
            RowKind::Action(true) => BG_ACTION,
            _ => BG_CARD,
        };

        for x in 0..logical_w {
            let is_top_accent = y < 2;
            let is_border = !is_top_accent && (y == logical_h - 1 || x == 0 || x == logical_w - 1);
            let rgb = if is_top_accent {
                NV_GREEN
            } else if is_border {
                BORDER_COL
            } else if let (Some(rx), Some(ry)) = (x.checked_sub(RIM), y.checked_sub(RIM)) {
                let col_idx = (rx / CELL.0) as usize;
                let li = (ry / CELL.1) as usize;
                let gx = rx % CELL.0;
                let gy = ry % CELL.1;
                if gx < GLYPH.0 && gy < GLYPH.1 && (col_idx as u32) < COLUMNS {
                    if let Some((text, kind)) = lines.get(li) {
                        if let Some(&ch) = text.as_bytes().get(col_idx) {
                            let lit = (glyph(ch.to_ascii_uppercase())[gy as usize] >> (GLYPH.0 - 1 - gx)) & 1 != 0;
                            if lit {
                                match kind {
                                    RowKind::Header => NV_GREEN,
                                    RowKind::Help | RowKind::Note => TEXT_MUTED,
                                    RowKind::ApplyBtn(true) => TEXT_WHITE,
                                    RowKind::ApplyBtn(false) => NV_GREEN,
                                    RowKind::RevertBtn(true) => TEXT_WHITE,
                                    RowKind::RevertBtn(false) => TEXT_CORAL,
                                    RowKind::Action(true) => TEXT_AMBER,
                                    RowKind::Action(false) => TEXT_CYAN,
                                    RowKind::Selected => {
                                        if col_idx == 0 {
                                            NV_GREEN
                                        } else if text.as_bytes().get(col_idx) == Some(&b'<')
                                            || text.as_bytes().get(col_idx) == Some(&b'>')
                                            || col_idx >= 27
                                        {
                                            TEXT_AMBER
                                        } else {
                                            TEXT_WHITE
                                        }
                                    }
                                    RowKind::Normal => {
                                        if text.ends_with(" LIVE") && col_idx >= text.len() - 4 {
                                            TEXT_CYAN
                                        } else if text.rfind(" *").is_some_and(|pos| col_idx > pos) {
                                            TEXT_CORAL
                                        } else if col_idx >= 26 {
                                            TEXT_AMBER
                                        } else {
                                            TEXT_WHITE
                                        }
                                    }
                                    RowKind::Blank => bg,
                                }
                            } else {
                                bg
                            }
                        } else {
                            bg
                        }
                    } else {
                        bg
                    }
                } else {
                    bg
                }
            } else {
                bg
            };

            encode_rgb(format, rgb.0, rgb.1, rgb.2, &mut px[..bpp]);
            for i in 0..scale {
                let at = top + (x * scale + i) as usize * bpp;
                out[at..at + bpp].copy_from_slice(&px[..bpp]);
            }
        }
        for i in 1..scale as usize {
            out.copy_within(top..top + pitch, top + i * pitch);
        }
    }
    out
}

struct Buffers {
    format: DXGI_FORMAT,
    scale: u32,
    pitch: u32,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    turn: usize,
    fresh: bool,
    used: bool,
}

// SAFETY: free-threaded resources, and memory only written under the presenter's lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32) -> Option<Buffers> {
        let (width, height) = size(scale);
        let bpp = pixel_bytes(format)? as u32;
        let pitch = (width * bpp).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(height);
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
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
                .ok()?;
        }
        Some(Buffers { format, scale, pitch, uploads, card: card?, turn: 0, fresh: false, used: false })
    }

    fn write(&mut self, lines: &[(String, RowKind)]) {
        let picture = painted_colored(lines, self.scale, self.format, self.pitch as usize);
        if picture.is_empty() {
            return;
        }
        self.turn = (self.turn + 1) % UPLOADS;
        // SAFETY: a mapped upload buffer of the picture's size, which the card read frames ago.
        unsafe { std::ptr::copy_nonoverlapping(picture.as_ptr(), self.uploads[self.turn].1, picture.len()) };
        self.fresh = true;
    }
}

const TOTAL: usize = ITEMS.len() + ACTIONS.len() + BINDS.len();

enum RowRef {
    Item(usize),
    Action(usize),
    Bind(usize),
}

fn row_ref(row: usize) -> RowRef {
    if row < PRIMARY_COUNT {
        RowRef::Item(row)
    } else if row < PRIMARY_COUNT + ACTIONS.len() {
        RowRef::Action(row - PRIMARY_COUNT)
    } else if row < ITEMS.len() + ACTIONS.len() {
        RowRef::Item(row - ACTIONS.len())
    } else {
        RowRef::Bind(row - ITEMS.len() - ACTIONS.len())
    }
}

fn bound_key(j: usize, value: &str) -> u8 {
    keybinds::parse(value).unwrap_or(BINDS[j].default)
}

#[derive(Clone, Copy)]
struct MenuLayout {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    scale: u32,
    back_w: u32,
    back_h: u32,
    first_row: usize,
}

pub(super) struct Menu {
    values: Vec<String>,
    /// Last applied/saved snapshot (target of `[ REVERT UNSAVED CHANGES ]`).
    started: Vec<String>,
    /// Boot-time snapshot (used to detect if a restart-only setting differs from startup).
    boot: Vec<String>,
    at: usize,
    scroll: usize,
    note: String,
    changed: bool,
    painted: Option<String>,
    buffers: Option<Buffers>,
    failed: bool,
    capturing: Option<usize>,
    layout: Option<MenuLayout>,
    was_lmb: bool,
    was_rmb: bool,
}

impl Menu {
    pub(super) fn new() -> Menu {
        let _ = keys();
        if std::env::var_os("VICTORY_MENU_OPEN").is_some_and(|v| v == "1") {
            crate::SETTINGS_MENU_OPEN.store(true, Ordering::Relaxed);
        }
        let values: Vec<String> = ITEMS.iter().map(|i| i.var).chain(BINDS.iter().map(|b| b.var)).map(get).collect();
        Menu {
            started: values.clone(),
            boot: values.clone(),
            values,
            at: 0,
            scroll: 0,
            note: String::new(),
            changed: true,
            painted: None,
            buffers: None,
            failed: false,
            capturing: None,
            layout: None,
            was_lmb: false,
            was_rmb: false,
        }
    }

    fn open() -> bool {
        crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
    }

    fn ensure_visible(&mut self) {
        let max_scroll = TOTAL.saturating_sub(ROWS);
        if self.at < self.scroll {
            self.scroll = self.at;
        } else if self.at >= self.scroll + ROWS {
            self.scroll = (self.at + 1).saturating_sub(ROWS);
        }
        self.scroll = self.scroll.min(max_scroll);
    }

    fn has_unsaved(&self) -> bool {
        self.values != self.started
    }

    fn has_restart_pending(&self) -> bool {
        ITEMS
            .iter()
            .enumerate()
            .any(|(i, item)| !live(item) && self.values[i] != self.boot[i])
    }

    fn styled_lines(&self) -> Vec<(String, RowKind)> {
        let first = self.scroll.min(TOTAL.saturating_sub(ROWS));
        let mut out = vec![
            ("VICTORY-X RTX SETTINGS                 F1/ESC CLOSE".to_owned(), RowKind::Header),
            ("CLICK OPTIONS, THEN [ APPLY ] (LIVE) OR [ REVERT ]".to_owned(), RowKind::Help),
            (String::new(), RowKind::Blank),
        ];
        for row in first..(first + ROWS).min(TOTAL) {
            let selected = row == self.at;
            let cursor = if selected { '>' } else { ' ' };
            let (line, kind) = match row_ref(row) {
                RowRef::Item(i) => {
                    let item = &ITEMS[i];
                    let value = &self.values[i];
                    let shown = index_of(item, value).map_or(value.to_ascii_uppercase(), |k| item.values[k].1.to_owned());
                    let is_live = live(item);
                    let mark = if *value != self.started[i] {
                        if is_live { " *APPLY" } else { " *RESTART" }
                    } else if !is_live && *value != self.boot[i] {
                        " *RESTART"
                    } else if is_live {
                        " LIVE"
                    } else {
                        ""
                    };
                    (
                        format!("{cursor} {:<24} < {shown} >{mark}", item.label),
                        if selected { RowKind::Selected } else { RowKind::Normal },
                    )
                }
                RowRef::Action(a) => {
                    let rk = match a {
                        0 => RowKind::ApplyBtn(selected),
                        1 => RowKind::RevertBtn(selected),
                        _ => RowKind::Action(selected),
                    };
                    (format!("{cursor} {}", ACTIONS[a]), rk)
                }
                RowRef::Bind(j) => {
                    let val_idx = ITEMS.len() + j;
                    let shown = if self.capturing == Some(j) {
                        "PRESS A KEY".to_owned()
                    } else {
                        keybinds::name(bound_key(j, &self.values[val_idx]))
                    };
                    let mark = if self.values[val_idx] != self.started[val_idx] { " *APPLY" } else { " LIVE" };
                    (
                        format!("{cursor} {:<24} < {shown} >{mark}", BINDS[j].label),
                        if selected { RowKind::Selected } else { RowKind::Normal },
                    )
                }
            };
            out.push((line.chars().take(COLUMNS as usize).collect(), kind));
        }
        while out.len() < 3 + ROWS {
            out.push((String::new(), RowKind::Blank));
        }
        out.push((String::new(), RowKind::Blank));
        let note = if self.note.is_empty() {
            if self.has_unsaved() {
                "PENDING CHANGES! CLICK [ APPLY ] OR [ REVERT ]".to_owned()
            } else {
                "LEFT-CLICK = NEXT/RUN  |  RIGHT-CLICK = PREV  |  SCROLL".to_owned()
            }
        } else {
            self.note.chars().take(COLUMNS as usize).collect()
        };
        out.push((note, RowKind::Note));
        out
    }

    fn change(&mut self, i: usize, step: isize) {
        let item = &ITEMS[i];
        let n = item.values.len() as isize;
        let now = index_of(item, &self.values[i]).map_or(-1, |x| x as isize);
        let next = if now < 0 { if step > 0 { 0 } else { n - 1 } } else { (now + step).rem_euclid(n) };
        self.values[i] = item.values[next as usize].0.to_owned();
        if live(item) {
            self.note = "STAGED LIVE - CLICK [ APPLY ] OR [ REVERT ]".to_owned();
        } else {
            self.note = "STAGED - CLICK [ APPLY + RESTART ] OR [ REVERT ]".to_owned();
        }
    }

    fn bind(&mut self, j: usize, vk: Option<u8>) {
        let idx = ITEMS.len() + j;
        self.values[idx] = vk.filter(|&vk| vk != BINDS[j].default).map(keybinds::value).unwrap_or_default();
        let vk = bound_key(j, &self.values[idx]);
        self.note = format!(
            "{} -> {} (CLICK [ APPLY ] OR [ REVERT ])",
            BINDS[j].label.trim_start_matches("KEY: "),
            keybinds::name(vk)
        );
    }

    fn captured(&mut self, j: usize, vk: u8) {
        self.stop_capture();
        if vk == 0x1B {
            self.note = "KEY NOT CHANGED".to_owned();
        } else if keybinds::usable(vk) {
            self.bind(j, Some(vk));
        } else {
            self.note = "THAT KEY CANNOT BE USED".to_owned();
        }
    }

    fn stop_capture(&mut self) {
        self.capturing = None;
        CAPTURE.store(false, Ordering::Relaxed);
    }

    fn apply_live_value(&self, i: usize, value: &str, hwnd: windows::Win32::Foundation::HWND) {
        let var = ITEMS[i].var;
        // SAFETY: updated on the presenter thread; read atomically by consumers.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(var);
            } else {
                std::env::set_var(var, value);
            }
        }
        match var {
            "VICTORY_DLSS_LIVE" => crate::streamline::set_dlss_enabled(value != "0"),
            "VICTORY_DLSS_PRESET" => crate::streamline::set_dlss_preset(value),
            "VICTORY_MENU_FRAMEGEN" => crate::streamline::set_framegen(value.parse().unwrap_or(0)),
            "VICTORY_MENU_FPS" => crate::frame::set_live_fps_cap(value.parse().unwrap_or(1000)),
            "VICTORY_FULLSCREEN" => apply_live_fullscreen(hwnd, value == "1"),
            "VICTORY_AMBIENT" => crate::ambient::set_live_ambient(value),
            "VICTORY_AMBIENT_SPECULAR" => crate::ambient::set_live_specular(value),
            "VICTORY_AMBIENT_AIR" => crate::ambient::set_live_air(value),
            "VICTORY_HUD" => super::pro_hud::set_hud_mode_str(value),
            "VICTORY_MOUSE_LOOK" => crate::mouse::set_enabled(value != "0"),
            "VICTORY_MOUSE_SENS" => {
                if let Ok(pct) = value.parse::<u32>() {
                    crate::mouse::set_sensitivity_pct(pct);
                }
            }
            "VICTORY_MOUSE_INVERT" => crate::mouse::set_invert_y(value == "1"),
            _ => {}
        }
    }

    /// Applies ALL live settings + keybinds immediately without restarting, and saves to disk.
    fn apply_all_live(&mut self, hwnd: windows::Win32::Foundation::HWND) -> bool {
        let mut live_applied = 0usize;
        for (i, item) in ITEMS.iter().enumerate() {
            if live(item) && self.values[i] != self.started[i] {
                let v = self.values[i].clone();
                self.apply_live_value(i, &v, hwnd);
                live_applied += 1;
            }
        }
        for j in 0..BINDS.len() {
            let idx = ITEMS.len() + j;
            if self.values[idx] != self.started[idx] {
                keybinds::set(j, bound_key(j, &self.values[idx]));
                live_applied += 1;
            }
        }
        let saved = self.save();
        if saved {
            if self.has_restart_pending() {
                self.note = "LIVE APPLIED! CLICK [ APPLY + RESTART ] FOR SCALE/RT".to_owned();
            } else if live_applied > 0 {
                self.note = "APPLIED LIVE + SAVED! NO RESTART NEEDED".to_owned();
            } else {
                self.note = "ALL SETTINGS ALREADY UP TO DATE".to_owned();
            }
        }
        saved
    }

    /// Reverts all unsaved staged edits back to the last applied snapshot.
    fn revert(&mut self, hwnd: windows::Win32::Foundation::HWND) {
        if self.values == self.started {
            self.note = "NOTHING TO REVERT".to_owned();
            return;
        }
        let prev = self.started.clone();
        self.values = prev.clone();
        for (i, item) in ITEMS.iter().enumerate() {
            if live(item) {
                self.apply_live_value(i, &prev[i], hwnd);
            }
        }
        for j in 0..BINDS.len() {
            keybinds::set(j, bound_key(j, &prev[ITEMS.len() + j]));
        }
        self.note = "REVERTED ALL UNSAVED CHANGES".to_owned();
    }

    fn save(&mut self) -> bool {
        let Some(path) = std::env::var_os("VICTORY_MENU_FILE") else {
            self.started = self.values.clone();
            self.note = "APPLIED LIVE (NO SETTINGS FILE SET)".to_owned();
            return true;
        };
        let mut kept: Vec<(String, String)> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())))
            .filter(|(k, _)| k.starts_with("VICTORY_"))
            .collect();
        let vars = ITEMS.iter().map(|i| i.var).chain(BINDS.iter().map(|b| b.var));
        for (i, var) in vars.enumerate() {
            if self.values[i] == self.started[i] {
                continue;
            }
            kept.retain(|(k, _)| k != var);
            kept.push((var.to_owned(), self.values[i].clone()));
        }
        let mut text = String::from("# Saved by the F1 menu; applied over launcher settings at every start.\r\n");
        for (k, v) in &kept {
            text.push_str(&format!("{k}={v}\r\n"));
        }
        match std::fs::write(&path, text) {
            Ok(()) => {
                tracing::info!(path = %std::path::Path::new(&path).display(), "settings menu: saved");
                self.started = self.values.clone();
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: not saved");
                self.note = "COULD NOT SAVE THE SETTINGS FILE".to_owned();
                false
            }
        }
    }

    fn restart(&mut self) {
        use std::os::windows::process::CommandExt;
        let Some(play) = std::env::var_os("VICTORY_MENU_PLAY") else {
            self.note = "SAVED. START THE LAUNCHER AGAIN YOURSELF".to_owned();
            return;
        };
        let play = play.to_string_lossy().replace('\'', "''");
        let args = get("VICTORY_MENU_ARGS");
        let command = format!("Start-Sleep 2; & '{play}' {args}");
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        match std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &command])
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
        {
            Ok(_) => {
                tracing::info!(command, "settings menu: restarting");
                // SAFETY: immediate clean termination so Streamline DLL unload does not hang.
                unsafe {
                    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
                    TerminateProcess(GetCurrentProcess(), 0);
                }
                std::process::exit(0);
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: restart failed");
                self.note = "SAVED, BUT THE RESTART FAILED".to_owned();
            }
        }
    }

    fn reset(&mut self) {
        if let Some(path) = std::env::var_os("VICTORY_MENU_FILE") {
            let _ = std::fs::remove_file(path);
        }
        self.note = "RESET. DEFAULTS WILL APPLY AT NEXT START".to_owned();
    }

    fn run_action(&mut self, action: usize, hwnd: windows::Win32::Foundation::HWND) {
        match action {
            0 => {
                self.apply_all_live(hwnd);
            }
            1 => {
                self.revert(hwnd);
            }
            2 => {
                if self.apply_all_live(hwnd) {
                    self.restart();
                }
            }
            3 => self.reset(),
            _ => {
                crate::SETTINGS_MENU_OPEN.store(false, Ordering::Relaxed);
                crate::mouse::post_sync(hwnd.0.cast(), !crate::mouse::user_released());
            }
        }
    }

    /// Processes mouse hover, Left/Right click, and Scroll Wheel while F1 menu is open.
    fn poll_mouse(&mut self, hwnd: windows::Win32::Foundation::HWND) {
        if !Self::open() || self.capturing.is_some() {
            self.was_lmb = false;
            self.was_rmb = false;
            let _ = crate::mouse::take_wheel_delta();
            return;
        }
        let mut pid = 0u32;
        // SAFETY: plain foreground & button state queries.
        let (ours, lmb_down, rmb_down) = unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
            let ours = pid == std::process::id();
            (
                ours,
                ours && GetAsyncKeyState(i32::from(VK_LBUTTON)) < 0,
                ours && GetAsyncKeyState(i32::from(VK_RBUTTON)) < 0,
            )
        };
        let lmb_click = lmb_down && !self.was_lmb;
        let rmb_click = rmb_down && !self.was_rmb;
        self.was_lmb = lmb_down;
        self.was_rmb = rmb_down;
        if !ours {
            let _ = crate::mouse::take_wheel_delta();
            return;
        }

        // Scroll wheel scrolls the menu list smoothly.
        let wheel = crate::mouse::take_wheel_delta();
        if wheel != 0 {
            let steps = (wheel.abs() / 120).max(1) as usize;
            let max_scroll = TOTAL.saturating_sub(ROWS);
            if wheel > 0 {
                self.scroll = self.scroll.saturating_sub(steps);
                self.at = self.at.saturating_sub(steps);
            } else {
                self.scroll = (self.scroll + steps).min(max_scroll);
                self.at = (self.at + steps).min(TOTAL - 1);
            }
            self.changed = true;
        }

        let Some(lay) = self.layout else { return };
        let (mut pt, mut rc) = (POINT::default(), RECT::default());
        // SAFETY: valid window handle and stack structs.
        let ok = unsafe {
            GetCursorPos(&mut pt) != 0
                && ScreenToClient(hwnd.0.cast(), &mut pt) != 0
                && GetClientRect(hwnd.0.cast(), &mut rc) != 0
                && rc.right > 0
                && rc.bottom > 0
        };
        if !ok {
            return;
        }
        // Map window client pixel to swap-chain backbuffer pixel.
        let bx = (f64::from(pt.x) * f64::from(lay.back_w) / f64::from(rc.right)) as i32;
        let by = (f64::from(pt.y) * f64::from(lay.back_h) / f64::from(rc.bottom)) as i32;
        if bx < lay.x as i32 || by < lay.y as i32 || bx >= (lay.x + lay.w) as i32 || by >= (lay.y + lay.h) as i32 {
            return;
        }
        let lx = ((bx as u32 - lay.x) / lay.scale).checked_sub(RIM);
        let ly = ((by as u32 - lay.y) / lay.scale).checked_sub(RIM);
        let (Some(lx), Some(ly)) = (lx, ly) else { return };
        let line_idx = (ly / CELL.1) as usize;
        if !(3..3 + ROWS).contains(&line_idx) {
            return;
        }
        let row = lay.first_row + (line_idx - 3);
        if row >= TOTAL {
            return;
        }
        if self.at != row {
            self.at = row;
            self.changed = true;
        }
        let col = (lx / CELL.0) as usize;
        if lmb_click {
            match row_ref(row) {
                RowRef::Item(i) => {
                    // Clicking `<` or left portion of value decrements; elsewhere increments.
                    let step = if (27..35).contains(&col) { -1 } else { 1 };
                    self.change(i, step);
                }
                RowRef::Action(a) => self.run_action(a, hwnd),
                RowRef::Bind(j) => {
                    self.capturing = Some(j);
                    CAPTURE.store(true, Ordering::Relaxed);
                    self.note = "PRESS THE NEW KEY. ESC KEEPS THE OLD ONE".to_owned();
                }
            }
            self.changed = true;
        } else if rmb_click {
            match row_ref(row) {
                RowRef::Item(i) => self.change(i, -1),
                RowRef::Bind(j) => self.bind(j, None),
                RowRef::Action(_) => {}
            }
            self.changed = true;
        }
    }

    pub(super) fn frame(&mut self, hwnd: windows::Win32::Foundation::HWND) {
        self.poll_mouse(hwnd);
        let pressed = std::mem::take(&mut *keys().lock().unwrap_or_else(|e| e.into_inner()));
        if pressed.is_empty() {
            return;
        }
        for vk in pressed {
            let open = Self::open();
            if let Some(j) = self.capturing {
                if vk & CAPTURED != 0 {
                    self.captured(j, (vk & 0xFF) as u8);
                    self.changed = true;
                    continue;
                }
                if vk != VK_F1 {
                    continue;
                }
                self.stop_capture();
            }
            if vk & CAPTURED != 0 {
                continue;
            }
            if vk == VK_F1 || (open && vk == VK_ESCAPE) {
                let next_open = !open && vk == VK_F1;
                crate::SETTINGS_MENU_OPEN.store(next_open, Ordering::Relaxed);
                crate::mouse::post_sync(hwnd.0.cast(), !next_open && !crate::mouse::user_released());
                self.note.clear();
                self.changed = true;
                continue;
            }
            if !open {
                continue;
            }
            if vk == VK_F5 {
                if self.apply_all_live(hwnd) {
                    self.restart();
                }
                self.changed = true;
                continue;
            }
            match vk {
                VK_UP => {
                    self.at = (self.at + TOTAL - 1) % TOTAL;
                    self.ensure_visible();
                }
                VK_DOWN => {
                    self.at = (self.at + 1) % TOTAL;
                    self.ensure_visible();
                }
                VK_LEFT => match row_ref(self.at) {
                    RowRef::Item(i) => self.change(i, -1),
                    RowRef::Bind(j) => self.bind(j, None),
                    RowRef::Action(_) => {}
                },
                VK_RIGHT => match row_ref(self.at) {
                    RowRef::Item(i) => self.change(i, 1),
                    RowRef::Bind(j) => self.bind(j, None),
                    RowRef::Action(_) => {}
                },
                VK_RETURN => match row_ref(self.at) {
                    RowRef::Item(i) => self.change(i, 1),
                    RowRef::Bind(j) => {
                        self.capturing = Some(j);
                        CAPTURE.store(true, Ordering::Relaxed);
                        self.note = "PRESS THE NEW KEY. ESC KEEPS THE OLD ONE".to_owned();
                    }
                    RowRef::Action(a) => self.run_action(a, hwnd),
                },
                _ => {}
            }
            self.changed = true;
        }
    }

    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        if self.failed {
            return;
        }
        let open = Self::open();
        let line = if open { None } else { fps_line() };
        if !open && line.is_none() {
            self.layout = None;
            return;
        }
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let scale = (height / 540).max(1);
        if self.buffers.as_ref().is_none_or(|b| (b.format, b.scale) != (format, scale)) {
            std::mem::forget(self.buffers.take());
            self.buffers = Buffers::new(host, format, scale);
            self.failed = self.buffers.is_none();
            self.changed = true;
        }
        if self.painted != line {
            self.painted = line.clone();
            self.changed = true;
        }
        let styled = if self.changed {
            Some(line.as_ref().map_or_else(
                || self.styled_lines(),
                |l| l.split('\n').map(|s| (s.to_owned(), RowKind::Header)).collect(),
            ))
        } else {
            None
        };
        let Some(buffers) = &mut self.buffers else { return };
        if let Some(lines) = styled {
            self.changed = false;
            buffers.write(&lines);
        }
        let (w, h) = match &line {
            Some(l) => {
                let widest = l.split('\n').map(str::len).max().unwrap_or(0) as u32;
                let rows = l.split('\n').count() as u32;
                ((widest * CELL.0 + 2 * RIM) * scale, (rows * CELL.1 + 2 * RIM) * scale)
            }
            None => size(scale),
        };
        let (w, h) = (w.min(width), h.min(height));
        let (x, y) = if line.is_some() { (12, 12) } else { ((width - w) / 2, (height - h) / 2) };
        if open {
            self.layout = Some(MenuLayout {
                x,
                y,
                w,
                h,
                scale,
                back_w: width,
                back_h: height,
                first_row: self.scroll.min(TOTAL.saturating_sub(ROWS)),
            });
        } else {
            self.layout = None;
        }
        let list = &list.list;
        // SAFETY: an open list and live resources; the box lies within both.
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
                            Width: size(scale).0,
                            Height: size(scale).1,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybinds::control as bind;

    #[test]
    fn every_line_fits_and_every_character_has_a_picture() {
        let values = vec![String::new(); ITEMS.len() + BINDS.len()];
        let mut menu = Menu {
            started: values.clone(),
            boot: values.clone(),
            values,
            at: 0,
            scroll: 0,
            note: String::new(),
            changed: false,
            painted: None,
            buffers: None,
            failed: false,
            capturing: None,
            layout: None,
            was_lmb: false,
            was_rmb: false,
        };
        for at in 0..TOTAL {
            menu.at = at;
            menu.ensure_visible();
            menu.capturing = match row_ref(at) {
                RowRef::Bind(j) => Some(j),
                _ => None,
            };
            for (line, _) in menu.styled_lines() {
                assert!(line.len() <= COLUMNS as usize, "{line}");
                for c in line.bytes() {
                    assert_ne!(glyph(c.to_ascii_uppercase()), glyph(b'#'), "{line}: {}", c as char);
                }
            }
        }
    }

    #[test]
    fn values_cycle_apply_and_revert_cleanly() {
        let values: Vec<String> = ITEMS
            .iter()
            .map(|i| i.values[0].0.to_owned())
            .chain(BINDS.iter().map(|_| String::new()))
            .collect();
        let mut menu = Menu {
            started: values.clone(),
            boot: values.clone(),
            values,
            at: 0,
            scroll: 0,
            note: String::new(),
            changed: false,
            painted: None,
            buffers: None,
            failed: false,
            capturing: None,
            layout: None,
            was_lmb: false,
            was_rmb: false,
        };
        let n = ITEMS[0].values.len();
        for _ in 0..n {
            menu.change(0, 1);
        }
        assert_eq!(menu.values[0], ITEMS[0].values[0].0);
        menu.change(0, -1);
        assert_eq!(menu.values[0], ITEMS[0].values[n - 1].0);
        assert!(menu.has_unsaved());
        // Revert restores all staged values back to `started`.
        let null_hwnd = windows::Win32::Foundation::HWND(std::ptr::null_mut());
        menu.revert(null_hwnd);
        assert_eq!(menu.values[0], ITEMS[0].values[0].0);
        assert!(!menu.has_unsaved());
    }

    #[test]
    fn a_saved_key_reads_back_and_the_default_saves_as_unset() {
        assert_eq!(bound_key(bind::A, ""), BINDS[bind::A].default);
        assert_eq!(bound_key(bind::A, &keybinds::value(b'P')), b'P');
        assert_eq!(bound_key(bind::A, "nonsense"), BINDS[bind::A].default);
    }
}
