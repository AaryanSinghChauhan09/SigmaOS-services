#![forbid(unsafe_code)]

//! SigmaOS-services — service supervisor CLI.
//!
//! Commands (state at --file PATH or $XDG_DATA_HOME/sigmaos/services.json):
//!   register <name> --category <cat> [--desc D] [--dep D]... [--restart no|always|onfailure:N]
//!   start|stop|fail <name> [error]     list | status <name> | order | validate | clear

use services::{RestartPolicy, ServiceCategory, ServiceState, ServiceSupervisor, ServiceUnit};
use std::path::PathBuf;
use std::process::ExitCode;

fn state_path() -> PathBuf {
    std::env::var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/share")
        })
        .join("sigmaos/services.json")
}

fn load(path: &PathBuf) -> ServiceSupervisor {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|_| ServiceSupervisor::load_from(path).ok())
        .unwrap_or_default()
}

fn parse_category(s: &str) -> Option<ServiceCategory> {
    Some(match s.to_lowercase().as_str() {
        "network" => ServiceCategory::Network,
        "audio" => ServiceCategory::Audio,
        "bluetooth" => ServiceCategory::Bluetooth,
        "power" => ServiceCategory::Power,
        "authentication" | "auth" => ServiceCategory::Authentication,
        "storage" => ServiceCategory::Storage,
        "backup" => ServiceCategory::Backup,
        "custom" => ServiceCategory::Custom,
        _ => return None,
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut path = state_path();
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--file" && i + 1 < args.len() {
            path = PathBuf::from(&args[i + 1]);
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    if rest.is_empty() {
        eprintln!("usage: services [--file PATH] register|start|stop|fail|list|status|order|validate|clear ...");
        return ExitCode::from(2);
    }
    let fail = |e: String| {
        eprintln!("error: {e}");
        ExitCode::FAILURE
    };
    let mut sup = load(&path);
    let persist = |s: &ServiceSupervisor| -> Result<(), String> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        s.save_to(&path).map_err(|e| e.to_string())
    };
    let state_str = |st: &ServiceState| -> String {
        match st {
            ServiceState::Stopped => "stopped".into(),
            ServiceState::Starting => "starting".into(),
            ServiceState::Running { pid, uptime_secs } => {
                format!("running(pid={pid},up={uptime_secs}s)")
            }
            ServiceState::Degraded { reason } => format!("degraded({reason})"),
            ServiceState::Failed { error } => format!("failed({error})"),
            ServiceState::Stopping => "stopping".into(),
        }
    };
    let cmd = rest[0].as_str();
    let code = match cmd {
        "register" => {
            let Some(name) = rest.get(1) else {
                return ExitCode::from(2);
            };
            let mut cat = ServiceCategory::Custom;
            let mut desc = String::new();
            let mut deps = Vec::new();
            let mut policy = RestartPolicy::OnFailure { max_retries: 3 };
            let mut j = 2;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--category" => {
                        if let Some(c) = rest.get(j + 1).and_then(|s| parse_category(s)) {
                            cat = c;
                        }
                        j += 2;
                    }
                    "--desc" => {
                        if let Some(d) = rest.get(j + 1) {
                            desc = d.clone();
                        }
                        j += 2;
                    }
                    "--dep" => {
                        if let Some(d) = rest.get(j + 1) {
                            deps.push(d.clone());
                        }
                        j += 2;
                    }
                    "--restart" => {
                        policy = match rest.get(j + 1).map(String::as_str) {
                            Some("no") => RestartPolicy::No,
                            Some("always") => RestartPolicy::Always,
                            Some(s) if s.starts_with("onfailure:") => RestartPolicy::OnFailure {
                                max_retries: s[10..].parse().unwrap_or(3),
                            },
                            _ => policy,
                        };
                        j += 2;
                    }
                    _ => j += 1,
                }
            }
            let mut unit = match ServiceUnit::new(name, cat, desc) {
                Ok(u) => u,
                Err(e) => return fail(e.to_string()),
            };
            unit = unit.with_restart_policy(policy);
            for d in deps {
                unit = unit.with_dependency(d);
            }
            match sup.register(unit) {
                Ok(()) => match persist(&sup) {
                    Ok(()) => {
                        println!("registered {name}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                },
                Err(e) => fail(e.to_string()),
            }
        }
        "start" | "stop" | "fail" => {
            let Some(name) = rest.get(1) else {
                return ExitCode::from(2);
            };
            let r = match cmd {
                "start" => sup.start(name),
                "stop" => sup.stop(name),
                _ => {
                    let err = rest
                        .get(2)
                        .cloned()
                        .unwrap_or_else(|| "manual failure".into());
                    sup.handle_failure(name, &err).map(|_| ())
                }
            };
            match r {
                Ok(()) => match persist(&sup) {
                    Ok(()) => {
                        println!("{cmd} {name} ok");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                },
                Err(e) => fail(e.to_string()),
            }
        }
        "list" => {
            let mut units: Vec<_> = sup.units().collect();
            units.sort_by(|a, b| a.name.cmp(&b.name));
            for u in units {
                println!("{:<20} {:<14} {}", u.name, u.category, state_str(&u.state));
            }
            ExitCode::SUCCESS
        }
        "status" => {
            let Some(name) = rest.get(1) else {
                return ExitCode::from(2);
            };
            match sup.get(name) {
                Some(u) => {
                    println!(
                        "{}: {} [{}] deps={:?} restarts={}",
                        u.name,
                        u.description,
                        state_str(&u.state),
                        u.dependencies,
                        u.restart_count
                    );
                    ExitCode::SUCCESS
                }
                None => fail(format!("service '{name}' not found")),
            }
        }
        "order" => match sup.startup_order() {
            Ok(order) => {
                for n in order {
                    println!("{n}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e.to_string()),
        },
        "validate" => match sup.validate_dependencies() {
            Ok(()) => {
                println!("dependencies OK");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e.to_string()),
        },
        "clear" => {
            sup = ServiceSupervisor::new();
            match persist(&sup) {
                Ok(()) => {
                    println!("cleared");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        _ => {
            eprintln!("unknown command: {cmd}");
            ExitCode::from(2)
        }
    };
    code
}
