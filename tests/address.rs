//! Where the admin's pages are told the library's pictures come from: the folder the disk's
//! files lie in, with its path, and nothing at all when that address is one a content security
//! policy can't name. No store is asked: a disk's addresses are made from its settings.

mod common;

use std::fmt::{Debug, Write};
use std::sync::{Mutex, Once};

use common::*;
use laravel::testing::prelude::*;
use otwdesign_admin::RegistersAdmin;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Every warning the package logged, as `field=value` pairs.
static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Kept;

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl Subscriber for Kept {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event()
            && metadata.target().starts_with("otwdesign_media")
            && *metadata.level() == tracing::Level::WARN
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = String::new();
        event.record(&mut Line(&mut line));
        WARNINGS.lock().unwrap().push(line);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// The warnings logged so far that name `address`.
fn warned_of(address: &str) -> Vec<String> {
    WARNINGS
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains(address))
        .cloned()
        .collect()
}

/// The host, with its files in a bucket whose public address is `address`, and under `folder`
/// of it when one is named. The warnings of every application made here are kept: the one
/// about the address is logged while the application starts.
fn served_from(address: &str, folder: &str) -> Application {
    served_from_with(address, folder, &[])
}

/// The same, with further settings.
fn served_from_with(address: &str, folder: &str, further: &[(&str, &str)]) -> Application {
    served_from_beside(address, folder, further, &[])
}

/// The same, in an application that named the sites `named` for pictures itself.
fn served_from_beside(address: &str, folder: &str, further: &[(&str, &str)], named: &[String]) -> Application {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| tracing::subscriber::set_global_default(Kept).expect("no other log is installed"));
    // With its rows in SQLite the application does not start with its files in a bucket: the
    // tests here then get the usual host, and do nothing.
    if driver() == "sqlite" {
        return create();
    }

    let named = named.to_vec();
    bare()
        .with_services(move |app| {
            for site in &named {
                app.admin().pictures_from(site).expect("a site that is named and fits");
            }
        })
        .with_env("MEDIA_DISK", "s3")
        .with_env("AWS_BUCKET", "my-bucket")
        .with_env("AWS_DEFAULT_REGION", "us-east-1")
        .with_env("AWS_ACCESS_KEY_ID", "a-key-for-no-store")
        .with_env("AWS_SECRET_ACCESS_KEY", "a-secret-for-no-store")
        .with_env("AWS_URL", address)
        .with_env("AWS_PREFIX", folder)
        .with_envs(further.iter().copied())
        .create()
}

/// The policy an admin page is sent.
async fn policy(app: &Application) -> String {
    app.get("/admin/login")
        .await
        .header("content-security-policy")
        .unwrap_or_default()
        .to_owned()
}

fn by_path() -> Application {
    served_from("https://storage.example.com/my-bucket", "")
}

fn by_path_under_a_folder() -> Application {
    served_from("https://storage.example.com/my-bucket", "site-a/")
}

fn by_host() -> Application {
    served_from("https://cdn.example.com", "")
}

#[laravel::test(app = by_path)]
async fn a_bucket_addressed_by_a_path_is_named_with_its_path(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let policy = policy(&app).await;
    assert!(
        policy.contains("img-src 'self' data: https://storage.example.com/my-bucket/;"),
        "{policy}"
    );
    assert_eq!(policy.matches("https://").count(), 1, "{policy}");

    Ok(())
}

#[laravel::test(app = by_path_under_a_folder)]
async fn a_disk_that_keeps_its_files_under_a_folder_is_named_with_that_folder(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let policy = policy(&app).await;
    assert!(
        policy.contains("img-src 'self' data: https://storage.example.com/my-bucket/site-a/;"),
        "{policy}"
    );
    assert_eq!(policy.matches("https://").count(), 1, "{policy}");

    Ok(())
}

#[laravel::test(app = by_host)]
async fn a_site_of_its_own_is_named_as_the_site(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let policy = policy(&app).await;
    assert!(
        policy.contains("img-src 'self' data: https://cdn.example.com;"),
        "{policy}"
    );
    assert_eq!(policy.matches("https://").count(), 1, "{policy}");

    Ok(())
}

fn at_an_ipv6_address() -> Application {
    served_from("http://[::1]:9841/media", "")
}

fn at_a_host_with_an_underscore() -> Application {
    served_from("https://my_files.example.com/media", "")
}

/// The sizes on a disk of their own name, which is the same bucket: one address, said once.
fn at_an_ipv6_address_for_the_sizes_too() -> Application {
    served_from_with("http://[::1]:9842/media", "", &[("MEDIA_CONVERSIONS_DISK", "s3")])
}

/// Ten sites of the application's own, a hundred bytes each with the space in front of it: they
/// leave 24 of the 1,024 bytes one answer names.
fn sites_of_the_applications_own() -> Vec<String> {
    (0..10)
        .map(|number| format!("https://pictures{number}.example.org/{}/", "a".repeat(68)))
        .collect()
}

fn beside_sites_that_leave_no_room() -> Application {
    served_from_beside(
        "https://crowded.example.com/media",
        "",
        &[],
        &sites_of_the_applications_own(),
    )
}

fn with_a_user_in_it() -> Application {
    served_from("https://someone:a-made-up-word@storage.example.com/media", "")
}

/// What holds for an application whose disk has an address the admin's policy can't name: it
/// started (this test runs), a console command runs, an admin page is answered and its policy
/// names nothing beside the site itself, and the log said so once.
async fn starts_without_the_address(app: &Application, address: &str) {
    app.command("migrate:status").await.assert_successful();
    let policy = policy(app).await;
    assert!(policy.contains("img-src 'self' data:;"), "{policy}");
    assert_eq!(policy.matches("http").count(), 0, "{policy}");
    let warned = warned_of(address);
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(warned[0].contains("will not show"), "{warned:?}");
}

#[laravel::test(app = at_an_ipv6_address)]
async fn an_address_no_policy_can_name_does_not_stop_the_application(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    starts_without_the_address(&app, "[::1]:9841").await;
    assert!(warned_of("[::1]:9841")[0].contains("IPv6"));

    Ok(())
}

#[laravel::test(app = at_a_host_with_an_underscore)]
async fn a_host_with_an_underscore_does_not_stop_the_application(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    starts_without_the_address(&app, "my_files.example.com").await;

    Ok(())
}

#[laravel::test(app = at_an_ipv6_address_for_the_sizes_too)]
async fn an_address_two_disks_share_is_warned_of_once(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    starts_without_the_address(&app, "[::1]:9842").await;

    Ok(())
}

/// One answer names so many bytes of picture sources, and the application's own were first.
#[laravel::test(app = beside_sites_that_leave_no_room)]
async fn an_address_that_does_not_fit_beside_the_applications_own_sites_does_not_stop_the_application(
    app: Application,
) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    app.command("migrate:status").await.assert_successful();
    let policy = policy(&app).await;
    let named = sites_of_the_applications_own();
    assert!(named.iter().all(|site| policy.contains(site)), "{policy}");
    assert_eq!(policy.matches("http").count(), named.len(), "{policy}");
    let warned = warned_of("crowded.example.com");
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(
        warned[0].contains("will not show") && warned[0].contains("does not fit beside the sites already named"),
        "{warned:?}"
    );

    Ok(())
}

/// An address written with a user and a password is not named, and the log doesn't repeat it.
#[laravel::test(app = with_a_user_in_it)]
async fn an_address_with_a_password_in_it_is_not_written_into_the_log(app: Application) -> laravel::Result<()> {
    if no_bucket_here() {
        return Ok(());
    }
    let policy = policy(&app).await;
    assert_eq!(policy.matches("http").count(), 0, "{policy}");
    let all = WARNINGS.lock().unwrap().join("\n");
    assert!(
        !all.contains("a-made-up-word") && !all.contains("someone"),
        "the log repeats the address"
    );
    assert_eq!(warned_of("names a user").len(), 1);

    Ok(())
}
