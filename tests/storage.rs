//! The Media Settings screen: who reaches it, which addresses it takes, that a bucket is saved
//! only when its test passes, that its keys are in no answer and no log, what a changed
//! application key does, and that a file stays where it was stored when new files go elsewhere.
//!
//! The tests of a bucket run against the MinIO of tests/databases.yml, on 127.0.0.1:9961, in
//! its two buckets, with the key and the secret in `MEDIA_TEST_STORE_KEY` and
//! `MEDIA_TEST_STORE_SECRET`, as tests/bucket.rs does. Without them each says so and does
//! nothing, unless `MEDIA_TEST_STORE_REQUIRED` is set: then it fails.

mod common;

use std::fmt::{Debug, Write as _};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};

use common::files;
use common::*;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// The two buckets of the test store, which anyone may read by address.
const FIRST: &str = "media-tests";
const SECOND: &str = "media-stack";

/// Where the store is: the test servers' own, unless a builder's own is named.
fn store() -> String {
    std::env::var("MEDIA_TEST_STORE_ADDRESS")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:9961".to_owned())
}

fn key_and_secret() -> Option<(String, String)> {
    let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let found = read("MEDIA_TEST_STORE_KEY").zip(read("MEDIA_TEST_STORE_SECRET"));
    assert!(
        found.is_some() || read("MEDIA_TEST_STORE_REQUIRED").is_none(),
        "the store's key and secret were asked for and are not set"
    );

    found
}

fn stored() -> bool {
    let there = key_and_secret().is_some();
    if !there {
        eprintln!("No store: set MEDIA_TEST_STORE_KEY and MEDIA_TEST_STORE_SECRET, or run ./test-all.sh.");
    }

    there
}

/// A folder of a bucket for one test, so that tests side by side each see only their own files.
fn folder() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let moment = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());

    format!(
        "s{}-{}-{moment}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )
}

/// The host, whose operator named the test store as a service of their own.
fn with_the_store() -> Application {
    bare().with_env("MEDIA_STORAGE_TRUSTED", store()).create()
}

/// The same, with a worker's queue in the database.
fn with_the_store_and_a_queue() -> Application {
    bare()
        .with_env("MEDIA_STORAGE_TRUSTED", store())
        .with_env("QUEUE_CONNECTION", "database")
        .create()
}

/// What a form for a bucket of the test store sends.
fn bucket_form(bucket: &str, folder: &str, key: &str, secret: &str) -> Vec<(&'static str, String)> {
    vec![
        ("service", "other".to_owned()),
        ("bucket", bucket.to_owned()),
        ("region", String::new()),
        ("endpoint", store()),
        ("path_style", "1".to_owned()),
        ("folder", folder.to_owned()),
        ("public_url", String::new()),
        ("key_id", key.to_owned()),
        ("secret", secret.to_owned()),
        ("use_now", "1".to_owned()),
    ]
}

/// A form's fields as the admin's page sends them. A password box's value goes as JSON text,
/// as the page sends it.
fn sent(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| {
            let value = if matches!(*key, "key_id" | "secret") && !value.is_empty() {
                serde_json::to_string(value).expect("a text")
            } else {
                value.clone()
            };

            (format!("values[{key}]"), value)
        })
        .collect()
}

async fn add(app: &Application, session: &TestResponse, pairs: &[(&str, String)]) -> TestResponse {
    app.post("/admin/media-settings")
        .with_cookies_from(session)
        .form(sent(pairs))
        .await
}

async fn change(app: &Application, session: &TestResponse, id: i64, pairs: &[(&str, String)]) -> TestResponse {
    app.put(format!("/admin/media-settings/{id}/edit"))
        .with_cookies_from(session)
        .form(sent(pairs))
        .await
}

async fn act(app: &Application, session: &TestResponse, action: &str, ids: &[&str]) -> TestResponse {
    let mut form = vec![("action".to_owned(), action.to_owned())];
    form.extend(ids.iter().map(|id| ("ids[]".to_owned(), (*id).to_owned())));

    app.post("/admin/media-settings/bulk")
        .with_cookies_from(session)
        .form(form)
        .await
}

/// What the page at `path` says after `after`, as text: what a refused form was told, what an
/// action said, what a list's rows show and what a form's fields explain.
async fn told(app: &Application, after: &TestResponse, path: &str) -> String {
    let props = page(app, after, path).await;
    let mut said = format!("{} {}", props["errors"], props["admin"]["notice"]);
    for row in props["rows"].as_array().into_iter().flatten() {
        let _ = write!(said, " {}", row["cells"]);
    }
    for field in props["fields"].as_array().into_iter().flatten() {
        let _ = write!(said, " {}", field["help"]);
    }

    said
}

/// The saved places, as the table has them.
#[derive(Debug, Clone, db::FromRow)]
struct Kept {
    id: i64,
    kind: String,
    bucket: String,
    folder: String,
    public_url: String,
    served_from: String,
    keys: String,
    current: Option<bool>,
}

async fn kept() -> Vec<Kept> {
    db::table("media_storage")
        .select((
            "id",
            "kind",
            "bucket",
            "folder",
            "public_url",
            "served_from",
            "keys",
            "current",
        ))
        .order_by("id")
        .get()
        .await
        .expect("the saved places")
}

/// Adds a bucket of the test store that takes new files, and answers with its key.
async fn bucket_added(app: &Application, session: &TestResponse, bucket: &str, folder: &str) -> i64 {
    let (key, secret) = key_and_secret().expect("the store's key");
    let before: Vec<i64> = kept().await.iter().map(|place| place.id).collect();
    let added = add(app, session, &bucket_form(bucket, folder, &key, &secret)).await;
    added.assert_redirect();
    let new: Vec<Kept> = kept()
        .await
        .into_iter()
        .filter(|place| !before.contains(&place.id))
        .collect();
    assert_eq!(
        new.len(),
        1,
        "no storage was added: {}",
        told(app, &added, "/admin/media-settings/new").await
    );

    new[0].id
}

/// What a visitor with no key gets at an address: the status and the file.
async fn fetched(address: &str) -> (u16, Vec<u8>) {
    let answer = laravel::http::client::get(address).await.expect("the store's answer");

    (answer.status().as_u16(), answer.bytes().to_vec())
}

/// Every file under `folder` of `bucket`, read with the store's own key.
async fn in_the_bucket(bucket: &str, folder: &str) -> Vec<String> {
    use futures_util::StreamExt;
    use laravel::config::filesystems::S3Disk;

    let (key, secret) = key_and_secret().expect("the store's key");
    let disk = laravel::storage::build(
        S3Disk::new(bucket, "us-east-1")
            .endpoint(store())
            .path_style()
            .prefix(folder)
            .credentials(key, secret),
    )
    .expect("the bucket's disk");
    let mut found: Vec<String> = disk
        .all_files("")
        .map(|file| file.expect("a file's path"))
        .collect()
        .await;
    found.sort();

    found
}

/// Removes what a test left in its folder of a bucket.
async fn empty(bucket: &str, folder: &str) {
    use laravel::config::filesystems::S3Disk;

    let (key, secret) = key_and_secret().expect("the store's key");
    let disk = laravel::storage::build(
        S3Disk::new(bucket, "us-east-1")
            .endpoint(store())
            .path_style()
            .prefix(folder)
            .credentials(key, secret),
    )
    .expect("the bucket's disk");
    for path in in_the_bucket(bucket, folder).await {
        disk.delete(&path).await.expect("a file of this test's own");
    }
}

/// Every line the package and the admin logged, at every level, as `field=value` pairs.
static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct KeepsTheLog;

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl Subscriber for KeepsTheLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event()
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = format!("{} ", event.metadata().target());
        event.record(&mut Line(&mut line));
        LOGGED.lock().unwrap_or_else(PoisonError::into_inner).push(line);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Keeps every line logged from here on, for the whole test binary.
fn keep_the_log() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| tracing::subscriber::set_global_default(KeepsTheLog).expect("no other log is installed"));
}

fn logged() -> Vec<String> {
    LOGGED.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Every query run since the last `take`.
#[derive(Clone, Default)]
struct Queries(Arc<Mutex<Vec<String>>>);

impl Queries {
    fn listen() -> Self {
        let queries = Self::default();
        let seen = queries.clone();
        db::listen(move |query| {
            seen.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(query.sql.clone());
        });

        queries
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .filter(|sql| {
                let sql = sql.trim_start().to_lowercase();
                ["select", "insert", "update", "delete"]
                    .iter()
                    .any(|verb| sql.starts_with(verb))
            })
            .collect()
    }
}

/// How many of `ran` read the saved places.
fn of_the_places(ran: &[String]) -> usize {
    ran.iter().filter(|sql| sql.contains("media_storage")).count()
}

#[laravel::test(app = create)]
async fn only_who_holds_the_capability_sees_the_screen_or_reaches_one_of_its_addresses(
    app: Application,
) -> laravel::Result<()> {
    people().await?;
    // A role that holds everything of the library and not this: the capability decides, not
    // the library's own.
    role_with(
        "librarian",
        &[
            "access_admin",
            "upload_files",
            "edit_others_media",
            "delete_others_media",
        ],
    )
    .await?;
    account_as("Lib", "librarian").await?;
    // And one that holds this and nothing of the library.
    role_with("keeper", &["access_admin", "manage_media_settings"]).await?;
    account_as("Kay", "keeper").await?;

    assert!(
        held_by_role("administrator")
            .await?
            .contains(&"manage_media_settings".to_owned())
    );
    for role in ["editor", "author", "contributor", "subscriber"] {
        assert!(
            !held_by_role(role).await?.contains(&"manage_media_settings".to_owned()),
            "{role}"
        );
    }

    let form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    for (name, allowed) in [
        ("Ada", true),
        ("Kay", true),
        ("Eve", false),
        ("Art", false),
        ("Cy", false),
        ("Sue", false),
        ("Lib", false),
    ] {
        let session = enter(&app, name).await;
        let menu = page(&app, &session, "/admin/profile").await["admin"]["menu"].to_string();
        assert_eq!(menu.contains("Media Settings"), allowed, "{name}: {menu}");
        let expected = if allowed { 200 } else { 403 };
        for path in ["/admin/media-settings", "/admin/media-settings/new"] {
            let answer = visit(&app, &session, path).await;
            assert_eq!(answer.status().as_u16(), expected, "{name} GET {path}");
        }
        // Each change is refused before anything is read of it; someone allowed gets as far as
        // the screen's own rules, which refuse this bucket's address.
        let refused = |answer: &TestResponse| answer.status().as_u16() == 403;
        let added = add(&app, &session, &form).await;
        assert_eq!(refused(&added), !allowed, "{name} POST: {}", added.status());
        let changed = change(&app, &session, 1, &form).await;
        assert_eq!(refused(&changed), !allowed, "{name} PUT: {}", changed.status());
        for action in ["use", "test", "remove"] {
            // `environment` for the two that take it: nothing is changed by choosing what is
            // chosen already.
            let answer = act(&app, &session, action, &["environment"]).await;
            assert_eq!(refused(&answer), !allowed, "{name} {action}: {}", answer.status());
        }
        let edit = visit(&app, &session, "/admin/media-settings/1/edit").await;
        assert_eq!(edit.status().as_u16(), if allowed { 404 } else { 403 }, "{name} edit");
    }
    assert_eq!(rows("media_storage").await, 0);

    // Someone signed out reaches nothing.
    let nobody = app.get("/admin/media-settings").await;
    nobody.assert_redirect();
    app.post("/admin/media-settings")
        .form(sent(&form))
        .await
        .assert_redirect();

    Ok(())
}

#[laravel::test(app = create)]
async fn an_address_that_leads_inside_or_is_not_plain_https_is_refused_and_nothing_is_saved(
    app: Application,
) -> laravel::Result<()> {
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let queries = Queries::listen();

    let inside = "leads to this server's own machine or network";
    for (address, said) in [
        ("http://storage.example.com", "has to begin with https://"),
        ("ftp://storage.example.com", "has to begin with https://"),
        ("//storage.example.com", "has to begin with https://"),
        ("https://127.0.0.1", "by a name"),
        ("https://127.0.0.1:9000", "by a name"),
        ("https://10.0.0.5", "by a name"),
        ("https://192.168.1.10", "by a name"),
        ("https://169.254.169.254", "by a name"),
        ("https://2130706433", "by a name"),
        ("https://0x7f.0.0.1", "by a name"),
        ("https://[::1]", "by a name"),
        ("https://[fd00:ec2::254]", "by a name"),
        ("https://[::ffff:169.254.169.254]", "by a name"),
        ("https://localhost", "by a name"),
        ("https://metadata", "by a name"),
        ("https://storage.example.com:8443", "may not name a port"),
        ("https://user:word@storage.example.com", "may not name a user"),
        ("https://storage.example.com/?x=1", "may not name a user"),
        ("https://storage.example.com/some/path", "nothing may follow the host"),
        ("https://storage.example.com/a/../b", "can't be read as an address"),
        // A name that every resolver this was run on answers with this machine's own address.
        ("https://storage.localhost", inside),
        // Not a name anyone registered: it stands for no address.
        ("https://no-such-host.invalid", "could not be looked up"),
    ] {
        let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = address.to_owned();
        let refused = add(&app, &adas, &form).await;
        refused.assert_redirect();
        let told = told(&app, &refused, "/admin/media-settings/new").await;
        assert!(told.contains(said), "{address}: {told}");
        assert!(!told.contains("a-secret-nobody-has"), "{address}: {told}");
    }
    // The bucket is put in front of the host's name before the name is looked up: a bucket
    // can't make another host of an address.
    let mut form = bucket_form("storage", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    form[3].1 = "https://localhost.localdomain".to_owned();
    form[4].1 = String::new();
    let refused = add(&app, &adas, &form).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(
        said.contains("could not be looked up") || said.contains(inside),
        "{said}"
    );

    // The public address is held to the same rules, and to being a plain host and path.
    for (address, said) in [
        ("http://cdn.example.com", "has to begin with https://"),
        ("https://10.0.0.5/files", "by a name"),
        ("https://cdn.example.com:444", "may not name a port"),
        ("https://cdn.example.com/files?x=1", "may not name a user"),
        ("https://cdn.example.com/a b", "can't be read as an address"),
        ("https://cdn.example.com/a;b", "After the host's name"),
        ("https://cdn.example.com/%2e%2e/", "can't be read as an address"),
    ] {
        let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = "https://storage.example.com".to_owned();
        form[6].1 = address.to_owned();
        let refused = add(&app, &adas, &form).await;
        let told = told(&app, &refused, "/admin/media-settings/new").await;
        assert!(told.contains(said), "public {address}: {told}");
    }

    // What names the bucket is held to plain names too.
    for (field, value, said) in [
        (1, "My_Bucket", "A bucket's name"),
        (1, "evil.example.com", "A bucket's name"),
        (1, "a/../b", "A bucket's name"),
        (2, "eu-west-1.evil.example", "A region is"),
        (5, "../other", "A folder is"),
        (5, "a//b", "A folder is"),
        (5, "a b", "A folder is"),
    ] {
        let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
        form[3].1 = "https://storage.example.com".to_owned();
        form[4].1 = String::new();
        form[field].1 = value.to_owned();
        let refused = add(&app, &adas, &form).await;
        let told = told(&app, &refused, "/admin/media-settings/new").await;
        assert!(told.contains(said), "{value}: {told}");
    }
    // Amazon's own service takes no address: the address is Amazon's.
    let mut form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    form[0].1 = "amazon".to_owned();
    form[2].1 = "eu-west-1".to_owned();
    form[3].1 = "https://storage.example.com".to_owned();
    let refused = add(&app, &adas, &form).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("Leave the address empty for Amazon S3")
    );

    assert_eq!(rows("media_storage").await, 0);
    // Nothing was written anywhere: no statement but reads touched the table.
    assert!(!queries.take().iter().any(|sql| {
        let sql = sql.to_lowercase();
        sql.contains("media_storage") && !sql.trim_start().starts_with("select")
    }));

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn a_bucket_is_saved_only_when_the_test_of_exactly_what_is_saved_passes(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();

    // A wrong secret: the first step.
    let refused = add(&app, &adas, &bucket_form(FIRST, &folder, &key, "not-the-secret-at-all")).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its first step"), "{said}");
    // A wrong key, with the right secret.
    let refused = add(&app, &adas, &bucket_form(FIRST, &folder, "not-the-key", &secret)).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("failed at its first step")
    );
    // A bucket that isn't there.
    let refused = add(&app, &adas, &bucket_form("no-such-bucket-here", &folder, &key, &secret)).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("failed at its first step")
    );
    // A public address that is another bucket's: the file is written and read with the keys,
    // and a browser would not find it. The third step.
    let mut elsewhere = bucket_form(FIRST, &folder, &key, &secret);
    elsewhere[6].1 = format!("{}/{SECOND}", store());
    let refused = add(&app, &adas, &elsewhere).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its third step"), "{said}");
    // One key without the other.
    let refused = add(&app, &adas, &bucket_form(FIRST, &folder, &key, "")).await;
    assert!(
        told(&app, &refused, "/admin/media-settings/new")
            .await
            .contains("is required")
    );

    // Nothing was saved, and no test left its file behind.
    assert_eq!(rows("media_storage").await, 0);
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    // The right values: saved, taking new files, and again nothing left behind.
    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    let saved = kept().await;
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].kind.as_str(), saved[0].current), ("bucket", Some(true)));
    assert_eq!(saved[0].served_from, format!("{}/{FIRST}/{folder}/", store()));
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    // The same bucket and folder a second time is said to be there already.
    let again = add(&app, &adas, &bucket_form(FIRST, &folder, &key, &secret)).await;
    assert!(
        told(&app, &again, "/admin/media-settings/new")
            .await
            .contains("already among the storages")
    );

    // Changing it is tested the same way: a public address that doesn't serve the bucket is
    // not saved, and the row stays as it was.
    let mut wrong = bucket_form(FIRST, &folder, "", "");
    wrong[6].1 = format!("{}/{SECOND}", store());
    let refused = change(&app, &adas, id, &wrong).await;
    let said = told(&app, &refused, &format!("/admin/media-settings/{id}/edit")).await;
    assert!(said.contains("failed at its third step"), "{said}");
    assert_eq!(kept().await[0].public_url, "");
    // New keys that don't open it are not saved over the ones that do.
    let refused = change(
        &app,
        &adas,
        id,
        &bucket_form(FIRST, &folder, &key, "another-wrong-secret"),
    )
    .await;
    assert!(
        told(&app, &refused, &format!("/admin/media-settings/{id}/edit"))
            .await
            .contains("failed at its first step")
    );
    assert_eq!(kept().await[0].keys, saved[0].keys);
    // Which bucket it is can't be changed on its form, whatever is sent: only another storage
    // is another bucket.
    // The public address is the bucket's, as a content delivery network in front of it has
    // one: the folder is added to it.
    let mut moved = bucket_form(SECOND, "elsewhere", "", "");
    moved[6].1 = format!("{}/{FIRST}/", store());
    change(&app, &adas, id, &moved).await.assert_redirect();
    let now = kept().await;
    assert_eq!(
        (now[0].bucket.as_str(), now[0].folder.as_str()),
        (FIRST, folder.as_str())
    );
    assert_eq!(now[0].public_url, format!("{}/{FIRST}", store()));
    assert_eq!(now[0].served_from, format!("{}/{FIRST}/{folder}/", store()));
    assert_eq!(now[0].keys.len(), saved[0].keys.len());

    // "Test connection" says what it did, for the saved bucket as it is saved.
    let tested = act(&app, &adas, "test", &[&id.to_string()]).await;
    let said = notice(&app, &tested, "/admin/media-settings").await.to_string();
    assert!(said.contains("The connection works"), "{said}");
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn a_buckets_keys_are_in_no_answer_no_page_and_no_log(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    keep_the_log();
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let mut answers = Vec::new();
    let mut keep = |what: &str, answer: &TestResponse| {
        let headers: String = answer
            .headers()
            .iter()
            .map(|(name, value)| format!("{name}: {}\n", value.to_str().unwrap_or_default()))
            .collect();
        answers.push((what.to_owned(), format!("{headers}\n{}", answer.text())));
    };

    // A refused form, with the secret typed: it goes back with messages and nothing typed.
    let mut wrong = bucket_form(FIRST, &folder, &key, &secret);
    wrong[6].1 = format!("{}/{SECOND}", store());
    let refused = add(&app, &adas, &wrong).await;
    keep("a refused form", &refused);
    keep(
        "the form after a refusal",
        &visit(&app, &refused, "/admin/media-settings/new").await,
    );

    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    let edit = format!("/admin/media-settings/{id}/edit");
    keep("the list", &visit(&app, &adas, "/admin/media-settings").await);
    keep("the form of a saved bucket", &visit(&app, &adas, &edit).await);
    keep(
        "the list as a document",
        &app.get("/admin/media-settings").with_cookies_from(&adas).await,
    );
    keep("the form as a document", &app.get(&edit).with_cookies_from(&adas).await);
    keep("the library", &visit(&app, &adas, "/admin/media").await);
    // A change that fails its test, with new keys typed.
    let refused = change(
        &app,
        &adas,
        id,
        &bucket_form(FIRST, &folder, &key, "a-wrong-secret-typed"),
    )
    .await;
    keep("a refused change", &refused);
    keep("the form after a refused change", &visit(&app, &refused, &edit).await);
    for action in ["test", "use"] {
        let done = act(&app, &adas, action, &[&id.to_string()]).await;
        keep(action, &done);
        keep(
            "the list after an action",
            &visit(&app, &done, "/admin/media-settings").await,
        );
    }
    // An upload to the bucket, and its file's own screen.
    let item = uploaded(&app, &adas, "photo.png", &files::png(40, 30)).await;
    keep(
        "a file's screen",
        &visit(&app, &adas, &format!("/admin/media/{item}/edit")).await,
    );

    for (what, answer) in &answers {
        assert!(!answer.contains(&secret), "{what} holds the secret");
        assert!(!answer.contains(&key), "{what} holds the access key");
        assert!(!answer.contains("a-wrong-secret-typed"), "{what} holds a typed secret");
    }
    // The form of a saved bucket says that a key is saved, by its last four characters.
    let form = &answers
        .iter()
        .find(|(what, _)| what == "the form of a saved bucket")
        .unwrap()
        .1;
    let shown: String = key.chars().skip(key.chars().count() - 4).collect();
    assert!(form.contains(&format!("••••••••{shown}")), "{form}");
    // The table holds neither as it was typed.
    let saved = kept().await;
    assert!(!saved[0].keys.contains(&secret) && !saved[0].keys.contains(&key));
    assert!(saved[0].keys.len() > 40);
    // No line of the log holds either, and the log did say what was done.
    let log = logged();
    assert!(log.iter().any(|line| line.contains("a storage was added")), "{log:?}");
    assert!(
        log.iter().any(|line| line.contains("connection test failed")),
        "a failed test is in the log"
    );
    assert!(
        log.iter().any(|line| line.starts_with("aws_")),
        "the storage client's own lines are among those looked at"
    );
    for line in &log {
        assert!(
            !line.contains(&secret),
            "the log holds the secret: {}",
            &line[..line.len().min(200)]
        );
        // The access key's ID is in no line of this package's or the admin's. The storage
        // client's own lines name it when the log is kept at debug level, as they do for a
        // bucket of the environment's: that is said in the README.
        assert!(
            !line.starts_with("otwdesign_") || !line.contains(&key),
            "the package's log holds the access key: {}",
            &line[..line.len().min(200)]
        );
        assert!(
            !line.contains("a-wrong-secret-typed"),
            "the log holds a typed secret: {line}"
        );
    }
    empty(FIRST, &folder).await;

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn keys_saved_under_another_application_key_are_said_to_be_unreadable_and_are_asked_for_again(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    let before = uploaded(&app, &arts, "before.png", &files::png(40, 30)).await;
    let address = page(&app, &arts, "/admin/media").await["rows"][0]["file"]["url"]
        .as_str()
        .expect("the file's address")
        .to_owned();

    // The row as it is after the application's key was changed: what it holds was encrypted
    // with another key, and can't be read with this one.
    let other = laravel::crypt::Encrypter::new([7; 32], laravel::crypt::Cipher::Aes256Cbc)?;
    db::table("media_storage")
        .filter(db::col("id").eq(id))
        .update(db::values! { keys: other.encrypt_string("{\"id\":\"a\",\"secret\":\"b\",\"opens\":\"c\"}")? })
        .await?;

    // The screen says so, on the list and on the bucket's own form.
    let list = told(&app, &adas, "/admin/media-settings").await;
    assert!(list.contains("its keys can't be read"), "{list}");
    let form = told(&app, &adas, &format!("/admin/media-settings/{id}/edit")).await;
    assert!(form.contains("The saved keys can't be read"), "{form}");
    assert!(form.contains("APP_KEY"), "{form}");
    // An upload is refused in words an administrator can act on, and nothing of it is kept.
    let refused = upload(&app, &arts, "after.png", &files::png(40, 30)).await;
    let said = refusal(&refused);
    assert!(
        said.contains("the keys of the library's storage can't be read"),
        "{said}"
    );
    assert!(said.contains("Media Settings"), "{said}");
    assert_eq!(rows("media_items").await, 1);
    assert_eq!(rows("media").await, 1);
    // What was stored before is still listed with its address, and still served.
    let listed = page(&app, &arts, "/admin/media").await;
    assert_eq!(listed["rows"][0]["file"]["url"], address.as_str());
    assert_eq!(fetched(&address).await.0, 200);
    // The keys can't be kept as they are, and can't be tested or chosen.
    let kept_as_they_are = change(&app, &adas, id, &bucket_form(FIRST, &folder, "", "")).await;
    assert!(
        told(&app, &kept_as_they_are, &format!("/admin/media-settings/{id}/edit"))
            .await
            .contains("can't be kept")
    );
    for action in ["test", "use"] {
        let done = act(&app, &adas, action, &[&id.to_string()]).await;
        let said = notice(&app, &done, "/admin/media-settings").await.to_string();
        assert!(said.contains("keys can't be read"), "{action}: {said}");
    }
    // Keys moved here from another bucket's row are not this bucket's: a row whose bucket was
    // changed from outside the screen reads as unreadable too.
    let second = bucket_added(&app, &adas, SECOND, &folder).await;
    let theirs: String = db::table("media_storage")
        .filter(db::col("id").eq(second))
        .value("keys")
        .await?
        .expect("the second bucket's keys");
    db::table("media_storage")
        .filter(db::col("id").eq(id))
        .update(db::values! { keys: theirs })
        .await?;
    assert!(
        told(&app, &adas, "/admin/media-settings")
            .await
            .contains("its keys can't be read")
    );

    // Typed again, they are saved, and uploads go on.
    act(&app, &adas, "use", &[&second.to_string()]).await.assert_redirect();
    change(&app, &adas, id, &bucket_form(FIRST, &folder, &key, &secret))
        .await
        .assert_redirect();
    assert!(
        !told(&app, &adas, "/admin/media-settings")
            .await
            .contains("its keys can't be read")
    );
    act(&app, &adas, "use", &[&id.to_string()]).await.assert_redirect();
    uploaded(&app, &arts, "after.png", &files::png(40, 30)).await;
    assert!(item(before).await.is_some());
    empty(FIRST, &folder).await;
    empty(SECOND, &folder).await;

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn a_file_stays_where_it_was_stored_when_new_files_go_elsewhere(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Art", "author").await?;
    let adas = enter(&app, "Ada").await;
    let arts = enter(&app, "Art").await;
    let (first_folder, second_folder) = (folder(), folder());
    let address_of = |list: &Value, title: &str| -> String {
        list["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["cells"]["title"] == title)
            .and_then(|row| row["file"]["url"].as_str())
            .unwrap_or_else(|| panic!("{title} is not listed with an address"))
            .to_owned()
    };

    // With nothing chosen, the environment decides: this host's is the `public` disk.
    let on_the_disk = uploaded(&app, &arts, "environment.png", &files::png(200, 160)).await;
    assert_eq!(item(on_the_disk).await.unwrap().storage, None);
    assert_eq!(media_of(on_the_disk).await.unwrap().disk, "public");

    // The first bucket: new files go there, each with its sizes beside it.
    let first = bucket_added(&app, &adas, FIRST, &first_folder).await;
    let in_first = uploaded(&app, &arts, "first.png", &files::png(200, 160)).await;
    assert_eq!(item(in_first).await.unwrap().storage, Some(first));
    let media = media_of(in_first).await.unwrap();
    assert_eq!(media.disk, format!("media-storage-{first}"));
    assert_eq!(media.conversions_disk, media.disk);
    assert_eq!(
        in_the_bucket(FIRST, &first_folder).await.len(),
        2,
        "the picture and its thumbnail"
    );

    // The second bucket: new files go there, and the first bucket's file stays and is served.
    let second = bucket_added(&app, &adas, SECOND, &second_folder).await;
    let in_second = uploaded(&app, &arts, "second.png", &files::png(200, 160)).await;
    assert_eq!(item(in_second).await.unwrap().storage, Some(second));
    assert_eq!(in_the_bucket(SECOND, &second_folder).await.len(), 2);
    assert_eq!(in_the_bucket(FIRST, &first_folder).await.len(), 2);
    let list = page(&app, &arts, "/admin/media").await;
    let (old, new) = (address_of(&list, "first"), address_of(&list, "second"));
    assert!(
        old.starts_with(&format!("{}/{FIRST}/{first_folder}/", store())),
        "{old}"
    );
    assert!(
        new.starts_with(&format!("{}/{SECOND}/{second_folder}/", store())),
        "{new}"
    );
    for address in [&old, &new] {
        let (status, bytes) = fetched(address).await;
        assert_eq!(status, 200, "{address}");
        assert_eq!(files::measures(&bytes), (200, 160), "{address}");
    }
    // The file of the disk is still served by this site, as a path of it.
    assert!(address_of(&list, "environment").starts_with("/storage/"));

    // This server's disk, chosen on the screen.
    act(&app, &adas, "use", &["disk"]).await.assert_redirect();
    let chosen = uploaded(&app, &arts, "chosen-disk.png", &files::png(200, 160)).await;
    let disk_place = kept()
        .await
        .into_iter()
        .find(|place| place.kind == "disk")
        .expect("the disk's row");
    assert_eq!(item(chosen).await.unwrap().storage, Some(disk_place.id));
    assert_eq!(media_of(chosen).await.unwrap().disk, "public");
    // Chosen a second time, it is the same row.
    act(&app, &adas, "use", &["disk"]).await.assert_redirect();
    assert_eq!(kept().await.iter().filter(|place| place.kind == "disk").count(), 1);

    // The list says where new files go and how many files each place holds.
    let places = page(&app, &adas, "/admin/media-settings").await;
    let row = |id: &str| -> Value {
        places["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("no row {id}"))["cells"]
            .clone()
    };
    assert_eq!(row("environment")["files"], "1");
    assert_eq!(row("environment")["new"], "—");
    assert_eq!(row("disk")["files"], "1");
    assert!(row("disk")["new"].as_str().unwrap().starts_with("Stored here since "));
    assert_eq!(row(&first.to_string())["files"], "1");
    assert_eq!(row(&first.to_string())["new"], "—");
    assert_eq!(row(&second.to_string())["files"], "1");
    assert_eq!(
        row(&first.to_string())["served"],
        format!("{}/{FIRST}/{first_folder}/", store())
    );
    // No more than one place takes new files at any moment.
    assert_eq!(
        kept().await.iter().filter(|place| place.current == Some(true)).count(),
        1
    );

    // Back to the first bucket, and back to the environment.
    act(&app, &adas, "use", &[&first.to_string()]).await.assert_redirect();
    let back = uploaded(&app, &arts, "first-again.png", &files::png(20, 16)).await;
    assert_eq!(item(back).await.unwrap().storage, Some(first));
    act(&app, &adas, "use", &["environment"]).await.assert_redirect();
    assert_eq!(
        kept().await.iter().filter(|place| place.current == Some(true)).count(),
        0
    );
    let last = uploaded(&app, &arts, "environment-again.png", &files::png(20, 16)).await;
    assert_eq!(item(last).await.unwrap().storage, None);
    assert_eq!(media_of(last).await.unwrap().disk, "public");

    // A file deleted from the library is removed from the place that holds it.
    bulk(&app, &adas, "delete", &[in_first, back]).await.assert_redirect();
    assert_eq!(in_the_bucket(FIRST, &first_folder).await, Vec::<String>::new());
    assert_eq!(in_the_bucket(SECOND, &second_folder).await.len(), 2);

    // A storage that holds files, takes new ones, or took them a moment ago is not removed.
    act(&app, &adas, "use", &[&second.to_string()]).await.assert_redirect();
    for (id, why) in [(second, "takes new files"), (first, "took them until a moment ago")] {
        let refused = act(&app, &adas, "remove", &[&id.to_string()]).await;
        let said = notice(&app, &refused, "/admin/media-settings").await.to_string();
        assert!(said.contains(why), "{id}: {said}");
    }
    assert_eq!(kept().await.len(), 3);
    // A quarter of an hour on, the one that holds nothing is removed, and the one that holds
    // a file is kept.
    let long_ago = laravel::now().timestamp().as_second() - 3600;
    db::table("media_storage")
        .update(db::values! { updated_at: laravel::time::Timestamp::from_second(long_ago)? })
        .await?;
    act(&app, &adas, "use", &["environment"]).await.assert_redirect();
    db::table("media_storage")
        .update(db::values! { updated_at: laravel::time::Timestamp::from_second(long_ago)? })
        .await?;
    let refused = act(&app, &adas, "remove", &[&second.to_string()]).await;
    let said = notice(&app, &refused, "/admin/media-settings").await.to_string();
    assert!(said.contains("still holds files"), "{said}");
    let removed = act(&app, &adas, "remove", &[&first.to_string()]).await;
    let said = notice(&app, &removed, "/admin/media-settings").await.to_string();
    assert!(said.contains("Storage removed"), "{said}");
    let left: Vec<i64> = kept().await.iter().map(|place| place.id).collect();
    assert_eq!(left, [second, disk_place.id]);
    // The two rows that are no bucket's can't be removed at all.
    let refused = act(&app, &adas, "remove", &["environment"]).await;
    assert!(
        notice(&app, &refused, "/admin/media-settings")
            .await
            .to_string()
            .contains("Only a bucket")
    );
    // The second bucket's file is still listed and served.
    let list = page(&app, &arts, "/admin/media").await;
    assert_eq!(fetched(&address_of(&list, "second")).await.0, 200);

    empty(FIRST, &first_folder).await;
    empty(SECOND, &second_folder).await;

    Ok(())
}

#[laravel::test(app = with_the_store_and_a_queue)]
async fn a_worker_makes_the_sizes_in_the_place_the_picture_was_stored_in_and_reads_the_places_once_a_job(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (first_folder, second_folder) = (folder(), folder());
    let first = bucket_added(&app, &adas, FIRST, &first_folder).await;
    uploaded(&app, &adas, "waits.png", &files::png(400, 300)).await;
    assert_eq!(
        in_the_bucket(FIRST, &first_folder).await.len(),
        1,
        "only the picture, so far"
    );
    assert_eq!(rows("jobs").await, 2, "a thumbnail and a medium size wait");

    // New files go elsewhere before the worker gets to the picture: its sizes are still made
    // where the picture is.
    bucket_added(&app, &adas, SECOND, &second_folder).await;
    let queries = Queries::listen();
    app.command("queue:work --queue=media,media-sizes,default --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    let ran = queries.take();
    assert_eq!(in_the_bucket(FIRST, &first_folder).await.len(), 3);
    assert_eq!(in_the_bucket(SECOND, &second_folder).await, Vec::<String>::new());
    // Each of the two jobs read the places once, however often it asked for the disk.
    assert_eq!(of_the_places(&ran), 2, "{ran:#?}");

    // The picture is deleted: the worker removes its files from the first bucket.
    let item: i64 = db::table("media_items").value("id").await?.expect("the item");
    bulk(&app, &adas, "delete", &[item]).await.assert_redirect();
    queries.take();
    app.command("queue:work --queue=media,media-sizes,default --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    assert_eq!(of_the_places(&queries.take()), 1);
    assert_eq!(in_the_bucket(FIRST, &first_folder).await, Vec::<String>::new());
    assert!(first > 0);

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn the_places_cost_one_query_where_files_are_used_and_none_anywhere_else(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let _queue = laravel::queue::fake();
    let on_the_disk = uploaded(&app, &adas, "disk.png", &files::png(40, 30)).await;
    let queries = Queries::listen();
    let count = |path: String| {
        let (app, adas, queries) = (&app, &adas, &queries);
        async move {
            queries.take();
            visit(app, adas, &path).await.assert_ok();

            queries.take()
        }
    };
    let others = ["/admin", "/admin/users", "/admin/profile", "/admin/media/new"];
    let mut before = Vec::new();
    for path in others {
        before.push(count(path.to_owned()).await.len());
    }
    // With nothing saved, a page of the library reads no place: every file is on a disk the
    // environment names. An upload reads the places once, to learn that none was chosen.
    assert_eq!(of_the_places(&count("/admin/media".to_owned()).await), 0);
    assert_eq!(
        of_the_places(&count(format!("/admin/media/{on_the_disk}/edit")).await),
        0
    );
    queries.take();
    uploaded(&app, &adas, "disk-2.png", &files::png(40, 30)).await;
    assert_eq!(of_the_places(&queries.take()), 1);

    let folder = folder();
    let id = bucket_added(&app, &adas, FIRST, &folder).await;
    queries.take();
    let in_the_bucket = uploaded(&app, &adas, "bucket.png", &files::png(40, 30)).await;
    let ran = queries.take();
    assert_eq!(of_the_places(&ran), 1, "{ran:#?}");

    // The library's pages, now that a file is in a place of the screen's: one query more.
    for path in [
        "/admin/media".to_owned(),
        "/admin/media?mode=list".to_owned(),
        "/admin/media/pick".to_owned(),
        format!("/admin/media/{in_the_bucket}/edit"),
    ] {
        let ran = count(path.clone()).await;
        assert_eq!(of_the_places(&ran), 1, "{path}: {ran:#?}");
    }
    // A page that shows only files of the environment's disk still reads none.
    assert_eq!(
        of_the_places(&count(format!("/admin/media/{on_the_disk}/edit")).await),
        0
    );
    // The screen itself: the places, and how many files each holds. Its form: the places.
    let list = count("/admin/media-settings".to_owned()).await;
    assert_eq!(list.len(), 4, "{list:#?}");
    assert_eq!(count("/admin/media-settings/new".to_owned()).await.len(), 2);
    assert_eq!(count(format!("/admin/media-settings/{id}/edit")).await.len(), 3);
    // Every other page runs what it ran before a place was saved, and reads no place.
    for (path, before) in others.iter().zip(before) {
        let ran = count((*path).to_owned()).await;
        assert_eq!(ran.len(), before, "{path}: {ran:#?}");
        assert_eq!(of_the_places(&ran), 0, "{path}");
    }
    empty(FIRST, &folder).await;

    Ok(())
}

#[laravel::test(app = with_the_store)]
async fn the_admins_pages_may_load_pictures_from_a_bucket_from_the_answer_that_saved_it(
    app: Application,
) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let policy = |answer: &TestResponse| answer.header("content-security-policy").unwrap_or_default().to_owned();
    let source = format!("{}/{FIRST}/{folder}/", store());

    let before = visit(&app, &adas, "/admin").await;
    assert!(!policy(&before).contains(&store()), "{}", policy(&before));

    // Saved by the admin's own page: the answer names the source, and tells the browser to
    // load the page it leads to afresh, since the page it has was loaded without it.
    let version = admin_version(&app).await;
    let saved = app
        .post("/admin/media-settings")
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .with_cookies_from(&adas)
        .form(sent(&bucket_form(FIRST, &folder, &key, &secret)))
        .await;
    assert_eq!(saved.status().as_u16(), 409, "{}", saved.text());
    let afresh = saved.header("x-inertia-location").unwrap_or_default().to_owned();
    assert!(afresh.starts_with("/admin/media-settings"), "{afresh}");
    assert!(saved.header("location").is_none());
    assert!(
        policy(&saved).contains(&format!("img-src 'self' data: {source};")),
        "{}",
        policy(&saved)
    );
    // The page says the bucket was added, once it is loaded afresh.
    assert!(
        notice(&app, &saved, "/admin/media-settings")
            .await
            .to_string()
            .contains("Storage added")
    );
    // Every answer from then on names it, for pictures and for nothing else, and no answer
    // after the first is turned into a fresh load.
    for path in ["/admin", "/admin/media", "/admin/media-settings"] {
        let answer = visit(&app, &adas, path).await;
        answer.assert_ok();
        let policy = policy(&answer);
        assert!(
            policy.contains(&format!("img-src 'self' data: {source};")),
            "{path}: {policy}"
        );
        assert_eq!(policy.matches(&store()).count(), 1, "{path}: {policy}");
    }
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    Ok(())
}

/// A stand-in for a public address that is not what it says: it answers every request either
/// with a redirect to the test store, where the file really is, or with an answer that never ends.
struct StandIn {
    port: u16,
    asked: Arc<std::sync::atomic::AtomicUsize>,
    /// How many bytes of answers were taken from it.
    sent: Arc<std::sync::atomic::AtomicUsize>,
}

fn stand_in(endless: bool) -> StandIn {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port of this machine");
    let port = listener.local_addr().expect("the port").port();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let taken = Arc::clone(&sent);
    let store = store();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (counted, taken, store) = (Arc::clone(&counted), Arc::clone(&taken), store.clone());
            std::thread::spawn(move || {
                let mut request = [0_u8; 2048];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                counted.fetch_add(1, Ordering::SeqCst);
                if endless {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\n\r\n");
                    let chunk = [b'x'; 4096];
                    for _ in 0..200_000 {
                        if stream.write_all(&chunk).is_err() {
                            break;
                        }
                        taken.fetch_add(chunk.len(), Ordering::SeqCst);
                    }
                } else {
                    let _ = stream.write_all(
                        format!("HTTP/1.1 302 Found\r\nlocation: {store}{path}\r\ncontent-length: 0\r\n\r\n")
                            .as_bytes(),
                    );
                }
            });
        }
    });

    StandIn { port, asked, sent }
}

static REDIRECTS: std::sync::OnceLock<StandIn> = std::sync::OnceLock::new();
static NEVER_ENDS: std::sync::OnceLock<StandIn> = std::sync::OnceLock::new();

fn with_a_public_address_that_redirects() -> Application {
    let redirects = REDIRECTS.get_or_init(|| stand_in(false));

    bare()
        .with_env(
            "MEDIA_STORAGE_TRUSTED",
            format!("{}, http://127.0.0.1:{}", store(), redirects.port),
        )
        .create()
}

#[laravel::test(app = with_a_public_address_that_redirects)]
async fn a_public_address_that_answers_with_a_redirect_is_not_followed(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let redirects = REDIRECTS.get().expect("the stand-in");

    // The address redirects each request to where the file really is: followed, the test
    // would pass. It is not followed, wherever it leads.
    let mut form = bucket_form(FIRST, &folder, &key, &secret);
    form[6].1 = format!("http://127.0.0.1:{}/{FIRST}", redirects.port);
    let refused = add(&app, &adas, &form).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its third step"), "{said}");
    assert_eq!(redirects.asked.load(Ordering::SeqCst), 1, "the address was asked once");
    assert_eq!(rows("media_storage").await, 0);
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    Ok(())
}

fn with_a_public_address_that_never_ends() -> Application {
    let never_ends = NEVER_ENDS.get_or_init(|| stand_in(true));

    bare()
        .with_env(
            "MEDIA_STORAGE_TRUSTED",
            format!("{}, http://127.0.0.1:{}", store(), never_ends.port),
        )
        .create()
}

#[laravel::test(app = with_a_public_address_that_never_ends)]
async fn an_answer_longer_than_the_test_file_is_not_read_to_its_end(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let (key, secret) = key_and_secret().expect("the store's key");
    let folder = folder();
    let never_ends = NEVER_ENDS.get().expect("the stand-in");

    // 800 MB are on offer. The test reads a little more than the file is long and stops.
    let mut form = bucket_form(FIRST, &folder, &key, &secret);
    form[6].1 = format!("http://127.0.0.1:{}/{FIRST}", never_ends.port);
    let refused = add(&app, &adas, &form).await;
    let said = told(&app, &refused, "/admin/media-settings/new").await;
    assert!(said.contains("failed at its third step"), "{said}");
    // What was taken from the address is what lay in the connection's buffers, not the answer.
    let taken = never_ends.sent.load(Ordering::SeqCst);
    assert!(
        taken < 16 * 1024 * 1024,
        "{taken} bytes were read of an answer that never ends"
    );
    assert_eq!(rows("media_storage").await, 0);
    assert_eq!(in_the_bucket(FIRST, &folder).await, Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = create)]
async fn a_copy_that_did_not_save_a_bucket_names_it_when_it_first_reads_the_places(
    app: Application,
) -> laravel::Result<()> {
    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    let policy = |answer: &TestResponse| answer.header("content-security-policy").unwrap_or_default().to_owned();
    let before = visit(&app, &adas, "/admin/media-settings").await;
    before.assert_ok();
    assert!(!policy(&before).contains("cdn.example.com"), "{}", policy(&before));

    // A bucket as another copy of the application saved it: a row this process never wrote.
    let now = laravel::now().timestamp();
    db::table("media_storage")
        .insert(db::values! {
            kind: "bucket",
            service: "other",
            bucket: "files",
            region: "us-east-1",
            endpoint: "https://storage.example.com",
            path_style: true,
            folder: "site",
            public_url: "https://cdn.example.com",
            served_from: "https://cdn.example.com/site/",
            keys: "written by another copy",
            created_at: now,
            updated_at: now,
        })
        .await?;
    // A page that reads no place says nothing of it, and costs nothing for it.
    let elsewhere = visit(&app, &adas, "/admin").await;
    assert!(!policy(&elsewhere).contains("cdn.example.com"));
    // The first page that reads the places names it, and is loaded afresh; every answer after
    // that names it.
    let first = visit(&app, &adas, "/admin/media-settings").await;
    assert_eq!(first.status().as_u16(), 409);
    assert_eq!(first.header("x-inertia-location"), Some("/admin/media-settings"));
    let named = "img-src 'self' data: https://cdn.example.com/site/;";
    assert!(policy(&first).contains(named), "{}", policy(&first));
    let again = visit(&app, &adas, "/admin/media-settings").await;
    again.assert_ok();
    assert!(policy(&again).contains(named));
    assert!(policy(&visit(&app, &adas, "/admin").await).contains(named));

    Ok(())
}

#[laravel::test(app = create)]
async fn no_two_places_take_new_files_whatever_writes_the_table(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let now = laravel::now().timestamp();
    let place = |bucket: &'static str, current: Option<bool>| {
        db::table("media_storage").insert(db::values! {
            kind: "bucket",
            service: "other",
            bucket: bucket,
            region: "us-east-1",
            endpoint: "https://storage.example.com",
            path_style: true,
            folder: "",
            public_url: "",
            served_from: "",
            keys: "",
            current: current,
            created_at: now,
            updated_at: now,
        })
    };
    // Any number of places take none, and one takes them.
    place("first", None).await?;
    place("second", None).await?;
    place("third", Some(true)).await?;
    // A second one is refused by the table itself, on every database.
    assert!(place("fourth", Some(true)).await.is_err());
    assert_eq!(rows("media_storage").await, 3);

    Ok(())
}

#[laravel::test(app = create)]
async fn an_open_session_alone_changes_nothing_of_where_files_are_kept(app: Application) -> laravel::Result<()> {
    use laravel::time::ToSpan;

    account_as("Ada", "administrator").await?;
    let adas = enter(&app, "Ada").await;
    // Signing in was typing the password. A quarter of an hour on, it wasn't typed lately.
    app.travel(16.minutes());
    let form = bucket_form("some-bucket", "", "AKIAEXAMPLEKEY", "a-secret-nobody-has");
    for (what, answer) in [
        ("a new bucket", add(&app, &adas, &form).await),
        ("a changed bucket", change(&app, &adas, 1, &form).await),
        ("this server's disk, chosen", act(&app, &adas, "use", &["disk"]).await),
        ("a test", act(&app, &adas, "test", &["disk"]).await),
        ("a removal", act(&app, &adas, "remove", &["1"]).await),
        (
            "the form",
            app.get("/admin/media-settings/new").with_cookies_from(&adas).await,
        ),
        (
            "a place's screen",
            app.get("/admin/media-settings/disk/edit")
                .with_cookies_from(&adas)
                .await,
        ),
    ] {
        assert_eq!(answer.header("location"), Some("/admin/confirm"), "{what}");
    }
    assert_eq!(rows("media_storage").await, 0);

    Ok(())
}
