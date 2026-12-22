// ShrinkWin 2.0 — Tauri backend.
// Compression engines: cjpegli (jpegli), oxipng, ffmpeg. Originals are never modified.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

// ---------------------------------------------------------------- presets

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Settings {
    pub preset: String,
    pub custom_quality: u32,
    pub custom_distance: f64,
    pub use_distance: bool,
    pub output_format: String, // keep | webp | avif
    pub strip_metadata: bool,
    pub target_size_kb: u32,
    pub smart_resize: bool,
    pub dest: String,
    pub replace_originals: bool,
    pub open_when_done: bool,
    pub watch_folders: Vec<String>,
    pub video_enabled: bool,
    pub video_crf: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            preset: "archive".into(),
            custom_quality: 84,
            custom_distance: 1.0,
            use_distance: true,
            output_format: "keep".into(),
            strip_metadata: false,
            target_size_kb: 0,
            smart_resize: false,
            dest: String::new(),
            replace_originals: false,
            open_when_done: true,
            watch_folders: vec![],
            video_enabled: true,
            video_crf: 23,
        }
    }
}

fn settings_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("ShrinkWin").join("settings.json")
}

fn load_settings() -> Settings {
    let p = settings_path();
    if let Ok(s) = fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Settings>(&s) {
            return v;
        }
    }
    Settings::default()
}

fn store_settings(s: &Settings) {
    let p = settings_path();
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = fs::write(p, t);
    }
}

// ---------------------------------------------------------------- tools

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn tool(name: &str) -> Option<PathBuf> {
    let mut cands = vec![
        exe_dir().join("tools").join(name),
        exe_dir().join("resources").join("tools").join(name),
        exe_dir().join("..").join("tools").join(name),
    ];
    if let Ok(dir) = std::env::var("SHRINKWIN_TOOLS") {
        cands.insert(0, PathBuf::from(dir).join(name));
    }
    for c in cands {
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

fn ffmpeg() -> Option<PathBuf> {
    if let Some(p) = tool("ffmpeg.exe") {
        return Some(p);
    }
    // WinGet install
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let pkgs = PathBuf::from(&local).join("Microsoft").join("WinGet").join("Packages");
        if let Ok(rd) = fs::read_dir(&pkgs) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if n.starts_with("gyan.ffmpeg") {
                    if let Some(f) = find_file(&e.path(), "ffmpeg.exe", 0) {
                        if fs::metadata(&f).map(|m| m.len() > 1_000_000).unwrap_or(false) {
                            return Some(f);
                        }
                    }
                }
            }
        }
    }
    None
}

fn find_file(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    if depth > 4 {
        return None;
    }
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(f) = find_file(&p, name, depth + 1) {
                    return Some(f);
                }
            } else if p.file_name().map(|n| n.eq_ignore_ascii_case(name)).unwrap_or(false) {
                return Some(p);
            }
        }
    }
    None
}

fn run(exe: &Path, args: &[String], timeout_secs: u64) -> Result<String, String> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags_no_window();
    let mut child = cmd.spawn().map_err(|e| format!("spawn {}: {}", exe.display(), e))?;

    // Drain pipes on helper threads so long encodes cannot deadlock.
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let out_buf = Arc::new(Mutex::new(String::new()));
    let err_buf = Arc::new(Mutex::new(String::new()));
    let mut handles = vec![];
    if let Some(mut s) = out_pipe {
        let b = out_buf.clone();
        handles.push(thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let t = String::from_utf8_lossy(&buf[..n]).to_string();
                        let mut g = b.lock().unwrap();
                        if g.len() < 8000 {
                            g.push_str(&t);
                        }
                    }
                }
            }
        }));
    }
    if let Some(mut s) = err_pipe {
        let b = err_buf.clone();
        handles.push(thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let t = String::from_utf8_lossy(&buf[..n]).to_string();
                        let mut g = b.lock().unwrap();
                        if g.len() < 8000 {
                            g.push_str(&t);
                        }
                    }
                }
            }
        }));
    }

    let mut waited = 0u64;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                for h in handles {
                    let _ = h.join();
                }
                let e = err_buf.lock().unwrap().clone();
                if st.success() {
                    return Ok(out_buf.lock().unwrap().clone());
                }
                return Err(if e.trim().is_empty() { "engine failed".into() } else { short(&e) });
            }
            Ok(None) => {
                if timeout_secs > 0 && waited > timeout_secs * 10 {
                    let _ = child.kill();
                    return Err("timeout".into());
                }
                thread::sleep(Duration::from_millis(100));
                waited += 1;
                if timeout_secs == 0 && waited % 600 == 0 {
                    // keepalive for long video jobs
                }
            }
            Err(e) => return Err(format!("wait: {}", e)),
        }
    }
}

fn short(s: &str) -> String {
    let one: String = s.replace(['\r', '\n'], " ");
    if one.len() > 200 {
        one[..200].to_string()
    } else {
        one
    }
}

trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

#[cfg(windows)]
impl NoWindow for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x0800_0000)
    }
}

#[cfg(not(windows))]
impl NoWindow for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        self
    }
}

// ---------------------------------------------------------------- scanning

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MediaFile {
    pub path: String,
    pub name: String,
    pub rel: String,
    pub ext: String,
    pub kind: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
}

fn kind_of(ext: &str) -> &'static str {
    match ext {
        ".jpg" | ".jpeg" => "jpeg",
        ".png" => "png",
        ".heic" | ".heif" => "heic",
        ".mp4" | ".mov" | ".m4v" => "video",
        _ => "other",
    }
}

fn dims(p: &Path) -> (u32, u32) {
    if let Ok(sz) = imagesize::size(p) {
        return (sz.width as u32, sz.height as u32);
    }
    (0, 0)
}

fn walk(root: &Path, out: &mut Vec<PathBuf>, depth: u32) {
    if depth > 12 {
        return;
    }
    let rd = match fs::read_dir(root) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        let md = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            walk(&p, out, depth + 1);
        } else if md.len() > 0 {
            out.push(p);
        }
    }
}

#[tauri::command]
fn scan(paths: Vec<String>) -> Vec<MediaFile> {
    let mut res = vec![];
    for root in paths {
        let rp = PathBuf::from(&root);
        let name = rp
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "folder".into());
        let mut files = vec![];
        if rp.is_file() {
            files.push(rp.clone());
        } else {
            walk(&rp, &mut files, 0);
        }
        for f in files {
            let ext = f
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
                .unwrap_or_default();
            let kind = kind_of(&ext);
            let rel = if rp.is_file() {
                f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
            } else {
                f.strip_prefix(&rp)
                    .map(|x| x.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default()
            };
            let size = fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
            let (w, h) = if kind == "jpeg" || kind == "png" || kind == "heic" {
                dims(&f)
            } else {
                (0, 0)
            };
            res.push(MediaFile {
                path: f.to_string_lossy().to_string(),
                name: f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                rel,
                ext,
                kind: kind.to_string(),
                size,
                width: w,
                height: h,
            });
        }
        let _ = name;
    }
    res.sort_by(|a, b| b.size.cmp(&a.size));
    res
}

// ---------------------------------------------------------------- job

#[derive(Serialize, Clone)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub current: String,
    pub in_bytes: u64,
    pub out_bytes: u64,
    pub saved: u64,
    pub errors: usize,
    pub kept: usize,
    pub finished: bool,
}

#[derive(Serialize, Clone)]
pub struct ItemResult {
    pub path: String,
    pub name: String,
    pub out_path: String,
    pub before: u64,
    pub after: u64,
    pub note: String,
    pub ok: bool,
    pub width: u32,
    pub height: u32,
}

struct Shared {
    cancel: AtomicBool,
    done: AtomicUsize,
    in_bytes: AtomicU64,
    out_bytes: AtomicU64,
    errors: AtomicUsize,
    kept: AtomicUsize,
}

fn q(s: &Path) -> String {
    s.to_string_lossy().to_string()
}

fn effective_format(s: &Settings, kind: &str) -> String {
    if !s.output_format.eq_ignore_ascii_case("keep") && (kind == "jpeg" || kind == "png" || kind == "heic") {
        return s.output_format.to_lowercase();
    }
    "keep".into()
}

fn out_name(rel: &str, kind: &str, fmt: &str) -> String {
    let p = PathBuf::from(rel);
    let stem = p.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let dir = p.parent().map(|x| x.to_path_buf()).unwrap_or_default();
    let new_ext = if fmt != "keep" {
        fmt.to_string()
    } else {
        match kind {
            "heic" => "jpg".into(),
            _ => p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_else(|| "jpg".into()),
        }
    };
    dir.join(format!("{}.{}", stem, new_ext)).to_string_lossy().replace('\\', "/")
}

static UID: AtomicU64 = AtomicU64::new(0);
fn uid() -> u64 {
    UID.fetch_add(1, Ordering::SeqCst)
}

/// JPEG metadata segments (Exif APP1, ICC APP2) that cjpegli does not carry over.
/// Returns the raw segments, each already including its length word.
fn jpeg_meta_segments(src: &Path) -> Vec<Vec<u8>> {
    let data = match fs::read(src) {
        Ok(d) => d,
        Err(_) => return vec![],
    };
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return vec![];
    }
    let mut out = vec![];
    let mut i = 2usize;
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            break;
        }
        let marker = data[i + 1];
        if marker == 0xD8 || marker == 0xD9 {
            break;
        }
        if marker == 0xDA {
            break; // start of scan, metadata comes before it
        }
        let len = ((data[i + 2] as usize) << 8) | data[i + 3] as usize;
        if len < 2 || i + 2 + len > data.len() {
            break;
        }
        let seg = &data[i..i + 2 + len];
        let payload_start = i + 4;
        let keep = match marker {
            0xE1 => data.len() >= payload_start + 6
                && &data[payload_start..payload_start + 6] == b"Exif\0\0",
            0xE2 => data.len() >= payload_start + 11
                && &data[payload_start..payload_start + 11] == b"ICC_PROFILE",
            _ => false,
        };
        if keep {
            out.push(seg.to_vec());
        }
        i += 2 + len;
    }
    out
}

/// Insert metadata segments into an encoded JPEG so camera/EXIF/ICC data survives.
fn transplant_jpeg_meta(src: &Path, dst: &Path) -> Result<(), String> {
    let segs = jpeg_meta_segments(src);
    if segs.is_empty() {
        return Ok(());
    }
    let out = fs::read(dst).map_err(|e| e.to_string())?;
    if out.len() < 2 || out[0] != 0xFF || out[1] != 0xD8 {
        return Ok(());
    }
    // Skip any metadata the encoder already wrote, then splice ours in after SOI.
    let mut body_start = 2usize;
    while body_start + 4 <= out.len() && out[body_start] == 0xFF {
        let marker = out[body_start + 1];
        if marker != 0xE1 && marker != 0xE2 && marker != 0xED {
            break;
        }
        let len = ((out[body_start + 2] as usize) << 8) | out[body_start + 3] as usize;
        if len < 2 || body_start + 2 + len > out.len() {
            break;
        }
        body_start += 2 + len;
    }
    let mut merged = Vec::with_capacity(out.len() + 65536);
    merged.extend_from_slice(&out[..2]);
    for s in &segs {
        merged.extend_from_slice(s);
    }
    merged.extend_from_slice(&out[body_start..]);
    fs::write(dst, merged).map_err(|e| e.to_string())
}

/// Remove Exif and ICC segments from a JPEG. ffmpeg's -map_metadata -1 leaves
/// APP1/Exif in place, so stripping is done directly on the byte stream.
fn strip_jpeg_meta(path: &Path) -> Result<u64, String> {
    let data = fs::read(path).map_err(|e| e.to_string())?;
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Ok(data.len() as u64);
    }
    let mut out: Vec<u8> = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..2]);
    let mut i = 2usize;
    while i + 4 <= data.len() {
        if data[i] != 0xFF || data[i + 1] == 0xD8 {
            break;
        }
        let marker = data[i + 1];
        if marker == 0xD9 || marker == 0xDA {
            // end of header: copy the rest untouched
            out.extend_from_slice(&data[i..]);
            fs::write(path, out).map_err(|e| e.to_string())?;
            return Ok(fs::metadata(path).map(|m| m.len()).unwrap_or(0));
        }
        let len = ((data[i + 2] as usize) << 8) | data[i + 3] as usize;
        if len < 2 || i + 2 + len > data.len() {
            out.extend_from_slice(&data[i..]);
            fs::write(path, out).map_err(|e| e.to_string())?;
            return Ok(fs::metadata(path).map(|m| m.len()).unwrap_or(0));
        }
        let payload = i + 4;
        let is_exif = marker == 0xE1 && data.len() >= payload + 6 && &data[payload..payload + 6] == b"Exif\0\0";
        let is_icc = marker == 0xE2 && data.len() >= payload + 11 && &data[payload..payload + 11] == b"ICC_PROFILE";
        let is_xmp = marker == 0xE1 && data.len() >= payload + 28 && data[payload..payload + 28].starts_with(b"http://ns.adobe.com/xap");
        if !(is_exif || is_icc || is_xmp) {
            out.extend_from_slice(&data[i..i + 2 + len]);
        }
        i += 2 + len;
    }
    if out.len() > 2 {
        out.extend_from_slice(&data[i.min(data.len())..]);
    }
    fs::write(path, out).map_err(|e| e.to_string())?;
    Ok(fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

/// Copy the original into place. Used when compression does not make a file smaller,
/// or when an engine fails. If stripping was requested the copy is stripped too, so a
/// "kept original" result never silently carries GPS/EXIF back into the output.
fn keep_original(src: &Path, dst: &Path, s: &Settings) -> Result<u64, String> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    if dst.exists() {
        let _ = fs::remove_file(dst);
    }
    fs::copy(src, dst).map_err(|e| e.to_string())?;
    let ext = dst
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if s.strip_metadata {
        if ext == "jpg" || ext == "jpeg" {
            strip_jpeg_meta(dst)?;
        } else if let Some(ff) = ffmpeg() {
            let tmp = std::env::temp_dir().join(format!("sw_keep_{}.{}", uid(), ext));
            let r = run(&ff, &[
                "-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
                "-i".into(), q(dst), "-c".into(), "copy".into(),
                "-map_metadata".into(), "-1".into(), q(&tmp),
            ], 300);
            if r.is_ok() && fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false) {
                let _ = fs::remove_file(dst);
                if fs::rename(&tmp, dst).is_err() {
                    let _ = fs::copy(&tmp, dst);
                    let _ = fs::remove_file(&tmp);
                }
            } else {
                let _ = fs::remove_file(&tmp);
            }
        }
    }
    Ok(fs::metadata(dst).map(|m| m.len()).unwrap_or(0))
}

fn compress_one(src: &Path, dst: &Path, kind: &str, s: &Settings) -> Result<String, String> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let fmt = effective_format(s, kind);
    let mut note: String;
    // Every intermediate lives in a scratch dir next to the output, with a unique name,
    // so two workers never collide and no stray *.tmp.* files are left in the output tree.
    let scratch = std::env::temp_dir().join(format!("shrinkwin_{}", uid()));
    fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let work = |n: &str| scratch.join(n);

    let mut final_path: PathBuf = match kind {
        "jpeg" => {
            let cj = tool("cjpegli.exe").ok_or("cjpegli.exe missing")?;
            let out = work("enc.jpg");
            let mut args = vec![q(src), q(&out), "--quiet".into(), "-p".into(), "2".into()];
            if s.target_size_kb > 0 {
                args.push("--target_size".into());
                args.push((s.target_size_kb as u64 * 1024).to_string());
            } else if s.use_distance {
                args.push("-d".into());
                args.push(format!("{:.2}", s.custom_distance));
            } else {
                args.push("-q".into());
                args.push(s.custom_quality.to_string());
            }
            run(&cj, &args, 900)?;
            if !out.exists() {
                return Err("encoder produced no output".into());
            }
            note = "jpegli".into();
            out
        }
        "png" => {
            let ox = tool("oxipng.exe").ok_or("oxipng.exe missing")?;
            let out = work("enc.png");
            fs::copy(src, &out).map_err(|e| e.to_string())?;
            let mut args = vec!["-o".into(), "3".into(), "-q".into()];
            args.push("--strip".into());
            args.push(if s.strip_metadata { "all".into() } else { "safe".into() });
            args.push(q(&out));
            run(&ox, &args, 900)?;
            note = "oxipng".into();
            out
        }
        "heic" => {
            let ff = ffmpeg().ok_or("ffmpeg missing")?;
            let cj = tool("cjpegli.exe").ok_or("cjpegli.exe missing")?;
            let png = work("frame.png");
            run(&ff, &["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
                       "-i".into(), q(src), "-frames:v".into(), "1".into(), q(&png)], 600)?;
            let out = work("enc.jpg");
            let mut args = vec![q(&png), q(&out), "--quiet".into(), "-p".into(), "2".into()];
            if s.use_distance {
                args.push("-d".into());
                args.push(format!("{:.2}", s.custom_distance));
            } else {
                args.push("-q".into());
                args.push(s.custom_quality.to_string());
            }
            run(&cj, &args, 600)?;
            note = "heic to jpegli".into();
            out
        }
        "video" => {
            if !s.video_enabled {
                fs::copy(src, dst).map_err(|e| e.to_string())?;
                return Ok("copied (video off)".into());
            }
            let ff = ffmpeg().ok_or("ffmpeg missing")?;
            let preset = match s.preset.as_str() {
                "archive" => "medium",
                "web" => "fast",
                _ => "veryfast",
            };
            let crf = s.video_crf;
            let base = vec![
                "-hide_banner".to_string(), "-loglevel".into(), "error".into(), "-y".into(),
                "-i".into(), q(src), "-map_metadata".into(),
                if s.strip_metadata { "-1".into() } else { "0".into() },
                "-c:v".into(), "libx265".into(), "-preset".into(), preset.to_string(),
                "-crf".into(), crf.to_string(), "-tag:v".into(), "hvc1".into(),
                "-movflags".into(), "+faststart".into(), q(dst),
            ];
            let mut a = base.clone();
            a.insert(a.len() - 1, "-c:a".into());
            a.insert(a.len() - 1, "copy".into());
            if run(&ff, &a, 0).is_err() {
                let mut b = base.clone();
                b.insert(b.len() - 1, "-c:a".into());
                b.insert(b.len() - 1, "aac".into());
                b.insert(b.len() - 1, "-b:a".into());
                b.insert(b.len() - 1, "160k".into());
                run(&ff, &b, 0)?;
            }
            let _ = fs::remove_dir_all(&scratch);
            return Ok(format!("hevc crf {}", crf));
        }
        _ => {
            fs::copy(src, dst).map_err(|e| e.to_string())?;
            let _ = fs::remove_dir_all(&scratch);
            return Ok("copied".into());
        }
    };

    // cjpegli does not write EXIF or ICC, so carry them over from the source.
    if kind == "jpeg" && !s.strip_metadata {
        let _ = transplant_jpeg_meta(src, &final_path);
    }

    let ff = ffmpeg();

    // Smart resize: cap anything above 25 MP at 18 MP.
    if s.smart_resize && (kind == "jpeg" || kind == "png" || kind == "heic") {
        let (w, h) = dims(&final_path);
        if (w as u64) * (h as u64) > 25_000_000 {
            if let Some(ff) = &ff {
                let out = work("resized.jpg");
                let r = run(ff, &[
                    "-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
                    "-i".into(), q(&final_path),
                    "-vf".into(), "scale='min(6000,iw)':-2".into(),
                    "-q:v".into(), "2".into(), q(&out),
                ], 600);
                if r.is_ok() && out.exists() {
                    final_path = out;
                    note.push_str(" + resized");
                }
            }
        }
    }

    // Strip GPS/EXIF before saving.
    if s.strip_metadata && kind == "jpeg" {
        let _ = strip_jpeg_meta(&final_path);
        note.push_str(" + stripped");
    } else if s.strip_metadata && kind != "video" && fmt == "keep" {
        if let Some(ff) = &ff {
            let ext = final_path
                .extension()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_else(|| "jpg".into());
            let out = work(&format!("stripped.{}", ext));
            let r = run(ff, &[
                "-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
                "-i".into(), q(&final_path), "-c".into(), "copy".into(),
                "-map_metadata".into(), "-1".into(), q(&out),
            ], 300);
            if r.is_ok() && fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
                final_path = out;
                note.push_str(" + stripped");
            }
        }
    }

    // WebP / AVIF export replaces the final file.
    if fmt == "webp" || fmt == "avif" {
        let ff = ffmpeg().ok_or("ffmpeg missing for web/avif export")?;
        let out = work(&format!("export.{}", fmt));
        let mut args: Vec<String> = vec![
            "-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
            "-i".into(), q(&final_path), "-frames:v".into(), "1".into(),
        ];
        if fmt == "webp" {
            args.push("-c:v".into());
            args.push("libwebp".into());
            args.push("-quality".into());
            args.push(s.custom_quality.to_string());
            args.push("-compression_level".into());
            args.push("6".into());
        } else {
            args.push("-c:v".into());
            args.push("libaom-av1".into());
            args.push("-crf".into());
            args.push(s.custom_quality.to_string());
            args.push("-still-picture".into());
            args.push("1".into());
        }
        args.push(q(&out));
        run(&ff, &args, 600)?;
        if !out.exists() {
            return Err("export produced no output".into());
        }
        final_path = out;
        note.push_str(&format!(" + {}", fmt));
    }

    // Move the finished file into place.
    if dst.exists() {
        let _ = fs::remove_file(dst);
    }
    fs::rename(&final_path, dst)
        .or_else(|_| fs::copy(&final_path, dst).map(|_| ()).and_then(|_| fs::remove_file(&final_path)))
        .map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&scratch);

    if let Ok(md) = fs::metadata(src) {
        if let Ok(t) = md.modified() {
            if let Ok(f) = fs::File::options().write(true).open(dst) {
                let _ = f.set_modified(t);
            }
        }
    }
    Ok(note)
}

#[tauri::command]
fn start_job(app: AppHandle, files: Vec<MediaFile>, roots: Vec<String>, settings: Settings) -> Result<(), String> {
    let dest = PathBuf::from(&settings.dest);
    if settings.dest.is_empty() && !settings.replace_originals {
        return Err("Choose an output folder first".into());
    }
    let sh = Arc::new(Shared {
        cancel: AtomicBool::new(false),
        done: AtomicUsize::new(0),
        in_bytes: AtomicU64::new(0),
        out_bytes: AtomicU64::new(0),
        errors: AtomicUsize::new(0),
        kept: AtomicUsize::new(0),
    });
    {
        let mut g = CANCEL.lock().unwrap();
        *g = Some(sh.clone());
    }
    let total = files.len();
    let app2 = app.clone();
    thread::spawn(move || {
        let mut results: Vec<ItemResult> = vec![];
        for f in files {
            if sh.cancel.load(Ordering::SeqCst) {
                break;
            }
            let src = PathBuf::from(&f.path);
            // Build destination path.
            let root_name = roots
                .iter()
                .find(|r| f.path.starts_with(r.as_str()))
                .map(|r| {
                    let p = PathBuf::from(r);
                    // A right-clicked file writes next to a folder named after its parent,
                    // not "photo.jpg-compressed".
                    if p.is_file() {
                        p.parent()
                            .and_then(|x| x.file_name())
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "folder".into())
                    } else {
                        p.file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "folder".into())
                    }
                })
                .unwrap_or_else(|| "folder".into());
            let dst = if settings.replace_originals {
                let rel = out_name(&f.rel, &f.kind, &effective_format(&settings, &f.kind));
                src.with_file_name(Path::new(&rel).file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_else(|| f.name.clone()))
            } else {
                let rel = out_name(&f.rel, &f.kind, &effective_format(&settings, &f.kind));
                dest.join(format!("{}-compressed", root_name)).join(rel)
            };
            let in_size = f.size;
            let r = compress_one(&src, &dst, &f.kind, &settings);
            let mut ok = true;
            let mut after = 0u64;
            let mut note = String::new();
            match r {
                Ok(n) => {
                    note = n;
                    after = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
                    if after >= in_size && in_size > 0 {
                        after = keep_original(&src, dst.as_path(), &settings).unwrap_or(in_size);
                        note.push_str(" (kept original)");
                        sh.kept.fetch_add(1, Ordering::SeqCst);
                    }
                }
                Err(e) => {
                    ok = false;
                    note = e.clone();
                    sh.errors.fetch_add(1, Ordering::SeqCst);
                    after = keep_original(&src, dst.as_path(), &settings).unwrap_or(in_size);
                }
            }
            sh.in_bytes.fetch_add(in_size, Ordering::SeqCst);
            sh.out_bytes.fetch_add(after, Ordering::SeqCst);
            let done = sh.done.fetch_add(1, Ordering::SeqCst) + 1;
            let (w, h) = if ok { dims(Path::new(&dst.to_string_lossy().to_string())) } else { (0, 0) };
            results.push(ItemResult {
                path: f.path.clone(),
                name: f.name.clone(),
                out_path: dst.to_string_lossy().to_string(),
                before: in_size,
                after,
                note,
                ok,
                width: w,
                height: h,
            });
            let _ = app2.emit(
                "progress",
                Progress {
                    done,
                    total,
                    current: f.name.clone(),
                    in_bytes: sh.in_bytes.load(Ordering::SeqCst),
                    out_bytes: sh.out_bytes.load(Ordering::SeqCst),
                    saved: sh.in_bytes.load(Ordering::SeqCst) - sh.out_bytes.load(Ordering::SeqCst),
                    errors: sh.errors.load(Ordering::SeqCst),
                    kept: sh.kept.load(Ordering::SeqCst),
                    finished: done >= total,
                },
            );
            let _ = app2.emit("item", results.last().unwrap());
        }
        let _ = app2.emit("jobdone", results);
    });
    Ok(())
}

static CANCEL: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

#[tauri::command]
fn cancel_job() {
    if let Ok(g) = CANCEL.lock() {
        if let Some(s) = g.as_ref() {
            s.cancel.store(true, Ordering::SeqCst);
        }
    }
}

// ---------------------------------------------------------------- preview

#[tauri::command]
fn preview(path: String, max: u32) -> Result<String, String> {
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Err("no file".into());
    }
    let ff = ffmpeg().ok_or("ffmpeg missing")?;
    let tmp = std::env::temp_dir().join(format!("sw_prev_{}.jpg", uid()));
    let scale = format!("scale='min({},iw)':-2", max);
    run(&ff, &[
        "-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
        "-i".into(), q(&p), "-vf".into(), scale, "-q:v".into(), "3".into(), q(&tmp),
    ], 300)?;
    let bytes = fs::read(&tmp).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&tmp);
    use std::io::Write;
    let _ = std::io::stdout().flush();
    Ok(base64(&bytes))
}

fn base64(b: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len() * 4 / 3 + 4);
    for c in b.chunks(3) {
        let n = ((c[0] as u32) << 16) | ((*c.get(1).unwrap_or(&0) as u32) << 8) | (*c.get(2).unwrap_or(&0) as u32);
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if c.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if c.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

// ---------------------------------------------------------------- system

#[tauri::command]
fn open_folder(path: String) {
    let _ = Command::new("explorer.exe").arg(path).spawn();
}

/// Media extensions ShrinkWin should appear on when a file is right-clicked.
const MEDIA_EXTS: [&str; 8] = [".jpg", ".jpeg", ".png", ".heic", ".heif", ".mp4", ".mov", ".m4v"];

#[tauri::command]
fn context_menu_installed() -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        return hkcu
            .open_subkey(r"Software\Classes\Directory\shell\ShrinkWin\command")
            .is_ok();
    }
    #[allow(unreachable_code)]
    false
}

#[tauri::command]
fn set_context_menu(install: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let base = "Software\\Classes";

        // Folder entry.
        let folder = format!(r"{}\Directory\shell\ShrinkWin", base);
        if !install {
            let _ = hkcu.delete_subkey_all(&folder);
            for ext in MEDIA_EXTS.iter() {
                let _ = hkcu.delete_subkey_all(format!(
                    r"{}\SystemFileAssociations\{}\shell\ShrinkWin",
                    base, ext
                ));
            }
            let _ = hkcu.delete_subkey_all(format!(r"{}\*\shell\ShrinkWin", base));
            return Ok(false);
        }

        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        // Folders: right-click a folder, compress everything inside it.
        {
            let (k, _) = hkcu
                .create_subkey(&folder)
                .map_err(|e| e.to_string())?;
            k.set_value("", &"Compress with ShrinkWin").map_err(|e| e.to_string())?;
            k.set_value("Icon", &format!("\"{}\",0", exe.display())).map_err(|e| e.to_string())?;
            k.set_value("MultiSelectModel", &"Player").map_err(|e| e.to_string())?;
            k.set_value("Position", &"Top").map_err(|e| e.to_string())?;
            let (c, _) = k.create_subkey("command").map_err(|e| e.to_string())?;
            c.set_value("", &format!("\"{}\" --compress \"%1\"", exe.display()))
                .map_err(|e| e.to_string())?;
        }

        // Files: per-extension entries so only media types get the verb, not every file on the PC.
        for ext in MEDIA_EXTS.iter() {
            let path = format!(r"{}\SystemFileAssociations\{}\shell\ShrinkWin", base, ext);
            if let Ok((k, _)) = hkcu.create_subkey(&path) {
                let _ = k.set_value("", &"Compress with ShrinkWin");
                let _ = k.set_value("Icon", &format!("\"{}\",0", exe.display()));
                let _ = k.set_value("MultiSelectModel", &"Player");
                let _ = k.set_value("Position", &"Top");
                if let Ok((c, _)) = k.create_subkey("command") {
                    let _ = c.set_value("", &format!("\"{}\" --compress \"%1\"", exe.display()));
                }
            }
        }
        return Ok(true);
    }
    #[allow(unreachable_code)]
    Ok(false)
}

#[tauri::command]
fn get_settings() -> Settings {
    load_settings()
}

#[tauri::command]
fn save_settings(s: Settings) {
    store_settings(&s);
}

#[tauri::command]
fn tool_status() -> serde_json::Value {
    serde_json::json!({
        "jpegli": tool("cjpegli.exe").is_some(),
        "oxipng": tool("oxipng.exe").is_some(),
        "ffmpeg": ffmpeg().is_some(),
    })
}

#[tauri::command]
fn initial_args() -> Vec<String> {
    std::env::args().skip(1).collect()
}

#[tauri::command]
fn biggest(path: String, limit: usize) -> Vec<MediaFile> {
    let mut v = scan(vec![path]);
    v.truncate(limit);
    v
}

// ---------------------------------------------------------------- watch folders

#[tauri::command]
fn set_watch(app: AppHandle, settings: Settings) {
    WATCH_STOP.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(120));
    if settings.watch_folders.is_empty() {
        return;
    }
    WATCH_STOP.store(false, Ordering::SeqCst);
    thread::spawn(move || {
        let mut seen: VecDeque<String> = VecDeque::new();
        loop {
            if WATCH_STOP.load(Ordering::SeqCst) {
                return;
            }
            for f in &settings.watch_folders {
                let root = PathBuf::from(f);
                let mut files = vec![];
                walk(&root, &mut files, 0);
                for p in files {
                    let s = p.to_string_lossy().to_string();
                    if seen.contains(&s) {
                        continue;
                    }
                    if let Ok(md) = fs::metadata(&p) {
                        if md.modified().ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs() < 20).unwrap_or(false) {
                            seen.push_back(s.clone());
                            if seen.len() > 4000 {
                                seen.pop_front();
                            }
                            let _ = app.emit("watched", s);
                        }
                    }
                }
            }
            thread::sleep(Duration::from_secs(5));
        }
    });
}

static WATCH_STOP: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------- main

fn main() {
    // Headless verification path: shrinkwin.exe --selftest <folder> --out <dir> [--preset archive|web|share]
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "--selftest") {
        let folder = argv.get(1).cloned().unwrap_or_default();
        let out = argv.iter().position(|a| a == "--out").and_then(|i| argv.get(i + 1).cloned()).unwrap_or_default();
        let preset = argv.iter().position(|a| a == "--preset").and_then(|i| argv.get(i + 1).cloned()).unwrap_or_else(|| "archive".into());
        let mut s = Settings::default();
        s.preset = preset;
        s.dest = out.clone();
        s.open_when_done = false;
        if let Some(i) = argv.iter().position(|a| a == "--format") {
            if let Some(v) = argv.get(i + 1) { s.output_format = v.clone(); }
        }
        if argv.iter().any(|a| a == "--strip") { s.strip_metadata = true; }
        if let Some(i) = argv.iter().position(|a| a == "--target-kb") {
            if let Some(v) = argv.get(i + 1) { s.target_size_kb = v.parse().unwrap_or(0); }
        }
        if let Some(i) = argv.iter().position(|a| a == "--quality") {
            if let Some(v) = argv.get(i + 1) {
                s.use_distance = false;
                s.custom_quality = v.parse().unwrap_or(84);
            }
        }
        if argv.iter().any(|a| a == "--resize") { s.smart_resize = true; }
        let files = scan(vec![folder.clone()]);
        let root_name = PathBuf::from(&folder)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "folder".into());
        let mut in_b: u64 = 0;
        let mut out_b: u64 = 0;
        let mut errs = 0;
        for f in &files {
            let dst = PathBuf::from(&out)
                .join(format!("{}-compressed", root_name))
                .join(out_name(&f.rel, &f.kind, &effective_format(&s, &f.kind)));
            match compress_one(Path::new(&f.path), &dst, &f.kind, &s) {
                Ok(n) => {
                    let mut after = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
                    let mut n = n;
                    if after >= f.size && f.size > 0 {
                        match keep_original(Path::new(&f.path), dst.as_path(), &s) {
                            Ok(sz) => after = sz,
                            Err(_) => after = f.size,
                        }
                        n.push_str(" (kept original)");
                    }
                    in_b += f.size;
                    out_b += after;
                    println!("OK   {} {} -> {} [{}]", f.name, f.size, after, n);
                }
                Err(e) => {
                    errs += 1;
                    println!("ERR  {} {}", f.name, e);
                }
            }
        }
        println!(
            "SUMMARY files={} in={} out={} saved={} errors={}",
            files.len(), in_b, out_b, in_b.saturating_sub(out_b), errs
        );
        println!("OUT {}", PathBuf::from(&out).join(format!("{}-compressed", root_name)).display());
        std::process::exit(if errs > 0 { 1 } else { 0 });
    }

    // Headless verb registration, used by the installer.
    if argv.iter().any(|a| a == "--register-verbs") {
        let ok = set_context_menu(true).unwrap_or(false);
        std::process::exit(if ok { 0 } else { 1 });
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            scan,
            start_job,
            cancel_job,
            preview,
            open_folder,
            context_menu_installed,
            set_context_menu,
            get_settings,
            save_settings,
            tool_status,
            initial_args,
            biggest,
            set_watch
        ])
        .setup(|app| {
            let _ = app.get_webview_window("main");
            // Register the Explorer verbs on every launch so an update or reinstall can never
            // leave the right-click entry missing. Idempotent: writes the same keys each time.
            let _ = set_context_menu(true);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running ShrinkWin");
}
