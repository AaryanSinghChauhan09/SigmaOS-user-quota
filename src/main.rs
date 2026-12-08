#![forbid(unsafe_code)]
//! SigmaOS-user-quota — userspace per-user usage/limit CLI.
//!
//! Commands:
//!   report [user]                  usage vs limits for all/users
//!   set <user> <soft_mib> <hard_mib>   set limits (0 = unlimited)
//!   limits                         show limits file
//!   unset <user>                   remove limits
//!   paths                          show configured scan paths
//!   check                          report + exit code (0/1/2)
//!
//! State: $SIGMAOS_QUOTA_DIR or XDG state sigmaos/user-quota/
//! ({quota.conf,limits.tsv}).

use std::process::ExitCode;

use user_quota::{
    load_limits, passwd_map, report, scan_paths, set_limit, worst_status, QuotaStatus,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-quota: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!("usage: sigmaos-quota <report|set|limits|unset|paths|check> ...");
    ExitCode::from(2)
}

fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

fn status_str(e: &user_quota::QuotaEntry) -> &'static str {
    match e.status() {
        QuotaStatus::Ok => "ok",
        QuotaStatus::Warn => "WARN",
        QuotaStatus::Hard => "HARD",
    }
}

fn print_entry(e: &user_quota::QuotaEntry) {
    let limit = if e.soft_bytes > 0 || e.hard_bytes > 0 {
        format!("{}/{}", mib(e.soft_bytes), mib(e.hard_bytes))
    } else {
        "unlimited".to_string()
    };
    println!(
        "{:<16} uid={:<6} used={:>8} MiB  limit={:>12}  {}",
        e.user,
        e.uid,
        mib(e.used_bytes),
        limit,
        status_str(e)
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    match cmd.as_str() {
        "report" | "check" => {
            let filter = args.get(1).cloned();
            match report() {
                Ok(entries) => {
                    let mut shown = 0;
                    for e in &entries {
                        if let Some(f) = &filter {
                            if &e.user != f && e.uid.to_string() != *f {
                                continue;
                            }
                        }
                        print_entry(e);
                        shown += 1;
                    }
                    if shown == 0 {
                        println!("no users");
                    }
                    if cmd == "check" {
                        return match worst_status(&entries) {
                            QuotaStatus::Hard => ExitCode::from(2),
                            QuotaStatus::Warn => ExitCode::from(1),
                            QuotaStatus::Ok => ExitCode::SUCCESS,
                        };
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("report failed: {e}")),
            }
        }
        "set" => {
            let (Some(user), Some(soft), Some(hard)) = (args.get(1), args.get(2), args.get(3))
            else {
                return usage();
            };
            let Ok(soft_mib) = soft.parse::<u64>() else {
                return fail("soft must be MiB integer");
            };
            let Ok(hard_mib) = hard.parse::<u64>() else {
                return fail("hard must be MiB integer");
            };
            if hard_mib > 0 && soft_mib > hard_mib {
                return fail("soft limit exceeds hard limit");
            }
            match passwd_map() {
                Ok(users) if !users.values().any(|n| n == user) => {
                    return fail(format!("unknown user {user}"));
                }
                Err(e) => return fail(format!("cannot read passwd: {e}")),
                _ => {}
            }
            match set_limit(user, soft_mib, hard_mib) {
                Ok(()) => {
                    println!("{user}: soft={soft_mib} MiB hard={hard_mib} MiB");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("set failed: {e}")),
            }
        }
        "limits" => match load_limits() {
            Ok(limits) => {
                if limits.is_empty() {
                    println!("no limits configured");
                }
                for (u, (s, h)) in &limits {
                    println!("{u}\t{}\t{}", s / (1024 * 1024), h / (1024 * 1024));
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("limits failed: {e}")),
        },
        "unset" => {
            let Some(user) = args.get(1) else {
                return usage();
            };
            match set_limit(user, 0, 0) {
                Ok(()) => {
                    println!("{user}: limits removed");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("unset failed: {e}")),
            }
        }
        "paths" => match scan_paths() {
            Ok(paths) => {
                for (p, label) in &paths {
                    println!("{}\t{}", p.display(), label);
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("paths failed: {e}")),
        },
        _ => usage(),
    }
}
