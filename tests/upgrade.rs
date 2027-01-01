//! The library's program on the tables of the version before, until `migrate` has run: the table of the storages lacks the
//! column `private` then. Nothing is wrong with its rows, and they hold the keys of the buckets, so every text says what the
//! matter is and nobody is sent to change them. Once `migrate` has run everything goes on, in the same process.

mod common;

use common::files;
use common::log::{keep_the_log, logged_here};
use common::queries::Queries;
use common::store::*;
use common::*;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

/// What every text about it says, whoever it is for.
const CAUSE: &str = "the table of storages is from an older version of the library";
/// What one about a row that can't be read says.
const A_ROW: &str = "the table of storages holds a row that can't be read";
/// What people are told who don't see the Media Settings screen.
const NOT_NOW: &str =
    "The library's storage can't be used at the moment. An administrator has to look at Media Settings.";

/// The application on a database of its own, since what alters a table ends a test's transaction on MySQL and MariaDB.
async fn on_its_own_tables(name: &str) -> laravel::Result<Application> {
    if driver() == "sqlite" {
        return Ok(bare().create());
    }

    set_up_on_a_database_of_its_own(name, |host| host.with_env("MEDIA_STORAGE_TRUSTED", store())).await
}

/// `migrate`, as a deployment runs it: another process, with connections of its own, while the site goes on.
async fn migrate_runs_beside(app: &Application, name: &str) {
    if driver() == "sqlite" {
        app.command("migrate --force").await.assert_exit_code(0);
        return;
    }
    let (_, url) = database();
    let (server, _) = url.rsplit_once('/').expect("the address names a database");
    let beside = host_on(
        &format!("{server}/{name}"),
        otwdesign_media::service_provider::<Account>(),
    )
    .create();
    beside
        .scope(async || {
            beside.command("migrate --force").await.assert_exit_code(0);
        })
        .await;
}

/// The table of the storages as the version before made it, with its rows, and with the migration still to run.
async fn the_table_is_the_one_from_before() -> laravel::Result<()> {
    db::default_connection()?
        .schema()
        .alter("media_storage", |table| {
            table.drop_column("private");
        })
        .await?;
    let waits = db::table("migrations")
        .filter(db::col("migration").like("%add_private_to_media_storage%"))
        .delete()
        .await?;
    assert_eq!(waits, 1, "the migration is known by another name");

    Ok(())
}

/// A storage with keys, and a picture of the library. Where the library keeps files in buckets, the storage is one of the
/// test store's, takes new files and holds the picture.
async fn a_storage_and_a_picture(app: &Application, ada: &TestResponse, folder: &str) -> laravel::Result<(i64, i64)> {
    let storage = if driver() == "sqlite" {
        planted("files", folder, "https://storage.example.com/files/", None).await?
    } else {
        bucket_added(app, ada, FIRST, folder).await
    };

    Ok((storage, uploaded(app, ada, "before.png", &files::png(200, 160)).await))
}

/// The encrypted keys in the table, as they stand there.
async fn keys_in_the_table() -> laravel::Result<Vec<String>> {
    db::table("media_storage").order_by("id").pluck("keys").await
}

/// Every stored file, wherever new files go.
async fn everywhere(folder: &str) -> usize {
    let in_the_bucket = if driver() == "sqlite" {
        0
    } else {
        in_the_bucket(FIRST, folder).await.len()
    };

    in_the_bucket + stored_files().await.len()
}

/// What the Media Settings screen shows of the storage whose row is no storage to it.
async fn locked_row(app: &Application, ada: &TestResponse, storage: i64) -> Value {
    let list = page(app, ada, "/admin/media-settings").await;

    list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"] == format!("unreadable-{storage}"))
        .unwrap_or_else(|| panic!("the storage is not listed: {list}"))
        .clone()
}

/// What the Media Settings screen says of new files beside what the environment names.
async fn new_files_of_the_environment(app: &Application, ada: &TestResponse) -> String {
    let list = page(app, ada, "/admin/media-settings").await;
    let rows = list["rows"].as_array().expect("rows");
    let row = rows.iter().find(|row| row["id"] == "environment").expect("its row");

    row["cells"]["new"].as_str().expect("a text").to_owned()
}

/// What the library's list shows as the name of the item `id`, and its own screen as the file's address.
async fn said_of_the_file(app: &Application, session: &TestResponse, id: i64) -> (String, String) {
    let list = page(app, session, "/admin/media?mode=list").await;
    let key = id.to_string();
    let rows = list["rows"].as_array().expect("rows");
    let row = rows
        .iter()
        .find(|row| row["id"] == key.as_str())
        .unwrap_or_else(|| panic!("it is not listed: {list}"));
    let screen = page(app, session, &format!("/admin/media/{id}/edit")).await;
    let text = |value: &Value| value.as_str().expect("a text").to_owned();

    (text(&row["cells"]["name"]), text(&screen["values"]["file_url"]))
}

/// What both say of `name` where its storage is there and can't be used, and where it is gone.
fn without_its_file(name: &str, why: &str) -> (String, String) {
    let why = format!("{why}, and the file can't be reached");

    (format!("{name} ({why})"), format!("None: {why}."))
}

const NOT_AT_THE_MOMENT: &str = "its storage can't be used at the moment";
const IS_GONE: &str = "its storage is no longer among the library's storages";

/// `media:move` in each of its ways ends with `why` and says nothing else.
async fn nothing_is_moved_because(app: &Application, storage: i64, why: &str) {
    let named = format!("media-storage-{storage}");
    for command in [
        "media:move".to_owned(),
        format!("media:move --from public --to {named}"),
        format!("media:move --from {named} --to public"),
        format!("media:move --from public --to {named} --texts --replace"),
        format!("media:move --from {named} --to public --remove-old --ignore-texts"),
    ] {
        let ran = app.command(&command).await;
        ran.assert_exit_code(1);
        assert_eq!(ran.error_output().trim(), why, "{command}: {}", ran.output());
        assert_eq!(ran.output().trim(), "", "{command}");
    }
}

/// The address the library shows the picture `title` with, if any.
async fn shown_at(app: &Application, session: &TestResponse, title: &str) -> Option<String> {
    let list = page(app, session, "/admin/media").await;
    let rows = list["rows"].as_array().expect("rows").clone();
    let row = rows
        .iter()
        .find(|row| row["cells"]["title"] == title)
        .expect("the picture is listed");

    row["file"]["url"].as_str().map(str::to_owned)
}

/// The lines about the table that were logged since the last look.
fn about_the_table(seen: &mut usize) -> Vec<String> {
    let all = logged_here();
    let new = all[*seen..]
        .iter()
        .filter(|line| line.contains("the table of storages"))
        .cloned()
        .collect();
    *seen = all.len();

    new
}

#[laravel::test]
async fn a_table_from_before_is_said_as_what_it_is_until_migrate_has_run() -> laravel::Result<()> {
    if driver() != "sqlite" && !stored() {
        return Ok(());
    }
    keep_the_log();
    let app = on_its_own_tables("media_before_migrate").await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        account_as("Eve", "editor").await?;
        let (ada, eve) = (enter(&app, "Ada").await, enter(&app, "Eve").await);
        let in_folder = folder();
        let (storage, picture) = a_storage_and_a_picture(&app, &ada, &in_folder).await?;
        let (address, files_before) = (shown_at(&app, &eve, "before").await, everywhere(&in_folder).await);
        let keys = keys_in_the_table().await?;
        assert!(address.is_some() && keys.len() == 1 && !keys[0].is_empty());
        the_table_is_the_one_from_before().await?;
        let mut seen = logged_here().len();

        // The log.
        let row = locked_row(&app, &ada, storage).await;
        let logged = about_the_table(&mut seen);
        assert!(!logged.is_empty());
        let readme = include_str!("../README.md").replace("\n  ", " ");
        assert!(readme.contains(&format!("the log says \"{CAUSE}\"")));
        for line in &logged {
            assert!(
                line.starts_with("ERROR ")
                    && line.contains(&format!("rows=[{storage}] "))
                    && line.contains("columns=[\"private\"] ")
                    && line.contains(
                        "Media: the table of storages is from an older version of the library, and lacks a column that \
                         this version reads. Run `migrate`. Change nothing in the table and remove no row: the keys of \
                         the storages lie in them. Until then files in the storages can't be reached, and no file is \
                         stored anywhere."
                    ),
                "{line}"
            );
        }

        // The screen, and every change that can be asked for on it or on a page that was open before.
        assert_eq!(new_files_of_the_environment(&app, &ada).await, "—");
        assert_eq!(
            row["cells"]["place"],
            "A storage that can't be read until the command migrate has run: the table of storages is from an older \
             version of the library. Whoever runs the site has to run it, and change nothing in the table by hand: the \
             keys of the storages lie in it. Until then no file is stored anywhere."
        );
        let id = storage.to_string();
        let nothing = "Nothing was changed: the table of storages is from an older version of the library. Whoever runs \
                       the site has to run the command migrate first, and change nothing in the table by hand: the keys \
                       of the storages lie in it.";
        for what in ["use the environment", "remove it", "use it", "test it", "use the disk", "add one"] {
            // On SQLite no bucket is used or added at all, which is said first.
            if driver() == "sqlite" && ["use it", "add one"].contains(&what) {
                continue;
            }
            let (answer, path) = match what {
                "use the environment" => (act(&app, &ada, "use", &["environment"]).await, ""),
                "remove it" => (act(&app, &ada, "remove", &[&id]).await, ""),
                "use it" => (act(&app, &ada, "use", &[&id]).await, ""),
                "test it" => (act(&app, &ada, "test", &[&id]).await, ""),
                "use the disk" => (choose_the_disk(&app, &ada).await, "/disk/edit"),
                _ => {
                    let (key, secret) = key_and_secret().expect("the store's key");
                    let form = bucket_form(FIRST, &format!("{in_folder}-new"), &key, &secret);
                    (add(&app, &ada, &form).await, "/new")
                }
            };
            let said = told(&app, &answer, &format!("/admin/media-settings{path}")).await;
            assert!(said.contains(nothing), "{what}: {said}");
        }

        // An upload and a deletion. Why is told to who sees the screen, and nobody else learns more than before.
        let why = "The table of storages is from an older version of the library. Whoever runs the site has to run the \
                   command migrate, and change nothing in the table by hand: the keys of the storages lie in it.";
        for (who, says) in [(&ada, why), (&eve, NOT_NOW)] {
            let refused = upload(&app, who, "meanwhile.png", &files::png(20, 16)).await;
            assert_eq!(refusal(&refused), format!("The file was not stored. {says}"));
            if driver() != "sqlite" {
                let refused = bulk(&app, who, "delete", &[picture]).await;
                assert_eq!(
                    notice(&app, &refused, "/admin/media").await["message"],
                    format!("Nothing was deleted. {says}")
                );
            }
        }
        assert_eq!((rows("media_items").await, everywhere(&in_folder).await), (1, files_before));
        if driver() != "sqlite" {
            assert_eq!(shown_at(&app, &eve, "before").await, None);
            for who in [&ada, &eve] {
                assert_eq!(
                    said_of_the_file(&app, who, picture).await,
                    without_its_file("before.png", NOT_AT_THE_MOMENT)
                );
            }
        }

        // The command that moves files says that, whatever is asked of it, and not where new files would go without the row.
        nothing_is_moved_because(&app, storage, why).await;
        // So is whoever has Spatie's library make a size anew.
        if driver() != "sqlite" {
            let record = media_of(picture).await.expect("the record").id;
            let ran = app
                .command(&format!("media-library:regenerate --ids {record} --force"))
                .await;
            ran.assert_exit_code(1);
            let said = format!("{}{}", ran.output(), ran.error_output());
            assert!(said.contains(why), "{said}");
        }
        for line in about_the_table(&mut seen) {
            assert!(line.contains(CAUSE) && !line.contains("put right") && !line.contains(A_ROW), "{line}");
        }

        // `migrate`, and nothing else: the same process goes on with the same keys.
        migrate_runs_beside(&app, "media_before_migrate").await;
        assert_eq!(keys_in_the_table().await?, keys);
        let list = page(&app, &ada, "/admin/media-settings").await.to_string();
        assert!(!list.contains("unreadable") && !list.contains(CAUSE), "{list}");
        assert_eq!(shown_at(&app, &eve, "before").await, address);
        assert_eq!(said_of_the_file(&app, &eve, picture).await.0, "before.png");
        // A bucket that was chosen takes them again, or what the environment names.
        let new_files = if driver() == "sqlite" { "Stored here" } else { "—" };
        assert_eq!(new_files_of_the_environment(&app, &ada).await, new_files);
        uploaded(&app, &eve, "after.png", &files::png(20, 16)).await;
        assert!(everywhere(&in_folder).await > files_before);
        bulk(&app, &ada, "delete", &[picture]).await.assert_redirect();
        assert_eq!(rows("media_items").await, 1);
        assert_eq!(about_the_table(&mut seen), Vec::<String>::new());

        Ok(())
    })
    .await
}

/// A row that can't be read though the table has every column is said as that, and that its keys go with it where somebody
/// removes it.
#[laravel::test(app = create)]
async fn a_row_that_cant_be_read_is_told_apart_from_a_table_from_before(app: Application) -> laravel::Result<()> {
    keep_the_log();
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let storage = planted("files", &folder(), "https://storage.example.com/files/", None).await?;
    db::table("media_storage")
        .filter(db::col("id").eq(storage))
        .update(db::values! { updated_at: None::<laravel::time::Timestamp> })
        .await?;
    let mut seen = logged_here().len();

    let row = locked_row(&app, &ada, storage).await;
    let refused = upload(&app, &ada, "meanwhile.png", &files::png(20, 16)).await;
    let answer = act(&app, &ada, "use", &["environment"]).await;
    let said = told(&app, &answer, "/admin/media-settings").await;

    assert_eq!(
        row["cells"]["place"],
        "A row of the table of storages that can't be read. Whoever runs the site has to put it right in the database: \
         until then no file is stored anywhere."
    );
    assert_eq!(new_files_of_the_environment(&app, &ada).await, "—");
    nothing_is_moved_because(
        &app,
        storage,
        "The table of storages holds a row that can't be read. Whoever runs the site has to put it right in the database.",
    )
    .await;
    assert_eq!(
        refusal(&refused),
        "The file was not stored. The table of storages holds a row that can't be read. Whoever runs the site has to put \
         it right in the database."
    );
    assert!(
        said.contains(&format!(
            "Nothing was changed: {A_ROW}. Whoever runs the site has to put it right in the database first."
        )),
        "{said}"
    );
    let logged = about_the_table(&mut seen);
    assert!(!logged.is_empty());
    for line in logged {
        assert!(
            line.contains(&format!("rows=[{storage}] "))
                && line.contains(
                    "Media: the table of storages holds rows that can't be read. Files in them can't be reached, and no \
                     file is stored anywhere until the rows are put right or removed. Whoever removes a row removes the \
                     keys of that storage with it, and the files that lie there can't be reached any more."
                ),
            "{line}"
        );
    }

    Ok(())
}

/// A file is shown without its address while its storage can't be used, and where its storage is gone. The library says
/// which of the two it is, to everybody alike, and asks the database nothing more for it.
#[laravel::test(app = create)]
async fn a_file_whose_storage_cant_be_read_is_not_said_to_be_in_one_that_is_gone(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    account_as("Eve", "editor").await?;
    let (ada, eve) = (enter(&app, "Ada").await, enter(&app, "Eve").await);
    let picture = uploaded(&app, &ada, "there.png", &files::png(20, 16)).await;
    let storage = planted("files", &folder(), "https://storage.example.com/files/", None).await?;
    let place = db::table("media_storage").filter(db::col("id").eq(storage));
    kept_on(picture, &format!("media-storage-{storage}")).await?;
    let asked = Queries::listen();
    let asks = async |path: &str| {
        asked.take();
        page(&app, &eve, path).await;

        asked.take()
    };
    let pages = [
        "/admin/media?mode=list".to_owned(),
        format!("/admin/media/{picture}/edit"),
    ];
    assert_eq!(said_of_the_file(&app, &eve, picture).await.0, "there.png");
    let shown = (asks(&pages[0]).await, asks(&pages[1]).await);

    place
        .clone()
        .update(db::values! { updated_at: None::<laravel::time::Timestamp> })
        .await?;
    for who in [&ada, &eve] {
        assert_eq!(
            said_of_the_file(&app, who, picture).await,
            without_its_file("there.png", NOT_AT_THE_MOMENT)
        );
    }
    assert_eq!((asks(&pages[0]).await, asks(&pages[1]).await), shown);

    place.delete().await?;
    for who in [&ada, &eve] {
        assert_eq!(
            said_of_the_file(&app, who, picture).await,
            without_its_file("there.png", IS_GONE)
        );
    }
    assert_eq!((asks(&pages[0]).await, asks(&pages[1]).await), shown);

    Ok(())
}

/// Both at once: a table from before, and in it a row with a value that can't be read, in a column that is read before the
/// one that isn't there. Only `migrate` shows what the rows hold, so that comes first. SQLite alone takes such a value.
#[laravel::test(app = create)]
async fn in_a_table_from_before_migrate_comes_first_whatever_else_a_row_holds(app: Application) -> laravel::Result<()> {
    if driver() != "sqlite" {
        eprintln!("No such value in such a column: this test runs on SQLite.");
        return Ok(());
    }
    keep_the_log();
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let storage = planted("files", &folder(), "https://storage.example.com/files/", None).await?;
    the_table_is_the_one_from_before().await?;
    db::table("media_storage")
        .filter(db::col("id").eq(storage))
        .update(db::values! { path_style: "perhaps" })
        .await?;
    let mut seen = logged_here().len();

    locked_row(&app, &ada, storage).await;
    let before = about_the_table(&mut seen);
    app.command("migrate --force").await.assert_exit_code(0);
    seen = logged_here().len();
    locked_row(&app, &ada, storage).await;
    let after = about_the_table(&mut seen);

    assert!(
        !before.is_empty() && before.iter().all(|line| line.contains(CAUSE)),
        "{before:?}"
    );
    assert!(
        !after.is_empty()
            && after
                .iter()
                .all(|line| line.contains("holds rows that can't be read") && !line.contains(CAUSE)),
        "{after:?}"
    );

    Ok(())
}
