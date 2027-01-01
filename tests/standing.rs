//! The address a private file has on this site: which files have one, what it answers and to whom, what it takes from the
//! application's own routes, and that nothing keeps the signed address it leads to.
//!
//! The disk `s3` here is a bucket that nobody asks: an address is signed without a word to the service. `tests/storage.rs`
//! opens such addresses at a real store.

mod common;

use std::panic::AssertUnwindSafe;

use common::log::{keep_the_log, logged, logged_here};
use common::queries::Queries;
use common::*;
use futures_util::FutureExt;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::http::Method;
use laravel::routing::Router;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

use common::files;

const KEY: &str = "AKIAEXAMPLEKEY";
const SECRET: &str = "a-secret-that-is-made-up";
/// Where the files of the disk `s3` lie.
const BUCKET: &str = "https://storage.example.com/closed/site/";

/// The host with a bucket named `s3` beside the disk that new files go to.
fn with_a_bucket() -> ApplicationBuilder {
    bare().with_envs([
        ("AWS_BUCKET", "closed"),
        ("AWS_DEFAULT_REGION", "us-east-1"),
        ("AWS_ENDPOINT", "https://storage.example.com"),
        ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
        ("AWS_PREFIX", "site"),
        ("AWS_ACCESS_KEY_ID", KEY),
        ("AWS_SECRET_ACCESS_KEY", SECRET),
    ])
}

/// The same, where that bucket's files are private.
fn with_a_private_bucket() -> ApplicationBuilder {
    with_a_bucket().with_env("MEDIA_PRIVATE_DISKS", "s3")
}

fn private() -> Application {
    with_a_private_bucket().create()
}

/// A photo with all its smaller sizes that lies in the bucket, for all its record says.
async fn in_the_bucket(app: &Application, name: &str) -> laravel::Result<i64> {
    let session = enter(app, "Ada").await;
    let id = uploaded(app, &session, name, &files::png(1200, 900)).await;
    kept_on(id, "s3").await?;

    Ok(id)
}

/// The addresses the library's list shows the item `id` with: the file's own first.
async fn shown(app: &Application, id: i64) -> Vec<String> {
    let session = enter(app, "Ada").await;
    let list = page(app, &session, "/admin/media").await;
    let row = list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"].to_string().trim_matches('"') == id.to_string())
        .expect("the item is listed")
        .clone();
    let mut addresses = vec![row["file"]["url"].as_str().expect("an address").to_owned()];
    for size in row["file"]["sizes"].as_array().into_iter().flatten() {
        addresses.push(size["url"].as_str().expect("a size's address").to_owned());
    }

    addresses
}

/// Where a visitor who is signed in nowhere is sent.
fn sent_to(answer: &TestResponse) -> String {
    assert_eq!(answer.status().as_u16(), 302, "{}", answer.text());

    answer.header("location").expect("a way").to_owned()
}

/// The address `to` was signed for `seconds`: never for longer, and shorter by no more than what passed while it was
/// made. The clock's second may end in the middle of that.
fn assert_signed_for(to: &str, seconds: u64) {
    let (_, after) = to.split_once("X-Amz-Expires=").expect("how long it lasts");
    let lasts: u64 = after.split('&').next().unwrap().parse().expect("a number of seconds");
    assert!((seconds - 10..=seconds).contains(&lasts), "{lasts} of {seconds}: {to}");
}

/// What a 404 of the address is, whatever it is for.
fn assert_no_such_file(answer: &TestResponse, asked: &str) -> String {
    assert_eq!(answer.status().as_u16(), 404, "{asked}");
    assert_eq!(answer.header("cache-control"), Some("no-store"), "{asked}");
    assert_eq!(answer.header("set-cookie"), None, "{asked}");
    assert_eq!(answer.header("location"), None, "{asked}");

    answer.text().to_owned()
}

/// A page shows a private file and each of its sizes with an address on this site, and holds nothing of the bucket.
/// Each address leads anybody to that very file, at an address signed for an hour, and asks for one statement.
#[laravel::test(app = private)]
async fn a_private_file_is_shown_with_an_address_on_this_site_that_leads_to_a_signed_one(
    app: Application,
) -> laravel::Result<()> {
    keep_the_log();
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "photo.png").await?;
    let media = media_of(id).await.expect("the media");
    let (key, uuid) = (media.id, media.uuid);

    let addresses = shown(&app, id).await;

    assert_eq!(
        addresses,
        [
            format!("/media/file-{key}/{uuid}/full/photo.png"),
            format!("/media/file-{key}/{uuid}/thumbnail/photo-thumbnail.png"),
            format!("/media/file-{key}/{uuid}/medium/photo-medium.png"),
            format!("/media/file-{key}/{uuid}/large/photo-large.png"),
        ]
    );
    let session = enter(&app, "Ada").await;
    for path in ["/admin/media".to_owned(), format!("/admin/media/{id}/edit")] {
        let html = document(&app, &session, &path).await.text().to_owned();
        assert!(html.contains("file-"), "{path}");
        for hidden in ["closed", "X-Amz", KEY, SECRET] {
            assert!(!html.contains(hidden), "{path} holds {hidden}");
        }
    }
    let ran = Queries::listen();
    let paths = [
        media.original_path.clone(),
        media.generated_conversions["thumbnail"].clone(),
        media.generated_conversions["medium"].clone(),
        media.generated_conversions["large"].clone(),
    ];
    for (address, path) in addresses.iter().zip(paths) {
        ran.take();
        let answer = app.get(address.as_str()).await;

        assert_eq!(ran.take().len(), 1, "{address}");
        let to = sent_to(&answer);
        assert!(to.starts_with(&format!("{BUCKET}{path}?")), "{address} led to {to}");
        assert_signed_for(&to, 3600);
        assert!(to.contains("X-Amz-Signature="), "{to}");
        assert_eq!(answer.header("cache-control"), Some("private, max-age=1800"));
        assert_eq!(answer.header("set-cookie"), None);
        // Whoever asks for the head alone is told the same.
        let head = app.request(Method::HEAD, address.as_str()).await;
        assert!(sent_to(&head).starts_with(&format!("{BUCKET}{path}?")));
        assert_eq!(head.header("cache-control"), Some("private, max-age=1800"));
        assert_eq!(head.header("set-cookie"), None);
    }
    // Somebody who is signed in is told no more and no less, and their session isn't touched.
    let answer = app.get(addresses[0].as_str()).with_cookies_from(&session).await;
    assert!(sent_to(&answer).contains("X-Amz-Signature="));
    assert_eq!(answer.header("set-cookie"), None);
    nothing_signed_was_kept().await;

    Ok(())
}

/// No signature is in a line of the log, whatever its level, or in what the database holds of files.
async fn nothing_signed_was_kept() {
    for line in logged() {
        for hidden in ["X-Amz-Signature", "x-amz-signature", SECRET] {
            assert!(!line.contains(hidden), "{hidden} is in the log: {line}");
        }
    }
    let records: Vec<Value> = db::table("media").select(["data"]).get().await.expect("the records");
    let records = Value::from(records).to_string();
    assert!(!records.to_ascii_lowercase().contains("x-amz"), "{records}");
}

/// A film is asked for piece by piece at the address it began with, for as long as it plays.
#[laravel::test(app = private)]
async fn the_way_to_a_sound_lasts_for_half_a_day_and_is_kept_no_longer_than_any_other(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let session = enter(&app, "Ada").await;
    let id = uploaded(&app, &session, "song.wav", &files::wav()).await;
    kept_on(id, "s3").await?;

    let answer = app.get(shown(&app, id).await[0].as_str()).await;

    assert_signed_for(&sent_to(&answer), 43_200);
    assert_eq!(answer.header("cache-control"), Some("private, max-age=1800"));

    Ok(())
}

/// The keys a server was lent end at a moment that nobody says, and what they signed ends with them: no browser keeps the
/// way there.
fn with_lent_keys() -> Application {
    with_a_private_bucket()
        .with_env("AWS_SESSION_TOKEN", "a-token-that-is-made-up")
        .create()
}

#[laravel::test(app = with_lent_keys)]
async fn what_was_signed_with_lent_keys_is_kept_by_nobody(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "photo.png").await?;

    let answer = app.get(shown(&app, id).await[0].as_str()).await;

    assert!(sent_to(&answer).contains("X-Amz-Security-Token="));
    assert_eq!(answer.header("cache-control"), Some("private, no-store"));

    Ok(())
}

/// Nothing opens a file but its whole address. Everything else is told the same, whatever is wrong with it, and what
/// can't be one of these addresses isn't looked up.
#[laravel::test(app = private)]
async fn nothing_but_the_whole_address_opens_a_file(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "a photo.png").await?;
    let other = in_the_bucket(&app, "other.png").await?;
    let (media, other) = (media_of(id).await.unwrap(), media_of(other).await.unwrap());
    let (key, uuid) = (media.id, media.uuid.to_string());
    let name = |path: &str| path.rsplit('/').next().unwrap().to_owned();
    let own = name(&media.original_path);
    let medium = name(&media.generated_conversions["medium"]);
    let directory = media.original_path.rsplit_once('/').unwrap().0.to_owned();
    let ran = Queries::listen();
    let nothing = "00000000-0000-4000-8000-000000000000";
    let looked_up = [
        // Another file's uuid, one that is nobody's, and a number that is nobody's.
        format!("/media/file-{key}/{}/full/{own}", other.uuid),
        format!("/media/file-{key}/{nothing}/full/{own}"),
        format!("/media/file-987654/{uuid}/full/{own}"),
        // A size that there is none of, and names that aren't this size's.
        format!("/media/file-{key}/{uuid}/huge/{own}"),
        format!("/media/file-{key}/{uuid}/FULL/{own}"),
        format!("/media/file-{key}/{uuid}/original/{own}"),
        format!("/media/file-{key}/{uuid}/full/{medium}"),
        format!("/media/file-{key}/{uuid}/medium/{own}"),
        format!("/media/file-{key}/{uuid}/full/x{own}"),
        format!("/media/file-{key}/{uuid}/full/{own}.bak"),
        // Parts of a path, written as an address may hold them.
        format!("/media/file-{key}/{uuid}/full/%2E%2E%2F{own}"),
        format!("/media/file-{key}/{uuid}/full/..%2F..%2F{own}"),
        format!(
            "/media/file-{key}/{uuid}/full/{}%2F{own}",
            directory.replace('/', "%2F")
        ),
        format!("/media/file-{key}/{uuid}/medium%2F..%2Ffull/{own}"),
        format!("/media/file-{key}/{uuid}/full/{own}%00"),
        format!("/media/file-{key}/{uuid}/full/%5C{own}"),
    ];
    let not_looked_up = [
        format!("/media/file-{key}/{}/full/{own}", uuid.to_uppercase()),
        format!("/media/file-{key}/{}/full/{own}", uuid.replace('-', "")),
        format!("/media/file-{key}/{}/full/{own}", &uuid[..35]),
        format!("/media/file-{key}/{uuid}0/full/{own}"),
        format!("/media/file-{key}/%7B{uuid}%7D/full/{own}"),
        format!("/media/file-{key}/x/full/{own}"),
        format!("/media/file-0{key}/{uuid}/full/{own}"),
        format!("/media/file-+{key}/{uuid}/full/{own}"),
        format!("/media/file--{key}/{uuid}/full/{own}"),
        format!("/media/file-{key}.0/{uuid}/full/{own}"),
        format!("/media/file-{key}%20/{uuid}/full/{own}"),
        format!("/media/file-9223372036854775808/{uuid}/full/{own}"),
        format!("/media/file-99999999999999999999999999/{uuid}/full/{own}"),
        "/media/file-abc/x/y/z".to_owned(),
    ];

    ran.take();
    let mut bodies = Vec::new();
    for (asked, statements) in looked_up
        .iter()
        .map(|asked| (asked, 1))
        .chain(not_looked_up.iter().map(|asked| (asked, 0)))
    {
        let asked = asked.replace(' ', "%20");
        let answer = app.get(asked.as_str()).await;
        bodies.push(assert_no_such_file(&answer, &asked));
        let run = ran.take();
        assert_eq!(run.len(), statements, "{asked}: {run:?}");
        assert_no_such_file(&app.request(Method::HEAD, asked.as_str()).await, &asked);
        assert_eq!(ran.take().len(), statements, "the head of {asked}");
    }
    bodies.dedup();
    assert_eq!(bodies.len(), 1, "a 404 says what it is for");
    // Other addresses that begin alike are none of the library's, and one that is no text is nobody's.
    for asked in [
        format!("/media/file-{key}"),
        format!("/media/file-{key}/{uuid}"),
        format!("/media/file-{key}/{uuid}/full"),
        format!("/media/file-{key}/{uuid}/full/{own}/x"),
        format!("/media/file-{key}/{uuid}/full/%FF"),
    ] {
        let answer = app.get(asked.replace(' ', "%20").as_str()).await;
        assert_eq!(answer.status().as_u16(), 404, "{asked}");
        assert_eq!(answer.header("location"), None, "{asked}");
        assert!(ran.take().is_empty(), "{asked}");
    }
    // And the whole address does. Its name is written so that nothing in it ends a part of the address.
    let address = &shown(&app, id).await[0];
    assert_eq!(
        address,
        &format!("/media/file-{key}/{uuid}/full/{}", own.replace(' ', "%20"))
    );
    sent_to(&app.get(address.as_str()).await);

    Ok(())
}

/// The address is the library's. A file that the application's own models keep in the same table has none.
#[laravel::test(app = private)]
async fn a_file_of_the_applications_own_models_has_no_such_address(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "photo.png").await?;
    let address = shown(&app, id).await[0].clone();
    sent_to(&app.get(address.as_str()).await);

    let mut media = media_of(id).await.expect("the media");
    media.owner.kind = "Invoice".to_owned();
    db::table("media")
        .filter(db::col("id").eq(media.id))
        .update(db::values! { data: media, owner_kind: "Invoice" })
        .await?;

    assert_no_such_file(&app.get(address.as_str()).await, &address);

    Ok(())
}

/// A deleted file is gone at once. So is one whose record can't be read, and neither takes more with it.
#[laravel::test(app = private)]
async fn a_file_that_is_gone_is_told_at_once(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let gone = in_the_bucket(&app, "gone.png").await?;
    let broken = in_the_bucket(&app, "broken.png").await?;
    let (of_gone, of_broken) = (shown(&app, gone).await[2].clone(), shown(&app, broken).await[0].clone());
    sent_to(&app.get(of_gone.as_str()).await);
    let its = media_of(gone).await.expect("the media").id;
    let theirs = media_of(broken).await.expect("the media").id;

    db::table("media").filter(db::col("id").eq(its)).delete().await?;
    db::table("media")
        .filter(db::col("id").eq(theirs))
        .update(db::values! { data: serde_json::json!({ "id": "not a record" }) })
        .await?;

    assert_no_such_file(&app.get(of_gone.as_str()).await, &of_gone);
    assert_no_such_file(&app.get(of_broken.as_str()).await, &of_broken);

    Ok(())
}

/// The address leads to where the file lies when it is asked. A text that holds one goes on showing the file after
/// it was moved to a public storage, and back again.
#[laravel::test(app = private)]
async fn an_address_leads_to_wherever_the_file_lies_now(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "photo.png").await?;
    let media = media_of(id).await.expect("the media");
    let address = shown(&app, id).await[2].clone();
    let path = media.generated_conversions["medium"].clone();

    for (disk, begins) in [("s3", BUCKET), ("public", "/storage/"), ("s3", BUCKET)] {
        kept_on(id, disk).await?;
        let answer = app.get(address.as_str()).await;

        assert!(sent_to(&answer).starts_with(&format!("{begins}{path}")), "at {disk}");
        assert_eq!(answer.header("cache-control"), Some("private, max-age=1800"));
    }
    // A public file is shown with its own address, as ever.
    kept_on(id, "public").await?;
    assert_eq!(shown(&app, id).await[2], format!("/storage/{path}"));
    let away = i64::from(i32::MAX);
    kept_on(id, &format!("media-storage-{away}")).await?;
    assert_no_such_file(&app.get(address.as_str()).await, "a storage that is gone");

    Ok(())
}

/// Spatie's library may keep the smaller sizes on a disk of their own. Each address is then the one of the disk its file
/// lies on: a private picture with public sizes, and a public one whose sizes are private.
#[laravel::test(app = private)]
async fn sizes_on_a_disk_of_their_own_are_shown_as_that_disk_is(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "photo.png").await?;
    let media = media_of(id).await.expect("the media");
    let on_this_site = format!("/media/file-{}/{}", media.id, media.uuid);
    let medium = &media.generated_conversions["medium"];

    kept_apart(id, "s3", "public").await?;
    let addresses = shown(&app, id).await;
    assert_eq!(addresses[0], format!("{on_this_site}/full/photo.png"));
    assert_eq!(addresses[2], format!("/storage/{medium}"));

    kept_apart(id, "public", "s3").await?;
    let addresses = shown(&app, id).await;
    assert_eq!(addresses[0], format!("/storage/{}", media.original_path));
    assert_eq!(addresses[2], format!("{on_this_site}/medium/photo-medium.png"));
    assert!(sent_to(&app.get(addresses[2].as_str()).await).starts_with(&format!("{BUCKET}{medium}?")));

    Ok(())
}

fn with_versions() -> Application {
    with_a_private_bucket().with_env("MEDIA_VERSION_URLS", "true").create()
}

/// Where Spatie's library writes a file's version behind its address, it stands behind this one as well.
#[laravel::test(app = with_versions)]
async fn a_version_stands_behind_the_address_where_the_application_asks_for_one(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "photo.png").await?;
    let media = media_of(id).await.expect("the media");

    let address = shown(&app, id).await[0].clone();

    assert!(
        address.ends_with(&format!("/full/photo.png?v={}", media.updated_at)),
        "{address}"
    );
    sent_to(&app.get(address.as_str()).await);

    Ok(())
}

/// A bucket that was added on the screen, whose keys can't be read since the application's key was changed. The library
/// goes on, and shows the file without its picture as it does one whose storage is gone. Its address says that it is not
/// now, which nobody keeps, and the log says why, without a key.
#[laravel::test(app = private)]
async fn a_private_file_whose_storages_keys_cant_be_read_says_not_now(app: Application) -> laravel::Result<()> {
    keep_the_log();
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let place = planted("photos", "site", "https://storage.example.com/photos/site/", None).await?;
    let id = in_the_bucket(&app, "photo.png").await?;
    let address = shown(&app, id).await[0].clone();
    kept_on(id, &format!("media-storage-{place}")).await?;
    // A row that the version before wrote says nothing of it, and is what it was: everybody may read its files.
    let shown_there = shown(&app, id).await[0].clone();
    assert!(
        shown_there.starts_with("https://storage.example.com/photos/site/"),
        "{shown_there}"
    );
    assert_eq!(sent_to(&app.get(address.as_str()).await), shown_there);

    db::table("media_storage").update(db::values! { private: true }).await?;

    let session = enter(&app, "Ada").await;
    let list = page(&app, &session, "/admin/media").await;
    assert_eq!(list["rows"][0]["cells"]["title"], "photo", "{}", list["rows"]);
    assert_eq!(list["rows"][0]["file"], Value::Null, "{}", list["rows"]);
    // The storage is there, and its keys are all that is missing.
    let name = list["rows"][0]["cells"]["name"].as_str().unwrap_or_default();
    assert!(
        name.ends_with("(its storage can't be used at the moment, and the file can't be reached)"),
        "{name}"
    );
    let answer = app.get(address.as_str()).await;
    assert_eq!(answer.status().as_u16(), 503);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(answer.header("set-cookie"), None);
    let said: Vec<String> = logged_here()
        .into_iter()
        .filter(|line| line.contains("a file was asked for and can't be opened"))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&format!("disk=media-storage-{place}")), "{said:?}");

    Ok(())
}

async fn theirs() -> &'static str {
    "the application's own"
}

/// An application's own routes under `/media/`, each of a kind that the library's address must not take anything from.
#[tokio::test]
async fn an_applications_own_addresses_under_media_go_on_answering() {
    type Theirs = fn(&mut Router);
    let four: Theirs = |route| {
        route.get("/media/{a}/{b}/{c}/{d}", theirs);
    };
    let whole: Theirs = |route| {
        route.get("/media/{*path}", theirs);
    };
    let any: Theirs = |route| {
        route.get("/{*path}", theirs);
    };
    let fallback: Theirs = |route| {
        route.fallback(theirs);
    };
    let shorter_and_longer = [
        "/media/file-1",
        "/media/file-1/b",
        "/media/file-1/b/c",
        "/media/file-1/b/c/d/e",
        "/media/a",
        "/media/a/b/c/d",
        "/media/7/5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedb/conversions/photo-medium.png",
        "/media/file/1/b/c",
        "/media/files/b/c/d",
    ];
    for (routes, asked) in [
        (
            four,
            &["/media/a/b/c/d", "/media/2027/01/01/x", "/media/file/b/c/d"][..],
        ),
        (whole, &shorter_and_longer[..]),
        (any, &shorter_and_longer[..]),
        (fallback, &shorter_and_longer[..]),
    ] {
        let app = bare().with_routing(move |routing, _| {
            routing.web(routes);
        });
        let app = app.create();
        for address in asked {
            let answer = app.get(*address).await;
            assert_eq!(answer.status().as_u16(), 200, "{address}");
            assert_eq!(answer.text(), "the application's own", "{address}");
        }
        // What the library's address takes, and nothing beside it.
        let answer = app.get("/media/file-abc/x/y/z").await;
        assert_no_such_file(&answer, "/media/file-abc/x/y/z");
    }
}

/// Two routes of one form can't stand side by side. The application doesn't start, with a command as little as without one,
/// and the README quotes what it is told, whichever of the framework's two reasons stands below it.
#[tokio::test]
async fn an_application_with_a_route_of_the_very_same_form_is_told_so_at_its_start() {
    for (address, because) in [
        ("/media/file-{id}/{uuid}/{size}/{name}", "is registered twice"),
        ("/media/file-{a}/{b}/{c}/{d}", "can't be registered"),
    ] {
        let with_theirs = || {
            let app = bare().with_routing(move |routing, _| {
                routing.web(|route| {
                    route.get(address, theirs);
                });
            });

            app.create()
        };

        // The framework ends the program with it.
        let starts = AssertUnwindSafe(async { with_theirs().boot().await.is_ok() })
            .catch_unwind()
            .await;
        let migrates = AssertUnwindSafe(async {
            let app = with_theirs();
            app.scope(async || app.command("migrate --force").await.output().is_empty())
                .await
        })
        .catch_unwind()
        .await;

        for ended in [starts, migrates] {
            let ended = ended.expect_err("the application started");
            let told = ended.downcast_ref::<String>().expect("what it is told");
            let (_, below) = told.split_once(ROUTES_INVALID).unwrap_or_else(|| panic!("{told}"));
            assert!(below.contains(because) && below.contains("/media/file-{"), "{told}");
        }
    }
    let readme = include_str!("../README.md").replace('\n', " ");
    assert!(readme.contains(&format!("`{ROUTES_INVALID}`")));
}

/// What the framework says of two routes that can't stand side by side, above the two.
const ROUTES_INVALID: &str = "the application's routes are invalid";

/// One of the same form for another method does.
#[tokio::test]
async fn a_route_of_the_same_form_for_another_method_stands_beside_it() {
    let app = bare().with_routing(|routing, _| {
        routing.routes(|route| {
            route.post("/media/file-{a}/{b}/{c}/{d}", theirs);
        });
    });

    let app = app.create();

    let answer = app.post("/media/file-1/x/y/z").await;
    assert_eq!(answer.text(), "the application's own");
}

/// What an application is told when it starts with `named` in `MEDIA_PRIVATE_DISKS`.
async fn told_at_start(named: &str) -> Result<(), String> {
    let app = with_a_bucket().with_env("MEDIA_PRIVATE_DISKS", named).create();

    app.boot().await.map_err(|error| format!("{error:#}"))
}

#[tokio::test]
async fn a_name_that_is_no_bucket_of_the_settings_stops_the_start_and_is_said() {
    for (named, says) in [
        ("s4", "names `s4`, which is no disk of the application's"),
        ("s3, S3", "names `S3`, which is no disk of the application's"),
        ("s3,public", "names `public`, which is a folder of this server"),
        (
            "media-storage-7",
            "names `media-storage-7`, which is a storage of the Media Settings screen",
        ),
    ] {
        let told = told_at_start(named).await.expect_err("the application started");

        assert!(told.contains(says), "{named}: {told}");
        assert!(!told.contains(KEY) && !told.contains(SECRET), "{told}");
    }
    for named in ["", " , ", "s3", " s3 ,s3,"] {
        told_at_start(named)
            .await
            .unwrap_or_else(|why| panic!("{named:?}: {why}"));
    }
}

fn with_a_public_address_in_front() -> Application {
    with_a_private_bucket()
        .with_env("AWS_URL", "https://cdn.example.com")
        .create()
}

fn in_front_of_the_host() -> Application {
    with_a_private_bucket()
        .with_env("AWS_USE_PATH_STYLE_ENDPOINT", "false")
        .with_env("AWS_URL", "https://cdn.example.com")
        .create()
}

fn at_amazon() -> Application {
    with_a_private_bucket()
        .with_env("AWS_USE_PATH_STYLE_ENDPOINT", "false")
        .with_env("AWS_ENDPOINT", "")
        .with_env("AWS_DEFAULT_REGION", "eu-west-1")
        .create()
}

/// The admin's pages name the host that the file is really read from, though the disk has a public address in front:
/// an address is signed for the bucket's own host, and the library's own address leads there.
async fn is_named_and_led_to(app: &Application, from: &str) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(app, "photo.png").await?;

    let answer = app.get(shown(app, id).await[0].as_str()).await;
    let led_to = sent_to(&answer);
    assert!(led_to.starts_with(from), "led to {led_to}");
    let login = app.get("/admin/login").await;
    let policy = login.header("content-security-policy").unwrap_or_default();
    let sources = policy
        .split(';')
        .find_map(|part| part.trim().strip_prefix("img-src "))
        .expect("the policy names where pictures come from");
    assert!(
        sources.split(' ').any(|source| source == from),
        "{from} is not among {sources}"
    );
    assert!(!policy.contains("cdn.example.com"), "{policy}");

    Ok(())
}

#[laravel::test(app = with_a_public_address_in_front)]
async fn the_host_an_address_is_signed_for_is_named_and_not_the_one_in_front(app: Application) -> laravel::Result<()> {
    is_named_and_led_to(&app, BUCKET).await
}

#[laravel::test(app = in_front_of_the_host)]
async fn so_it_is_where_the_bucket_stands_in_front_of_the_services_name(app: Application) -> laravel::Result<()> {
    is_named_and_led_to(&app, "https://closed.storage.example.com/site/").await
}

#[laravel::test(app = at_amazon)]
async fn and_at_amazon(app: Application) -> laravel::Result<()> {
    is_named_and_led_to(&app, "https://closed.s3.eu-west-1.amazonaws.com/site/").await
}

fn with_a_public_bucket() -> Application {
    with_a_bucket().create()
}

/// A bucket that nobody named private is what it was: a page shows its files with the bucket's own addresses.
#[laravel::test(app = with_a_public_bucket)]
async fn a_public_bucket_is_shown_with_its_own_addresses(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let id = in_the_bucket(&app, "photo.png").await?;
    let media = media_of(id).await.expect("the media");

    assert_eq!(shown(&app, id).await[0], format!("{BUCKET}{}", media.original_path));

    Ok(())
}
