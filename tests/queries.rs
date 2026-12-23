//! How many queries each screen and each change runs, and that the number doesn't grow with
//! the number of files.

mod common;

use std::sync::{Arc, Mutex, PoisonError};

use common::files;
use common::*;
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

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

    /// The statements that read or write rows. Opening and closing a transaction is not
    /// counted: each database does it in its own words, and a test's own transaction turns the
    /// application's into savepoints.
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

/// What each page may run. The admin's own two come first on every page: the signed-in user,
/// and everything they hold. Raising a number here is a decision, not a fix.
const PAGES: [(&str, usize); 10] = [
    // The counts behind the filters and the total: one. The page of items: one. Their media,
    // from Spatie's table: one.
    ("/admin/media", 5),
    ("/admin/media?paged=2", 5),
    ("/admin/media?filter[kind]=image&orderby=title&order=asc", 5),
    // A search has to be counted: one more.
    ("/admin/media?s=file", 6),
    // The table names who uploaded each file: one more, however many uploaders.
    ("/admin/media?mode=list", 6),
    ("/admin/media?mode=list&s=file", 7),
    // The chooser reads what the grid reads.
    ("/admin/media/pick", 5),
    ("/admin/media/pick?s=file&paged=2", 6),
    // The upload screen reads nothing of its own.
    ("/admin/media/new", 2),
    // A file's own screen: the item, its media, its uploader's name.
    ("/admin/media/{item}/edit", 5),
];

async fn assert_within_budget(app: &Application, session: &TestResponse, queries: &Queries, item: i64) {
    for (path, budget) in PAGES {
        let path = path.replace("{item}", &item.to_string());
        queries.take();
        visit(app, session, &path).await.assert_ok();
        let ran = queries.take();
        assert_eq!(ran.len(), budget, "{path} ran:\n  {}", ran.join("\n  "));
    }
}

#[laravel::test(app = create)]
async fn a_page_runs_a_fixed_number_of_queries_however_many_files_there_are(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let eves = enter(&app, "Eve").await;
    let arts = enter(&app, "Art").await;
    let _queue = laravel::queue::fake();
    let first = uploaded(&app, &eves, "file-0.png", &files::png(200, 200)).await;
    for number in 1..45 {
        let session = if number % 2 == 0 { &eves } else { &arts };
        uploaded(&app, session, &format!("file-{number}.png"), &files::png(8, 8)).await;
    }
    let queries = Queries::listen();
    assert_within_budget(&app, &eves, &queries, first).await;

    // Sixty more files of three more kinds, from five more people: the same numbers.
    for number in 0..5 {
        account_as(&format!("Extra{number}"), "author").await?;
    }
    for number in 0..60 {
        let session = enter(&app, &format!("Extra{}", number % 5)).await;
        let (name, bytes) = match number % 3 {
            0 => (format!("file-more-{number}.pdf"), files::pdf()),
            1 => (format!("file-more-{number}.wav"), files::wav()),
            _ => (format!("file-more-{number}.jpg"), files::jpeg(400, 300)),
        };
        uploaded(&app, &session, &name, &bytes).await;
    }
    queries.take();
    assert_within_budget(&app, &eves, &queries, first).await;

    Ok(())
}

#[laravel::test(app = create)]
async fn a_change_runs_a_fixed_number_of_queries(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let eves = enter(&app, "Eve").await;
    let _queue = laravel::queue::fake();
    for number in 0..12 {
        uploaded(&app, &eves, &format!("before-{number}.png"), &files::png(8, 8)).await;
    }
    let queries = Queries::listen();

    // An upload. The admin's two. The person again, inside the transaction that writes: their
    // row and their grants. The item. Then Spatie's own four: the owner's other media (there
    // are none), its row, the row again with where the file went, and the media as it stands.
    // A picture with sizes adds what its queue writes; this one has none.
    //
    // MySQL can't hand back a row it wrote, so there each of the two rows that are written is
    // read after it: two more.
    let upload_runs = UPLOAD + if driver() == "mysql" { 2 } else { 0 };
    queries.take();
    let plain = uploaded(&app, &eves, "plain.png", &files::png(8, 8)).await;
    let ran = queries.take();
    assert_eq!(ran.len(), upload_runs, "an upload ran:\n  {}", ran.join("\n  "));
    // However many files there already are: the next one costs the same.
    for number in 0..20 {
        uploaded(&app, &eves, &format!("more-{number}.png"), &files::png(8, 8)).await;
    }
    queries.take();
    uploaded(&app, &eves, "later.png", &files::png(8, 8)).await;
    assert_eq!(queries.take().len(), upload_runs);

    // A refused upload writes nothing and reads nothing but who is asking.
    queries.take();
    assert_eq!(
        upload(&app, &eves, "page.html", &files::html()).await.status().as_u16(),
        422
    );
    let ran = queries.take();
    assert_eq!(ran.len(), 2, "a refused upload ran:\n  {}", ran.join("\n  "));
    assert!(
        ran.iter()
            .all(|sql| sql.trim_start().to_lowercase().starts_with("select"))
    );

    // A save that changes the caption, and one that changes the title, which Spatie's own
    // save then follows.
    queries.take();
    save(&app, &eves, plain, &[("title", "plain"), ("caption", "A caption")])
        .await
        .assert_redirect();
    let ran = queries.take();
    assert_eq!(ran.len(), SAVE, "a save ran:\n  {}", ran.join("\n  "));
    queries.take();
    save(&app, &eves, plain, &[("title", "Plainer"), ("caption", "A caption")])
        .await
        .assert_redirect();
    let ran = queries.take();
    assert_eq!(
        ran.len(),
        SAVE + RENAME,
        "a save with a new title ran:\n  {}",
        ran.join("\n  ")
    );

    // Deleting one file, and what each further file adds.
    let one = uploaded(&app, &eves, "one.png", &files::png(8, 8)).await;
    queries.take();
    bulk(&app, &eves, "delete", &[one]).await.assert_redirect();
    let ran = queries.take();
    assert_eq!(ran.len(), DELETE, "deleting one file ran:\n  {}", ran.join("\n  "));
    let mut three = Vec::new();
    for number in 0..3 {
        three.push(uploaded(&app, &eves, &format!("three-{number}.png"), &files::png(8, 8)).await);
    }
    queries.take();
    bulk(&app, &eves, "delete", &three).await.assert_redirect();
    let ran = queries.take();
    assert_eq!(
        ran.len(),
        DELETE + 2 * EACH_DELETED,
        "deleting three files ran:\n  {}",
        ran.join("\n  ")
    );

    Ok(())
}

/// What an upload of a file with no sizes runs.
const UPLOAD: usize = 9;
/// What a save runs. The admin's two. The file as the form shows it, which the admin reads
/// before it lets a save through: the item, its media, its uploader's name. Then the save
/// itself: the item, held; the person again, their row and their grants; the write.
const SAVE: usize = 9;
/// What a new title adds to a save: the media, and Spatie's own save of it, which holds the
/// row, writes it and reads it back.
const RENAME: usize = 4;
/// What deleting one file runs. The admin's two. The filters' counts, which the admin asks
/// for to know where to send the person afterwards. The item, held. Spatie's rows for it,
/// held too, so that a size written meanwhile is not left in the store: one query however
/// many files are deleted. The person again. Then Spatie's: the item's media, the media by
/// its key, its row gone. And the item's row gone.
const DELETE: usize = 11;
/// What each further file adds to a deletion: Spatie's three.
const EACH_DELETED: usize = 3;
