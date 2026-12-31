//! A bucket of the Media Settings screen whose files are private: that it is saved only when it is closed, what its files
//! are shown with and lead to at a real store, and what becomes of them, and of the texts that show them, when they are
//! moved. `tests/standing.rs` holds what the address on this site answers, without a store.

mod common;

use common::log::{keep_the_log, logged};
use common::queries::Queries;
use common::store::*;
use common::*;
use laravel::db;
use laravel::http::{Method, client};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_admin::RegistersAdmin;
use serde_json::Value;

use common::files;

/// The one whose files nobody opens without a key, and everybody may list.
const LISTED: &str = "media-listed";

/// The same form with `value` in the box `name`.
fn with(mut form: Vec<(&'static str, String)>, name: &str, value: &str) -> Vec<(&'static str, String)> {
    let filled = form.iter_mut().find(|(key, _)| *key == name).expect("the box");
    filled.1 = value.to_owned();

    form
}

async fn says_private(id: i64) -> bool {
    db::table("media_storage")
        .filter(db::col("id").eq(id))
        .value::<bool>("private")
        .await
        .expect("the row")
        .expect("yes or no")
}

async fn served_from(id: i64) -> laravel::Result<String> {
    let place = kept().await.into_iter().find(|place| place.id == id);

    Ok(place.expect("the storage").served_from)
}

/// The file of the item `title`, as the library's list shows it.
async fn file_of(app: &Application, session: &TestResponse, title: &str) -> Value {
    let list = page(app, session, "/admin/media").await;

    list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["cells"]["title"] == title)
        .unwrap_or_else(|| panic!("{title} is not listed"))["file"]
        .clone()
}

/// Opens `address` as a browser does that is signed in nowhere: the way it is sent, and the file it finds there.
async fn opened(app: &Application, address: &str) -> (String, Vec<u8>) {
    let answer = app.get(address).await;
    assert_eq!(answer.status().as_u16(), 302, "{address}");
    let to = answer.header("location").expect("a way").to_owned();
    if to.starts_with('/') {
        let path = to.trim_start_matches("/storage/").replace("%20", " ");
        return (to, stored_bytes(&path).await);
    }
    let (status, file) = fetched(&to).await;
    assert_eq!(status, 200, "{address}");

    (to, file)
}

/// No line of the log holds a signature or the secret, whatever its level and whoever wrote it. None of the package's or
/// the admin's names the key: the storage client's own do when the log is kept at its finest, as the README says.
fn assert_nothing_secret_is_logged() {
    let (key, secret) = key_and_secret().expect("the store's key");
    let log = logged();
    assert!(
        log.iter().any(|line| line.contains(" aws_")),
        "the storage client's own lines are among those looked at"
    );
    for line in log {
        let begins: String = line.chars().take(200).collect();
        for hidden in ["X-Amz-Signature", "x-amz-signature", secret.as_str()] {
            assert!(!line.contains(hidden), "{hidden}: {begins}");
        }
        assert!(!line.contains(" otwdesign_") || !line.contains(&key), "{begins}");
    }
}

/// A bucket is saved as private only when its files are: they open at a signed address, and nobody opens or lists them
/// without one. Of a bucket that isn't, and of a closed one that nobody said is private, the form says which it is.
#[laravel::test(app = with_the_store)]
async fn a_bucket_is_saved_as_private_only_when_it_is_closed(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    keep_the_log();
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let in_folder = folder();
    let refused = [
        (private_form(FIRST, &in_folder), "everyone can open the bucket's files"),
        (
            private_form(LISTED, &in_folder),
            "everyone can list the bucket's folder",
        ),
        (
            with(private_form(CLOSED, &in_folder), "private", ""),
            "tick \\\"Files are private\\\"",
        ),
        (
            with(private_form(CLOSED, &in_folder), "secret", "not-the-secret-at-all"),
            "failed at its first step",
        ),
        (
            with(
                private_form(CLOSED, &in_folder),
                "public_url",
                "https://cdn.example.com",
            ),
            "nothing can stand in front of it",
        ),
    ];
    for (form, says) in refused {
        let answer = add(&app, &ada, &form).await;
        let said = told(&app, &answer, "/admin/media-settings/new").await;

        assert!(said.contains(says), "{says}: {said}");
        assert_eq!(rows("media_storage").await, 0, "{says}");
    }
    for bucket in [FIRST, LISTED, CLOSED] {
        assert_eq!(
            in_the_bucket(bucket, &in_folder).await,
            Vec::<String>::new(),
            "{bucket}"
        );
    }

    let id = closed_added(&app, &ada, &in_folder).await;

    assert!(says_private(id).await);
    assert_eq!(
        kept().await[0].served_from,
        format!("{}/{CLOSED}/{in_folder}/", store())
    );
    let list = page(&app, &ada, "/admin/media-settings").await;
    let row = list["rows"].as_array().unwrap().last().unwrap()["cells"].clone();
    assert_eq!(
        row["served"],
        format!("This site, which leads to {}/{CLOSED}/{in_folder}/", store())
    );
    let tested = act(&app, &ada, "test", &[&id.to_string()]).await;
    let said = told(&app, &tested, "/admin/media-settings").await;
    assert!(said.contains("opened with a signed address and deleted"), "{said}");
    assert_eq!(in_the_bucket(CLOSED, &in_folder).await, Vec::<String>::new());
    assert_nothing_secret_is_logged();

    Ok(())
}

/// At the top of the bucket, where a file's address has no folder in it: what everybody can list is looked for there.
#[laravel::test(app = with_the_store)]
async fn a_bucket_without_a_folder_is_looked_at_as_well(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;

    let answer = add(&app, &ada, &private_form(LISTED, "")).await;

    let said = told(&app, &answer, "/admin/media-settings/new").await;
    assert!(said.contains("everyone can list the bucket's folder"), "{said}");
    closed_added(&app, &ada, "").await;

    Ok(())
}

/// A photo in a closed bucket is shown with addresses on this site, each of which leads to the very file. The bucket
/// itself gives nobody a file, and the page's policy names it.
#[laravel::test(app = with_the_store)]
async fn a_photo_in_a_closed_bucket_is_shown_and_opened(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    keep_the_log();
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let in_folder = folder();
    closed_added(&app, &ada, &in_folder).await;
    let photo = files::png(1200, 900);

    let id = uploaded(&app, &ada, "a photo.png", &photo).await;

    let file = file_of(&app, &ada, "a photo").await;
    let address = file["url"].as_str().expect("an address").to_owned();
    assert!(address.starts_with("/media/file-"), "{address}");
    let (to, bytes) = opened(&app, &address).await;
    assert!(to.starts_with(&format!("{}/{CLOSED}/{in_folder}/", store())), "{to}");
    assert_eq!(bytes, photo);
    let sizes = file["sizes"].as_array().expect("sizes");
    assert_eq!(sizes.len(), 3, "{file}");
    for size in sizes {
        let (_, bytes) = opened(&app, size["url"].as_str().expect("an address")).await;
        let (width, height) = files::measures(&bytes);
        assert_eq!(
            (size["width"].as_u64(), size["height"].as_u64()),
            (Some(width.into()), Some(height.into()))
        );
    }
    // The file's record, and the storages, with the keys that sign.
    let ran = Queries::listen();
    app.get(address.as_str()).await.assert_redirect();
    let ran = ran.take();
    assert_eq!(ran.len(), 2, "{ran:?}");
    // Without the signature the bucket gives it to nobody.
    assert_eq!(fetched(to.split('?').next().unwrap()).await.0, 403);
    // The signature is one for GET. A program that asks for the head alone is led to the bucket as well, which refuses it
    // at the very address that opens the file.
    let head = app.request(Method::HEAD, address.as_str()).await;
    assert_eq!(head.status().as_u16(), 302);
    let to = head.header("location").expect("a way").to_owned();
    let refused = client::head(to.as_str()).await.expect("the store's answer");
    assert_eq!(refused.status().as_u16(), 403);
    assert_eq!(fetched(&to).await, (200, photo.clone()));
    let shown = document(&app, &ada, "/admin/media").await;
    let policy = shown.header("content-security-policy").unwrap_or_default();
    assert!(
        policy.contains(&format!("{}/{CLOSED}/{in_folder}/", store())),
        "{policy}"
    );

    bulk(&app, &ada, "delete", &[id]).await.assert_redirect();

    let gone = app.get(address.as_str()).await;
    assert_eq!(gone.status().as_u16(), 404);
    assert_eq!(gone.header("cache-control"), Some("no-store"));
    assert_eq!(in_the_bucket(CLOSED, &in_folder).await, Vec::<String>::new());
    assert_nothing_secret_is_logged();

    Ok(())
}

/// Whether files are private can be changed until the first one went to the bucket, and never after: the form shows the
/// box closed, and what is sent all the same, or is not sent since the box is closed, changes nothing.
#[laravel::test(app = with_the_store)]
async fn a_bucket_that_files_went_to_stays_what_it_is(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let in_folder = folder();
    let open = with(private_form(FIRST, &in_folder), "private", "");
    add(&app, &ada, &with(open, "use_now", "")).await.assert_redirect();
    let id = kept().await[0].id;
    let changes = |private: &str| vec![("path_style", "1".to_owned()), ("private", private.to_owned())];
    let closed = async |app: &Application| {
        let form = page(app, &ada, &format!("/admin/media-settings/{id}/edit")).await;
        let field = form["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|field| field["key"] == "private")
            .expect("the box")
            .clone();
        field["disabled"] == true
    };
    assert!(!closed(&app).await);

    // The bucket is an open one, so it isn't saved as anything else.
    let refused = change(&app, &ada, id, &changes("1")).await;
    let edit = format!("/admin/media-settings/{id}/edit");
    let said = told(&app, &refused, &edit).await;
    assert!(said.contains("everyone can open the bucket's files"), "{said}");
    assert!(!says_private(id).await);
    // Said of it from outside the screen, it takes no new file.
    db::table("media_storage").update(db::values! { private: true }).await?;
    let refused = act(&app, &ada, "use", &[&id.to_string()]).await;
    let said = told(&app, &refused, "/admin/media-settings").await;
    assert!(said.contains("everyone can open the bucket's files"), "{said}");
    assert_eq!(kept().await[0].current, None);
    change(&app, &ada, id, &changes("")).await.assert_redirect();
    assert!(!says_private(id).await);

    act(&app, &ada, "use", &[&id.to_string()]).await.assert_redirect();
    assert_eq!(kept().await[0].current, Some(true));
    assert!(closed(&app).await);
    let saved = change(&app, &ada, id, &changes("1")).await;
    let said = told(&app, &saved, &edit).await;
    assert!(!said.contains("failed"), "{said}");
    assert!(!says_private(id).await);
    // A private one that files went to is saved without a word of its closed box, and stays private.
    let id = closed_added(&app, &ada, &in_folder).await;
    let before = served_from(id).await?;
    let saved = change(&app, &ada, id, &[("path_style", "1".to_owned())]).await;
    let said = told(&app, &saved, &format!("/admin/media-settings/{id}/edit")).await;
    assert!(said.contains("Storage updated."), "{said}");
    assert!(says_private(id).await);
    assert_eq!(served_from(id).await?, before);

    Ok(())
}

/// A letter that shows a photo by the photo's address, written as `front` and that address.
fn letter(front: &str, address: &str) -> String {
    format!("<img src=\"{front}{address}\">, see {front}{address}.")
}

/// A photo goes from this server's disk to a private bucket, to another private one, to a public one, and home. The
/// letters are given its address on this site when it becomes private. From then on nothing in them has to change: that
/// address shows the photo wherever it lies, while the move is on and after the old file is gone. A page that was open
/// all the while holds it too.
#[laravel::test]
async fn a_letter_shows_a_photo_wherever_it_is_moved_to() -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    keep_the_log();
    let letters = common::letters::Letters::default();
    let theirs = letters.clone();
    let app = with_a_queue()
        .with_env("APP_URL", SITE)
        .with_services(move |app| {
            app.admin().texts(theirs.clone());
        })
        .create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        let photo = files::png(400, 300);
        uploaded(&app, &ada, "a photo.png", &photo).await;
        app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
            .await
            .assert_successful();
        let here = file_of(&app, &ada, "a photo").await;
        let (first, second, open) = (folder(), folder(), folder());
        let to_first = format!("media-storage-{}", closed_added(&app, &ada, &first).await);
        // With the site's address in front and without, the photo and its smaller size.
        let address = |file: &Value, size: usize| {
            let of = if size == 0 { file } else { &file["sizes"][size - 1] };
            of["url"].as_str().expect("an address").to_owned()
        };
        let all = |file: &Value| {
            [
                letter("", &address(file, 0)),
                letter(SITE, &address(file, 0)),
                letter("", &address(file, 2)),
            ]
        };
        let written = all(&here);
        letters.are(&written.each_ref().map(String::as_str));
        let run = async |command: String| app.command(&command).await;

        // From a storage that everybody may read to a private one.
        run(format!("media:move --from public --to {to_first}"))
            .await
            .assert_exit_code(0);
        run(format!("media:move --from public --to {to_first} --remove-old"))
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("Nothing was removed");
        run(format!("media:move --from public --to {to_first} --texts --replace"))
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("Changed: 6 addresses in 3 texts.");
        let there = file_of(&app, &ada, "a photo").await;
        let on_this_site = address(&there, 0);
        assert!(on_this_site.starts_with("/media/file-"), "{on_this_site}");
        let given = [
            letter("", &on_this_site),
            letter("", &on_this_site),
            letter("", &address(&there, 2)),
        ];
        assert_eq!(letters.now(), given);
        run(format!("media:move --from public --to {to_first} --remove-old"))
            .await
            .assert_exit_code(0);
        assert_eq!(stored_files().await, Vec::<String>::new());

        // And on: to another private one, to a public one, and home. The letters hold the address both ways from here.
        let given = all(&there);
        letters.are(&given.each_ref().map(String::as_str));
        let mut from = to_first;
        let ways = [Some((CLOSED, &second)), Some((SECOND, &open)), None];
        for (way, goes_to) in ways.into_iter().enumerate() {
            let to = match goes_to {
                Some((CLOSED, folder)) => format!("media-storage-{}", closed_added(&app, &ada, folder).await),
                Some((bucket, folder)) => {
                    format!("media-storage-{}", bucket_added(&app, &ada, bucket, folder).await)
                }
                None => {
                    choose_the_disk(&app, &ada).await.assert_redirect();
                    "public".to_owned()
                }
            };
            let begins = goes_to.map_or("/storage/".to_owned(), |(bucket, folder)| {
                format!("{}/{bucket}/{folder}/", store())
            });
            for (arguments, code, says) in [
                ("", 0, "1 file moved"),
                (" --texts", 0, "0 addresses in 0 texts"),
                (" --texts --replace", 0, "Changed: 0 addresses in 0 texts."),
                (" --remove-old", 0, "removed at"),
            ] {
                let ran = run(format!("media:move --from {from} --to {to}{arguments}")).await;
                ran.assert_exit_code(code).assert_error_output_contains(says);
                // Only the move that takes the photo out of the private ones says that it can be opened from then on.
                let opens = format!(
                    "`{from}` is private, and `{to}` isn't: whoever has a file's address at `{to}` can open it there."
                );
                assert_eq!(
                    ran.error_output().contains(&opens),
                    way == 1 && arguments.is_empty(),
                    "way {way}, {arguments}: {}",
                    ran.error_output()
                );
                for (nth, size) in [0, 1, 2].into_iter().enumerate() {
                    let (led_to, bytes) = opened(&app, &address(&there, size)).await;
                    assert!(led_to.starts_with(&begins), "way {way}, {arguments}: {led_to}");
                    assert!(nth > 0 || bytes == photo, "way {way}, {arguments}");
                }
            }
            assert_eq!(letters.now(), given, "way {way}");
            from = to;
        }
        // Home again it is shown with its own address, as before.
        assert_eq!(file_of(&app, &ada, "a photo").await["url"], here["url"]);
        for (bucket, folder) in [(CLOSED, &first), (CLOSED, &second), (SECOND, &open)] {
            assert_eq!(in_the_bucket(bucket, folder).await, Vec::<String>::new(), "{bucket}");
        }
        assert_nothing_secret_is_logged();

        Ok(())
    })
    .await
}

/// Which storages are private is said where they are listed, and what a browser keeps where old files may be removed.
#[laravel::test(app = with_the_store_and_a_queue)]
async fn the_command_says_which_storages_are_private(app: Application) -> laravel::Result<()> {
    if !stored() {
        return Ok(());
    }
    let _disk = laravel::storage::fake("public")?;
    account_as("Ada", "administrator").await?;
    let ada = enter(&app, "Ada").await;
    let in_folder = folder();
    let id = closed_added(&app, &ada, &in_folder).await;
    uploaded(&app, &ada, "paper.pdf", &files::pdf()).await;

    app.command("media:move")
        .await
        .assert_exit_code(0)
        .assert_output_contains(&format!("folder {in_folder}, private"));
    choose_the_disk(&app, &ada).await.assert_redirect();
    app.command(&format!("media:move --from media-storage-{id} --to public"))
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("keeps the way to the old file for half an hour");
    app.command(&format!(
        "media:move --from media-storage-{id} --to public --remove-old"
    ))
    .await
    .assert_exit_code(0);
    assert_eq!(in_the_bucket(CLOSED, &in_folder).await, Vec::<String>::new());

    Ok(())
}
