//! What becomes of the files of somebody who is deleted from the Users screen: the page that asks once more says how many there
//! are, and gives them to somebody else or leaves them.

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::task::sleep;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use otwdesign_media::Item;
use serde_json::{Value, json};

fn address(who: &Account) -> String {
    format!("/admin/users/delete?ids={}", who.id)
}

/// Presses "Confirm Deletion", with what is theirs for `to`, and returns what the list of users says then.
async fn deleted(app: &Application, session: &TestResponse, who: &Account, to: &str) -> String {
    let answer = app
        .post(address(who))
        .with_cookies_from(session)
        .json(json!({ "action": "delete", "values": { "to": to } }))
        .await;
    answer.assert_ok();
    assert_eq!(answer.json()["leave"], "/admin/users", "{}", answer.text());
    let list = page(app, session, "/admin/users").await;

    list["admin"]["notice"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The words on the page that asks once more.
async fn words(app: &Application, session: &TestResponse, who: &Account) -> Vec<String> {
    let props = page(app, session, &address(who)).await;
    let parts: Vec<Value> = props["options"]["sections"][0]["card"]["parts"]
        .as_array()
        .unwrap()
        .clone();

    parts
        .iter()
        .filter_map(|part| Some(part["text"].as_str()?.to_owned()))
        .collect()
}

#[laravel::test(app = create)]
async fn somebodys_files_are_counted_and_given(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    let people = people().await?;
    let (session, arts) = (enter(&app, "Ada").await, enter(&app, "Art").await);
    assert!(
        !words(&app, &session, &people.author)
            .await
            .iter()
            .any(|word| word.contains("file"))
    );
    let picture = uploaded(&app, &arts, "harbour.png", &files::png(400, 300)).await;
    assert!(
        words(&app, &session, &people.author)
            .await
            .contains(&"1 file".to_owned())
    );
    let paper = uploaded(&app, &arts, "minutes.pdf", &files::pdf()).await;
    assert!(
        words(&app, &session, &people.author)
            .await
            .contains(&"2 files".to_owned())
    );
    let hers = uploaded(&app, &session, "hers.pdf", &files::pdf()).await;

    let before = item(picture).await.unwrap();
    let editor = people.editor.id.to_string();
    assert_eq!(
        deleted(&app, &session, &people.author, &editor).await,
        "1 user deleted. 2 items were given to Eve."
    );
    for id in [picture, paper] {
        assert_eq!(item(id).await.unwrap().uploader_id, people.editor.id);
        assert!(media_of(id).await.is_some(), "the file is where it was");
    }
    let after = item(picture).await.unwrap();
    assert_eq!(
        (after.updated_at, after.created_at),
        (before.updated_at, before.created_at)
    );
    assert_eq!(item(hers).await.unwrap().uploader_id, people.administrator.id);

    // Left as they are, they are nobody's.
    assert_eq!(
        deleted(&app, &session, &people.editor, ":nobody").await,
        "1 user deleted."
    );
    assert_eq!(item(picture).await.unwrap().uploader_id, people.editor.id);

    Ok(())
}

/// A deletion of one's own file has waited for it, and it was given to somebody else meanwhile: it isn't theirs to delete.
#[laravel::test]
async fn a_file_that_was_given_away_meanwhile_is_not_deleted() -> laravel::Result<()> {
    if driver() == "sqlite" {
        eprintln!("One writer at a time on SQLite: this test runs on PostgreSQL, MySQL and MariaDB.");
        return Ok(());
    }
    let app = on_a_database_of_its_own("media_whose").await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        let people = people().await?;
        let arts = enter(&app, "Art").await;
        let paper = uploaded(&app, &arts, "minutes.pdf", &files::pdf()).await;

        let mut gives = db::begin().await?;
        let row = db::table("media_items").filter(col("id").eq(paper));
        gives
            .scope(async |_| row.update(db::values! { uploader_id: people.editor.id }).await)
            .await?;
        let these = [paper];
        let (sent, given) = tokio::join!(bulk(&app, &arts, "delete", &these), async {
            until_somebody_waits().await?;

            gives.commit().await
        });
        given?;
        sent.assert_forbidden();
        assert_eq!(
            Item::find(paper).await?.expect("it is there").uploader_id,
            people.editor.id
        );

        Ok(())
    })
    .await
}

/// Waits until a change waits for a row that another holds.
async fn until_somebody_waits() -> laravel::Result<()> {
    let waits = if driver() == "postgres" {
        "select count(*) from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'"
    } else {
        "select count(*) from information_schema.innodb_trx join information_schema.processlist on id = trx_mysql_thread_id \
         where trx_state = 'LOCK WAIT' and db = database()"
    };
    for _ in 0..20 {
        // MySQL and MariaDB answer with what they last said where somebody asked within the tenth of a second before.
        sleep(150.milliseconds()).await;
        let many: Option<(i64,)> = db::default_connection()?.query(waits).select_one_as().await?;
        if many.is_some_and(|(many,)| many > 0) {
            return Ok(());
        }
    }
    panic!("nobody waits");
}
