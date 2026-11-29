//! Parallel directory scanner (rayon work-stealing, one task per folder).
//!
//! Sizes come from the directory listing itself (FindNextFile data on Windows), so there is
//! no extra per-file system call. Reparse points (junctions, symlinks) are skipped to avoid
//! loops and double counting.

use rayon::prelude::*;
use std::collections::{BinaryHeap, HashMap};
use std::cmp::Reverse;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

pub struct File {
    pub name: Box<str>,
    pub size: u64,
}

#[derive(Default)]
pub struct Dir {
    pub name: Box<str>,
    pub size: u64,
    pub file_count: u64,
    pub dirs: Vec<Dir>,
    pub files: Vec<File>,
}

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
    pub denied: AtomicU64,
    pub cancel: AtomicBool,
    pub current: Mutex<String>,
}

pub struct TypeStat {
    pub ext: String,
    pub bytes: u64,
    pub count: u64,
}

pub struct ScanResult {
    pub root_path: String,
    pub root: Dir,
    pub types: Vec<TypeStat>,
    pub largest: Vec<(String, u64)>,
    pub elapsed: Duration,
    pub denied: u64,
    pub cancelled: bool,
}

fn scan_dir(path: &Path, name: Box<str>, p: &Progress) -> Dir {
    let mut dir = Dir { name, ..Default::default() };
    if p.cancel.load(Relaxed) {
        return dir;
    }
    let n = p.dirs.fetch_add(1, Relaxed);
    if n % 512 == 0 {
        if let Ok(mut c) = p.current.try_lock() {
            *c = path.display().to_string();
        }
    }
    let rd = match std::fs::read_dir(path) {
        Ok(rd) => rd,
        Err(_) => {
            p.denied.fetch_add(1, Relaxed);
            return dir;
        }
    };
    let mut subdirs = Vec::new();
    let mut bytes = 0u64;
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            continue;
        }
        let name: Box<str> = entry.file_name().to_string_lossy().into();
        if meta.is_dir() {
            subdirs.push((entry.path(), name));
        } else {
            let size = meta.len();
            bytes += size;
            dir.files.push(File { name, size });
        }
    }
    p.files.fetch_add(dir.files.len() as u64, Relaxed);
    p.bytes.fetch_add(bytes, Relaxed);

    dir.dirs = subdirs.into_par_iter().map(|(path, name)| scan_dir(&path, name, p)).collect();
    dir.dirs.sort_unstable_by(|a, b| b.size.cmp(&a.size));
    dir.files.sort_unstable_by(|a, b| b.size.cmp(&a.size));
    dir.files.shrink_to_fit();
    dir.size = bytes + dir.dirs.iter().map(|d| d.size).sum::<u64>();
    dir.file_count = dir.files.len() as u64 + dir.dirs.iter().map(|d| d.file_count).sum::<u64>();
    dir
}

fn collect_stats(dir: &Dir, path: &mut String, types: &mut HashMap<String, (u64, u64)>, top: &mut BinaryHeap<Reverse<(u64, String)>>) {
    const TOP: usize = 300;
    for f in &dir.files {
        let ext = match f.name.rfind('.') {
            Some(i) if i > 0 && f.name.len() - i <= 12 => f.name[i + 1..].to_lowercase(),
            _ => String::new(),
        };
        let e = types.entry(ext).or_default();
        e.0 += f.size;
        e.1 += 1;
        if top.len() < TOP || top.peek().is_some_and(|Reverse((s, _))| f.size > *s) {
            top.push(Reverse((f.size, format!("{}\\{}", path.trim_end_matches('\\'), f.name))));
            if top.len() > TOP {
                top.pop();
            }
        }
    }
    for d in &dir.dirs {
        let len = path.len();
        if !path.ends_with('\\') {
            path.push('\\');
        }
        path.push_str(&d.name);
        collect_stats(d, path, types, top);
        path.truncate(len);
    }
}

pub fn scan(root: &str, p: &Progress) -> ScanResult {
    let start = Instant::now();
    let dir = scan_dir(Path::new(root), root.into(), p);
    let mut types = HashMap::new();
    let mut top = BinaryHeap::new();
    let mut path = root.to_string();
    collect_stats(&dir, &mut path, &mut types, &mut top);

    let mut types: Vec<TypeStat> = types.into_iter().map(|(ext, (bytes, count))| TypeStat { ext, bytes, count }).collect();
    types.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes));
    let mut largest: Vec<(String, u64)> = top.into_iter().map(|Reverse((s, n))| (n, s)).collect();
    largest.sort_unstable_by(|a, b| b.1.cmp(&a.1));

    ScanResult {
        root_path: root.to_string(),
        root: dir,
        types,
        largest,
        elapsed: start.elapsed(),
        denied: p.denied.load(Relaxed),
        cancelled: p.cancel.load(Relaxed),
    }
}

// ------------------------------------------------------------------ drives

use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::core::HSTRING;

pub struct Drive {
    pub root: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
}

pub fn drives() -> Vec<Drive> {
    let mut out = Vec::new();
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let h = HSTRING::from(root.as_str());
            let t = GetDriveTypeW(&h);
            if t != 3 && t != 2 {
                continue; // fixed + removable only
            }
            let (mut free, mut total) = (0u64, 0u64);
            if GetDiskFreeSpaceExW(&h, None, Some(&mut total), Some(&mut free)).is_err() || total == 0 {
                continue;
            }
            let mut name = [0u16; 128];
            let _ = GetVolumeInformationW(&h, Some(&mut name), None, None, None, None);
            let n = name.iter().position(|&c| c == 0).unwrap_or(0);
            let label = String::from_utf16_lossy(&name[..n]);
            out.push(Drive {
                label: if label.is_empty() { if t == 2 { "Removable".into() } else { "Local Disk".into() } } else { label },
                root,
                total,
                free,
            });
        }
    }
    out
}
