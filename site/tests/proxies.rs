//! The example site, started as a program: what it does with `TRUSTED_PROXIES`, the setting that
//! names whose word about a visitor is believed. A value that is everyone stops it when it
//! starts, and what it read is said back in its log, once.

use std::process::{Command, Output};

/// Runs one console command of the site with `proxies` as the setting, or without the setting,
/// in a folder of its own with nothing of this shell's environment. The command lists the
/// routes: it needs the application started, and no database.
fn started_with(proxies: Option<&str>) -> Output {
    let folder = std::env::temp_dir().join(format!(
        "media-site-proxies-{}-{}",
        std::process::id(),
        proxies.map_or(0, str::len)
    ));
    std::fs::create_dir_all(&folder).expect("a folder for the run");
    let mut site = Command::new(env!("CARGO_BIN_EXE_media-site"));
    site.current_dir(&folder).env_clear().envs([
        ("APP_ENV", "local"),
        ("SESSION_DRIVER", "database"),
        ("CACHE_STORE", "database"),
        ("DB_CONNECTION", "sqlite"),
        ("LOG_CHANNEL", "stderr"),
        ("LOG_LEVEL", "info"),
    ]);
    if let Some(proxies) = proxies {
        site.env("TRUSTED_PROXIES", proxies);
    }
    let output = site.arg("route:list").output().expect("the site ran");
    let _ = std::fs::remove_dir_all(&folder);

    output
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_setting_that_believes_everyone_stops_the_site_when_it_starts() {
    for everyone in [
        "*",
        "0.0.0.0/0",
        "::/0",
        "10.1.2.3/0",
        "172.31.96.10,0.0.0.0/0",
        "172.31.96.10, *",
    ] {
        let output = started_with(Some(everyone));
        let said = said(&output);
        assert!(!output.status.success(), "{everyone}: the site started: {said}");
        assert!(
            said.contains("TRUSTED_PROXIES") && said.contains("is everyone"),
            "{everyone}: {said}"
        );
        // Nothing was served or listed: the site stopped before it did anything.
        assert!(!said.contains("/admin"), "{everyone}: {said}");
    }
    let output = started_with(Some("proxy.internal"));
    assert!(!output.status.success());
    assert!(
        said(&output).contains("neither an address nor a network"),
        "{}",
        said(&output)
    );
}

#[test]
fn the_setting_is_said_back_once_when_the_site_starts() {
    let output = started_with(Some("172.31.96.10"));
    let said_one = said(&output);
    assert!(output.status.success(), "{said_one}");
    let lines: Vec<&str> = said_one
        .lines()
        .filter(|line| line.contains("about who a visitor is"))
        .collect();
    assert_eq!(lines.len(), 1, "{said_one}");
    assert!(
        lines[0].contains("172.31.96.10") && lines[0].contains("TRUSTED_PROXIES"),
        "{}",
        lines[0]
    );

    let output = started_with(None);
    let said_none = said(&output);
    assert!(output.status.success(), "{said_none}");
    let lines: Vec<&str> = said_none
        .lines()
        .filter(|line| line.contains("about who a visitor is"))
        .collect();
    assert_eq!(lines.len(), 1, "{said_none}");
    assert!(lines[0].contains("believes nobody"), "{}", lines[0]);
}
