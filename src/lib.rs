#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-user-quota: userspace per-user disk-usage accounting with
//! configurable soft/hard limits (warnquota-style reporting).
//!
//! Kernel-level quota (quotactl/setquota) requires filesystem quota
//! support and root; this component provides the *accounting and
//! reporting* layer that distros pair with it:
//! - per-user usage scan of configured roots, attributing
//!   `st_blocks*512` bytes to each file's owner uid
//! - uid→name resolution via /etc/passwd
//! - limits file (TSV: `user \t soft_mib \t hard_mib`) with
//!   warn/hard status classification
//! - `check` exit codes for cron/monitoring (0 ok, 1 warn, 2 hard)
//!
//! Config: $SIGMAOS_QUOTA_DIR/{quota.conf,limits.tsv}; paths in
//! quota.conf are `path<TAB>label` or bare paths.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// One user's usage vs limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaEntry {
    /// Login name.
    pub user: String,
    /// uid.
    pub uid: u32,
    /// Bytes used (st_blocks*512 sum).
    pub used_bytes: u64,
    /// Soft limit bytes (0 = unlimited).
    pub soft_bytes: u64,
    /// Hard limit bytes (0 = unlimited).
    pub hard_bytes: u64,
}

impl QuotaEntry {
    /// MiB used.
    pub fn used_mib(&self) -> u64 {
        self.used_bytes / (1024 * 1024)
    }

    /// Status: Ok / Warn / Hard / Unlimited.
    pub fn status(&self) -> QuotaStatus {
        if self.hard_bytes > 0 && self.used_bytes >= self.hard_bytes {
            QuotaStatus::Hard
        } else if self.soft_bytes > 0 && self.used_bytes >= self.soft_bytes {
            QuotaStatus::Warn
        } else {
            QuotaStatus::Ok
        }
    }
}

/// Quota status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaStatus {
    /// Under soft limit (or unlimited).
    Ok,
    /// Over soft, under hard.
    Warn,
    /// Over hard.
    Hard,
}

// ================= config =================

/// Config/state dir.
pub fn state_dir() -> PathBuf {
    if let Ok(d) = std::env::var("SIGMAOS_QUOTA_DIR") {
        return PathBuf::from(d);
    }
    std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|_| PathBuf::from("/tmp"))
        .join("sigmaos/user-quota")
}

/// Paths to scan: each non-comment line of quota.conf is a path
/// (optionally `path\tlabel`). Default: /home.
pub fn scan_paths() -> io::Result<Vec<(PathBuf, String)>> {
    let conf = state_dir().join("quota.conf");
    let mut out = Vec::new();
    match fs::read_to_string(&conf) {
        Ok(text) => {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut it = line.split('\t');
                let path = it.next().unwrap_or("").trim();
                let label = it.next().unwrap_or(path).trim().to_string();
                if !path.is_empty() {
                    out.push((PathBuf::from(path), label));
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            out.push((PathBuf::from("/home"), "home".to_string()));
        }
        Err(e) => return Err(e),
    }
    Ok(out)
}

/// Parse limits TSV: `user \t soft_mib \t hard_mib`.
pub fn parse_limits(text: &str) -> BTreeMap<String, (u64, u64)> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split('\t');
        let (Some(user), Some(soft), Some(hard)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let soft_mib: u64 = soft.trim().parse().unwrap_or(0);
        let hard_mib: u64 = hard.trim().parse().unwrap_or(0);
        if !user.trim().is_empty() {
            map.insert(
                user.trim().to_string(),
                (soft_mib * 1024 * 1024, hard_mib * 1024 * 1024),
            );
        }
    }
    map
}

/// Load limits file.
pub fn load_limits() -> io::Result<BTreeMap<String, (u64, u64)>> {
    let path = state_dir().join("limits.tsv");
    match fs::read_to_string(&path) {
        Ok(text) => Ok(parse_limits(&text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e),
    }
}

/// Set a user's limits (soft/hard MiB; 0 = unlimited).
pub fn set_limit(user: &str, soft_mib: u64, hard_mib: u64) -> io::Result<()> {
    if user.is_empty() || user.contains(|c: char| c.is_whitespace() || c == '/' || c == '\\') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad user"));
    }
    let mut limits = load_limits()?;
    if soft_mib == 0 && hard_mib == 0 {
        limits.remove(user);
    } else {
        limits.insert(
            user.to_string(),
            (soft_mib * 1024 * 1024, hard_mib * 1024 * 1024),
        );
    }
    let dir = state_dir();
    fs::create_dir_all(&dir)?;
    let mut text = String::new();
    for (u, (s, h)) in &limits {
        text.push_str(&format!(
            "{u}\t{}\t{}\n",
            s / (1024 * 1024),
            h / (1024 * 1024)
        ));
    }
    let tmp = dir.join("limits.tsv.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, dir.join("limits.tsv"))
}

/// /etc/passwd uid→name map.
pub fn passwd_map() -> io::Result<BTreeMap<u32, String>> {
    let text = fs::read_to_string("/etc/passwd")?;
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let mut it = line.split(':');
        if let (Some(name), _, _, Some(uid)) = (it.next(), it.next(), it.next(), it.next()) {
            if let Ok(u) = uid.parse() {
                map.insert(u, name.to_string());
            }
        }
    }
    Ok(map)
}

// ================= scanning =================

/// Attributed bytes per uid under `root` (st_blocks*512, skips
/// symlinks, counts hardlinks once per inode).
pub fn scan_usage(root: &Path) -> io::Result<BTreeMap<u32, u64>> {
    let mut usage: BTreeMap<u32, u64> = BTreeMap::new();
    let mut seen_inodes: std::collections::BTreeSet<(u64, u64)> = std::collections::BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue, // permission denied etc — skip subtree
        };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(md) = e.metadata() else { continue }; // follows? DirEntry::metadata = symlink_metadata
            let ft = match e.file_type() {
                Ok(f) => f,
                Err(_) => continue,
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                // hardlink dedup: same (dev,ino) counted once
                if md.nlink() > 1 && !seen_inodes.insert((md.dev(), md.ino())) {
                    continue;
                }
                let bytes = md.blocks() * 512;
                *usage.entry(md.uid()).or_insert(0) += bytes;
            }
        }
    }
    Ok(usage)
}

/// Full usage report across all scan paths.
pub fn report() -> io::Result<Vec<QuotaEntry>> {
    let paths = scan_paths()?;
    let limits = load_limits()?;
    let users = passwd_map()?;
    let mut usage: BTreeMap<u32, u64> = BTreeMap::new();
    for (root, _) in &paths {
        if !root.exists() {
            continue;
        }
        for (uid, bytes) in scan_usage(root)? {
            *usage.entry(uid).or_insert(0) += bytes;
        }
    }
    // merge limits users even if no usage
    let mut all_uids: std::collections::BTreeSet<u32> = usage.keys().copied().collect();
    for name in limits.keys() {
        // find uid by name
        if let Some((uid, _)) = users.iter().find(|(_, n)| *n == name) {
            all_uids.insert(*uid);
        }
    }
    let mut out = Vec::new();
    for uid in all_uids {
        let name = users
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| format!("uid{uid}"));
        let (soft, hard) = limits.get(&name).copied().unwrap_or((0, 0));
        out.push(QuotaEntry {
            user: name,
            uid,
            used_bytes: usage.get(&uid).copied().unwrap_or(0),
            soft_bytes: soft,
            hard_bytes: hard,
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.used_bytes));
    Ok(out)
}

/// Worst status across entries (for exit codes).
pub fn worst_status(entries: &[QuotaEntry]) -> QuotaStatus {
    let mut worst = QuotaStatus::Ok;
    for e in entries {
        match e.status() {
            QuotaStatus::Hard => return QuotaStatus::Hard,
            QuotaStatus::Warn => worst = QuotaStatus::Warn,
            QuotaStatus::Ok => {}
        }
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn parse_limits_tsv() {
        let m = parse_limits("alice\t100\t200\n# comment\nbob\t0\t50\n");
        assert_eq!(m["alice"], (100 * 1024 * 1024, 200 * 1024 * 1024));
        assert_eq!(m["bob"].0, 0);
        assert_eq!(m["bob"].1, 50 * 1024 * 1024);
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn quota_conf_parse() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("sigmaos-quota-cfg-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("quota.conf"), "# c\n/home\tHome dirs\n/var\tVar\n").unwrap();
        std::env::set_var("SIGMAOS_QUOTA_DIR", &dir);
        let paths = scan_paths().unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].1, "Home dirs");
        assert_eq!(paths[1].0, PathBuf::from("/var"));
        std::env::remove_var("SIGMAOS_QUOTA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_classification() {
        let e = QuotaEntry {
            user: "a".into(),
            uid: 1,
            used_bytes: 150 * 1024 * 1024,
            soft_bytes: 100 * 1024 * 1024,
            hard_bytes: 200 * 1024 * 1024,
        };
        assert_eq!(e.status(), QuotaStatus::Warn);
        let e2 = QuotaEntry {
            used_bytes: 250 * 1024 * 1024,
            ..e.clone()
        };
        assert_eq!(e2.status(), QuotaStatus::Hard);
        let e3 = QuotaEntry {
            used_bytes: 50 * 1024 * 1024,
            ..e
        };
        assert_eq!(e3.status(), QuotaStatus::Ok);
    }

    #[test]
    fn scan_usage_attributes_by_uid() {
        let root = std::env::temp_dir().join(format!(
            "sigmaos-quota-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("f1"), vec![0u8; 10_000]).unwrap();
        fs::write(root.join("sub/f2"), vec![0u8; 20_000]).unwrap();
        let usage = scan_usage(&root).unwrap();
        let my_uid = fs::metadata(root.join("f1")).unwrap().uid();
        assert!(usage.contains_key(&my_uid));
        assert!(usage[&my_uid] > 0);
        // symlink not followed/counted
        std::os::unix::fs::symlink(root.join("f1"), root.join("link")).unwrap();
        let usage2 = scan_usage(&root).unwrap();
        assert_eq!(usage, usage2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn set_and_load_limit_roundtrip() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "sigmaos-quota-lim-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::env::set_var("SIGMAOS_QUOTA_DIR", &dir);
        set_limit("alice", 100, 200).unwrap();
        set_limit("bob", 0, 50).unwrap();
        let limits = load_limits().unwrap();
        assert_eq!(limits["alice"], (100 << 20, 200 << 20));
        assert_eq!(limits["bob"], (0, 50 << 20));
        set_limit("alice", 0, 0).unwrap(); // removes
        assert!(!load_limits().unwrap().contains_key("alice"));
        std::env::remove_var("SIGMAOS_QUOTA_DIR");
        let _ = fs::remove_dir_all(&dir);
    }
}
