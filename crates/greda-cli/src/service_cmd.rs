//! `greda service install|uninstall|status` — register the background daemon as
//! an OS service so it runs on login without a terminal (build-plan S9).
//!
//! macOS → a per-user launchd agent (`~/Library/LaunchAgents`). Linux → a
//! `systemd --user` unit. Both are user-scoped (no sudo, no root-owned files) and
//! run `greda serve`. No secret is written to any file — the MCP bearer token
//! still lives in the OS keychain (ADR-0006); the plist/unit only names the
//! binary and its args. No `PreToolUse` hook, ever.

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

#[cfg(target_os = "macos")]
const LABEL: &str = "net.greda.daemon";

/// Absolute path to the running `greda` binary — what the service will launch.
fn exe() -> Result<PathBuf> {
    std::env::current_exe().context("resolve the greda binary path")
}

#[allow(clippy::needless_return)] // cfg-dispatched body: the active platform's block IS the whole fn
pub fn install(http: bool) -> Result<()> {
    let bin = exe()?;
    let args: Vec<String> = if http {
        vec!["serve".into(), "--http".into()]
    } else {
        vec!["serve".into()]
    };

    #[cfg(target_os = "macos")]
    {
        let plist_path = launch_agents_dir()?.join(format!("{LABEL}.plist"));
        fs::create_dir_all(plist_path.parent().unwrap()).ok();
        fs::write(&plist_path, macos_plist(&bin, &args))
            .with_context(|| format!("write {}", plist_path.display()))?;
        // Reload idempotently: bootout an old copy (ignore "not loaded"), then bootstrap.
        let uid = users_id();
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{uid}/{LABEL}")])
            .status();
        run(
            "launchctl",
            &[
                "bootstrap",
                &format!("gui/{uid}"),
                plist_path.to_str().unwrap(),
            ],
        )?;
        run("launchctl", &["enable", &format!("gui/{uid}/{LABEL}")])?;
        println!(
            "greda service installed (launchd, {}). It starts now and on every login.\n  plist: {}",
            if http { "HTTP :7749" } else { "stdio" },
            plist_path.display()
        );
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        let unit_path = systemd_user_dir()?.join("greda.service");
        fs::create_dir_all(unit_path.parent().unwrap()).ok();
        fs::write(&unit_path, systemd_unit(&bin, &args))
            .with_context(|| format!("write {}", unit_path.display()))?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", "--now", "greda.service"])?;
        println!(
            "greda service installed (systemd --user, {}). Enabled + started.\n  unit: {}",
            if http { "HTTP :7749" } else { "stdio" },
            unit_path.display()
        );
        return Ok(());
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (bin, args);
        bail!(
            "`greda service` supports macOS (launchd) and Linux (systemd --user); run `greda serve` manually on this platform"
        );
    }
}

#[allow(clippy::needless_return)] // cfg-dispatched body: the active platform's block IS the whole fn
pub fn uninstall() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let uid = users_id();
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{uid}/{LABEL}")])
            .status();
        let plist_path = launch_agents_dir()?.join(format!("{LABEL}.plist"));
        let _ = fs::remove_file(&plist_path);
        println!("greda service uninstalled (launchd).");
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", "greda.service"])
            .status();
        let unit_path = systemd_user_dir()?.join("greda.service");
        let _ = fs::remove_file(&unit_path);
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        println!("greda service uninstalled (systemd --user).");
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    bail!("`greda service` is not supported on this platform");
}

#[allow(clippy::needless_return)] // cfg-dispatched body: the active platform's block IS the whole fn
pub fn status() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let uid = users_id();
        let out = Command::new("launchctl")
            .args(["print", &format!("gui/{uid}/{LABEL}")])
            .output();
        match out {
            Ok(o) if o.status.success() => println!("greda service: installed + loaded (launchd)"),
            _ => println!("greda service: not installed (launchd)"),
        }
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let o = Command::new("systemctl")
            .args(["--user", "is-active", "greda.service"])
            .output()
            .context("run systemctl")?;
        let state = String::from_utf8_lossy(&o.stdout);
        println!("greda service (systemd --user): {}", state.trim());
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    bail!("`greda service` is not supported on this platform");
}

#[cfg(target_os = "macos")]
fn launch_agents_dir() -> Result<PathBuf> {
    Ok(dirs_home()?.join("Library").join("LaunchAgents"))
}

#[cfg(target_os = "linux")]
fn systemd_user_dir() -> Result<PathBuf> {
    Ok(dirs_home()?.join(".config").join("systemd").join("user"))
}

#[allow(dead_code)]
fn dirs_home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is unset")
}

#[cfg(target_os = "macos")]
fn users_id() -> String {
    // The launchd domain is keyed by numeric uid; `id -u` is portable + already
    // present on every macOS box.
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "501".to_string())
}

#[allow(dead_code)]
fn run(cmd: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(cmd)
        .args(args)
        .status()
        .with_context(|| format!("run {cmd}"))?;
    if !status.success() {
        bail!("{cmd} {args:?} failed ({status})");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_plist(bin: &std::path::Path, args: &[String]) -> String {
    let mut arg_xml = format!("    <string>{}</string>\n", xml(&bin.to_string_lossy()));
    for a in args {
        arg_xml.push_str(&format!("    <string>{}</string>\n", xml(a)));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{arg_xml}  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Background</string>
</dict>
</plist>
"#
    )
}

#[cfg(target_os = "linux")]
fn systemd_unit(bin: &std::path::Path, args: &[String]) -> String {
    let exec = std::iter::once(bin.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "[Unit]\nDescription=Greda code-intelligence daemon\nAfter=network.target\n\n\
         [Service]\nExecStart={exec}\nRestart=on-failure\n\n\
         [Install]\nWantedBy=default.target\n"
    )
}

/// Minimal XML entity-escape for plist string values.
#[cfg(target_os = "macos")]
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
