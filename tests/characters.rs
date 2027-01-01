//! Characters a database may not be able to keep. A title, a text or a file's name can hold any
//! character, an emoji among them, which takes four bytes. A MySQL or MariaDB database whose
//! character set is `utf8mb3` keeps three at most and refuses the rest.
//!
//! The library's own table names `utf8mb4`, so it keeps every character in any database. A
//! table that doesn't (one made by an application's own schema, Spatie's in such a schema, or the
//! queue's) still refuses, and then the person is told why, and nothing is kept.

mod common;

use common::files;
use common::*;
use laravel::testing::prelude::*;

/// A file's name with a character of four bytes in it.
const NAME: &str = "party 😀 photo.png";

/// Whether the tests run on a server that has character sets for its tables.
fn has_character_sets() -> bool {
    matches!(driver().as_str(), "mysql" | "mariadb")
}

laravel::db::migrations!(fn of_three_bytes_a_character = "tests/migrations-of-three-bytes");
laravel::db::migrations!(fn of_three_bytes_in_spaties_table = "tests/migrations-of-spaties-three-bytes");

/// The character set of a table of the test's own database, as the server says it.
async fn character_set_of(table: &'static str) -> laravel::Result<String> {
    // A collation's name begins with its character set's: `utf8mb3_general_ci`.
    let said: Option<String> = laravel::db::connection(&driver())?
        .query(
            "SELECT CAST(SUBSTRING_INDEX(TABLE_COLLATION, '_', 1) AS CHAR) FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ?",
        )
        .bind(table)
        .scalar()
        .await?;

    let said = said.unwrap_or_default();

    // Older versions of MySQL 8.0 call it so.
    Ok(if said == "utf8" { "utf8mb3".to_owned() } else { said })
}

/// Where the databases created `character set utf8mb3` are: `./test-all.sh` makes them on
/// MySQL and on MariaDB, and names them here. The framework gives each running test a
/// numbered copy of the database it is told, and makes a copy that isn't there yet with the
/// server's own character set, which keeps every character: so these are made beforehand.
fn of_three_bytes() -> Option<String> {
    std::env::var("MEDIA_TEST_MB3_DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty())
}

/// The host on such a database, with a worker's queue in it.
fn three_bytes() -> Application {
    match of_three_bytes() {
        Some(url) => bare()
            .with_env("QUEUE_CONNECTION", "database")
            .with_env("DATABASE_URL", &url)
            .create(),
        None => queued(),
    }
}

/// The same, on databases of its own, where the library's table was then changed to keep three
/// bytes a character too. A test can't change a table itself: on these servers that ends the
/// transaction every test runs in.
fn three_bytes_in_the_librarys_table_too() -> Application {
    match of_three_bytes() {
        Some(url) => bare()
            .with_env("QUEUE_CONNECTION", "database")
            .with_env("DATABASE_URL", format!("{url}_table"))
            .with_migrations(of_three_bytes_a_character())
            .create(),
        None => queued(),
    }
}

/// The same again, where it is Spatie's table that keeps three bytes a character.
fn three_bytes_in_spaties_table() -> Application {
    match of_three_bytes() {
        Some(url) => bare()
            .with_env("QUEUE_CONNECTION", "database")
            .with_env("DATABASE_URL", format!("{url}_spaties"))
            .with_migrations(of_three_bytes_in_spaties_table())
            .create(),
        None => queued(),
    }
}

/// Whether the test has a database of three bytes a character to run on. Without one it says
/// so and passes, unless the script that makes them asked for the test: then it fails.
fn runs() -> bool {
    if of_three_bytes().is_some() {
        return true;
    }
    assert!(
        std::env::var("MEDIA_TEST_MB3_REQUIRED").is_err(),
        "MEDIA_TEST_MB3_DATABASE_URL is not set, and ./test-all.sh sets it for MySQL and MariaDB"
    );
    eprintln!("Not run: no database of three bytes a character (./test-all.sh makes them on MySQL and MariaDB).");

    false
}

/// The database is what the test says it is: a table that names no character set took the
/// database's, which keeps three bytes a character.
async fn the_database_keeps_three_bytes() -> laravel::Result<()> {
    assert!(has_character_sets());
    assert_eq!(
        character_set_of("accounts").await?,
        "utf8mb3",
        "the test's database was not created `character set utf8mb3`"
    );

    Ok(())
}

/// On every database the tests make: a name and a text with an emoji are kept as they were sent.
#[laravel::test(app = queued)]
async fn a_name_and_a_text_with_an_emoji_are_kept(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    let id = uploaded(&app, &arts, NAME, &files::png(20, 20)).await;
    assert_eq!(item(id).await.expect("the item").title, "party 😀 photo");
    save(
        &app,
        &arts,
        id,
        &[("title", "A 😀 title"), ("alt", "A 😀 face"), ("caption", "😀")],
    )
    .await
    .assert_redirect();
    let saved = item(id).await.expect("the item");
    assert_eq!(
        (saved.title.as_str(), saved.alt.as_str(), saved.caption.as_str()),
        ("A 😀 title", "A 😀 face", "😀")
    );
    assert_eq!(media_of(id).await.expect("the media").name, "A 😀 title");

    Ok(())
}

async fn in_a_database_of_three_bytes(app: &Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    the_database_keeps_three_bytes().await?;
    account_as("Art", "author").await?;
    let arts = enter(app, "Art").await;

    // The library's own table keeps every character, whatever the database's own set is.
    assert_eq!(character_set_of("media_items").await?, "utf8mb4");
    // So does the table of the places an administrator saves, which was made there like every
    // other table of the package. Its one unique column lets one row say that new files go to
    // it, and no second.
    assert_eq!(character_set_of("media_storage").await?, "utf8mb4");
    let now = laravel::now().timestamp();
    let place = |bucket: &'static str| {
        laravel::db::values! {
            kind: "bucket", service: "other", bucket: bucket, region: "", endpoint: "https://storage.example.com",
            path_style: true, folder: "a 😀 folder", public_url: "", served_from: "", keys: "", current: true,
            what: bucket, created_at: now, updated_at: now,
        }
    };
    laravel::db::table("media_storage").insert(place("one")).await?;
    assert!(
        laravel::db::table("media_storage").insert(place("two")).await.is_err(),
        "two places say that new files go to them"
    );
    assert_eq!(rows("media_storage").await, 1);
    laravel::db::table("media_storage").delete().await?;
    let id = uploaded(app, &arts, NAME, &files::png(20, 20)).await;
    assert_eq!(item(id).await.expect("the item").title, "party 😀 photo");
    save(
        app,
        &arts,
        id,
        &[("title", "party 😀 photo"), ("alt", "A 😀 face"), ("caption", "😀")],
    )
    .await
    .assert_redirect();
    let saved = item(id).await.expect("the item");
    assert_eq!((saved.alt.as_str(), saved.caption.as_str()), ("A 😀 face", "😀"));

    // Deleting it: the rows go, and Spatie's library then queues the removal of its files, with
    // its title. The queue's table is the application's, and in this database it keeps no such
    // character, so the queue doesn't take the removal. The file must not stay at its address
    // with nothing that names it: the request removes it itself.
    assert_eq!(character_set_of("jobs").await?, "utf8mb3");
    let path = media_of(id).await.expect("the media").original_path;
    assert_eq!(stored_files().await, std::slice::from_ref(&path));
    let deleted = bulk(app, &arts, "delete", &[id]).await;
    deleted.assert_redirect();
    let said = notice(app, &deleted, "/admin/media").await;
    assert_eq!(said["kind"], "success", "{said}");
    assert!(item(id).await.is_none() && media_of(id).await.is_none());
    assert_eq!(rows("jobs").await, 0, "the queue took the removal after all");
    assert_eq!(
        stored_files().await,
        Vec::<String>::new(),
        "the deleted file is still in the store"
    );

    // The same for a picture with its sizes made, and for several files at once.
    let mut several = Vec::new();
    for number in 0..3 {
        several.push(uploaded(app, &arts, &format!("more {number} 😀.png"), &files::png(320, 200)).await);
    }
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    assert_eq!(stored_files().await.len(), 9);
    let kept = several.pop().expect("the third");
    bulk(app, &arts, "delete", &several).await.assert_redirect();
    let left = media_of(kept).await.expect("the third file's media");
    let mut theirs: Vec<String> = left.generated_conversions.values().cloned().collect();
    theirs.push(left.original_path.clone());
    theirs.sort();
    assert_eq!(stored_files().await, theirs);
    assert_eq!(rows("failed_jobs").await, 0);

    Ok(())
}

/// In a database created `character set utf8mb3`, on MySQL and on MariaDB.
#[laravel::test(app = three_bytes)]
async fn in_a_database_of_three_bytes_a_character_the_library_keeps_an_emoji_and_says_what_it_cant(
    app: Application,
) -> laravel::Result<()> {
    if !runs() {
        return Ok(());
    }

    in_a_database_of_three_bytes(&app).await
}

/// That no item, no record of Spatie's and no file is kept of an upload that was refused.
async fn assert_nothing_kept() {
    assert_eq!(rows("media_items").await, 0, "an item was stored");
    assert_eq!(rows("media").await, 0, "a media row was stored");
    assert_eq!(stored_files().await, Vec::<String>::new(), "a file was stored");
}

async fn with_a_table_of_three_bytes(app: &Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    the_database_keeps_three_bytes().await?;
    // The library's table as an application's own schema, or an earlier database, may have it.
    assert_eq!(character_set_of("media_items").await?, "utf8mb3");
    account_as("Art", "author").await?;
    let arts = enter(app, "Art").await;

    // The upload is refused, with the reason, and nothing of it is kept: no item, no record of
    // Spatie's, no file. The library's table refuses the character when the file is stored
    // already: the record is deleted again and the file removed by the request itself, since
    // the queue's table, which keeps three bytes too, does not take the removal. What stays for
    // a moment is the work that was queued for the picture's sizes, which ends with nothing made.
    let said = refusal(&upload(app, &arts, NAME, &files::png(400, 300)).await);
    assert!(
        said.contains("can't keep a character") && said.contains("utf8mb4"),
        "{said}"
    );
    assert_nothing_kept().await;
    // So is the same file that isn't a picture, which the store is handed in another way.
    let said = refusal(&upload(app, &arts, "party 😀 paper.pdf", &files::pdf()).await);
    assert!(said.contains("can't keep a character"), "{said}");
    assert_nothing_kept().await;
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0));
    assert_nothing_stored().await;

    // A save with the character is refused with the reason, and the file's details stay.
    let id = uploaded(app, &arts, "plain.png", &files::png(20, 20)).await;
    for values in [
        [("title", "plain"), ("alt", "A 😀 face")],
        [("title", "A 😀 title"), ("alt", "")],
    ] {
        let refused = save(app, &arts, id, &values).await;
        assert!(
            refused.status().as_u16() < 500,
            "{}: {}",
            refused.status(),
            refused.text()
        );
        let page = visit_itself(app, &refused, &format!("/admin/media/{id}/edit")).await;
        assert!(page.text().contains("can't keep a character"), "{}", page.text());
        let kept = item(id).await.expect("the item");
        assert_eq!((kept.title.as_str(), kept.alt.as_str()), ("plain", ""));
        assert_eq!(media_of(id).await.expect("the media").name, "plain");
    }
    // The control: without the character the same save goes through.
    save(app, &arts, id, &[("title", "plainer"), ("alt", "A face")])
        .await
        .assert_redirect();
    assert_eq!(item(id).await.expect("the item").alt, "A face");

    // Any other refusal of the database's is an error, as before: here, a title longer than
    // its column, sent past the form that would have said so.
    let long = "t".repeat(300);
    let failed = app
        .put(format!("/admin/direct/{id}"))
        .with_cookies_from(&arts)
        .form(form(&[("title", long.as_str()), ("alt", "Another")]))
        .await;
    assert_eq!(failed.status().as_u16(), 500, "{}", failed.text());
    assert_eq!(item(id).await.expect("the item").alt, "A face");

    Ok(())
}

#[laravel::test(app = three_bytes_in_the_librarys_table_too)]
async fn a_table_that_cant_keep_a_character_refuses_it_with_the_reason_and_nothing_is_kept(
    app: Application,
) -> laravel::Result<()> {
    if !runs() {
        return Ok(());
    }

    with_a_table_of_three_bytes(&app).await
}

/// Where Spatie's own table can't keep a character of a file's name, the file is refused before
/// anything of it is stored: with the reason, and not with the words for a store that failed.
#[laravel::test(app = three_bytes_in_spaties_table)]
async fn a_character_spaties_table_cant_keep_is_refused_with_the_reason_and_nothing_is_kept(
    app: Application,
) -> laravel::Result<()> {
    if !runs() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    the_database_keeps_three_bytes().await?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    // A picture, and a file that Spatie's library is handed in another way.
    for (name, bytes) in [(NAME, files::png(400, 300)), ("party 😀 paper.pdf", files::pdf())] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(
            said.contains("can't keep a character") && said.contains("utf8mb4"),
            "{name}: {said}"
        );
        assert_nothing_stored().await;
        assert_eq!((rows("jobs").await, rows("failed_jobs").await), (0, 0), "{name}");
    }
    // The control: without the character the same table takes the file.
    uploaded(&app, &arts, "plain photo.png", &files::png(400, 300)).await;

    Ok(())
}
