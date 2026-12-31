//! How many queries each screen and each change runs, and that the number doesn't grow with
//! the number of files.

mod common;

use std::sync::{Arc, Mutex, PoisonError};

use common::files;
use common::two_storages::*;
use common::*;
use laravel::db;
use laravel::event::Event as Sent;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_admin::Library;
use spatie_medialibrary::MediaEvent;

/// What a statement of a test's own has in it, by which it is not counted.
const THE_TESTS_OWN: &str = "/* the test's own */";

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
                !sql.contains(THE_TESTS_OWN)
                    && ["select", "insert", "update", "delete"]
                        .iter()
                        .any(|verb| sql.starts_with(verb))
            })
            .collect()
    }
}

/// What each page may run: when the page asks for itself (its search, its paging, its links, the
/// redirect after a save), and when it is come to from elsewhere, inside the open page or as a
/// document. The admin's own two come first on every page: the signed-in user, and everything
/// they hold. A coming to one of the library's pages also asks the library where its pictures
/// come from, which is the reading of the saved places: one more. Raising a number here is a
/// decision, not a fix.
const PAGES: [(&str, usize, usize); 11] = [
    // The counts behind the filters and the total: one. The page of items: one. Their media,
    // from Spatie's table: one.
    ("/admin/media", 5, 6),
    ("/admin/media?paged=2", 5, 6),
    ("/admin/media?filter[kind]=image&orderby=title&order=asc", 5, 6),
    // A search has to be counted: one more.
    ("/admin/media?s=file", 6, 7),
    // The table names who uploaded each file: one more, however many uploaders.
    ("/admin/media?mode=list", 6, 7),
    ("/admin/media?mode=list&s=file", 7, 8),
    // The chooser reads what the grid reads. Its rows are no page: nobody is asked for them.
    (CHOOSER, 5, 5),
    ("/admin/media/pick?s=file&paged=2", 6, 6),
    // One file, as the chooser asks for it while its sizes are being made: the item and its media.
    ("/admin/media/pick?id={item}", 4, 4),
    // The upload screen reads nothing of its own.
    ("/admin/media/new", 2, 3),
    // A file's own screen: the item, its media, its uploader's name.
    ("/admin/media/{item}/edit", 5, 6),
];

/// Where the chooser reads the library's rows.
const CHOOSER: &str = "/admin/media/pick";

/// What moving a file runs, its sizes included: the saved places, to know that new files still go there. The record, and
/// the claim on it. Then, once the files are copied and compared, in one transaction: the item, the record as it stands,
/// the record with its new place, and the item with it.
const MOVED: usize = 7;

/// What removing the old files of a file runs: the saved places, the claim as before, and the record without them.
const REMOVED: usize = 5;

const MOVE: &str = "media:move --from public --to archive";
const REMOVE: &str = "media:move --from public --to archive --remove-old";

/// What a coming to one of the library's pages runs inside the open page once an administrator
/// saved a bucket: the admin's own two and the reading of the places, and nothing of the page. It
/// is answered with a load of the page as a document, which then runs what a document runs.
const SENT_TO_LOAD: usize = 3;

/// Asks for each page in each way, and holds it to its number. `saved` says whether an
/// administrator saved a bucket.
async fn assert_within_budget(app: &Application, session: &TestResponse, queries: &Queries, item: i64, saved: bool) {
    for (path, itself, come_to) in PAGES {
        let path = path.replace("{item}", &item.to_string());
        let held = |how: &str, answer: &TestResponse, status: u16, budget: usize| {
            let ran = queries.take();
            assert_eq!(answer.status().as_u16(), status, "{path}, {how}: {}", answer.text());
            assert_eq!(ran.len(), budget, "{path}, {how}, ran:\n  {}", ran.join("\n  "));
        };
        queries.take();
        held(
            "asking for itself",
            &visit_itself(app, session, &path).await,
            200,
            itself,
        );
        let (status, budget) = if saved && !path.starts_with(CHOOSER) {
            (409, SENT_TO_LOAD)
        } else {
            (200, come_to)
        };
        held(
            "come to from elsewhere",
            &visit(app, session, &path).await,
            status,
            budget,
        );
        held("as a document", &document(app, session, &path).await, 200, come_to);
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
    assert_within_budget(&app, &eves, &queries, first, false).await;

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
    assert_within_budget(&app, &eves, &queries, first, false).await;

    // With a bucket saved, and every file still where the environment says: a coming inside the
    // open page runs three and no page, and the others what they ran.
    planted("files", "site", "https://cdn.example.com/site/", None).await?;
    assert_within_budget(&app, &eves, &queries, first, true).await;

    Ok(())
}

/// What moving a file to another storage runs, however many files there are: a claim, and the record turned over. A
/// page and a save run afterwards what they ran before, and a deletion one more: the job that removes the old files.
#[laravel::test(app = two_storages)]
async fn a_file_is_moved_in_a_fixed_number_of_queries_and_costs_a_page_none(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    new_files_go_to_public(true).await?;
    people().await?;
    let eves = enter(&app, "Eve").await;
    let queries = Queries::listen();
    let uploads = async |many: usize| {
        new_files_go_to_public(true).await?;
        let mut items = Vec::new();
        for number in 0..many {
            items.push(uploaded(&app, &eves, &format!("file-{number}.png"), &files::png(8, 8)).await);
        }
        new_files_go_to_public(false).await?;

        Ok::<_, laravel::Error>(items)
    };
    let changes = async |save_this: i64, delete_this: i64| {
        queries.take();
        save(&app, &eves, save_this, &[("title", "Plainer"), ("caption", "")])
            .await
            .assert_redirect();
        let saved = queries.take();
        bulk(&app, &eves, "delete", &[delete_this]).await.assert_redirect();

        [saved, queries.take()]
    };
    let moves = async || {
        queries.take();
        app.command(MOVE).await.assert_exit_code(0);

        queries.take()
    };

    let items = uploads(45).await?;
    assert_within_budget(&app, &eves, &queries, items[0], false).await;
    let before = changes(items[1], items[2]).await;
    let one_page = moves().await;
    assert_within_budget(&app, &eves, &queries, items[0], false).await;
    let after = changes(items[3], items[4]).await;
    assert_eq!(
        before[0].len(),
        after[0].len(),
        "a save ran:\n  {}",
        after[0].join("\n  ")
    );
    assert_eq!(
        before[1].len() + 1,
        after[1].len(),
        "a deletion ran:\n  {}",
        after[1].join("\n  ")
    );

    // As many files again and ten more, and not one of those that were moved.
    uploads(44 + 10).await?;
    let ten_more = moves().await;
    let more = ten_more.len() - one_page.len();
    assert_eq!(
        more,
        MOVED * 10,
        "ten more ran {more} more. All of them:\n  {}",
        ten_more.join("\n  ")
    );

    // The same for the old files, of all and then of two.
    queries.take();
    app.command(REMOVE).await.assert_exit_code(0);
    let of_all = queries.take();
    uploads(2).await?;
    moves().await;
    queries.take();
    app.command(REMOVE).await.assert_exit_code(0);
    let of_two = queries.take();
    let files = usize::try_from(db::table("media").count().await?)? - 2 - 2;
    let more = of_all.len() - of_two.len();
    assert_eq!(
        more,
        REMOVED * files,
        "{files} more ran {more} more. Those of two:\n  {}",
        of_two.join("\n  ")
    );

    Ok(())
}

/// What an application's own page runs to show the files of a list: the items and their media,
/// however many, and the saved places where one of the files is kept in one.
#[laravel::test(app = create)]
async fn a_page_of_the_site_reads_many_files_in_two_queries(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let eves = enter(&app, "Eve").await;
    let mut ids = Vec::new();
    for number in 0..20 {
        ids.push(uploaded(&app, &eves, &format!("file-{number}.png"), &files::png(8, 8)).await);
    }
    let queries = Queries::listen();
    for (asked, budget) in [
        (Vec::new(), 0),
        (vec![ids[0]], 2),
        (ids.clone(), 2),
        // Named twice, or naming nothing: no query more.
        ([ids.clone(), ids.clone(), vec![0, -1, i64::MAX]].concat(), 2),
    ] {
        queries.take();
        let files = otwdesign_media::attachments(&asked).await?;
        let ran = queries.take();
        assert_eq!(ran.len(), budget, "{} ids ran:\n  {}", asked.len(), ran.join("\n  "));
        assert_eq!(files.len(), asked.len().min(ids.len()));

        // Asked through the admin, by a package that knows no more than that there is a library.
        let through = Library::for_visitors(&asked).await?;
        let ran = queries.take();
        assert_eq!(ran.len(), budget, "{} ids ran:\n  {}", asked.len(), ran.join("\n  "));
        assert_eq!(through, files);
    }
    queries.take();
    assert!(otwdesign_media::attachment(ids[3]).await?.is_some());
    assert_eq!(queries.take().len(), 2);

    // Files of the storages an administrator saved: those are read as well, once for all of them.
    for id in &ids[..5] {
        kept_on(*id, "media-storage-999").await?;
    }
    queries.take();
    assert_eq!(otwdesign_media::attachments(&ids).await?.len(), 15);
    let ran = queries.take();
    assert_eq!(ran.len(), 3, "ran:\n  {}", ran.join("\n  "));
    // Those are known for the rest of the request, so asking again reads the files alone.
    assert_eq!(Library::for_visitors(&ids).await?.len(), 15);
    assert_eq!(queries.take().len(), 2);

    // What names no item at all has no media to ask for.
    assert!(otwdesign_media::attachments(&[0]).await?.is_empty());
    assert_eq!(queries.take().len(), 1);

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

    // An upload. The admin's two. The admin's look at the person once the upload's body has
    // arrived: their row and their grants. The places an administrator saved, to learn where
    // the file goes. The item. Then Spatie's own four: the owner's other media (there are
    // none), its row, the row again with where the file went, and the media as it stands.
    // Last, when the file is written, the same look at the person again: their row and their
    // grants. A picture with sizes adds what its queue writes; this one has none.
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

    // A refused upload writes nothing and reads nothing but who is asking: the admin's two,
    // and the admin's two again once the body has arrived (it was 2 before that second look).
    queries.take();
    assert_eq!(
        upload(&app, &eves, "page.html", &files::html()).await.status().as_u16(),
        422
    );
    let ran = queries.take();
    assert_eq!(ran.len(), 4, "a refused upload ran:\n  {}", ran.join("\n  "));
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
    assert_holds_rows_by_their_keys_alone(&ran, 3);

    // Deleting one file, and what each further file adds.
    let one = uploaded(&app, &eves, "one.png", &files::png(8, 8)).await;
    queries.take();
    bulk(&app, &eves, "delete", &[one]).await.assert_redirect();
    let ran = queries.take();
    assert_eq!(ran.len(), DELETE, "deleting one file ran:\n  {}", ran.join("\n  "));
    assert_holds_rows_by_their_keys_alone(&ran, 1);
    let mut three = Vec::new();
    for number in 0..3 {
        three.push(uploaded(&app, &eves, &format!("three-{number}.png"), &files::png(8, 8)).await);
    }
    queries.take();
    bulk(&app, &eves, "delete", &three).await.assert_redirect();
    let ran = queries.take();
    // Where the database holds every row a statement looks at, each row is named by a
    // statement of its own: its item's row gone, and Spatie's row held, two more a file.
    let named_one_by_one = matches!(driver().as_str(), "mysql" | "mariadb");
    let each_deleted = EACH_DELETED + if named_one_by_one { 2 } else { 0 };
    assert_eq!(
        ran.len(),
        DELETE + 2 * each_deleted,
        "deleting three files ran:\n  {}",
        ran.join("\n  ")
    );
    assert_holds_rows_by_their_keys_alone(&ran, 1);

    // An author's deletion of their own file costs what an editor's does, and one that is
    // refused, of an editor's file, reads the file once and holds nothing: no statement of it
    // writes or holds a row.
    let arts = enter(&app, "Art").await;
    let own = uploaded(&app, &arts, "own.png", &files::png(8, 8)).await;
    queries.take();
    bulk(&app, &arts, "delete", &[own]).await.assert_redirect();
    let ran = queries.take();
    assert_eq!(
        ran.len(),
        DELETE,
        "an author's deletion of their own file ran:\n  {}",
        ran.join("\n  ")
    );
    queries.take();
    assert_eq!(bulk(&app, &arts, "delete", &[plain]).await.status().as_u16(), 403);
    let ran = queries.take();
    assert_eq!(
        ran.len(),
        REFUSED_DELETE,
        "a refused deletion ran:\n  {}",
        ran.join("\n  ")
    );
    assert!(holds_nothing(&ran), "a refused deletion ran:\n  {}", ran.join("\n  "));
    // A refused save likewise: the admin's reading of the file for its form refuses it.
    queries.take();
    assert_eq!(
        save(&app, &arts, plain, &[("title", "Mine now")])
            .await
            .status()
            .as_u16(),
        403
    );
    let ran = queries.take();
    assert_eq!(ran.len(), REFUSED_SAVE, "a refused save ran:\n  {}", ran.join("\n  "));
    assert!(holds_nothing(&ran), "a refused save ran:\n  {}", ran.join("\n  "));
    // And the library's own refusal behind it, with nothing of the admin's in front: the
    // save handed straight to the library, as another door to it would hand it. It reads the
    // file and its media once, and is refused before a row is held or the person read again.
    let title = item(plain).await.expect("the file").title;
    queries.take();
    let refused = app
        .put(format!("/admin/direct/{plain}"))
        .with_cookies_from(&arts)
        .form(form(&[("title", "Mine now")]))
        .await;
    assert_eq!(refused.status().as_u16(), 403, "{}", refused.text());
    let ran = queries.take();
    assert_eq!(
        ran.len(),
        REFUSED_SAVE_AT_THE_LIBRARYS_OWN_DOOR,
        "a save refused by the library itself ran:\n  {}",
        ran.join("\n  ")
    );
    assert!(
        holds_nothing(&ran),
        "a save refused by the library itself ran:\n  {}",
        ran.join("\n  ")
    );
    assert_eq!(item(plain).await.expect("the file").title, title);

    Ok(())
}

/// What an upload of a file with no sizes runs. It was 9 until the admin asked who is sending
/// once more when the body has arrived, in front of the resource: the person's row and their
/// grants, two more. Where sessions are kept in the database, each look at the
/// person also asks whether the session is still stored, in the same statement; a test's sessions are kept in memory.
/// It is 12 since an administrator can choose where new files go: an upload reads the saved
/// places once, to learn which takes it, or that none was chosen and the environment decides.
const UPLOAD: usize = 12;
/// What a save runs. The admin's two. The file as the form shows it, which the admin reads
/// before it lets a save through: the item, its media, its uploader's name. Then the save
/// itself: the item, held; the person again, their row and their grants; the write. Whether
/// the file is the person's to save is settled from the form's reading, before the item is held.
const SAVE: usize = 9;
/// What a new title adds to a save: Spatie's row for the file, held and read in one, by its key
/// as the form read it, and Spatie's own save of it, which holds the row, writes it and reads
/// it back.
const RENAME: usize = 4;
/// What deleting one file runs. The admin's two. The filters' counts, which the admin asks
/// for to know where to send the person afterwards. The ticked files and whose each is, read
/// with nothing held: a deletion that is refused ends there. The items' rows gone, which
/// holds them. Spatie's rows for them, held too, so that a size written meanwhile is not left
/// in the store: one query however many files are deleted. The person again. Then Spatie's:
/// the item's media, the media by its key, its row gone.
///
/// It was 11 until Spatie's rows were held each by its key: their keys are read first, with
/// nothing held, one reading however many files are deleted. Held by their owner in one
/// statement, as they were, the rows a server looked at were held too: on MariaDB every row of
/// the table, so that a deletion waited for every upload whose file was on its way to the store.
const DELETE: usize = 12;
/// What each further file adds to a deletion: Spatie's three. On MySQL and MariaDB two more:
/// see where it is asked.
const EACH_DELETED: usize = 3;
/// What a deletion runs that is refused because a file is not the person's to delete: the
/// admin's two, the filters' counts, and the one reading of the ticked files.
const REFUSED_DELETE: usize = 4;
/// What a save runs that is refused for the same reason: the admin's two, and the item and
/// its media as the form reads them.
const REFUSED_SAVE: usize = 4;
/// What a save runs that the library itself refuses, where nothing of the admin's read the
/// file first: the admin's two, and the item and its media as the library reads them to say
/// whose the file is. No row is held for it and the person is not read again: with the
/// refusal left to the look behind the held row, it would be seven and more.
const REFUSED_SAVE_AT_THE_LIBRARYS_OWN_DOOR: usize = 4;

/// The host, listening for a file that was added: whoever sends `Demoted meanwhile` has no role
/// any more by the time the file is written.
fn demoting() -> Application {
    bare()
        .with_services(|app| {
            app.events().listen_at_dispatch(async |event: Sent<MediaEvent>| {
                if event.name == "media.added" && event.media.name == "Demoted meanwhile" {
                    db::connection(&driver())?
                        .query("DELETE FROM model_has_roles /* the test's own */")
                        .delete()
                        .await?;
                }

                Ok(())
            });
        })
        .create()
}

/// An upload whose sender lost the right while the file was written runs what an upload runs but
/// for its item's row, and then takes the file back: Spatie's record held by its key, read and
/// removed, and the item looked for, which a commit whose answer was lost may have kept. It was
/// two fewer while the record was removed without being held and the item was not looked for.
#[laravel::test(app = demoting)]
async fn an_upload_that_is_taken_back_runs_a_fixed_number_of_queries(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let arts = enter(&app, "Art").await;
    let _queue = laravel::queue::fake();
    let queries = Queries::listen();

    let refused = upload(&app, &arts, "Demoted meanwhile.pdf", &files::pdf()).await;

    let ran = queries.take();
    assert_eq!(refused.status().as_u16(), 403, "{}", refused.text());
    // On MySQL Spatie's record is read once more after it is written.
    let runs = UPLOAD - 1 + TAKEN_BACK + usize::from(driver() == "mysql");
    assert_eq!(
        ran.len(),
        runs,
        "an upload that is taken back ran:\n  {}",
        ran.join("\n  ")
    );
    // The record is held by its key. The item is looked for by the number made for this upload,
    // which is unique in its table, and removed where it is.
    let of_the_item = |sql: &&String| sql.to_lowercase().starts_with("delete") && sql.contains("media_items");
    assert_eq!(ran.iter().filter(of_the_item).count(), 1);
    let ran: Vec<String> = ran.into_iter().filter(|sql| !of_the_item(&sql)).collect();
    assert_holds_rows_by_their_keys_alone(&ran, 1);
    assert_eq!((rows("media").await, rows("media_items").await), (0, 0));

    Ok(())
}

/// What taking an upload back runs: see the test above.
const TAKEN_BACK: usize = 4;

/// Every statement among `ran` that holds rows for the rest of its transaction, a reading that
/// holds or a deletion of items, names them by their key and by nothing else, and there are
/// `least` such readings or more. MySQL and MariaDB hold every row such a statement looks at,
/// whether or not it is one of the rows named, so one that named rows by anything else could
/// wait for rows that are nobody's to wait for; and named many keys at once, both may read the
/// whole table, so there each statement names one key. SQLite has no reading that holds: there
/// the framework leaves the words out.
fn assert_holds_rows_by_their_keys_alone(ran: &[String], least: usize) {
    let lowered: Vec<String> = ran
        .iter()
        .map(|sql| sql.to_lowercase().replace(['`', '"'], ""))
        .collect();
    let one_key_each = matches!(driver().as_str(), "mysql" | "mariadb");
    for sql in lowered.iter().filter(|sql| sql.starts_with("delete from media_items")) {
        let condition = sql.split_once(" where ").map(|(_, rest)| rest).unwrap_or_default();
        let keys = condition.matches('?').count() + condition.matches('$').count();
        assert!(
            condition.starts_with("media_items.id ") && !condition.contains(" and ") && !condition.contains(" or "),
            "items are deleted by something other than their key: {sql}"
        );
        assert!(
            !one_key_each || keys == 1,
            "a deletion names {keys} rows at once: {sql}"
        );
    }
    let holding: Vec<String> = lowered
        .into_iter()
        .filter(|sql| sql.contains(" for update") || sql.contains(" for share"))
        .collect();
    if driver() == "sqlite" {
        assert!(holding.is_empty(), "SQLite was sent:\n  {}", holding.join("\n  "));
        return;
    }
    assert!(
        holding.len() >= least,
        "{} readings held rows, and {least} or more were to:\n  {}",
        holding.len(),
        ran.join("\n  ")
    );
    for sql in &holding {
        let condition = sql
            .split_once(" where ")
            .map(|(_, rest)| rest)
            .and_then(|rest| rest.split(" for ").next())
            .map(|rest| rest.split(" order by ").next().unwrap_or(rest))
            .map(|rest| rest.split(" limit ").next().unwrap_or(rest))
            .unwrap_or_default();
        let by_key = ["media.id", "media_items.id"].iter().any(|key| {
            condition
                .strip_prefix(key)
                .is_some_and(|rest| rest.starts_with(" = ") || rest.starts_with(" in ("))
        });
        assert!(
            by_key && !condition.contains(" and ") && !condition.contains(" or "),
            "a reading holds rows it names by something other than their key: {sql}"
        );
        let keys = condition.matches('?').count() + condition.matches('$').count();
        assert!(!one_key_each || keys == 1, "a reading holds {keys} rows at once: {sql}");
    }
}

/// Whether none of the statements writes, or holds a row for the rest of a transaction.
fn holds_nothing(ran: &[String]) -> bool {
    ran.iter().all(|sql| {
        let sql = sql.trim_start().to_lowercase();
        sql.starts_with("select") && !sql.contains("for update") && !sql.contains("for share")
    })
}

/// The usual application, with its sessions kept in the database, as several copies keep them.
fn sessions_in_the_database() -> Application {
    bare().with_env("SESSION_DRIVER", "database").create()
}

/// Where the session's store can be asked, each look at who is asking also asks whether the
/// session the request came in on is still stored: in the statement that reads the person, and
/// in none of its own.
#[laravel::test(app = sessions_in_the_database)]
async fn a_look_at_who_is_asking_asks_once_whether_the_session_is_still_stored(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let eves = enter(&app, "Eve").await;
    let _queue = laravel::queue::fake();
    let queries = Queries::listen();
    let asked = |ran: &[String]| {
        ran.iter()
            .filter(|sql| {
                let sql = sql.to_lowercase();
                assert!(!sql.starts_with("select exists"), "a question of its own: {sql}");

                sql.contains("accounts") && sql.contains("exists") && sql.contains("sessions")
            })
            .count()
    };

    // An upload is looked at twice: by the admin when its body has arrived, and by the
    // library inside the transaction that writes.
    queries.take();
    let id = uploaded(&app, &eves, "plain.png", &files::png(8, 8)).await;
    let ran = queries.take();
    assert_eq!(asked(&ran), 2, "an upload ran:\n  {}", ran.join("\n  "));
    // A save and a deletion once each, inside their transactions.
    queries.take();
    save(&app, &eves, id, &[("title", "plain"), ("caption", "A caption")])
        .await
        .assert_redirect();
    let ran = queries.take();
    assert_eq!(asked(&ran), 1, "a save ran:\n  {}", ran.join("\n  "));
    queries.take();
    bulk(&app, &eves, "delete", &[id]).await.assert_redirect();
    let ran = queries.take();
    assert_eq!(asked(&ran), 1, "a deletion ran:\n  {}", ran.join("\n  "));
    // A page that changes nothing doesn't ask.
    queries.take();
    page(&app, &eves, "/admin/media").await;
    assert_eq!(asked(&queries.take()), 0);

    Ok(())
}
