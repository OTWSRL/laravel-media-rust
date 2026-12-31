//! What a storage may do to a move that a real one does seldom: it is the old one under another name, asked with a key
//! that may do more or less, or it gives back another file than it was given, and says nothing of it.
//!
//! The service here is a small one on a port of this machine: one bucket, which knows its keys by their names and
//! refuses a file that isn't there, as Amazon S3 refuses it to a key that may not list.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use laravel::config::filesystems::{DiskConfig, S3Disk};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::common::two_storages::*;
use super::common::{Account, account_as, bare, driver, enter, files, host_on, media_of, uploaded};
use crate::claim::Run;
use crate::copying::{NotCopied, Why};
use crate::moving::{self, Between, OnePlace, Stays, Stops};
use crate::place::{AtThisMoment, NewFilesGo};
use crate::removing;

/// May do everything but list.
const ALL: &str = "MAYALL";
/// May list as well, so that it is told when a file isn't there.
const ALSO_LISTS: &str = "MAYLIST";
/// May write and remove, and read nothing.
const NOT_READ: &str = "MAYNOTREAD";
/// May write alone.
const ONLY_WRITE: &str = "MAYONLYWRITE";
/// Is given each file with another last byte. No checksum of the service's says so.
const ALTERS: &str = "ISGIVENOTHERS";
/// Is given each file without its last byte, as if it were whole.
const CUTS: &str = "ISGIVENLESS";

type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// Starts the service, and answers with its port and what it holds.
fn service() -> (u16, Files) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port of this machine");
    let port = listener.local_addr().expect("the port").port();
    let holds = Files::default();
    let held = Arc::clone(&holds);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let held = Arc::clone(&held);
            std::thread::spawn(move || answers(stream, &held));
        }
    });

    (port, holds)
}

fn answers(mut stream: TcpStream, held: &Files) -> Option<()> {
    let mut read = Vec::new();
    let mut buffer = [0_u8; 8192];
    let body = loop {
        if let Some(at) = read.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        let count = stream.read(&mut buffer).ok().filter(|count| *count > 0)?;
        read.extend_from_slice(&buffer[..count]);
    };
    let head = String::from_utf8_lossy(&read[..body]).into_owned();
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, length)| length.trim().parse().unwrap_or(0));
    while read.len() < body + length {
        let count = stream.read(&mut buffer).ok().filter(|count| *count > 0)?;
        read.extend_from_slice(&buffer[..count]);
    }
    let mut first = head.split_whitespace();
    let (method, target) = (first.next()?, first.next()?);
    let path = target.split('?').next()?.to_owned();
    let may = |what: &str| match what {
        "GET" => [ALL, ALSO_LISTS, ALTERS, CUTS]
            .iter()
            .any(|key| head.contains(&format!("Credential={key}/"))),
        "DELETE" => !head.contains(&format!("Credential={ONLY_WRITE}/")),
        _ => true,
    };
    let mut files = held.lock().unwrap_or_else(PoisonError::into_inner);
    let (status, answer) = match method {
        "PUT" => {
            files.insert(path, read[body..].to_vec());
            ("200 OK", Vec::new())
        }
        "GET" | "HEAD" if may("GET") && files.contains_key(&path) => {
            let mut file = files[&path].clone();
            let last = file.pop().unwrap_or_default();
            if !head.contains(&format!("Credential={CUTS}/")) {
                file.push(last ^ u8::from(head.contains(&format!("Credential={ALTERS}/"))));
            }
            ("200 OK", file)
        }
        "DELETE" if may("DELETE") => {
            files.remove(&path);
            ("204 No Content", Vec::new())
        }
        "GET" | "HEAD" if head.contains(&format!("Credential={ALSO_LISTS}/")) => (
            "404 Not Found",
            b"<?xml version=\"1.0\"?><Error><Code>NoSuchKey</Code><Message>None</Message></Error>".to_vec(),
        ),
        _ => (
            "403 Forbidden",
            b"<?xml version=\"1.0\"?><Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>".to_vec(),
        ),
    };
    drop(files);
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nlast-modified: Thu, 31 Dec 2026 08:00:00 GMT\r\nconnection: \
         close\r\n\r\n",
        answer.len()
    );
    stream.write_all(head.as_bytes()).ok()?;

    stream.write_all(if method == "HEAD" { &[] } else { &answer }).ok()
}

/// `folder` of the service's one bucket, asked with `key`.
fn bucket(port: u16, key: &str, folder: &str) -> DiskConfig {
    DiskConfig::S3(
        S3Disk::new("files", "us-east-1")
            .endpoint(format!("http://127.0.0.1:{port}"))
            .path_style()
            .prefix(folder)
            .credentials(key, "a-secret"),
    )
}

fn with_disks(host: ApplicationBuilder, disks: [(&'static str, DiskConfig); 2]) -> Application {
    host.with_config(move |config, _| {
        for (name, disk) in &disks {
            config.filesystems.disks.insert((*name).to_owned(), disk.clone());
        }
    })
    .create()
}

fn between(from: &str, to: &str) -> Between {
    let to = NewFilesGo {
        storage: None,
        disk: to.to_owned(),
        sizes_disk: to.to_owned(),
    };

    Between::new(from.to_owned(), to)
}

/// Whether two disks are one place is found out by what the key of the old one may do, down to one that can do
/// nothing there. The small file it is found out with is gone afterwards. The database has no part in it: it is a
/// file of its own.
#[laravel::test]
async fn two_names_of_one_bucket_are_found_out_with_whatever_the_old_key_may_do() -> laravel::Result<()> {
    for (key, old, new, expected) in [
        (ALL, "library", "library", OnePlace::Yes),
        (ALL, "library", "other", OnePlace::No),
        (NOT_READ, "library", "library", OnePlace::ToRemovals),
        (NOT_READ, "library", "other", OnePlace::No),
        (ONLY_WRITE, "library", "library", OnePlace::Unknown),
    ] {
        let (port, holds) = service();
        let folder = tempfile::tempdir()?;
        let database = format!("sqlite://{}?mode=rwc", folder.path().join("database.sqlite").display());
        let host = host_on(&database, crate::service_provider::<Account>()).with_env("DB_CONNECTION", "sqlite");
        let app = with_disks(host, [("old", bucket(port, key, old)), ("new", bucket(port, ALL, new))]);
        app.scope(async || {
            app.command("migrate --force").await.assert_exit_code(0);
            let (at, mut between) = (AtThisMoment::read().await?, between("old", "new"));
            let one = between.disk(&at, "old").await?.expect("the old place");
            let other = between.disk(&at, "new").await?.expect("the new place");

            let found = between.is_one_place(&one, &other).await;

            assert_eq!(found, Ok(expected), "{key}, {old} and {new}");
            assert!(holds.lock().unwrap().is_empty(), "{key}: the small file is left");

            Ok::<_, laravel::Error>(())
        })
        .await?;
    }

    Ok(())
}

static HOLDS: OnceLock<BTreeMap<&'static str, (u16, Files)>> = OnceLock::new();

/// One service for each of the keys that the tests below use.
fn of(key: &str) -> &'static (u16, Files) {
    &HOLDS.get_or_init(|| {
        [ALL, ALSO_LISTS, NOT_READ, ONLY_WRITE, ALTERS, CUTS]
            .map(|key| (key, service()))
            .into()
    })[key]
}

/// The host with both of its storages at one folder of the service, the old one asked with `key`.
fn one_folder(key: &str) -> Application {
    if driver() == "sqlite" {
        return two_storages();
    }
    let port = of(key).0;
    let disks = [
        ("public", bucket(port, key, "library")),
        ("archive", bucket(port, ALL, "library")),
    ];

    with_disks(with_two_storages(bare()), disks)
}

fn a_key_that_may_do_all() -> Application {
    one_folder(ALL)
}

fn a_key_that_may_not_read() -> Application {
    one_folder(NOT_READ)
}

fn a_key_that_may_only_write() -> Application {
    one_folder(ONLY_WRITE)
}

/// The old storage is the new one under another name, and is asked with `key`: the "old" file is the only one there
/// is, and it stays, also where nobody can find that out.
async fn the_only_file_stays(app: &Application, key: &str, expected: removing::Ended) -> laravel::Result<()> {
    if driver() == "sqlite" {
        eprintln!("No bucket on SQLite: this test runs on PostgreSQL, MySQL and MariaDB.");
        return Ok(());
    }
    new_files_go_to_public(false).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(app, "Ada").await;
    let paper = uploaded(app, &ada, "a paper.pdf", &files::pdf()).await;
    let mut media = media_of(paper).await.expect("the record");
    assert_eq!(media.disk, "archive");
    let kept = of(key).1.lock().unwrap().clone();
    assert_eq!(kept.len(), 1);
    let old = json!({ "files": [{ "disk": "public", "path": media.original_path }] });
    media.attributes.insert("files_elsewhere".to_owned(), old);
    assert!(crate::records::write(&mut media).await?);

    let ended = removing::removes_old(&Run::new(None), &mut between("public", "archive"), &media).await?;

    assert_eq!(ended, expected, "{key}");
    assert_eq!(*of(key).1.lock().unwrap(), kept, "{key}: the only file was removed");

    Ok(())
}

#[laravel::test(app = a_key_that_may_do_all)]
async fn the_only_file_there_is_is_not_removed_as_an_old_one(app: Application) -> laravel::Result<()> {
    the_only_file_stays(&app, ALL, removing::Ended::Removed(0, None)).await
}

#[laravel::test(app = a_key_that_may_not_read)]
async fn the_only_file_is_not_removed_by_a_key_that_may_not_read_it(app: Application) -> laravel::Result<()> {
    the_only_file_stays(&app, NOT_READ, removing::Ended::Removed(0, None)).await
}

#[laravel::test(app = a_key_that_may_only_write)]
async fn nothing_is_removed_where_nobody_can_find_out_whether_it_is_the_only_file(
    app: Application,
) -> laravel::Result<()> {
    let refused = Stops::Fails("public".to_owned(), Why::Refused);

    the_only_file_stays(&app, ONLY_WRITE, removing::Ended::Stops(refused)).await
}

/// The host with an old storage that does what it should, and a new one asked with `key`.
fn to_one_asked_with(key: &str) -> Application {
    if driver() == "sqlite" {
        return two_storages();
    }
    let disks = [
        ("public", bucket(of(ALSO_LISTS).0, ALSO_LISTS, key)),
        ("archive", bucket(of(key).0, key, "library")),
    ];

    with_disks(with_two_storages(bare()), disks)
}

fn to_one_that_alters() -> Application {
    to_one_asked_with(ALTERS)
}

fn to_one_that_cuts() -> Application {
    to_one_asked_with(CUTS)
}

fn sum_of(file: &[u8]) -> String {
    Sha256::digest(file).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The new storage says it took the file, and gives back another one: the library shows the file from its old place, and
/// the old file can't be removed. One that gives back what it was given has the file, and the old one can go.
async fn the_file_is_moved(app: &Application, key: &str, comes_back_whole: bool) -> laravel::Result<()> {
    if driver() == "sqlite" {
        eprintln!("No bucket on SQLite: this test runs on PostgreSQL, MySQL and MariaDB.");
        return Ok(());
    }
    new_files_go_to_public(false).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(app, "Ada").await;
    let paper = uploaded(app, &ada, "a paper.pdf", &files::pdf()).await;
    let mut media = media_of(paper).await.expect("the record");
    laravel::storage::disk("public")?
        .put(&media.original_path, files::pdf())
        .await?;
    media.disk = "public".to_owned();
    media.conversions_disk = "public".to_owned();
    assert!(crate::records::write(&mut media).await?);
    let mut between = between("public", "archive");

    let ended = moving::moves(&Run::new(None), &mut between, &media).await?;

    let mut now = media_of(paper).await.expect("the record");
    let old = async || laravel::storage::disk("public")?.exists(&media.original_path).await;
    if comes_back_whole {
        assert!(
            matches!(ended, moving::Ended::Moved { copied: 1, .. }),
            "{key}: {ended:?}"
        );
        assert_eq!(now.disk, "archive", "{key}");
    } else {
        let stays = Stays::NotCopied(media.original_path.clone(), NotCopied::AnotherFile);
        assert_eq!(ended, moving::Ended::Stays(stays), "{key}");
        assert_eq!(now.disk, "public", "{key}");
        // Even where a record says that its file was moved there, the old one is the only one that is whole. So it is
        // where nobody noted what the old one was.
        now.disk = "archive".to_owned();
        now.conversions_disk = "archive".to_owned();
        for sum in [None, Some(sum_of(&files::pdf()))] {
            let file = json!({ "disk": "public", "path": media.original_path, "original": true, "sum": sum });
            now.attributes
                .insert("files_elsewhere".to_owned(), json!({ "files": [file] }));
            assert!(crate::records::write(&mut now).await?);
            let kept = removing::removes_old(&Run::new(None), &mut between, &now).await?;
            let why = removing::Keeps::NotTheSame(media.original_path.clone());
            assert_eq!(kept, removing::Ended::Removed(0, Some(why)), "{key}, {sum:?}");
            now = media_of(paper).await.expect("the record");
        }
    }
    assert!(old().await?, "{key}");
    if comes_back_whole {
        let ended = removing::removes_old(&Run::new(None), &mut between, &now).await?;
        assert_eq!(ended, removing::Ended::Removed(1, None), "{key}");
        assert!(!old().await?, "{key}");
    }

    Ok(())
}

fn to_one_that_does_what_it_should() -> Application {
    to_one_asked_with(ALSO_LISTS)
}

#[laravel::test(app = to_one_that_does_what_it_should)]
async fn a_file_that_comes_back_whole_is_moved(app: Application) -> laravel::Result<()> {
    the_file_is_moved(&app, ALSO_LISTS, true).await
}

#[laravel::test(app = to_one_that_alters)]
async fn a_file_that_comes_back_altered_stays_where_it_was(app: Application) -> laravel::Result<()> {
    the_file_is_moved(&app, ALTERS, false).await
}

#[laravel::test(app = to_one_that_cuts)]
async fn a_file_that_comes_back_shorter_stays_where_it_was(app: Application) -> laravel::Result<()> {
    the_file_is_moved(&app, CUTS, false).await
}
