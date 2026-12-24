//! The example site, started as a program: what it does with `TRUSTED_PROXIES`, the setting that
//! names whose word about a visitor is believed. A value that names a wider network than any
//! proxy's, or networks that hold more addresses together than one, or what is no address and no
//! network, stops it when it starts, and what it read is said back in its log, once.

use std::process::{Command, Output};

/// Runs one console command of the site with `proxies` as the setting, or without the setting,
/// in a folder of its own with nothing of this shell's environment. The command lists the
/// routes: it needs the application started, and no database.
fn started_with(proxies: Option<&str>) -> Output {
    // A folder for each run: the tests here run side by side.
    static RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let folder = std::env::temp_dir().join(format!(
        "media-site-proxies-{}-{}",
        std::process::id(),
        RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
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

/// Every `/8` of IPv4 in one value, and the sixty-four of them from `64.0.0.0/8` up.
static EVERY_EIGHTH: &str = include_str!("every-eighth.txt");
static A_QUARTER: &str = include_str!("a-quarter.txt");

/// The spellings a reviewer started the site with, one by one, and a few more: what stops it,
/// with which reason, and what it starts with.
#[test]
fn a_setting_wider_than_a_proxy_or_unreadable_stops_the_site_when_it_starts() {
    for (setting, why) in [
        (
            "0.0.0.0/0",
            "hold more addresses together than any proxy's network does",
        ),
        ("::/0", "hold more addresses together than any proxy's network does"),
        (
            "10.1.2.3/0",
            "hold more addresses together than any proxy's network does",
        ),
        (
            "0.0.0.0/00",
            "hold more addresses together than any proxy's network does",
        ),
        // Everyone, in two halves; and each half alone.
        (
            "0.0.0.0/1,128.0.0.0/1",
            "hold more addresses together than any proxy's network does",
        ),
        (
            "0.0.0.0/1, 128.0.0.0/1",
            "hold more addresses together than any proxy's network does",
        ),
        (
            "0.0.0.0/1",
            "hold more addresses together than any proxy's network does",
        ),
        (
            "::/1,8000::/1",
            "hold more addresses together than any proxy's network does",
        ),
        (
            "::ffff:127.0.0.1",
            "an IPv4 address written inside an IPv6 one: it would be believed by nobody",
        ),
        ("::ffff:127.0.0.1", "Write `127.0.0.1` instead"),
        ("::ffff:127.0.0.0/104", "Write `127.0.0.0/8` instead"),
        ("172.31.96.10,::ffff:7f00:1", "Write `127.0.0.1` instead"),
        (
            "10.0.0.0/7",
            "hold more addresses together than any proxy's network does",
        ),
        (
            "172.31.96.10,0.0.0.0/0",
            "hold more addresses together than any proxy's network does",
        ),
        // Networks that are each a proxy's width, and everyone together: every /8 there is, and
        // the sixty-four from 64.0.0.0/8 up.
        (
            EVERY_EIGHTH,
            "hold more addresses together than any proxy's network does",
        ),
        (A_QUARTER, "hold more addresses together than any proxy's network does"),
        ("::/16", "hold more addresses together than any proxy's network does"),
        (
            "::ffff:0.0.0.0/95",
            "hold more addresses together than any proxy's network does",
        ),
        ("*", "neither an address nor a network"),
        ("172.31.96.10, *", "neither an address nor a network"),
        ("\"*\"", "neither an address nor a network"),
        ("'0.0.0.0/0'", "neither an address nor a network"),
        ("000.000.000.000/0", "neither an address nor a network"),
        ("0/0", "neither an address nor a network"),
        ("proxy.internal", "neither an address nor a network"),
    ] {
        let output = started_with(Some(setting));
        let said = said(&output);
        assert!(!output.status.success(), "{setting}: the site started: {said}");
        assert!(
            said.contains("TRUSTED_PROXIES") && said.contains(why),
            "{setting}: {said}"
        );
        // Nothing was served or listed: the site stopped before it did anything.
        assert!(!said.contains("/admin"), "{setting}: {said}");
    }
}

/// An address, and a network no wider than a proxy's, start the site, and the log says the
/// setting back as it was read.
#[test]
fn an_address_and_a_network_of_a_proxys_width_start_the_site() {
    for setting in ["127.0.0.1", "127.0.0.0/8", "::1", "10.0.0.0/8, 2001:db8::/32"] {
        let output = started_with(Some(setting));
        let said = said(&output);
        assert!(output.status.success(), "{setting}: {said}");
        let lines: Vec<&str> = said
            .lines()
            .filter(|line| line.contains("about who a visitor is"))
            .collect();
        assert_eq!(lines.len(), 1, "{setting}: {said}");
        for entry in setting.split(',').map(str::trim) {
            assert!(lines[0].contains(entry), "{setting}: {}", lines[0]);
        }
    }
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
