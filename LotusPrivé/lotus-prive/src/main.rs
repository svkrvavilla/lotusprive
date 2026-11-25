#![allow(unexpected_cfgs, deprecated, dead_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;
mod lotuscard;
mod server;
mod settings;
mod transcoder;
mod video_scanner;
#[cfg(test)]
mod tests;

#[cfg(target_os = "macos")]
use cocoa::appkit::NSWindowCollectionBehavior;
#[cfg(target_os = "macos")]
use cocoa::base::{id, BOOL, NO, YES};
use image::GenericImageView;
use ipc::{get_initialization_script, IpcMessage};
use muda::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
#[cfg(target_os = "macos")]
use objc::{msg_send, sel, sel_impl};
use server::HttpServer;
use settings::{load_settings, save_settings_async, Settings};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopBuilder},
    window::{Window, WindowBuilder},
};
use transcoder::Transcoder;
use tray_icon::{Icon as TrayIcon, TrayIconBuilder};
use wry::WebViewBuilder;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static BOUNDS_X: AtomicU64 = AtomicU64::new(0);
static BOUNDS_Y: AtomicU64 = AtomicU64::new(0);
static BOUNDS_W: AtomicU64 = AtomicU64::new(0);
static BOUNDS_H: AtomicU64 = AtomicU64::new(0);
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
static MENU_X: AtomicU64 = AtomicU64::new(0);
static MENU_Y: AtomicU64 = AtomicU64::new(0);
static MENU_W: AtomicU64 = AtomicU64::new(0);
static MENU_H: AtomicU64 = AtomicU64::new(0);
static DRAWER_OPEN: AtomicBool = AtomicBool::new(false);
static DRAWER_X: AtomicU64 = AtomicU64::new(0);
static DRAWER_Y: AtomicU64 = AtomicU64::new(0);
static DRAWER_W: AtomicU64 = AtomicU64::new(0);
static DRAWER_H: AtomicU64 = AtomicU64::new(0);
static IS_DRAGGING: AtomicBool = AtomicBool::new(false);
static DANCER_SLEEPING: AtomicBool = AtomicBool::new(false);

const NUM_SLICES: usize = 32;
static SLICES: std::sync::RwLock<[[f32; 2]; NUM_SLICES]> = std::sync::RwLock::new([[-1.0, -1.0]; NUM_SLICES]);
static CONTAINER_X: AtomicU64 = AtomicU64::new(0);
static CONTAINER_BOTTOM: AtomicU64 = AtomicU64::new(0);
static CONTAINER_W: AtomicU64 = AtomicU64::new(0);
static CONTAINER_H: AtomicU64 = AtomicU64::new(0);
static HAS_SLICES: AtomicBool = AtomicBool::new(false);
static MULTI_BOUNDS: std::sync::RwLock<Vec<[f64; 4]>> = std::sync::RwLock::new(Vec::new());

#[derive(Clone, Debug)]
struct DancerTarget {
    cx: f64,
    cb: f64,
    cw: f64,
    ch: f64,
    slices: [[f32; 2]; NUM_SLICES],
    has_slices: bool,
    fallback_bounds: [f64; 4],
}

static DANCER_TARGETS: std::sync::RwLock<Vec<DancerTarget>> = std::sync::RwLock::new(Vec::new());

#[cfg(target_os = "macos")]
use objc::runtime::{Class, Object, Sel};

#[cfg(target_os = "macos")]
extern "C" {
    fn class_getInstanceMethod(cls: *const Class, name: Sel) -> *mut std::ffi::c_void;
    fn method_setImplementation(m: *mut std::ffi::c_void, imp: *const ()) -> *const ();
    fn class_addMethod(
        cls: *mut Class,
        name: Sel,
        imp: *const (),
        types: *const std::os::raw::c_char,
    ) -> BOOL;
}

#[cfg(target_os = "macos")]
static mut ORIG_CAN_BECOME_KEY: *const () = std::ptr::null();
#[cfg(target_os = "macos")]
static mut ORIG_CAN_BECOME_MAIN: *const () = std::ptr::null();

#[cfg(target_os = "macos")]
extern "C" fn accepts_first_mouse(_this: &Object, _cmd: Sel, _event: id) -> BOOL {
    YES
}

#[cfg(target_os = "macos")]
extern "C" fn can_become_key_window(this: &Object, cmd: Sel) -> BOOL {
    // Only return YES if this is LotusPrivé's borderless overlay window (level 1000)
    let level: i64 = unsafe { msg_send![this, level] };
    if level == 1000 {
        YES
    } else {
        unsafe {
            if !ORIG_CAN_BECOME_KEY.is_null() {
                let orig: extern "C" fn(&Object, Sel) -> BOOL = std::mem::transmute(ORIG_CAN_BECOME_KEY);
                orig(this, cmd)
            } else {
                YES
            }
        }
    }
}

#[cfg(target_os = "macos")]
extern "C" fn can_become_main_window(this: &Object, cmd: Sel) -> BOOL {
    let level: i64 = unsafe { msg_send![this, level] };
    if level == 1000 {
        YES
    } else {
        unsafe {
            if !ORIG_CAN_BECOME_MAIN.is_null() {
                let orig: extern "C" fn(&Object, Sel) -> BOOL = std::mem::transmute(ORIG_CAN_BECOME_MAIN);
                orig(this, cmd)
            } else {
                YES
            }
        }
    }
}

#[derive(Debug, Clone)]
enum UserAppEvent {
    IpcFromMain(String),
    IpcFromLibrary(String),
    EvaluateScriptMain(String),
    EvaluateScriptLibrary(String),
    SetClickThrough(bool),
    #[cfg(all(unix, not(target_os = "macos")))]
    PollCursor,
    Quit,
}

static MAIN_WIN_X: AtomicU64 = AtomicU64::new(0);
static MAIN_WIN_Y: AtomicU64 = AtomicU64::new(0);
static MAIN_WIN_H: AtomicU64 = AtomicU64::new(0);
static MAIN_WIN_SCALE: AtomicU64 = AtomicU64::new(0x3FF0_0000_0000_0000); // 1.0_f64.to_bits()

fn set_overlay_click_through(window: &Window, ignore: bool) {
    #[cfg(target_os = "macos")]
    unsafe {
        use tao::platform::macos::WindowExtMacOS;
        let ns_window = window.ns_window() as id;
        let () = msg_send![ns_window, setIgnoresMouseEvents: if ignore { YES } else { NO }];
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window.set_ignore_cursor_events(ignore);
    }
}

fn is_cursor_over_interactive_region(x: f64, y: f64, primary_button_down: bool) -> bool {
    let is_dragging = IS_DRAGGING.load(Ordering::Relaxed) && primary_button_down;

    let over_dancer = if let Ok(targets) = DANCER_TARGETS.read() {
        if !targets.is_empty() {
            targets.iter().any(|d| {
                if d.has_slices && d.ch > 0.0 && d.cw > 0.0 {
                    if x >= d.cx && x <= (d.cx + d.cw) && y >= d.cb && y <= (d.cb + d.ch) {
                        let rel_y_from_bottom = (y - d.cb) / d.ch;
                        let rel_y_from_top = (1.0 - rel_y_from_bottom).clamp(0.0, 0.9999);
                        let slice_idx = (rel_y_from_top * (NUM_SLICES as f64)) as usize;
                        let [min_rel_x, max_rel_x] = d.slices[slice_idx];
                        if min_rel_x >= 0.0 && max_rel_x >= min_rel_x {
                            let slice_left = d.cx + (d.cw * ((min_rel_x - 0.02).max(0.0) as f64));
                            let slice_right = d.cx + (d.cw * ((max_rel_x + 0.02).min(1.0) as f64));
                            x >= slice_left && x <= slice_right
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    let (bx, by, bw, bh) = (
                        d.fallback_bounds[0],
                        d.fallback_bounds[1],
                        d.fallback_bounds[2],
                        d.fallback_bounds[3],
                    );
                    x >= bx && x <= (bx + bw) && y >= by && y <= (by + bh)
                }
            })
        } else if HAS_SLICES.load(Ordering::Relaxed) {
            let cx = f64::from_bits(CONTAINER_X.load(Ordering::Relaxed));
            let cb = f64::from_bits(CONTAINER_BOTTOM.load(Ordering::Relaxed));
            let cw = f64::from_bits(CONTAINER_W.load(Ordering::Relaxed));
            let ch = f64::from_bits(CONTAINER_H.load(Ordering::Relaxed));

            if x >= cx && x <= (cx + cw) && y >= cb && y <= (cb + ch) && ch > 0.0 && cw > 0.0 {
                let rel_y_from_bottom = (y - cb) / ch;
                let rel_y_from_top = (1.0 - rel_y_from_bottom).clamp(0.0, 0.9999);
                let slice_idx = (rel_y_from_top * (NUM_SLICES as f64)) as usize;

                if let Ok(slices_guard) = SLICES.read() {
                    let [min_rel_x, max_rel_x] = slices_guard[slice_idx];
                    if min_rel_x >= 0.0 && max_rel_x >= min_rel_x {
                        let slice_left = cx + (cw * ((min_rel_x - 0.02).max(0.0) as f64));
                        let slice_right = cx + (cw * ((max_rel_x + 0.02).min(1.0) as f64));
                        x >= slice_left && x <= slice_right
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            let bx = f64::from_bits(BOUNDS_X.load(Ordering::Relaxed));
            let by = f64::from_bits(BOUNDS_Y.load(Ordering::Relaxed));
            let bw = f64::from_bits(BOUNDS_W.load(Ordering::Relaxed));
            let bh = f64::from_bits(BOUNDS_H.load(Ordering::Relaxed));
            x >= bx && x <= (bx + bw) && y >= by && y <= (by + bh)
        }
    } else {
        false
    };

    let over_drawer = if DRAWER_OPEN.load(Ordering::Relaxed) {
        let dx = f64::from_bits(DRAWER_X.load(Ordering::Relaxed));
        let dy = f64::from_bits(DRAWER_Y.load(Ordering::Relaxed));
        let dw = f64::from_bits(DRAWER_W.load(Ordering::Relaxed));
        let dh = f64::from_bits(DRAWER_H.load(Ordering::Relaxed));
        x >= (dx - 12.0) && x <= (dx + dw + 12.0) && y >= (dy - 12.0) && y <= (dy + dh + 12.0)
    } else {
        false
    };

    is_dragging || MENU_OPEN.load(Ordering::Relaxed) || over_drawer || over_dancer
}

#[derive(Clone, Debug)]
pub struct ActiveBounds {
    pub x: f64,
    pub y_bottom: f64,
    pub width: f64,
    pub height: f64,
    pub menu_open: bool,
    pub is_dragging: bool,
}

fn get_app_root() -> PathBuf {
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            // 1. macOS .app bundle: Contents/MacOS -> Contents/Resources
            if let Some(contents_dir) = exe_dir.parent() {
                let resources_dir = contents_dir.join("Resources");
                if resources_dir.join("index.html").exists() {
                    return resources_dir;
                }
            }
            // 2. Windows / Linux portable bundle: side-by-side or ./resources
            if exe_dir.join("index.html").exists() {
                return exe_dir.to_path_buf();
            }
            let exe_resources = exe_dir.join("resources");
            if exe_resources.join("index.html").exists() {
                return exe_resources;
            }
            // 3. Linux AppImage / system layout: <prefix>/bin -> <prefix>/share/lotus-prive
            if let Some(prefix_dir) = exe_dir.parent() {
                let share_dir = prefix_dir.join("share").join("lotus-prive");
                if share_dir.join("index.html").exists() {
                    return share_dir;
                }
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for sys_dir in ["/usr/share/lotus-prive", "/usr/local/share/lotus-prive"] {
            let p = PathBuf::from(sys_dir);
            if p.join("index.html").exists() {
                return p;
            }
        }
    }

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("index.html").exists() {
        return cwd;
    }
    if let Some(parent) = cwd.parent() {
        if parent.join("index.html").exists() {
            return parent.to_path_buf();
        }
    }
    cwd
}

fn cache_subdir(name: &str) -> PathBuf {
    settings::get_app_cache_dir().join(name)
}

fn load_window_icon(app_root: &Path) -> Option<tao::window::Icon> {
    let candidates = [
        app_root.join("assets").join("app-icon-256.png"),
        app_root.join("assets").join("lotus-icon-dark.png"),
    ];
    for icon_path in candidates {
        if let Ok(img) = image::open(&icon_path) {
            let resized = if img.width() > 256 || img.height() > 256 {
                img.thumbnail(256, 256)
            } else {
                img
            };
            let rgba = resized.to_rgba8();
            let (w, h) = rgba.dimensions();
            if let Ok(icon) = tao::window::Icon::from_rgba(rgba.into_raw(), w, h) {
                return Some(icon);
            }
        }
    }
    None
}

fn dir_size_and_count(dir: &Path, delete_files: bool) -> (u64, usize) {
    let mut total_bytes = 0u64;
    let mut total_files = 0usize;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                if delete_files {
                    if std::fs::remove_file(&p).is_err() {
                        total_bytes += meta.len();
                        total_files += 1;
                    }
                } else {
                    total_bytes += meta.len();
                    total_files += 1;
                }
            }
        }
    }
    (total_bytes, total_files)
}

fn is_ffmpeg_available() -> bool {
    static FFMPEG_OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FFMPEG_OK.get_or_init(|| {
        let bin = transcoder::get_ffmpeg_bin();
        transcoder::new_quiet_command(&bin)
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

fn format_cache_stats(delete_files: bool) -> serde_json::Value {
    let (video_bytes, video_files) = dir_size_and_count(&cache_subdir("videos"), delete_files);
    let (thumb_bytes, thumb_files) = dir_size_and_count(&cache_subdir("thumbs"), delete_files);
    serde_json::json!({
        "videoCacheBytes": video_bytes,
        "thumbCacheBytes": thumb_bytes,
        "totalBytes": video_bytes + thumb_bytes,
        "totalFiles": video_files + thumb_files,
        "ffmpegAvailable": is_ffmpeg_available(),
    })
}

fn load_tray_icon(app_root: &Path) -> Option<TrayIcon> {
    let icon_path = app_root.join("assets").join("trayTemplate.png");
    if let Ok(img) = image::open(&icon_path) {
        let (width, height) = img.dimensions();
        let rgba = img.into_rgba8().into_raw();
        TrayIcon::from_rgba(rgba, width, height).ok()
    } else {
        None
    }
}

fn generate_jpeg_thumb_bytes(video_path: &Path) -> Option<Vec<u8>> {
    let tmp = std::env::temp_dir().join(format!(
        "lotuscard_thumb_{}_{}.jpg",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let ffmpeg_bin = transcoder::get_ffmpeg_bin();
    let status = transcoder::new_quiet_command(&ffmpeg_bin)
        .args(&[
            "-v", "error",
            "-ss", "0.5",
            "-i", &video_path.to_string_lossy(),
            "-vf", "scale=320:-1",
            "-vframes", "1",
            "-q:v", "3",
            "-y",
            &tmp.to_string_lossy(),
        ])
        .status();
    let bytes = if matches!(status, Ok(s) if s.success()) {
        std::fs::read(&tmp).ok()
    } else {
        None
    };
    let _ = std::fs::remove_file(&tmp);
    bytes
}

fn pack_video_to_lotuscard_helper(
    input_path: &Path,
    output_path: &Path,
    model_name: &str,
    costume: &str,
    studio: &str,
    transcoder: &Transcoder,
) -> Result<lotuscard::PackCardResult, String> {
    let thumb_bytes = generate_jpeg_thumb_bytes(input_path);
    let playable_path = transcoder
        .get_or_transcode(&input_path.to_string_lossy())
        .unwrap_or_else(|_| input_path.to_path_buf());
    let packed = lotuscard::pack_lotuscard(
        &playable_path,
        output_path,
        model_name,
        costume,
        studio,
        thumb_bytes.as_deref(),
    )?;
    lotuscard::register_card_license(lotuscard::CardLicenseRecord {
        card_id: packed.card_id.clone(),
        key_hex: packed.key_hex.clone(),
        model_name: if model_name.trim().is_empty() {
            "Lotus Dancer".to_string()
        } else {
            model_name.trim().to_string()
        },
        studio: if studio.trim().is_empty() {
            "LotusPrivé Licensed".to_string()
        } else {
            studio.trim().to_string()
        },
        issued_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        revoked: false,
    })?;
    Ok(packed)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--pack-card") {
        if args.len() < 4 {
            eprintln!("Usage: lotus-prive --pack-card <input_video> <output.lotuscard> [model_name] [costume] [studio]");
            std::process::exit(1);
        }
        let input = Path::new(&args[2]);
        let output = Path::new(&args[3]);
        let model = args.get(4).map(|s| s.as_str()).unwrap_or("");
        let costume = args.get(5).map(|s| s.as_str()).unwrap_or("");
        let studio = args.get(6).map(|s| s.as_str()).unwrap_or("LotusPrivé Licensed");
        let tc = Transcoder::new();
        match pack_video_to_lotuscard_helper(input, output, model, costume, studio, &tc) {
            Ok(res) => {
                println!("{}", serde_json::to_string_pretty(&res).unwrap());
                return;
            }
            Err(e) => {
                eprintln!("Error packing card: {}", e);
                std::process::exit(1);
            }
        }
    }

    let app_root = get_app_root();
    println!("Starting LotusPrivé Rust Edition from root: {:?}", app_root);

    let mut settings = load_settings();
    let transcoder = Arc::new(Transcoder::new());
    let initial_roots: Vec<PathBuf> = settings
        .get_all_folder_paths()
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let server = HttpServer::start(app_root.clone(), Arc::clone(&transcoder), initial_roots);
    let port = server.port();

    let event_loop: EventLoop<UserAppEvent> = EventLoopBuilder::<UserAppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // 1. Build Overlay Window (mainWindow)
    let primary_monitor = event_loop.primary_monitor();
    let initial_scale_factor = primary_monitor.as_ref().map(|m| m.scale_factor()).unwrap_or(1.0);
    let (screen_w, screen_h) = if let Some(ref m) = primary_monitor {
        let s = m.size().to_logical::<f64>(m.scale_factor());
        (s.width, s.height)
    } else {
        (1728.0, 1117.0)
    };
    MAIN_WIN_X.store(0.0_f64.to_bits(), Ordering::Relaxed);
    MAIN_WIN_Y.store(0.0_f64.to_bits(), Ordering::Relaxed);
    MAIN_WIN_H.store(screen_h.to_bits(), Ordering::Relaxed);
    MAIN_WIN_SCALE.store(initial_scale_factor.to_bits(), Ordering::Relaxed);

    #[allow(unused_mut)]
    let mut main_builder = WindowBuilder::new()
        .with_title("LotusPrivé")
        .with_inner_size(LogicalSize::new(screen_w, screen_h))
        .with_position(LogicalPosition::new(0.0, 0.0))
        .with_transparent(true)
        .with_decorations(false)
        .with_always_on_top(true)
        .with_resizable(false);

    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowBuilderExtWindows;
        main_builder = main_builder
            .with_skip_taskbar(true)
            .with_undecorated_shadow(false);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use tao::platform::unix::WindowBuilderExtUnix;
        main_builder = main_builder.with_skip_taskbar(true);
    }

    let main_window = main_builder
        .build(&event_loop)
        .expect("Failed to create main overlay window");
    main_window.set_focusable(true);
    main_window.set_visible_on_all_workspaces(true);
    #[cfg(not(target_os = "macos"))]
    let _ = main_window.set_ignore_cursor_events(true);

    // Configure macOS NSWindow attributes for overlay
    #[cfg(target_os = "macos")]
    unsafe {
        use tao::platform::macos::WindowExtMacOS;

        // 1. Explicitly load WebKit bundle into the process FIRST so WKWebView and all its classes exist
        if let Some(bundle_cls) = Class::get("NSBundle") {
            let webkit_path: id = msg_send![
                Class::get("NSString").unwrap(),
                stringWithUTF8String: b"/System/Library/Frameworks/WebKit.framework\0".as_ptr()
            ];
            let bundle: id = msg_send![bundle_cls, bundleWithPath: webkit_path];
            if !bundle.is_null() {
                let () = msg_send![bundle, load];
            }
        }

        let sel_first_mouse = sel!(acceptsFirstMouse:);
        let types_first_mouse = std::ffi::CString::new("c@:@").unwrap();

        // Scope strictly to WebKit view hierarchy (do not swizzle base NSView process-wide)
        for class_name in &["WKWebView", "WKFlippedView"] {
            if let Some(cls) = Class::get(class_name) {
                if class_addMethod(
                    cls as *const _ as *mut _,
                    sel_first_mouse,
                    accepts_first_mouse as *const (),
                    types_first_mouse.as_ptr(),
                ) == NO {
                    let m = class_getInstanceMethod(cls as *const _, sel_first_mouse);
                    if !m.is_null() {
                        method_setImplementation(m, accepts_first_mouse as *const ());
                    }
                }
            }
        }

        let sel_can_become_key = sel!(canBecomeKeyWindow);
        let types_can_become_key = std::ffi::CString::new("c@:").unwrap();
        // Scope strictly to TaoWindow and preserve the original implementation for non-overlay windows
        if let Some(cls) = Class::get("TaoWindow") {
            let m = class_getInstanceMethod(cls as *const _, sel_can_become_key);
            if !m.is_null() {
                ORIG_CAN_BECOME_KEY = method_setImplementation(m, can_become_key_window as *const ());
            } else {
                let _ = class_addMethod(
                    cls as *const _ as *mut _,
                    sel_can_become_key,
                    can_become_key_window as *const (),
                    types_can_become_key.as_ptr(),
                );
            }
        }

        let sel_can_become_main = sel!(canBecomeMainWindow);
        if let Some(cls) = Class::get("TaoWindow") {
            let m = class_getInstanceMethod(cls as *const _, sel_can_become_main);
            if !m.is_null() {
                ORIG_CAN_BECOME_MAIN = method_setImplementation(m, can_become_main_window as *const ());
            } else {
                let _ = class_addMethod(
                    cls as *const _ as *mut _,
                    sel_can_become_main,
                    can_become_main_window as *const (),
                    types_can_become_key.as_ptr(),
                );
            }
        }

        let ns_window = main_window.ns_window() as id;
        // Disable App Nap & Stage Manager background media/timer throttling
        if let Some(ud_cls) = Class::get("NSUserDefaults") {
            let defaults: id = msg_send![ud_cls, standardUserDefaults];
            let key: id = msg_send![
                Class::get("NSString").unwrap(),
                stringWithUTF8String: b"NSAppSleepDisabled\0".as_ptr()
            ];
            let () = msg_send![defaults, setBool: YES forKey: key];
        }
        if let Some(pi_cls) = Class::get("NSProcessInfo") {
            let pi: id = msg_send![pi_cls, processInfo];
            let reason: id = msg_send![
                Class::get("NSString").unwrap(),
                stringWithUTF8String: b"LotusPrive Live Desktop Dancer Playback\0".as_ptr()
            ];
            // NSActivityUserInitiated (0x00FFFFFF) | NSActivityLatencyCritical (0xFF00000000)
            let opts: u64 = 0x00FF_FFFF | 0xFF00_0000_00;
            let activity: id = msg_send![pi, beginActivityWithOptions: opts reason: reason];
            if !activity.is_null() {
                let _: id = msg_send![activity, retain];
            }
        }
        // NSScreenSaverWindowLevel = 1000
        let () = msg_send![ns_window, setLevel: 1000];
        // CanJoinAllSpaces | FullScreenAuxiliary | Stationary | IgnoresCycle (prevents Stage Manager app-switch occlusion/throttling)
        let behavior = NSWindowCollectionBehavior::NSWindowCollectionBehaviorCanJoinAllSpaces.bits()
            | NSWindowCollectionBehavior::NSWindowCollectionBehaviorFullScreenAuxiliary.bits()
            | NSWindowCollectionBehavior::NSWindowCollectionBehaviorStationary.bits()
            | NSWindowCollectionBehavior::NSWindowCollectionBehaviorIgnoresCycle.bits();
        let () = msg_send![ns_window, setCollectionBehavior: behavior];
        let () = msg_send![ns_window, setHidesOnDeactivate: NO];
        let () = msg_send![ns_window, setCanHide: NO];
        let () = msg_send![ns_window, setHasShadow: NO];
        let () = msg_send![ns_window, setAcceptsMouseMovedEvents: YES];
        let () = msg_send![ns_window, setIgnoresMouseEvents: YES];
    }

    let initial_dancer_x = (screen_w - 350.0).max(50.0) / 2.0;
    // Initial conservative bounding box (centered silhouette) so startup never captures screen
    BOUNDS_X.store((initial_dancer_x + 105.0).to_bits(), Ordering::Relaxed);
    BOUNDS_Y.store(0.0_f64.to_bits(), Ordering::Relaxed);
    BOUNDS_W.store(140.0_f64.to_bits(), Ordering::Relaxed);
    BOUNDS_H.store(520.0_f64.to_bits(), Ordering::Relaxed);

    // Global cursor tracking: pass clicks through outside dancer, capture clicks over dancer
    let proxy_tracker = proxy.clone();
    std::thread::spawn(move || {
        let mut currently_ignoring = true;
        #[cfg(target_os = "windows")]
        #[repr(C)]
        struct WinPoint {
            x: i32,
            y: i32,
        }
        #[cfg(target_os = "windows")]
        #[link(name = "user32")]
        extern "system" {
            fn GetCursorPos(lp_point: *mut WinPoint) -> i32;
            fn GetAsyncKeyState(v_key: i32) -> i16;
        }

        loop {
            std::thread::sleep(std::time::Duration::from_millis(8));
            #[cfg(target_os = "macos")]
            {
                // If dancer is sleeping/engine off, ALWAYS pass clicks through immediately!
                if DANCER_SLEEPING.load(Ordering::Relaxed) {
                    if !currently_ignoring {
                        currently_ignoring = true;
                        let _ = proxy_tracker.send_event(UserAppEvent::SetClickThrough(true));
                    }
                    continue;
                }

                // FAIL-SAFE: If no mouse buttons are held down, dragging CANNOT be active
                let mouse_buttons: usize = unsafe {
                    msg_send![objc::class!(NSEvent), pressedMouseButtons]
                };
                if mouse_buttons == 0 {
                    IS_DRAGGING.store(false, Ordering::Relaxed);
                }

                let pt: cocoa::foundation::NSPoint = unsafe {
                    msg_send![objc::class!(NSEvent), mouseLocation]
                };
                let should_ignore =
                    !is_cursor_over_interactive_region(pt.x, pt.y, (mouse_buttons & 1) != 0);

                if should_ignore != currently_ignoring {
                    currently_ignoring = should_ignore;
                    let _ = proxy_tracker.send_event(UserAppEvent::SetClickThrough(should_ignore));
                }
            }

            #[cfg(target_os = "windows")]
            {
                if DANCER_SLEEPING.load(Ordering::Relaxed) {
                    if !currently_ignoring {
                        currently_ignoring = true;
                        let _ = proxy_tracker.send_event(UserAppEvent::SetClickThrough(true));
                    }
                    continue;
                }

                const VK_LBUTTON: i32 = 0x01;
                let left_down = unsafe { GetAsyncKeyState(VK_LBUTTON) < 0 };
                if !left_down {
                    IS_DRAGGING.store(false, Ordering::Relaxed);
                }

                let mut pt = WinPoint { x: 0, y: 0 };
                if unsafe { GetCursorPos(&mut pt) } != 0 {
                    let scale = f64::from_bits(MAIN_WIN_SCALE.load(Ordering::Relaxed)).max(0.5);
                    let win_x = f64::from_bits(MAIN_WIN_X.load(Ordering::Relaxed));
                    let win_y = f64::from_bits(MAIN_WIN_Y.load(Ordering::Relaxed));
                    let win_h = f64::from_bits(MAIN_WIN_H.load(Ordering::Relaxed));

                    let lx = (pt.x as f64) / scale - win_x;
                    let ly_bottom = win_h - ((pt.y as f64) / scale - win_y);

                    let should_ignore = !is_cursor_over_interactive_region(lx, ly_bottom, left_down);
                    if should_ignore != currently_ignoring {
                        currently_ignoring = should_ignore;
                        let _ = proxy_tracker.send_event(UserAppEvent::SetClickThrough(should_ignore));
                    }
                }
            }

            #[cfg(all(unix, not(target_os = "macos")))]
            {
                std::thread::sleep(std::time::Duration::from_millis(8));
                let _ = currently_ignoring;
                let _ = proxy_tracker.send_event(UserAppEvent::PollCursor);
            }
        }
    });

    let proxy_main = proxy.clone();
    let main_init_script = get_initialization_script(server.session_token());
    let main_webview = WebViewBuilder::new()
        .with_transparent(true)
        .with_background_color((0, 0, 0, 0))
        .with_autoplay(true)
        .with_initialization_script(&main_init_script)
        .with_ipc_handler(move |msg| {
            let _ = proxy_main.send_event(UserAppEvent::IpcFromMain(msg.body().clone()));
        })
        .with_url(&format!("http://127.0.0.1:{}/index.html", port))
        .build(&main_window)
        .expect("Failed to create main webview");

    // Recursively patch acceptsFirstMouse across the entire created NSView tree
    #[cfg(target_os = "macos")]
    unsafe {
        use cocoa::base::BOOL;
        use objc::runtime::{Class, Object, Sel};
        use tao::platform::macos::WindowExtMacOS;

        extern "C" fn accepts_first_mouse_view(_this: &Object, _cmd: Sel, _event: id) -> BOOL {
            YES
        }

        let sel_first_mouse = sel!(acceptsFirstMouse:);
        let types = std::ffi::CString::new("c@:@").unwrap();

        unsafe fn patch_view_tree(v: id, sel: Sel, imp: *const (), types_ptr: *const std::os::raw::c_char) {
            if v.is_null() { return; }
            let cls: *const Class = msg_send![v, class];
            if class_addMethod(cls as *mut _, sel, imp, types_ptr) == NO {
                let m = class_getInstanceMethod(cls, sel);
                if !m.is_null() {
                    method_setImplementation(m, imp);
                }
            }
            let subviews: id = msg_send![v, subviews];
            if !subviews.is_null() {
                let count: usize = msg_send![subviews, count];
                for i in 0..count {
                    let sub: id = msg_send![subviews, objectAtIndex: i];
                    patch_view_tree(sub, sel, imp, types_ptr);
                }
            }
        }

        let ns_window = main_window.ns_window() as id;
        let content_view: id = msg_send![ns_window, contentView];
        patch_view_tree(content_view, sel_first_mouse, accepts_first_mouse_view as *const (), types.as_ptr());
    }

    // 3. System Tray Menu with Muda
    let tray_menu = Menu::new();
    let item_model_title = MenuItem::with_id("model_title", "● LotusPrivé: Loading...", false, None);
    let item_open_lib = MenuItem::with_id("open_lib", "Open LotusPrivé Library & Settings...", true, None);
    let item_play_pause = MenuItem::with_id("play_pause", "Play / Pause", true, None);
    let item_next = MenuItem::with_id("next", "Next Dancer", true, None);
    let item_prev = MenuItem::with_id("prev", "Previous Dancer", true, None);
    let item_floor_snap = CheckMenuItem::with_id(
        "floor_snap",
        "Floor Snapping (Stay on Bottom)",
        true,
        settings.floor_snap,
        None,
    );
    let item_dock_snap = CheckMenuItem::with_id(
        "toggle_dock_snap",
        if cfg!(target_os = "macos") {
            "Snap Above macOS Dock"
        } else {
            "Snap Above Taskbar / Dock"
        },
        true,
        settings.dock_snap,
        None,
    );
    let item_snap_now = MenuItem::with_id("snap_now", "Snap to Floor Now", true, None);
    let item_shuffle = CheckMenuItem::with_id(
        "toggle_shuffle",
        "Shuffle Playback",
        true,
        settings.shuffle,
        None,
    );
    let item_scrubber = CheckMenuItem::with_id(
        "toggle_scrubber",
        "Show Playback Scrubber & HUD",
        true,
        settings.show_scrubber,
        None,
    );
    let item_stealth = MenuItem::with_id(
        "stealth_mode",
        if cfg!(target_os = "macos") {
            "Stealth Mode / Boss Key (Cmd+Shift+H)"
        } else {
            "Stealth Mode / Boss Key (Ctrl+Shift+H)"
        },
        true,
        None,
    );

    let scale_submenu = Submenu::new("Scale Preset", true);
    let item_scale_50 = MenuItem::with_id("scale_50", "50%", true, None);
    let item_scale_75 = MenuItem::with_id("scale_75", "75%", true, None);
    let item_scale_100 = MenuItem::with_id("scale_100", "100% (Normal)", true, None);
    let item_scale_130 = MenuItem::with_id("scale_130", "130% (Large)", true, None);
    let item_scale_160 = MenuItem::with_id("scale_160", "160% (Extra Large)", true, None);
    let item_scale_200 = MenuItem::with_id("scale_200", "200% (Double)", true, None);

    let _ = scale_submenu.append(&item_scale_50);
    let _ = scale_submenu.append(&item_scale_75);
    let _ = scale_submenu.append(&item_scale_100);
    let _ = scale_submenu.append(&item_scale_130);
    let _ = scale_submenu.append(&item_scale_160);
    let _ = scale_submenu.append(&item_scale_200);

    let item_quit = MenuItem::with_id("quit", "Quit LotusPrivé", true, None);

    let _ = tray_menu.append(&item_model_title);
    let _ = tray_menu.append(&item_open_lib);
    let _ = tray_menu.append(&PredefinedMenuItem::separator());
    let _ = tray_menu.append(&item_play_pause);
    let _ = tray_menu.append(&item_next);
    let _ = tray_menu.append(&item_prev);
    let _ = tray_menu.append(&item_shuffle);
    let _ = tray_menu.append(&PredefinedMenuItem::separator());
    let _ = tray_menu.append(&item_scrubber);
    let _ = tray_menu.append(&item_stealth);
    let _ = tray_menu.append(&PredefinedMenuItem::separator());
    let _ = tray_menu.append(&item_floor_snap);
    let _ = tray_menu.append(&item_dock_snap);
    let _ = tray_menu.append(&item_snap_now);
    let _ = tray_menu.append(&PredefinedMenuItem::separator());
    let _ = tray_menu.append(&scale_submenu);
    let _ = tray_menu.append(&PredefinedMenuItem::separator());
    let _ = tray_menu.append(&item_quit);

    let _tray = if let Some(icon) = load_tray_icon(&app_root) {
        TrayIconBuilder::new()
            .with_menu(Box::new(tray_menu))
            .with_tooltip("LotusPrivé")
            .with_icon(icon)
            .build()
            .ok()
    } else {
        None
    };

    #[cfg(target_os = "macos")]
    let _app_menu = {
        let app_menu = Menu::new();
        let app_submenu = Submenu::new("LotusPrivé", true);
        let item_about = MenuItem::with_id("about", "About LotusPrivé", true, None);
        let item_pref = MenuItem::with_id(
            "open_lib",
            "Settings & Models...",
            true,
            Some(muda::accelerator::Accelerator::new(
                muda::accelerator::Modifiers::SUPER,
                muda::accelerator::Code::Comma,
            )),
        );
        let item_app_quit = MenuItem::with_id("quit", "Quit LotusPrivé", true, None);
        let _ = app_submenu.append(&item_about);
        let _ = app_submenu.append(&PredefinedMenuItem::separator());
        let _ = app_submenu.append(&item_pref);
        let _ = app_submenu.append(&PredefinedMenuItem::separator());
        let _ = app_submenu.append(&item_app_quit);
        let _ = app_menu.append(&app_submenu);
        let _ = app_menu.init_for_nsapp();
        app_menu
    };

    let main_window_id = main_window.id();
    let mut library: Option<(Window, wry::WebView)> = None;

    let mut current_model_name = "Loading...".to_string();

    let menu_channel = muda::MenuEvent::receiver();

    let app_root_loop = app_root.clone();
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut linux_ignoring = true;

    println!("LotusPrivé initialized successfully! Running event loop...");

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;

        if library.is_none() {
            let (lib_win, _) = ensure_library(&mut library, target, &proxy, &server, &app_root_loop);
            lib_win.set_visible(true);
            lib_win.set_focus();
        }

        // Process menu clicks from System Tray
        while let Ok(menu_event) = menu_channel.try_recv() {
            match menu_event.id.0.as_str() {
                "open_lib" => {
                    let (lib_win, lib_wv) = ensure_library(&mut library, target, &proxy, &server, &app_root_loop);
                    lib_win.set_visible(true);
                    lib_win.set_focus();
                    let _ = lib_wv.evaluate_script("window.__lotus_emit_event('switch-tab', 'models');");
                }
                "play_pause" => {
                    let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-play-pause');");
                }
                "next" => {
                    let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-next');");
                }
                "prev" => {
                    let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-prev');");
                }
                "snap_now" => {
                    let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-snap-floor');");
                }
                "floor_snap" => {
                    settings.floor_snap = !settings.floor_snap;
                    save_settings_async(settings.clone());
                    item_floor_snap.set_checked(settings.floor_snap);
                    let val = settings.floor_snap;
                    let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-floor-snap', {});", val));
                    if let Some((_, ref wv)) = library {
                        let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ floorSnap: {} }});", val));
                    }
                }
                "toggle_dock_snap" => {
                    settings.dock_snap = !settings.dock_snap;
                    save_settings_async(settings.clone());
                    item_dock_snap.set_checked(settings.dock_snap);
                    let val = settings.dock_snap;
                    let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-dock-snap', {});", val));
                    if let Some((_, ref wv)) = library {
                        let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ dockSnap: {} }});", val));
                    }
                }
                "toggle_shuffle" => {
                    settings.shuffle = !settings.shuffle;
                    save_settings_async(settings.clone());
                    item_shuffle.set_checked(settings.shuffle);
                    let val = settings.shuffle;
                    let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-shuffle', {});", val));
                    if let Some((_, ref wv)) = library {
                        let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ shuffle: {} }});", val));
                    }
                }
                "toggle_scrubber" => {
                    settings.show_scrubber = !settings.show_scrubber;
                    save_settings_async(settings.clone());
                    item_scrubber.set_checked(settings.show_scrubber);
                    let val = settings.show_scrubber;
                    let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-show-scrubber', {});", val));
                    if let Some((_, ref wv)) = library {
                        let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ showScrubber: {} }});", val));
                    }
                }
                "stealth_mode" => {
                    let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-stealth');");
                }
                "scale_50" => apply_scale(0.5, &mut settings, &main_webview, library.as_ref().map(|(_, wv)| wv)),
                "scale_75" => apply_scale(0.75, &mut settings, &main_webview, library.as_ref().map(|(_, wv)| wv)),
                "scale_100" => apply_scale(1.0, &mut settings, &main_webview, library.as_ref().map(|(_, wv)| wv)),
                "scale_130" => apply_scale(1.3, &mut settings, &main_webview, library.as_ref().map(|(_, wv)| wv)),
                "scale_160" => apply_scale(1.6, &mut settings, &main_webview, library.as_ref().map(|(_, wv)| wv)),
                "scale_200" => apply_scale(2.0, &mut settings, &main_webview, library.as_ref().map(|(_, wv)| wv)),
                "quit" => {
                    let _ = settings::shutdown_settings_writer();
                    *control_flow = ControlFlow::Exit;
                }
                _ => {}
            }
        }

        match event {
            Event::UserEvent(user_event) => match user_event {
                UserAppEvent::SetClickThrough(ignore) => {
                    set_overlay_click_through(&main_window, ignore);
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                UserAppEvent::PollCursor => {
                    if DANCER_SLEEPING.load(Ordering::Relaxed) {
                        if !linux_ignoring {
                            linux_ignoring = true;
                            set_overlay_click_through(&main_window, true);
                        }
                    } else if let Ok(pos) = main_window.cursor_position() {
                        let scale = main_window.scale_factor().max(0.5);
                        let win_pos = main_window
                            .outer_position()
                            .map(|p| p.to_logical::<f64>(scale))
                            .unwrap_or(LogicalPosition::new(0.0, 0.0));
                        let win_size = main_window.inner_size().to_logical::<f64>(scale);
                        let lx = (pos.x / scale) - win_pos.x;
                        let ly_bottom = win_size.height - ((pos.y / scale) - win_pos.y);
                        let should_ignore = !is_cursor_over_interactive_region(lx, ly_bottom, true);
                        if should_ignore != linux_ignoring {
                            linux_ignoring = should_ignore;
                            set_overlay_click_through(&main_window, should_ignore);
                        }
                    }
                }
                UserAppEvent::EvaluateScriptMain(script) => {
                    let _ = main_webview.evaluate_script(&script);
                }
                UserAppEvent::EvaluateScriptLibrary(script) => {
                    if let Some((_, ref wv)) = library {
                        let _ = wv.evaluate_script(&script);
                    }
                }
                UserAppEvent::IpcFromMain(msg_str) => {
                    handle_ipc_message(
                        &msg_str,
                        true,
                        &mut settings,
                        &main_window,
                        &main_webview,
                        &mut library,
                        target,
                        &proxy,
                        &server,
                        &app_root_loop,
                        &transcoder,
                        &mut current_model_name,
                        &item_model_title,
                        &item_floor_snap,
                        &item_dock_snap,
                        &item_shuffle,
                        &item_scrubber,
                        control_flow,
                    );
                }
                UserAppEvent::IpcFromLibrary(msg_str) => {
                    handle_ipc_message(
                        &msg_str,
                        false,
                        &mut settings,
                        &main_window,
                        &main_webview,
                        &mut library,
                        target,
                        &proxy,
                        &server,
                        &app_root_loop,
                        &transcoder,
                        &mut current_model_name,
                        &item_model_title,
                        &item_floor_snap,
                        &item_dock_snap,
                        &item_shuffle,
                        &item_scrubber,
                        control_flow,
                    );
                }
                UserAppEvent::Quit => {
                    *control_flow = ControlFlow::Exit;
                }
            },

            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some((ref win, _)) = library {
                    if window_id == win.id() {
                        win.set_visible(false);
                        return;
                    }
                }
                if window_id == main_window_id {
                    *control_flow = ControlFlow::Exit;
                }
            }

            Event::LoopDestroyed => {
                let _ = settings::shutdown_settings_writer();
            }

            _ => {}
        }
    });
}

fn ensure_library<'a>(
    library: &'a mut Option<(Window, wry::WebView)>,
    target: &tao::event_loop::EventLoopWindowTarget<UserAppEvent>,
    proxy: &tao::event_loop::EventLoopProxy<UserAppEvent>,
    server: &HttpServer,
    app_root: &Path,
) -> &'a (Window, wry::WebView) {
    if library.is_none() {
        #[allow(unused_mut)]
        let mut win_builder = WindowBuilder::new()
            .with_title("LotusPrivé")
            .with_inner_size(LogicalSize::new(1240.0, 840.0))
            .with_min_inner_size(LogicalSize::new(960.0, 680.0))
            .with_transparent(true)
            .with_decorations(false)
            .with_resizable(true)
            .with_visible(true)
            .with_window_icon(load_window_icon(app_root));

        #[cfg(target_os = "windows")]
        {
            use tao::platform::windows::WindowBuilderExtWindows;
            win_builder = win_builder.with_undecorated_shadow(false);
        }

        let win = win_builder
            .build(target)
            .expect("Failed to create library window");

        #[cfg(target_os = "macos")]
        unsafe {
            use tao::platform::macos::WindowExtMacOS;
            let ns_win = win.ns_window() as id;
            let () = msg_send![ns_win, setOpaque: NO];
            let clear_color: id = msg_send![Class::get("NSColor").unwrap(), clearColor];
            let () = msg_send![ns_win, setBackgroundColor: clear_color];
            let () = msg_send![ns_win, setHasShadow: NO];

            // Crucial: Do NOT call setAppearance: dark_appearance here, as it forces
            // AppKit to render a translucent dark aqua window frame across the entire rectangle.
        }

        let proxy_lib = proxy.clone();
        let lib_init_script = get_initialization_script(server.session_token());
        let wv = WebViewBuilder::new()
            .with_transparent(true)
            .with_autoplay(true)
            .with_background_color((0, 0, 0, 0))
            .with_initialization_script(&lib_init_script)
            .with_ipc_handler(move |msg| {
                let _ = proxy_lib.send_event(UserAppEvent::IpcFromLibrary(msg.body().clone()));
            })
            .with_url(&format!("http://127.0.0.1:{}/library.html", server.port()))
            .build(&win)
            .expect("Failed to create library webview");

        #[cfg(target_os = "macos")]
        unsafe {
            use tao::platform::macos::WindowExtMacOS;
            let ns_win = win.ns_window() as id;
            let clear_color: id = msg_send![Class::get("NSColor").unwrap(), clearColor];
            let content_view: id = msg_send![ns_win, contentView];
            if !content_view.is_null() {
                let subviews: id = msg_send![content_view, subviews];
                if !subviews.is_null() {
                    let count: usize = msg_send![subviews, count];
                    for i in 0..count {
                        let sub: id = msg_send![subviews, objectAtIndex: i];
                        let no: id = msg_send![Class::get("NSNumber").unwrap(), numberWithBool: NO];
                        let draws_bg_key: id = msg_send![
                            Class::get("NSString").unwrap(),
                            stringWithUTF8String: b"drawsBackground\0".as_ptr()
                        ];
                        let () = msg_send![sub, setValue: no forKey: draws_bg_key];
                        let sel_under_page = sel!(setUnderPageBackgroundColor:);
                        if msg_send![sub, respondsToSelector: sel_under_page] {
                            let () = msg_send![sub, setUnderPageBackgroundColor: clear_color];
                        }
                    }
                }
            }
        }

        *library = Some((win, wv));
    }
    library.as_ref().unwrap()
}

fn apply_scale(
    scale: f64,
    settings: &mut Settings,
    main_webview: &wry::WebView,
    library_webview: Option<&wry::WebView>,
) {
    let clamped = scale.max(0.05).min(2.2);
    settings.scale = clamped;
    save_settings_async(settings.clone());
    let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-scale', {});", clamped));
    if let Some(lw) = library_webview {
        let _ = lw.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ scale: {} }});", clamped));
    }
}

#[cfg(target_os = "macos")]
static LIB_RESTORE_FRAME: std::sync::Mutex<Option<(f64, f64, f64, f64)>> = std::sync::Mutex::new(None);

fn handle_ipc_message(
    msg_str: &str,
    is_main: bool,
    settings: &mut Settings,
    main_window: &Window,
    main_webview: &wry::WebView,
    library: &mut Option<(Window, wry::WebView)>,
    target: &tao::event_loop::EventLoopWindowTarget<UserAppEvent>,
    proxy: &tao::event_loop::EventLoopProxy<UserAppEvent>,
    server: &HttpServer,
    app_root: &Path,
    _transcoder: &Arc<Transcoder>,
    current_model_name: &mut String,
    item_model_title: &MenuItem,
    item_floor_snap: &CheckMenuItem,
    item_dock_snap: &CheckMenuItem,
    item_shuffle: &CheckMenuItem,
    item_scrubber: &CheckMenuItem,
    control_flow: &mut ControlFlow,
) {
    let msg: IpcMessage = match serde_json::from_str(msg_str) {
        Ok(m) => m,
        Err(_) => return,
    };

    let target_webview = if is_main {
        main_webview
    } else {
        match library {
            Some((_, ref wv)) => wv,
            None => return,
        }
    };

    if msg.channel == "log-console" {
        let tag = if is_main { "[Main/Dancer]" } else { "[Library]" };
        println!("{} {:?}", tag, msg.args);
        return;
    }

    match msg.channel.as_str() {
        // --- INVOKES ---
        "get-settings" => {
            if let Some(id) = msg.id {
                let json = serde_json::to_string(settings).unwrap_or_else(|_| "{}".into());
                let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, json);
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "get-cache-stats" => {
            if let Some(id) = msg.id {
                let stats = format_cache_stats(false);
                let json = serde_json::to_string(&stats).unwrap_or_else(|_| "{}".into());
                let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, json);
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "clear-cache" => {
            if let Some(id) = msg.id {
                let stats = format_cache_stats(true);
                let json = serde_json::to_string(&stats).unwrap_or_else(|_| "{}".into());
                let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, json);
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "get-card-licenses" => {
            if let Some(id) = msg.id {
                let list = lotuscard::list_key_records();
                let json = serde_json::to_string(&list).unwrap_or_else(|_| "[]".into());
                let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, json);
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "set-card-revoked" => {
            if let Some(id) = msg.id {
                let card_id = msg.args.get(0).and_then(|v| v.as_str()).unwrap_or("");
                let revoked = msg.args.get(1).and_then(|v| v.as_bool()).unwrap_or(false);
                let resp_json = match lotuscard::set_card_revoked(card_id, revoked) {
                    Ok(list) => serde_json::json!({ "success": true, "licenses": list }),
                    Err(e) => serde_json::json!({ "success": false, "error": e }),
                };
                let script = format!(
                    "window.__lotus_resolve_invoke('{}', {}, null);",
                    id,
                    resp_json.to_string()
                );
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "pack-lotuscard" => {
            if let Some(id) = msg.id {
                let input_str = msg.args.get(0).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let model_name = msg.args.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let costume = msg.args.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let studio = msg.args.get(3).and_then(|v| v.as_str()).unwrap_or("LotusPrivé Licensed").to_string();

                let input_path = if input_str.is_empty() {
                    rfd::FileDialog::new()
                        .add_filter("Video Files", &["webm", "mov", "mp4", "m4v"])
                        .pick_file()
                } else {
                    Some(PathBuf::from(&input_str))
                };

                if let Some(in_p) = input_path {
                    let default_name = in_p
                        .file_stem()
                        .map(|s| format!("{}.lotuscard", s.to_string_lossy()))
                        .unwrap_or_else(|| "card.lotuscard".to_string());
                    let out_p = in_p.parent().unwrap_or_else(|| Path::new(".")).join(default_name);
                    let tc_clone = Arc::clone(_transcoder);
                    let proxy_bg = proxy.clone();
                    let is_main_target = is_main;

                    std::thread::spawn(move || {
                        let resolved_model = if model_name.is_empty() {
                            in_p.file_stem()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| "Lotus Dancer".to_string())
                        } else {
                            model_name
                        };
                        let resp_json = match pack_video_to_lotuscard_helper(
                            &in_p,
                            &out_p,
                            &resolved_model,
                            &costume,
                            &studio,
                            &tc_clone,
                        ) {
                            Ok(res) => serde_json::json!({
                                "success": true,
                                "card": res,
                                "licenses": lotuscard::list_key_records(),
                            }),
                            Err(e) => serde_json::json!({ "success": false, "error": e }),
                        };
                        let script = format!(
                            "window.__lotus_resolve_invoke('{}', {}, null);",
                            id,
                            resp_json.to_string()
                        );
                        if is_main_target {
                            let _ = proxy_bg.send_event(UserAppEvent::EvaluateScriptMain(script));
                        } else {
                            let _ = proxy_bg.send_event(UserAppEvent::EvaluateScriptLibrary(script));
                        }
                    });
                } else {
                    let script = format!(
                        "window.__lotus_resolve_invoke('{}', {{\"success\":false,\"cancelled\":true}}, null);",
                        id
                    );
                    let _ = target_webview.evaluate_script(&script);
                }
            }
        }

        "get-videos" => {
            if let Some(id) = msg.id {
                let folders = settings.get_all_folder_paths();
                let proxy_bg = proxy.clone();
                let is_main_target = is_main;
                std::thread::spawn(move || {
                    let scan_result = video_scanner::scan_videos_multiple(&folders);
                    let json = serde_json::to_string(&scan_result).unwrap_or_else(|_| "{}".into());
                    let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, json);
                    if is_main_target {
                        let _ = proxy_bg.send_event(UserAppEvent::EvaluateScriptMain(script));
                    } else {
                        let _ = proxy_bg.send_event(UserAppEvent::EvaluateScriptLibrary(script));
                    }
                });
            }
        }

        "select-library-folder" => {
            let picked = rfd::FileDialog::new()
                .set_title("Add Folders with Transparent WebM Videos")
                .pick_folders();

            if let Some(folder_paths) = picked {
                if !folder_paths.is_empty() {
                    let mut current_folders = settings.get_all_folder_paths();
                    for p in folder_paths {
                        server.add_allowed_root(p.clone());
                        let s = p.to_string_lossy().to_string();
                        if !current_folders.contains(&s) {
                            current_folders.push(s);
                        }
                    }
                    settings.set_folder_paths(current_folders.clone());
                    save_settings_async(settings.clone());

                    let _ = main_webview.evaluate_script("window.__lotus_emit_event('reload-videos');");

                    if let Some(id) = msg.id {
                        let result_json = serde_json::json!({
                            "success": true,
                            "folders": current_folders,
                            "folder": current_folders.first().cloned().unwrap_or_default()
                        })
                        .to_string();
                        let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, result_json);
                        let _ = target_webview.evaluate_script(&script);
                    }
                } else if let Some(id) = msg.id {
                    let result_json = serde_json::json!({ "canceled": true }).to_string();
                    let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, result_json);
                    let _ = target_webview.evaluate_script(&script);
                }
            } else if let Some(id) = msg.id {
                let result_json = serde_json::json!({ "canceled": true }).to_string();
                let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, result_json);
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "add-library-folder" => {
            let picked = rfd::FileDialog::new()
                .set_title("Add Folders to Video Library")
                .pick_folders();

            if let Some(folder_paths) = picked {
                if !folder_paths.is_empty() {
                    let mut current_folders = settings.get_all_folder_paths();
                    for p in folder_paths {
                        server.add_allowed_root(p.clone());
                        let s = p.to_string_lossy().to_string();
                        if !current_folders.contains(&s) {
                            current_folders.push(s);
                        }
                    }
                    settings.set_folder_paths(current_folders.clone());
                    save_settings_async(settings.clone());

                    let _ = main_webview.evaluate_script("window.__lotus_emit_event('reload-videos');");

                    if let Some(id) = msg.id {
                        let result_json = serde_json::json!({
                            "success": true,
                            "folders": current_folders,
                            "folder": current_folders.first().cloned().unwrap_or_default()
                        })
                        .to_string();
                        let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, result_json);
                        let _ = target_webview.evaluate_script(&script);
                    }
                } else if let Some(id) = msg.id {
                    let result_json = serde_json::json!({ "canceled": true }).to_string();
                    let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, result_json);
                    let _ = target_webview.evaluate_script(&script);
                }
            } else if let Some(id) = msg.id {
                let result_json = serde_json::json!({ "canceled": true }).to_string();
                let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, result_json);
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "remove-library-folder" => {
            if let Some(to_remove) = msg.args.get(0).and_then(|v| v.as_str()) {
                let mut current_folders = settings.get_all_folder_paths();
                current_folders.retain(|f| f != to_remove);
                if current_folders.is_empty() {
                    current_folders.push(crate::settings::default_download_folder());
                }
                settings.set_folder_paths(current_folders.clone());
                save_settings_async(settings.clone());

                let _ = main_webview.evaluate_script("window.__lotus_emit_event('reload-videos');");

                if let Some(id) = msg.id {
                    let result_json = serde_json::json!({
                        "success": true,
                        "folders": current_folders,
                        "folder": current_folders.first().cloned().unwrap_or_default()
                    })
                    .to_string();
                    let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, result_json);
                    let _ = target_webview.evaluate_script(&script);
                }
            }
        }

        "get-screens" => {
            if let Some(id) = msg.id {
                #[cfg(target_os = "macos")]
                use tao::platform::macos::MonitorHandleExtMacOS;

                let monitors: Vec<_> = target.available_monitors().enumerate().map(|(idx, m)| {
                    let size = m.size().to_logical::<f64>(m.scale_factor());
                    let pos = m.position().to_logical::<f64>(m.scale_factor());

                    #[cfg(target_os = "macos")]
                    let real_name = unsafe {
                        let mut resolved_name = String::new();
                        let display_id = m.native_id();
                        let screens: cocoa::base::id = msg_send![objc::class!(NSScreen), screens];
                        if !screens.is_null() {
                            let count: usize = msg_send![screens, count];
                            for i in 0..count {
                                let scr: cocoa::base::id = msg_send![screens, objectAtIndex: i];
                                let desc: cocoa::base::id = msg_send![scr, deviceDescription];
                                let key: cocoa::base::id = msg_send![objc::class!(NSString), stringWithUTF8String: b"NSScreenNumber\0".as_ptr()];
                                let num: cocoa::base::id = msg_send![desc, objectForKey: key];
                                if !num.is_null() {
                                    let sid: u32 = msg_send![num, unsignedIntValue];
                                    if sid == display_id {
                                        let loc_name: cocoa::base::id = msg_send![scr, localizedName];
                                        if !loc_name.is_null() {
                                            let utf8: *const std::os::raw::c_char = msg_send![loc_name, UTF8String];
                                            if !utf8.is_null() {
                                                if let Ok(s) = std::ffi::CStr::from_ptr(utf8).to_str() {
                                                    let trimmed = s.trim();
                                                    if !trimmed.is_empty() {
                                                        resolved_name = trimmed.to_string();
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            // Fallback by index if display ID didn't match directly
                            if resolved_name.is_empty() && idx < count {
                                let scr: cocoa::base::id = msg_send![screens, objectAtIndex: idx];
                                let loc_name: cocoa::base::id = msg_send![scr, localizedName];
                                if !loc_name.is_null() {
                                    let utf8: *const std::os::raw::c_char = msg_send![loc_name, UTF8String];
                                    if !utf8.is_null() {
                                        if let Ok(s) = std::ffi::CStr::from_ptr(utf8).to_str() {
                                            let trimmed = s.trim();
                                            if !trimmed.is_empty() {
                                                resolved_name = trimmed.to_string();
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if resolved_name.is_empty() {
                            format!("Display {}", idx + 1)
                        } else {
                            resolved_name
                        }
                    };

                    #[cfg(not(target_os = "macos"))]
                    let real_name = m.name().unwrap_or_else(|| format!("Display {}", idx + 1));

                    serde_json::json!({
                        "index": idx,
                        "name": real_name,
                        "width": size.width,
                        "height": size.height,
                        "x": pos.x,
                        "y": pos.y,
                        "scaleFactor": m.scale_factor(),
                        "isCurrent": idx == settings.target_display
                    })
                }).collect();
                let json = serde_json::to_string(&monitors).unwrap_or_else(|_| "[]".into());
                let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, json);
                let _ = target_webview.evaluate_script(&script);
            }
        }

        "get-video-details" => {
            if let Some(id) = msg.id {
                let file_path = msg.args.get(0).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let proxy_bg = proxy.clone();
                let is_main_target = is_main;

                std::thread::spawn(move || {
                    let mut details = serde_json::json!({
                        "path": &file_path,
                        "exists": std::path::Path::new(&file_path).exists(),
                    });

                    if let Ok(meta) = std::fs::metadata(&file_path) {
                        details["sizeBytes"] = serde_json::json!(meta.len());
                        let mb = (meta.len() as f64) / (1024.0 * 1024.0);
                        details["sizeMB"] = serde_json::json!(format!("{:.1} MB", mb));
                    }

                    // Try running ffprobe for rich technical stream data
                    let ffprobe_bin = transcoder::get_ffprobe_bin();
                    let mut probe_cmd = transcoder::new_quiet_command(&ffprobe_bin);
                    #[cfg(unix)]
                    {
                        probe_cmd.env(
                            "PATH",
                            "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
                        );
                    }
                    let probe_output = probe_cmd
                        .args(&[
                            "-v", "quiet",
                            "-print_format", "json",
                            "-show_format",
                            "-show_streams",
                            &file_path,
                        ])
                        .output();

                    if let Ok(out) = probe_output {
                        if out.status.success() {
                            if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
                                details["probe"] = parsed;
                            }
                        }
                    }

                    let json = serde_json::to_string(&details).unwrap_or_else(|_| "{}".into());
                    let script = format!("window.__lotus_resolve_invoke('{}', {}, null);", id, json);
                    if is_main_target {
                        let _ = proxy_bg.send_event(UserAppEvent::EvaluateScriptMain(script));
                    } else {
                        let _ = proxy_bg.send_event(UserAppEvent::EvaluateScriptLibrary(script));
                    }
                });
            }
        }

        // --- CLICKS & DRAGGING PASS-THROUGH ---
        "sync-dancer-bounds" => {
            if let Some(bounds_obj) = msg.args.get(0) {
                let w_val = bounds_obj.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let h_val = bounds_obj.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let x_val = bounds_obj.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);

                if w_val <= 0.0 || h_val <= 0.0 || x_val < -90000.0 {
                    BOUNDS_W.store(0, Ordering::Relaxed);
                    BOUNDS_H.store(0, Ordering::Relaxed);
                    CONTAINER_W.store(0, Ordering::Relaxed);
                    CONTAINER_H.store(0, Ordering::Relaxed);
                    HAS_SLICES.store(false, Ordering::Relaxed);
                    if let Ok(mut dt_guard) = DANCER_TARGETS.write() {
                        dt_guard.clear();
                    }
                    if let Ok(mut mb_guard) = MULTI_BOUNDS.write() {
                        mb_guard.clear();
                    }
                    return;
                }

                if let Some(x) = bounds_obj.get("x").and_then(|v| v.as_f64()) {
                    BOUNDS_X.store(x.to_bits(), Ordering::Relaxed);
                }
                if let Some(y) = bounds_obj.get("yBottom").and_then(|v| v.as_f64()) {
                    BOUNDS_Y.store(y.to_bits(), Ordering::Relaxed);
                }
                if let Some(w) = bounds_obj.get("width").and_then(|v| v.as_f64()) {
                    BOUNDS_W.store(w.to_bits(), Ordering::Relaxed);
                }
                if let Some(h) = bounds_obj.get("height").and_then(|v| v.as_f64()) {
                    BOUNDS_H.store(h.to_bits(), Ordering::Relaxed);
                }
                if let Some(cx) = bounds_obj.get("containerX").and_then(|v| v.as_f64()) {
                    CONTAINER_X.store(cx.to_bits(), Ordering::Relaxed);
                }
                if let Some(cb) = bounds_obj.get("containerBottom").and_then(|v| v.as_f64()) {
                    CONTAINER_BOTTOM.store(cb.to_bits(), Ordering::Relaxed);
                }
                if let Some(cw) = bounds_obj.get("containerW").and_then(|v| v.as_f64()) {
                    CONTAINER_W.store(cw.to_bits(), Ordering::Relaxed);
                }
                if let Some(ch) = bounds_obj.get("containerH").and_then(|v| v.as_f64()) {
                    CONTAINER_H.store(ch.to_bits(), Ordering::Relaxed);
                }
                if let Some(slice_arr) = bounds_obj.get("slices").and_then(|v| v.as_array()) {
                    if !slice_arr.is_empty() {
                        if let Ok(mut slices_guard) = SLICES.write() {
                            for (i, item) in slice_arr.iter().enumerate().take(NUM_SLICES) {
                                if let Some(pair) = item.as_array() {
                                    let min_x = pair.get(0).and_then(|v| v.as_f64()).unwrap_or(-1.0) as f32;
                                    let max_x = pair.get(1).and_then(|v| v.as_f64()).unwrap_or(-1.0) as f32;
                                    slices_guard[i] = [min_x, max_x];
                                }
                            }
                            HAS_SLICES.store(true, Ordering::Relaxed);
                        }
                    }
                }
                if let Some(multi_arr) = bounds_obj.get("allBounds").and_then(|v| v.as_array()) {
                    let mut targets = Vec::new();
                    let mut list = Vec::new();
                    for item in multi_arr {
                        let cx = item.get("containerX").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let cb = item.get("containerBottom").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let cw = item.get("containerW").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let ch = item.get("containerH").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let bx = item.get("x").and_then(|v| v.as_f64()).unwrap_or(cx);
                        let by = item.get("yBottom").and_then(|v| v.as_f64()).unwrap_or(cb);
                        let bw = item.get("width").and_then(|v| v.as_f64()).unwrap_or(cw);
                        let bh = item.get("height").and_then(|v| v.as_f64()).unwrap_or(ch);

                        let mut target_slices = [[-1.0f32, -1.0f32]; NUM_SLICES];
                        let mut has_target_slices = false;
                        if let Some(slice_arr) = item.get("slices").and_then(|v| v.as_array()) {
                            if !slice_arr.is_empty() {
                                for (i, s) in slice_arr.iter().enumerate().take(NUM_SLICES) {
                                    if let Some(pair) = s.as_array() {
                                        let min_x = pair.get(0).and_then(|v| v.as_f64()).unwrap_or(-1.0) as f32;
                                        let max_x = pair.get(1).and_then(|v| v.as_f64()).unwrap_or(-1.0) as f32;
                                        target_slices[i] = [min_x, max_x];
                                    }
                                }
                                has_target_slices = true;
                            }
                        }
                        targets.push(DancerTarget {
                            cx, cb, cw, ch,
                            slices: target_slices,
                            has_slices: has_target_slices,
                            fallback_bounds: [bx, by, bw, bh],
                        });
                        list.push([bx, by, bw, bh]);
                    }
                    if let Ok(mut dt_guard) = DANCER_TARGETS.write() {
                        *dt_guard = targets;
                    }
                    if let Ok(mut mb_guard) = MULTI_BOUNDS.write() {
                        *mb_guard = list;
                    }
                }
            }
        }

        "set-dragging" => {
            if let Some(d) = msg.args.get(0).and_then(|v| v.as_bool()) {
                IS_DRAGGING.store(d, Ordering::Relaxed);
            }
        }

        "set-menu-open" => {
            if let Some(arg) = msg.args.get(0) {
                if let Some(o) = arg.as_bool() {
                    MENU_OPEN.store(o, Ordering::Relaxed);
                } else if let Some(obj) = arg.as_object() {
                    if let Some(o) = obj.get("open").and_then(|v| v.as_bool()) {
                        MENU_OPEN.store(o, Ordering::Relaxed);
                    }
                    if let Some(x) = obj.get("x").and_then(|v| v.as_f64()) {
                        MENU_X.store(x.to_bits(), Ordering::Relaxed);
                    }
                    if let Some(y) = obj.get("yBottom").and_then(|v| v.as_f64()) {
                        MENU_Y.store(y.to_bits(), Ordering::Relaxed);
                    }
                    if let Some(w) = obj.get("width").and_then(|v| v.as_f64()) {
                        MENU_W.store(w.to_bits(), Ordering::Relaxed);
                    }
                    if let Some(h) = obj.get("height").and_then(|v| v.as_f64()) {
                        MENU_H.store(h.to_bits(), Ordering::Relaxed);
                    }
                }
            }
        }

        "set-drawer-open" => {
            if let Some(arg) = msg.args.get(0) {
                if let Some(o) = arg.as_bool() {
                    DRAWER_OPEN.store(o, Ordering::Relaxed);
                } else if let Some(obj) = arg.as_object() {
                    if let Some(o) = obj.get("open").and_then(|v| v.as_bool()) {
                        DRAWER_OPEN.store(o, Ordering::Relaxed);
                    }
                    if let Some(x) = obj.get("x").and_then(|v| v.as_f64()) {
                        DRAWER_X.store(x.to_bits(), Ordering::Relaxed);
                    }
                    if let Some(y) = obj.get("yBottom").and_then(|v| v.as_f64()) {
                        DRAWER_Y.store(y.to_bits(), Ordering::Relaxed);
                    }
                    if let Some(w) = obj.get("width").and_then(|v| v.as_f64()) {
                        DRAWER_W.store(w.to_bits(), Ordering::Relaxed);
                    }
                    if let Some(h) = obj.get("height").and_then(|v| v.as_f64()) {
                        DRAWER_H.store(h.to_bits(), Ordering::Relaxed);
                    }
                }
            }
        }

        "toggle-slot-mute" => {
            if let Some(slot) = msg.args.get(0).and_then(|v| v.as_i64()) {
                let script = format!("window.__lotus_emit_event('toggle-slot-mute', {});", slot);
                let _ = main_webview.evaluate_script(&script);
            }
        }

        "activate-app" => {
            // No-op: Do not steal OS focus from user apps during drag
        }

        "set-click-through" => {
            if let Some(ignore_val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                set_overlay_click_through(main_window, ignore_val);
            }
        }

        // --- STATE SYNCHRONIZATION ---
        "dancer-state-sync" => {
            if let Some(state_obj) = msg.args.get(0) {
                if let Some(model) = state_obj.get("modelName").and_then(|v| v.as_str()) {
                    *current_model_name = model.to_string();
                    item_model_title.set_text(format!("● LotusPrivé: {}", model));
                }
                if let Some(scale) = state_obj.get("scale").and_then(|v| v.as_f64()) {
                    settings.scale = scale.max(0.05).min(2.2);
                }
                if let Some(floor_snap) = state_obj.get("floorSnap").and_then(|v| v.as_bool()) {
                    settings.floor_snap = floor_snap;
                    item_floor_snap.set_checked(floor_snap);
                }
                save_settings_async(settings.clone());

                let state_json = serde_json::to_string(state_obj).unwrap_or_else(|_| "{}".into());
                let script = format!("window.__lotus_emit_event('sync-state', {});", state_json);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        // --- WINDOW MANAGEMENT ---
        "drag-library-window" => {
            if let Some((ref win, _)) = library {
                let _ = win.drag_window();
            }
        }

        "close-library-window" => {
            if let Some((ref win, _)) = library {
                win.set_visible(false);
            }
        }

        "minimize-library-window" => {
            if let Some((ref win, _)) = library {
                win.set_minimized(true);
            }
        }

        "toggle-maximize-library-window" => {
            if let Some((ref win, ref wv)) = library {
                #[cfg(target_os = "macos")]
                unsafe {
                    use cocoa::appkit::{NSScreen, NSWindow};
                    use cocoa::foundation::{NSPoint, NSRect, NSSize};
                    use tao::platform::macos::WindowExtMacOS;

                    let ns_win = win.ns_window() as cocoa::base::id;
                    let current_frame: NSRect = NSWindow::frame(ns_win);
                    let screen: cocoa::base::id = NSWindow::screen(ns_win);

                    if !screen.is_null() {
                        let visible_frame: NSRect = NSScreen::visibleFrame(screen);

                        let mut restore_guard = LIB_RESTORE_FRAME.lock().unwrap();
                        let is_max = restore_guard.is_some()
                            || ((current_frame.size.width - visible_frame.size.width).abs() < 25.0
                                && (current_frame.size.height - visible_frame.size.height).abs() < 25.0);

                        if is_max {
                            let (x, y, w, h) = restore_guard.take().unwrap_or_else(|| {
                                let w = 1240.0f64.min(visible_frame.size.width - 40.0);
                                let h = 840.0f64.min(visible_frame.size.height - 40.0);
                                let x = visible_frame.origin.x + (visible_frame.size.width - w) / 2.0;
                                let y = visible_frame.origin.y + (visible_frame.size.height - h) / 2.0;
                                (x, y, w, h)
                            });

                            let target = NSRect {
                                origin: NSPoint::new(x, y),
                                size: NSSize::new(w, h),
                            };

                            NSWindow::setFrame_display_animate_(
                                ns_win,
                                target,
                                cocoa::base::YES,
                                cocoa::base::YES,
                            );

                            let _ = wv.evaluate_script("window.__lotus_emit_event('window-maximized-change', false);");
                        } else {
                            *restore_guard = Some((
                                current_frame.origin.x,
                                current_frame.origin.y,
                                current_frame.size.width,
                                current_frame.size.height,
                            ));

                            NSWindow::setFrame_display_animate_(
                                ns_win,
                                visible_frame,
                                cocoa::base::YES,
                                cocoa::base::YES,
                            );

                            let _ = wv.evaluate_script("window.__lotus_emit_event('window-maximized-change', true);");
                        }
                    }
                }

                #[cfg(not(target_os = "macos"))]
                {
                    let next_max = !win.is_maximized();
                    win.set_maximized(next_max);
                    let _ = wv.evaluate_script(&format!(
                        "window.__lotus_emit_event('window-maximized-change', {});",
                        next_max
                    ));
                }
            }
        }

        "resize-library-window" => {
            if let Some((ref win, _)) = library {
                if let (Some(w), Some(h)) = (
                    msg.args.get(0).and_then(|v| v.as_f64()),
                    msg.args.get(1).and_then(|v| v.as_f64()),
                ) {
                    let _corner = msg.args.get(2).and_then(|v| v.as_str()).unwrap_or("br");
                    let clamped_w = w.max(960.0).min(2560.0);
                    let clamped_h = h.max(680.0).min(1600.0);

                    #[cfg(target_os = "macos")]
                    unsafe {
                        use cocoa::appkit::NSWindow;
                        use cocoa::foundation::{NSPoint, NSRect, NSSize};
                        use tao::platform::macos::WindowExtMacOS;

                        if let Ok(mut g) = LIB_RESTORE_FRAME.lock() {
                            *g = None;
                        }

                        let ns_win = win.ns_window() as cocoa::base::id;
                        let frame: NSRect = NSWindow::frame(ns_win);
                        let top = frame.origin.y + frame.size.height;
                        let right = frame.origin.x + frame.size.width;

                        let (new_x, new_y) = match _corner {
                            "br" => (frame.origin.x, top - clamped_h),
                            "bl" => (right - clamped_w, top - clamped_h),
                            "tr" => (frame.origin.x, frame.origin.y),
                            "tl" => (right - clamped_w, frame.origin.y),
                            _ => (frame.origin.x, top - clamped_h),
                        };

                        let new_frame = NSRect {
                            origin: NSPoint::new(new_x, new_y),
                            size: NSSize::new(clamped_w, clamped_h),
                        };
                        NSWindow::setFrame_display_animate_(
                            ns_win,
                            new_frame,
                            cocoa::base::YES,
                            cocoa::base::NO,
                        );
                    }

                    #[cfg(not(target_os = "macos"))]
                    {
                        win.set_inner_size(LogicalSize::new(clamped_w, clamped_h));
                    }
                }
            }
        }

        "open-library-window" => {
            let tab = msg.args.get(0).and_then(|v| v.as_str()).unwrap_or("models");
            let (lib_win, lib_wv) = ensure_library(library, target, proxy, server, app_root);
            lib_win.set_visible(true);
            lib_win.set_focus();
            let script = format!("window.__lotus_emit_event('switch-tab', '{}');", tab);
            let _ = lib_wv.evaluate_script(&script);
        }

        // --- CONTROLS FROM LIBRARY WINDOW ---
        "select-dancer-index" => {
            if let Some(idx) = msg.args.get(0).and_then(|v| v.as_i64()) {
                let slot = msg.args.get(1).and_then(|v| v.as_i64()).unwrap_or(0);
                let script = format!("window.__lotus_emit_event('play-video-index', {}, {});", idx, slot);
                let _ = main_webview.evaluate_script(&script);
            }
        }

        "play-dancer-path" => {
            if let Some(path_str) = msg.args.get(0).and_then(|v| v.as_str()) {
                let script = format!(
                    "window.__lotus_emit_event('play-video-path', '{}');",
                    path_str.replace('\\', "\\\\").replace('\'', "\\'")
                );
                let _ = main_webview.evaluate_script(&script);
            }
        }

        "update-setting-scale" => {
            if let Some(s) = msg.args.get(0).and_then(|v| v.as_f64()) {
                apply_scale(s, settings, main_webview, library.as_ref().map(|(_, wv)| wv));
            }
        }

        "update-setting-opacity" => {
            if let Some(o) = msg.args.get(0).and_then(|v| v.as_f64()) {
                settings.opacity = o;
                save_settings_async(settings.clone());
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-opacity', {});", o));
            }
        }

        "update-setting-floor-snap" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.floor_snap = val;
                save_settings_async(settings.clone());
                item_floor_snap.set_checked(val);
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-floor-snap', {});", val));
            }
        }

        "update-setting-shadow" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.shadow = val;
                save_settings_async(settings.clone());
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-shadow', {});", val));
            }
        }

        "update-setting-auto-advance" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.auto_advance = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-auto-advance', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "sync-user-queue" => {
            if let Some(queue_val) = msg.args.get(0) {
                let queue_json = serde_json::to_string(queue_val).unwrap_or_else(|_| "[]".into());
                let script = format!("window.__lotus_emit_event('sync-user-queue', {});", queue_json);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "trigger-play-pause" => {
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-play-pause');");
        }

        "trigger-next" => {
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-next');");
        }

        "trigger-prev" => {
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-prev');");
        }

        "trigger-snap-floor" => {
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-snap-floor');");
        }

        "floor-snap-toggled" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.floor_snap = val;
                save_settings_async(settings.clone());
                item_floor_snap.set_checked(val);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ floorSnap: {} }});", val));
                }
            }
        }

        "update-setting-dock-snap" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.dock_snap = val;
                save_settings_async(settings.clone());
                item_dock_snap.set_checked(val);
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-dock-snap', {});", val));
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ dockSnap: {} }});", val));
                }
            }
        }

        "update-setting-shuffle" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.shuffle = val;
                save_settings_async(settings.clone());
                item_shuffle.set_checked(val);
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-shuffle', {});", val));
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ shuffle: {} }});", val));
                }
            }
        }

        "update-setting-scrubber" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.show_scrubber = val;
                save_settings_async(settings.clone());
                item_scrubber.set_checked(val);
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-show-scrubber', {});", val));
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ showScrubber: {} }});", val));
                }
            }
        }

        "update-setting-chroma-key" => {
            if let Some(obj) = msg.args.get(0).and_then(|v| v.as_object()) {
                if let Some(e) = obj.get("enabled").and_then(|v| v.as_bool()) {
                    settings.chroma_key_enabled = e;
                }
                if let Some(c) = obj.get("color").and_then(|v| v.as_str()) {
                    settings.chroma_key_color = c.to_string();
                }
                if let Some(t) = obj.get("tolerance").and_then(|v| v.as_f64()) {
                    settings.chroma_key_tolerance = t;
                }
                if let Some(s) = obj.get("smoothness").and_then(|v| v.as_f64()) {
                    settings.chroma_key_smoothness = s;
                }
                save_settings_async(settings.clone());
                let json = serde_json::to_string(&serde_json::json!({
                    "enabled": settings.chroma_key_enabled,
                    "color": settings.chroma_key_color,
                    "tolerance": settings.chroma_key_tolerance,
                    "smoothness": settings.chroma_key_smoothness
                })).unwrap_or_else(|_| "{}".into());
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('set-chroma-key', {});", json));
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-state', {{ chromaKey: {} }});", json));
                }
            }
        }

        "toggle-favorite" => {
            if let Some(path_str) = msg.args.get(0).and_then(|v| v.as_str()) {
                if let Some(pos) = settings.favorites.iter().position(|x| x == path_str) {
                    settings.favorites.remove(pos);
                } else {
                    settings.favorites.push(path_str.to_string());
                }
                save_settings_async(settings.clone());
                let fav_json = serde_json::to_string(&settings.favorites).unwrap_or_else(|_| "[]".into());
                let script = format!("window.__lotus_emit_event('sync-favorites', {});", fav_json);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-volume" => {
            if let Some(vol) = msg.args.get(0).and_then(|v| v.as_f64()) {
                settings.volume = vol;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-volume', {});", vol);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-muted" => {
            if let Some(m) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.muted = m;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-muted', {});", m);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-loop-single" => {
            if let Some(loop_val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.loop_single = loop_val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-loop-single', {});", loop_val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "set-star-rating" => {
            if let (Some(path_str), Some(rating)) = (
                msg.args.get(0).and_then(|v| v.as_str()),
                msg.args.get(1).and_then(|v| v.as_f64()),
            ) {
                settings.star_ratings.insert(path_str.to_string(), rating);
                save_settings_async(settings.clone());
                let ratings_json = serde_json::to_string(&settings.star_ratings).unwrap_or_else(|_| "{}".into());
                let script = format!("window.__lotus_emit_event('sync-star-ratings', {});", ratings_json);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-max-dancers" => {
            if let Some(num) = msg.args.get(0).and_then(|v| v.as_u64()) {
                let val = (num as u32).max(1).min(10);
                settings.max_dancers = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-max-dancers', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-allow-duplicate-shows" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.allow_duplicate_shows = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-allow-duplicate-shows', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-intermission-delay" => {
            if let Some(delay) = msg.args.get(0).and_then(|v| v.as_u64()) {
                let val = (delay as u32).min(300);
                settings.intermission_delay = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-intermission-delay', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-show-duration-limit" => {
            if let Some(limit) = msg.args.get(0).and_then(|v| v.as_u64()) {
                let val = limit as u32;
                settings.show_duration_limit = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-show-duration-limit', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-show-model-name" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.show_model_name = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-show-model-name', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-prevent-upscale" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.prevent_upscale = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-prevent-upscale', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-spatial-theme" => {
            if let Some(theme) = msg.args.get(0).and_then(|v| v.as_str()) {
                settings.spatial_theme = theme.to_string();
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-spatial-theme', '{}');", theme);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-target-display" => {
            if let Some(num) = msg.args.get(0).and_then(|v| v.as_u64()) {
                let idx = num as usize;
                settings.target_display = idx;
                save_settings_async(settings.clone());
                
                if let Some(mon) = target.available_monitors().nth(idx) {
                    let pos = mon.position().to_logical::<f64>(mon.scale_factor());
                    let size = mon.size().to_logical::<f64>(mon.scale_factor());
                    MAIN_WIN_X.store(pos.x.to_bits(), Ordering::Relaxed);
                    MAIN_WIN_Y.store(pos.y.to_bits(), Ordering::Relaxed);
                    MAIN_WIN_H.store(size.height.to_bits(), Ordering::Relaxed);
                    MAIN_WIN_SCALE.store(mon.scale_factor().to_bits(), Ordering::Relaxed);
                    main_window.set_outer_position(LogicalPosition::new(pos.x, pos.y));
                    main_window.set_inner_size(LogicalSize::new(size.width, size.height));
                    let _ = main_webview.evaluate_script(&format!(
                        "if (window.__lotus_on_display_changed) window.__lotus_on_display_changed({}, {}, {});",
                        idx, size.width, size.height
                    ));
                }
            }
        }

        "update-setting-left-click-action" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_str()) {
                settings.left_click_action = val.to_string();
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-left-click-action', '{}');", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-zoom-scale" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_f64()) {
                let clamped = val.max(0.20).min(2.20);
                settings.zoom_scale = clamped;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-zoom-scale', {});", clamped);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-hide-others-on-zoom" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_bool()) {
                settings.hide_others_on_zoom = val;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-hide-others-on-zoom', {});", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-stage-overlay" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_str()) {
                settings.stage_overlay = val.to_string();
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-stage-overlay', '{}');", val);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-custom-theme" => {
            if let Some(theme_obj) = msg.args.get(0) {
                if let Some(bg) = theme_obj.get("bg").and_then(|v| v.as_str()) {
                    settings.custom_theme_bg = bg.to_string();
                }
                if let Some(grad) = theme_obj.get("gradient").and_then(|v| v.as_str()) {
                    settings.custom_theme_gradient = grad.to_string();
                }
                if let Some(use_g) = theme_obj.get("useGradient").and_then(|v| v.as_bool()) {
                    settings.custom_theme_use_gradient = use_g;
                }
                if let Some(acc) = theme_obj.get("accent").and_then(|v| v.as_str()) {
                    settings.custom_theme_accent = acc.to_string();
                }
                if let Some(txt) = theme_obj.get("text").and_then(|v| v.as_str()) {
                    settings.custom_theme_text = txt.to_string();
                }
                settings.spatial_theme = "custom".to_string();
                save_settings_async(settings.clone());

                let theme_json = serde_json::to_string(&serde_json::json!({
                    "bg": &settings.custom_theme_bg,
                    "gradient": &settings.custom_theme_gradient,
                    "useGradient": settings.custom_theme_use_gradient,
                    "accent": &settings.custom_theme_accent,
                    "text": &settings.custom_theme_text
                })).unwrap_or_else(|_| "{}".into());

                let script = format!("window.__lotus_emit_event('set-custom-theme', {});", theme_json);
                let _ = main_webview.evaluate_script(&script);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "update-setting-glass-translucency" => {
            if let Some(val) = msg.args.get(0).and_then(|v| v.as_u64()) {
                settings.glass_translucency = val.clamp(10, 95) as u32;
                save_settings_async(settings.clone());
                let script = format!("window.__lotus_emit_event('set-glass-translucency', {});", settings.glass_translucency);
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&script);
                }
            }
        }

        "reload-interface" => {
            let _ = main_webview.evaluate_script("window.location.reload();");
            if let Some((_, ref wv)) = library {
                let _ = wv.evaluate_script("window.location.reload();");
            }
        }

        "reveal-in-finder" => {
            if let Some(path_str) = msg.args.get(0).and_then(|v| v.as_str()) {
                #[cfg(target_os = "macos")]
                {
                    let _ = std::process::Command::new("open")
                        .arg("-R")
                        .arg(path_str)
                        .spawn();
                }
                #[cfg(target_os = "windows")]
                {
                    let _ = std::process::Command::new("explorer")
                        .arg(format!("/select,{}", path_str))
                        .spawn();
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    let target_path = Path::new(path_str)
                        .parent()
                        .unwrap_or_else(|| Path::new(path_str));
                    let _ = std::process::Command::new("xdg-open")
                        .arg(target_path)
                        .spawn();
                }
            }
        }

        "toggle-dancer-power" => {
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('toggle-dancer-power');");
        }

        "wake-dancer" => {
            DANCER_SLEEPING.store(false, Ordering::Relaxed);
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('wake-dancer');");
        }

        "sleep-dancer" => {
            DANCER_SLEEPING.store(true, Ordering::Relaxed);
            IS_DRAGGING.store(false, Ordering::Relaxed);
            set_overlay_click_through(main_window, true);
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('sleep-dancer');");
        }

        "dancer-power-changed" => {
            if let Some(is_active) = msg.args.get(0).and_then(|v| v.as_bool()) {
                DANCER_SLEEPING.store(!is_active, Ordering::Relaxed);
                if !is_active {
                    IS_DRAGGING.store(false, Ordering::Relaxed);
                    set_overlay_click_through(main_window, true);
                }
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('sync-dancer-power', {});", is_active));
                }
            }
        }

        "trigger-stealth" => {
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('trigger-stealth');");
        }

        "dancer-mute-changed" => {
            if let Some(payload) = msg.args.get(0) {
                let json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".into());
                if let Some((_, ref wv)) = library {
                    let _ = wv.evaluate_script(&format!("window.__lotus_emit_event('slot-mute-sync', {});", json));
                }
            }
        }

        "request-dancer-state" => {
            let _ = main_webview.evaluate_script("window.__lotus_emit_event('request-dancer-state');");
        }

        "save-slot-layouts" => {
            if let Some(val) = msg.args.get(0) {
                if let Ok(layouts) = serde_json::from_value::<Vec<settings::SlotLayout>>(val.clone()) {
                    settings.slot_layouts = layouts;
                    save_settings_async(settings.clone());
                }
            }
        }

        "update-custom-playlists" => {
            if let Some(val) = msg.args.get(0) {
                if let Ok(playlists) = serde_json::from_value::<Vec<settings::CustomPlaylist>>(val.clone()) {
                    settings.custom_playlists = playlists;
                    save_settings_async(settings.clone());
                    let json = serde_json::to_string(&settings.custom_playlists).unwrap_or_else(|_| "[]".into());
                    let script = format!("window.__lotus_emit_event('sync-custom-playlists', {});", json);
                    let _ = main_webview.evaluate_script(&script);
                    if let Some((_, ref wv)) = library {
                        let _ = wv.evaluate_script(&script);
                    }
                }
            }
        }

        "play-slot-pause-toggle" => {
            if let Some(slot) = msg.args.get(0).and_then(|v| v.as_u64()) {
                let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('play-slot-pause-toggle', {});", slot));
            }
        }

        "reset-slot-layout" => {
            let slot_idx = msg.args.get(0).and_then(|v| v.as_i64()).unwrap_or(-1);
            let _ = main_webview.evaluate_script(&format!("window.__lotus_emit_event('reset-slot-layout', {});", slot_idx));
        }

        "close-app" => {
            let _ = settings::shutdown_settings_writer();
            *control_flow = ControlFlow::Exit;
        }

        _ => {}
    }
}
