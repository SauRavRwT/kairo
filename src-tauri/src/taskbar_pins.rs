
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_ALL, STGM};
use windows::Win32::UI::Shell::{
    ExtractIconExW, IShellLinkW, SHGetNameFromIDList, ShellLink,
    SIGDN_DESKTOPABSOLUTEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;
use windows::core::{Interface, PCWSTR};

use crate::types::AppInfo;
use crate::utils::{icon_to_base64, resolve_shortcut};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn taskbar_dir() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(Path::new(&appdata).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"))
}

fn lnk_files() -> Vec<PathBuf> {
    let Some(dir) = taskbar_dir() else { return Vec::new() };
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    read.filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .collect()
}

fn taskband_favorites() -> Option<Vec<u8>> {
    let out = std::process::Command::new("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband", "/v", "Favorites"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let hex = text.lines().find(|l| l.contains("REG_BINARY"))?.split("REG_BINARY").nth(1)?.trim().to_string();
    (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect()
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() { return None; }
    hay.windows(needle.len()).position(|w| w == needle)
}

unsafe fn store_item_path(lnk: &Path) -> Option<String> {
    let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL).ok()?;
    let persist: IPersistFile = shell_link.cast().ok()?;
    let wide: Vec<u16> = lnk.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    persist.Load(PCWSTR(wide.as_ptr()), STGM(0)).ok()?;

    let pidl = shell_link.GetIDList().ok()?;
    let name = SHGetNameFromIDList(pidl, SIGDN_DESKTOPABSOLUTEPARSING).ok();
    CoTaskMemFree(Some(pidl as *const _));
    let name = name?;
    let s = String::from_utf16_lossy(PCWSTR(name.0).as_wide());
    CoTaskMemFree(Some(name.0 as *const _));

    let lower = s.to_lowercase();
    lower.strip_prefix("shell:appsfolder\\").map(|_| format!("shell:AppsFolder\\{}", &s["shell:AppsFolder\\".len()..]))
}

fn effective_target(target: &str, args: &str) -> String {
    if target.to_lowercase().ends_with("\\update.exe") && args.to_lowercase().contains("--processstart") {
        let exe_name = args
            .split_whitespace()
            .skip_while(|a| !a.eq_ignore_ascii_case("--processStart"))
            .nth(1)
            .map(|s| s.trim_matches('"').to_string());
        if let (Some(exe_name), Some(root)) = (exe_name, Path::new(target).parent()) {
            let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("app-")))
                .collect();
            let version = |p: &PathBuf| -> Vec<u32> {
                p.file_name()
                    .map(|n| n.to_string_lossy().trim_start_matches("app-").split('.').filter_map(|s| s.parse().ok()).collect())
                    .unwrap_or_default()
            };
            dirs.sort_by_key(version);
            if let Some(found) = dirs.iter().rev().map(|d| d.join(&exe_name)).find(|p| p.exists()) {
                return found.to_string_lossy().to_string();
            }
        }
    }
    target.to_string()
}

fn is_explorer_pin(lnk: &Path) -> bool {
    let needle: Vec<u8> = "Microsoft.Windows.Explorer".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    std::fs::read(lnk).ok().is_some_and(|b| find_bytes(&b, &needle).is_some())
}

fn extract_uwp_ids_from_blob(blob: &[u8]) -> Vec<(usize, String)> {
    let mut results = Vec::new();
    let mut i = 0;
    while i < blob.len().saturating_sub(4) {
        if blob[i + 1] == 0 && blob[i] >= b'A' && blob[i] <= b'z' {
            let start = i;
            let mut s = Vec::new();
            let mut j = i;
            while j + 1 < blob.len() && blob[j + 1] == 0 && blob[j] >= 0x20 && blob[j] < 0x7F {
                s.push(blob[j]);
                j += 2;
            }
            let text = String::from_utf8_lossy(&s).to_string();
            if text.contains('!') && text.contains('_') && !text.ends_with(".lnk") && !text.ends_with(".exe") {
                results.push((start, text));
            }
            i = j;
        } else {
            i += 1;
        }
    }
    results.dedup_by(|a, b| a.1 == b.1);
    results
}

fn uwp_display_name(aumid: &str) -> String {
    let family = aumid.split('!').next().unwrap_or(aumid);
    let name_part = family.split('_').next().unwrap_or(family);
    let short = name_part.rsplit('.').next().unwrap_or(name_part);
    let mut result = String::new();
    for (i, ch) in short.chars().enumerate() {
        if ch.is_uppercase() && i > 0 {
            result.push(' ');
        }
        result.push(ch);
    }
    result
}

pub fn read_pins() -> Option<Vec<AppInfo>> {
    let files = lnk_files();
    let blob = taskband_favorites().unwrap_or_default();

    if files.is_empty() && blob.is_empty() { return None; }

    let mut all_items: Vec<(usize, AppInfo)> = Vec::new();
    let mut seen_lnk_names: std::collections::HashSet<String> = std::collections::HashSet::new();

    for p in &files {
        let file_name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let utf16: Vec<u8> = file_name.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let pos = find_bytes(&blob, &utf16).unwrap_or(usize::MAX);

        let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let lnk_str = p.to_string_lossy().to_string();

        let (path, executable, args) = if let Some((target, args)) = resolve_shortcut(&lnk_str) {
            let relaunched = effective_target(&target, &args) != target;
            let target = effective_target(&target, &args);
            let exe = Path::new(&target).file_name().map(|s| s.to_string_lossy().to_string());
            let args = (!relaunched && !args.trim().is_empty()).then_some(args);
            (target, exe, args)
        } else if is_explorer_pin(p) {
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
            (format!(r"{}\explorer.exe", windir), Some("explorer.exe".to_string()), None)
        } else if let Some(item) = unsafe { store_item_path(p) } {
            (item, None, None)
        } else {
            continue;
        };

        seen_lnk_names.insert(file_name.to_lowercase());
        all_items.push((pos, AppInfo { name, path, icon: None, is_running: false, hwnd: None, executable, all_hwnds: None, args }));
    }

    for (pos, aumid) in extract_uwp_ids_from_blob(&blob) {
        let already_covered = all_items.iter().any(|(_, a)| a.path.contains(&aumid));
        if already_covered { continue; }
        let name = uwp_display_name(&aumid);
        let path = format!("shell:AppsFolder\\{}", aumid);
        all_items.push((pos, AppInfo { name, path, icon: None, is_running: false, hwnd: None, executable: None, all_hwnds: None, args: None }));
    }

    all_items.sort_by_key(|(pos, _)| *pos);
    let apps: Vec<AppInfo> = all_items.into_iter().map(|(_, a)| a).collect();
    if apps.is_empty() { None } else { Some(apps) }
}

fn pin_shortcuts() -> &'static Vec<(String, PathBuf)> {
    static PINS: OnceLock<Vec<(String, PathBuf)>> = OnceLock::new();
    PINS.get_or_init(|| {
        lnk_files()
            .into_iter()
            .filter_map(|lnk| {
                resolve_shortcut(&lnk.to_string_lossy()).map(|(t, args)| (effective_target(&t, &args).to_lowercase(), lnk))
            })
            .collect()
    })
}

fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                out.push_str(&std::env::var(&after[..end]).unwrap_or_default());
                rest = &after[end + 1..];
            }
            None => { out.push_str(&rest[start..]); rest = ""; break; }
        }
    }
    out.push_str(rest);
    out
}

unsafe fn shortcut_custom_icon(lnk: &Path) -> Option<String> {
    let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL).ok()?;
    let persist: IPersistFile = shell_link.cast().ok()?;
    let wide: Vec<u16> = lnk.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    persist.Load(PCWSTR(wide.as_ptr()), STGM(0)).ok()?;

    let mut buf = [0u16; 260];
    let mut index = 0i32;
    shell_link.GetIconLocation(&mut buf, &mut index).ok()?;
    let loc = String::from_utf16_lossy(&buf).trim_matches(char::from(0)).to_string();
    if loc.trim().is_empty() { return None; }
    let loc = expand_env(&loc);
    if !Path::new(&loc).exists() { return None; }

    let loc_w: Vec<u16> = loc.encode_utf16().chain(std::iter::once(0)).collect();
    let mut large = windows::Win32::UI::WindowsAndMessaging::HICON::default();
    let n = ExtractIconExW(PCWSTR(loc_w.as_ptr()), index, Some(&mut large), None, 1);
    if n == 0 || large.is_invalid() { return None; }
    let icon = icon_to_base64(large);
    let _ = DestroyIcon(large);
    icon
}

pub fn icon_for_target(target: &str) -> Option<String> {
    if target.to_lowercase().starts_with("shell:") { return None; }
    let lower = target.to_lowercase();
    let (_, lnk) = pin_shortcuts().iter().find(|(t, _)| *t == lower)?;
    unsafe { shortcut_custom_icon(lnk) }
}
