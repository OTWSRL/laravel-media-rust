//! The example site, started as a program on SQLite with the library's files set to go to a
//! bucket: a pairing the library does not take. The server and a worker do not start, and say
//! why and what to change; the commands that put a site right still run. What decides it is
//! what is true: the driver of the connection the rows are written on, whatever the connection
//! is called, and what kind of disk the environment's names stand for.

use std::path::PathBuf;
use std::process::{Command, Output};

/// A folder for one run: the tests here run side by side.
fn folder() -> PathBuf {
    static RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let folder = std::env::temp_dir().join(format!(
        "media-site-start-{}-{}",
        std::process::id(),
        RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    std::fs::create_dir_all(folder.join("storage/app")).expect("a folder for the run");

    folder
}

/// The settings of a bucket that is asked nothing: a disk's kind is read from its settings.
const A_BUCKET: [(&str, &str); 5] = [
    ("AWS_BUCKET", "my-bucket"),
    ("AWS_DEFAULT_REGION", "us-east-1"),
    ("AWS_ACCESS_KEY_ID", "a-key-for-no-store"),
    ("AWS_SECRET_ACCESS_KEY", "a-secret-for-no-store"),
    ("AWS_URL", "https://storage.example.com/my-bucket"),
];

/// Runs one console command of the site in `folder`, on the database `connection` at
/// `address`, with `further` settings and nothing of this shell's environment.
fn ran(folder: &PathBuf, connection: &str, address: &str, further: &[(&str, &str)], command: &[&str]) -> Output {
    let mut site = Command::new(env!("CARGO_BIN_EXE_media-site"));
    site.current_dir(folder)
        .env_clear()
        .envs([
            ("APP_ENV", "local"),
            ("APP_KEY", "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            ("SESSION_DRIVER", "database"),
            ("CACHE_STORE", "database"),
            ("QUEUE_CONNECTION", "database"),
            ("LOG_CHANNEL", "stderr"),
            ("LOG_LEVEL", "info"),
            ("DB_CONNECTION", connection),
            ("DATABASE_URL", address),
        ])
        .envs(A_BUCKET)
        .envs(further.iter().copied());

    site.args(command).output().expect("the site ran")
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

const SQLITE: &str = "sqlite://storage/app/start.sqlite?mode=rwc";

/// What the refusal says: the three reasons, and what to change.
const SAID: [&str; 6] = [
    "MEDIA_DISK or MEDIA_CONVERSIONS_DISK names a bucket",
    "a site that runs as several copies",
    "lets one writer in at a time",
    "inside a database transaction",
    "Set MEDIA_DISK to a disk of this server",
    "PostgreSQL, MySQL or MariaDB",
];

fn assert_refused(output: &Output, what: &str) {
    let said = said(output);
    assert!(!output.status.success(), "{what}: the site started: {said}");
    for part in SAID {
        assert!(said.contains(part), "{what}: `{part}` is not in: {said}");
    }
    // Nothing was served, worked or listed: the site stopped before it did anything.
    assert!(
        !said.contains("/admin") && !said.contains("Server running"),
        "{what}: {said}"
    );
}

#[test]
fn on_sqlite_with_a_bucket_for_the_librarys_files_the_site_does_not_start_and_says_why() {
    let folder = folder();
    for (settings, command) in [
        (vec![("MEDIA_DISK", "s3")], vec!["route:list"]),
        // The server, as it is started with a command and with none, and a worker.
        (
            vec![("MEDIA_DISK", "s3")],
            vec!["serve", "--host", "127.0.0.1", "--port", "8969"],
        ),
        (vec![("MEDIA_DISK", "s3")], vec!["--port", "8969"]),
        (vec![("MEDIA_DISK", "s3")], vec![]),
        (
            vec![("MEDIA_DISK", "s3")],
            vec!["queue:work", "--stop-when-empty", "--queue=media,default,media-sizes"],
        ),
        // The sizes alone in a bucket.
        (vec![("MEDIA_CONVERSIONS_DISK", "s3")], vec!["route:list"]),
        (
            vec![("MEDIA_DISK", "public"), ("MEDIA_CONVERSIONS_DISK", "s3")],
            vec!["route:list"],
        ),
        // A command that puts a site right, with an option in front of it or as a later word.
        (vec![("MEDIA_DISK", "s3")], vec!["--quiet", "migrate"]),
        (vec![("MEDIA_DISK", "s3")], vec!["route:list", "migrate"]),
    ] {
        let what = format!("{settings:?} {command:?}");
        assert_refused(&ran(&folder, "sqlite", SQLITE, &settings, &command), &what);
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn the_commands_that_put_a_site_right_run_on_sqlite_with_a_bucket_named() {
    let folder = folder();
    let bucket = [("MEDIA_DISK", "s3")];
    // `key:generate` writes the key into the folder's `.env`, which is there for it.
    std::fs::write(folder.join(".env"), "APP_KEY=\n").expect("a file for the key");
    for command in [
        vec!["key:generate", "--force"],
        vec!["migrate", "--force"],
        vec!["migrate:status"],
        vec!["list"],
        vec!["--help"],
    ] {
        let output = ran(&folder, "sqlite", SQLITE, &bucket, &command);
        assert!(output.status.success(), "{command:?}: {}", said(&output));
    }
    let key = std::fs::read_to_string(folder.join(".env")).expect("the file for the key");
    assert!(key.trim().len() > "APP_KEY=".len(), "no key was written: {key:?}");
    // `migrate` made the library's tables there.
    let status = said(&ran(&folder, "sqlite", SQLITE, &bucket, &["migrate:status"]));
    assert!(status.contains("create_media_items"), "{status}");
    // And the server still does not start in that folder.
    assert_refused(
        &ran(&folder, "sqlite", SQLITE, &bucket, &["route:list"]),
        "after migrate",
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// The storages an administrator saved are read where files are used and at no start: a command
/// that needs no database asks for none of the library's tables, which are not there before the
/// first migration.
#[test]
fn a_command_that_needs_no_database_asks_for_none_of_the_librarys_tables() {
    let folder = folder();
    std::fs::write(folder.join(".env"), "APP_KEY=\n").expect("a file for the key");
    let telling = [("MEDIA_DISK", "public"), ("LOG_LEVEL", "debug")];
    for command in [vec!["key:generate", "--force"], vec!["list"], vec!["route:list"]] {
        let output = ran(&folder, "sqlite", SQLITE, &telling, &command);
        let said = said(&output);
        assert!(output.status.success(), "{command:?}: {said}");
        assert!(
            !said.contains("media_storage") && !said.contains("no such table") && !said.contains("ERROR"),
            "{command:?} asked for a table: {said}"
        );
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn what_decides_is_the_connections_driver_and_the_disks_kind_and_no_name() {
    let folder = folder();
    let bucket = [("MEDIA_DISK", "s3")];
    // A connection called `main` whose rows are in SQLite is refused.
    assert_refused(
        &ran(&folder, "main", SQLITE, &bucket, &["route:list"]),
        "a connection named main",
    );
    // One called `sqlite` whose driver is PostgreSQL's is not: nothing is connected to for a
    // list of the routes.
    let postgres = "postgres://nobody@127.0.0.1:1/nothing";
    let output = ran(&folder, "sqlite", postgres, &bucket, &["route:list"]);
    assert!(output.status.success(), "a connection named sqlite: {}", said(&output));
    // On a server a bucket is taken as before, under whatever name.
    for (connection, address) in [
        ("postgres", postgres),
        ("mysql", "mysql://nobody@127.0.0.1:1/nothing"),
        ("mariadb", "mariadb://nobody@127.0.0.1:1/nothing"),
    ] {
        let output = ran(&folder, connection, address, &bucket, &["route:list"]);
        assert!(output.status.success(), "{connection}: {}", said(&output));
    }
    // SQLite with the files on this server's disk starts: unset, empty (which the framework
    // reads as unset), and by each local disk's name.
    for settings in [
        vec![],
        vec![("MEDIA_DISK", "")],
        vec![("MEDIA_DISK", "public")],
        vec![("MEDIA_DISK", "local")],
        vec![("MEDIA_DISK", "public"), ("MEDIA_CONVERSIONS_DISK", "")],
    ] {
        let output = ran(&folder, "sqlite", SQLITE, &settings, &["route:list"]);
        assert!(output.status.success(), "{settings:?}: {}", said(&output));
    }
    // A disk the application does not have stops it, and is named.
    for (name, why) in [("nope", "`nope`"), ("S3", "`S3`"), (" s3", "` s3`")] {
        let output = ran(&folder, "sqlite", SQLITE, &[("MEDIA_DISK", name)], &["route:list"]);
        let said = said(&output);
        assert!(
            !output.status.success(),
            "MEDIA_DISK={name:?}: the site started: {said}"
        );
        assert!(said.contains(why), "MEDIA_DISK={name:?}: {said}");
    }
    let _ = std::fs::remove_dir_all(&folder);
}
