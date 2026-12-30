//! The box another package has on the page of a file: what is typed into it is kept in the change that saves the
//! file's details or neither is, and it goes with a file that is deleted.

mod common;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::*;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_admin::{Extension, Field, Invalid, Person, RegistersAdmin, Values};
use serde_json::{Value, json};
use spatie_medialibrary::MediaLibrary;

laravel::db::migrations!(fn kept_words = "tests/boxes");

#[derive(Default)]
struct State {
    /// What was asked of the extension, in order.
    asked: Vec<String>,
    /// How many of the next saves the database ends, as it ends one of two that wait for each other.
    ends: usize,
    fails: bool,
    /// How long a save takes.
    takes: Duration,
}

/// The extension: a line of words for each file.
#[derive(Clone, Default)]
struct Words(Arc<Mutex<State>>);

impl Words {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.state().asked)
    }
}

fn key(id: &str) -> i64 {
    id.parse().unwrap_or_default()
}

async fn kept(id: i64) -> laravel::Result<Option<String>> {
    db::table("kept_words")
        .filter(db::col("file_id").eq(id))
        .value("words")
        .await
}

/// Ends the transaction it is asked in as the server ends one of two that wait for each other, by the server's own
/// error.
async fn is_ended() -> laravel::Result<()> {
    let sql = if driver() == "postgres" {
        "do $$ begin raise exception 'met another' using errcode = '40P01'; end $$"
    } else {
        "signal sqlstate '40001' set mysql_errno = 1213, message_text = 'met another'"
    };

    db::default_connection()?.query(sql).unprepared().await.map(drop)
}

impl Extension for Words {
    fn id(&self) -> &str {
        "words"
    }

    fn title(&self) -> Option<&str> {
        Some("Kept words")
    }

    async fn fields(&self, _: &Request, _: Option<&str>) -> laravel::Result<Vec<Field>> {
        Ok(vec![Field::text("words", "Words").max(30)])
    }

    async fn load(&self, id: &str) -> laravel::Result<Values> {
        let words = kept(key(id)).await?;

        Ok(words
            .map(|words| Values::from([("words".to_owned(), words)]))
            .unwrap_or_default())
    }

    async fn save(&self, id: &str, values: &Values, by: &Person) -> laravel::Result<Result<(), Invalid>> {
        let (ends, fails, takes) = {
            let mut state = self.state();
            state.asked.push(format!("save {} by {}", values["words"], by.name()));
            let ends = state.ends > 0;
            state.ends = state.ends.saturating_sub(1);

            (ends, state.fails, state.takes)
        };
        db::table("kept_words")
            .upsert(
                db::values! { file_id: key(id), words: values["words"].clone() },
                ["file_id"],
                ["words"],
            )
            .await?;
        if ends {
            is_ended().await?;
        }
        if !takes.is_zero() {
            tokio::time::sleep(takes).await;
        }
        if fails {
            return Err(laravel::Error::msg("the drawer is stuck"));
        }

        Ok(if values["words"] == "no" {
            Err(Invalid::field("words", "Not that."))
        } else {
            Ok(())
        })
    }

    async fn gone(&self, ids: &[String]) -> laravel::Result<()> {
        let fails = {
            let mut state = self.state();
            state.asked.push(format!("gone {}", ids.join(",")));

            state.fails
        };
        db::table("kept_words")
            .filter(db::col("file_id").is_in(ids.iter().map(|id| key(id)).collect::<Vec<_>>()))
            .delete()
            .await?;
        if fails {
            return Err(laravel::Error::msg("the drawer is stuck"));
        }

        Ok(())
    }
}

/// Two files of the library that belong to a file of it, in a box that a package has on its page.
#[derive(Clone, Default)]
struct Beside(Arc<Mutex<Values>>);

impl Beside {
    fn holds(&self, poster: &str, paper: &str) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Values::from([
            ("poster".to_owned(), poster.to_owned()),
            ("paper".to_owned(), paper.to_owned()),
        ]);
    }
}

impl Extension for Beside {
    fn id(&self) -> &str {
        "beside"
    }

    fn title(&self) -> Option<&str> {
        Some("Belongs to it")
    }

    async fn fields(&self, _: &Request, _: Option<&str>) -> laravel::Result<Vec<Field>> {
        Ok(vec![
            Field::attachment("poster", "Poster").pictures(),
            Field::attachment("paper", "Paper"),
        ])
    }

    async fn load(&self, _: &str) -> laravel::Result<Values> {
        Ok(self.0.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }

    async fn save(&self, _: &str, values: &Values, _: &Person) -> laravel::Result<Result<(), Invalid>> {
        self.holds(&values["poster"], &values["paper"]);

        Ok(Ok(()))
    }
}

fn with(builder: ApplicationBuilder, words: &Words) -> ApplicationBuilder {
    let words = words.clone();

    builder.with_migrations(kept_words()).with_services(move |app| {
        app.admin().extend("media", words);
    })
}

/// Saves the file's page as it was drawn, with `title` in place of its title and `words` in the box.
async fn saved(
    app: &Application,
    session: &TestResponse,
    drawn: &Value,
    title: Option<&str>,
    words: Option<&str>,
) -> TestResponse {
    let mut values = drawn["values"].clone();
    let id = values["file"].as_str().unwrap_or_default().to_owned();
    if let Some(title) = title {
        values["title"] = json!(title);
    }
    if let Some(words) = words {
        values["box-words"] = json!(json!({ "words": words }).to_string());
    }

    app.put(format!("/admin/media/{id}/edit"))
        .json(json!({ "values": values, "seen": drawn["seen"] }))
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header("x-inertia-version", admin_version(app).await)
        .with_cookies_from(session)
        .await
}

fn its_page(id: i64) -> String {
    format!("/admin/media/{id}/edit")
}

#[laravel::test]
async fn a_box_is_kept_with_a_files_details_or_neither_is() -> laravel::Result<()> {
    let words = Words::default();
    let app = with(bare(), &words).create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        let id = uploaded(&app, &ada, "tea.pdf", &files::pdf()).await;
        assert_eq!(words.asked(), Vec::<String>::new(), "an upload has no form");

        let drawn = page(&app, &ada, &its_page(id)).await;
        let done = saved(&app, &ada, &drawn, None, Some("first")).await;
        assert_eq!(notice(&app, &done, &its_page(id)).await["kind"], "success");
        assert_eq!(kept(id).await?.as_deref(), Some("first"));
        assert_eq!(words.asked(), ["save first by Ada"]);

        // The title is changed in Spatie's table too, and that is undone with it.
        let drawn = page(&app, &ada, &its_page(id)).await;
        for (typed, fails, wrong) in [
            ("no", false, json!({ "box-words-words": "Not that." })),
            (
                "yes",
                true,
                json!({
                    "_form": "What stands in “Kept words” couldn't be saved, so nothing was saved. Try again in a minute."
                }),
            ),
        ] {
            words.state().fails = fails;
            let refused = saved(&app, &ada, &drawn, Some("Milk"), Some(typed)).await;
            assert_eq!(page(&app, &refused, &its_page(id)).await["errors"], wrong);
            assert_eq!(item(id).await.expect("it is there").title, "tea");
            assert_eq!(media_of(id).await.expect("its media").name, "tea");
            assert_eq!(kept(id).await?.as_deref(), Some("first"));
        }
        words.state().fails = false;
        words.asked();
        let done = saved(&app, &ada, &drawn, Some("Milk"), None).await;
        assert_eq!(notice(&app, &done, &its_page(id)).await["kind"], "success");
        assert_eq!(item(id).await.expect("it is there").title, "Milk");
        assert_eq!(words.asked(), Vec::<String>::new(), "a box nobody touched");

        Ok(())
    })
    .await
}

#[laravel::test]
async fn what_is_kept_for_a_file_goes_with_it_whoever_deletes_it() -> laravel::Result<()> {
    let words = Words::default();
    let app = with(bare(), &words).create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        let mut ids = Vec::new();
        for name in ["one.pdf", "two.pdf", "three.pdf", "four.pdf", "five.pdf"] {
            let id = uploaded(&app, &ada, name, &files::pdf()).await;
            let drawn = page(&app, &ada, &its_page(id)).await;
            saved(&app, &ada, &drawn, None, Some(name)).await;
            assert_eq!(kept(id).await?.as_deref(), Some(name));
            ids.push(id);
        }
        words.asked();

        // Where it can't be deleted, no file is, on this screen or by the application.
        words.state().fails = true;
        let said = async |done: &TestResponse| notice(&app, done, "/admin/media").await["message"].clone();
        let done = bulk(&app, &ada, "delete", &ids[..2]).await;
        assert_eq!(
            said(&done).await,
            "Nothing was deleted: what “Kept words” keeps for it couldn't be deleted. Try again in a minute."
        );
        let library = laravel::resolve::<MediaLibrary>().await?;
        let third = media_of(ids[2]).await.expect("its media").id;
        assert!(library.delete_media(third).await.is_err());
        assert_eq!((rows("media_items").await, rows("kept_words").await), (5, 5));

        words.state().fails = false;
        words.asked();
        let done = bulk(&app, &ada, "delete", &ids[..2]).await;
        assert_eq!(said(&done).await, "2 media files permanently deleted.");
        assert_eq!(words.asked(), [format!("gone {},{}", ids[0], ids[1])]);
        library.delete_media(third).await?;
        assert_eq!(words.asked(), [format!("gone {}", ids[2])]);
        app.command("media-library:clear media_item --force")
            .await
            .assert_successful();
        assert_eq!(words.asked().len(), 2);
        assert_eq!((rows("media_items").await, rows("kept_words").await), (0, 0));

        Ok(())
    })
    .await
}

/// An author may edit their own files. The box of somebody else's is neither shown to them nor taken from them.
#[laravel::test]
async fn a_box_on_a_file_that_is_not_theirs_is_not_theirs_either() -> laravel::Result<()> {
    let words = Words::default();
    let app = with(bare(), &words).create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        people().await?;
        let (eve, art) = (enter(&app, "Eve").await, enter(&app, "Art").await);
        let id = uploaded(&app, &eve, "tea.pdf", &files::pdf()).await;
        let drawn = page(&app, &eve, &its_page(id)).await;
        let shown = visit(&app, &art, &its_page(id)).await;
        assert_eq!(shown.status().as_u16(), 403);
        assert!(!shown.text().contains("Kept words"));
        let refused = saved(&app, &art, &drawn, None, Some("Art's")).await;
        assert_eq!(refused.status().as_u16(), 403);
        assert_eq!(words.asked(), Vec::<String>::new());
        assert_eq!(kept(id).await?, None);

        Ok(())
    })
    .await
}

/// A change that the database ends is made again from its start, up to five times: the box is asked again with it, and
/// kept once.
#[laravel::test]
async fn a_change_the_database_ends_in_the_box_is_made_again() -> laravel::Result<()> {
    if driver() == "sqlite" {
        return Ok(());
    }
    let words = Words::default();
    let app = set_up_on_a_database_of_its_own("media_tests_boxes_again", |host| with(host, &words)).await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        let ada = enter(&app, "Ada").await;
        let id = uploaded(&app, &ada, "tea.pdf", &files::pdf()).await;
        for (ends, title, tries) in [(2, "Twice", 3), (5, "Never", 5)] {
            let drawn = page(&app, &ada, &its_page(id)).await;
            words.state().ends = ends;
            saved(&app, &ada, &drawn, Some(title), Some(title)).await;
            words.state().ends = 0;
            assert_eq!(words.asked().len(), tries, "{title}");
            assert_eq!(kept(id).await?.as_deref(), Some("Twice"), "{title}");
            assert_eq!(item(id).await.expect("it is there").title, "Twice");
        }

        Ok(())
    })
    .await
}

/// Two people save the same box at the same moment and leave the file's details as they are. Its row is held all the
/// same, so the second waits, finds what the first one stored, and is told.
#[laravel::test]
async fn of_two_who_save_one_box_at_once_the_second_is_told() -> laravel::Result<()> {
    if driver() == "sqlite" {
        return Ok(());
    }
    let words = Words::default();
    let app = set_up_on_a_database_of_its_own("media_tests_boxes", |host| with(host, &words)).await?;
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        account_as("Ada", "administrator").await?;
        account_as("Eve", "administrator").await?;
        let (ada, eve) = (enter(&app, "Ada").await, enter(&app, "Eve").await);
        let id = uploaded(&app, &ada, "tea.pdf", &files::pdf()).await;
        let drawn = page(&app, &ada, &its_page(id)).await;
        words.state().takes = Duration::from_millis(700);
        let began = Instant::now();
        let first = saved(&app, &ada, &drawn, None, Some("Ada's"));
        let second = async {
            tokio::time::sleep(Duration::from_millis(250)).await;

            saved(&app, &eve, &drawn, None, Some("Eve's")).await
        };
        let (first, second) = tokio::join!(first, second);
        let took = began.elapsed();
        words.state().takes = Duration::ZERO;
        let said = async |answer: &TestResponse| notice(&app, answer, &its_page(id)).await["message"].to_string();
        let (first, second) = (said(&first).await, said(&second).await);
        println!("{took:?}; {first} {second}");
        assert!(first.contains("updated."), "{first}");
        assert!(
            second.contains("after you opened it, so yours isn't saved yet"),
            "{second}"
        );
        assert_eq!(kept(id).await?.as_deref(), Some("Ada's"));
        assert_eq!(words.asked(), ["save Ada's by Ada"]);

        Ok(())
    })
    .await
}

/// The files that a box on any form holds are read in one go, and each is what the reading of one file says.
#[laravel::test]
async fn a_box_that_holds_files_costs_a_form_two_queries() -> laravel::Result<()> {
    let beside = Beside::default();
    let registered = beside.clone();
    let app = bare()
        .with_services(move |app| {
            app.admin().extend("media", registered);
        })
        .create();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        people().await?;
        let eves = enter(&app, "Eve").await;
        let film = uploaded(&app, &eves, "film.pdf", &files::pdf()).await;
        let poster = uploaded(&app, &eves, "poster.png", &files::png(320, 200)).await;
        let paper = uploaded(&app, &eves, "terms.pdf", &files::pdf()).await;
        let address = format!("/admin/media/{film}/edit");
        let runs = Runs::listen();
        let mut costs = Vec::new();
        for (poster, paper) in [
            (String::new(), String::new()),
            (poster.to_string(), String::new()),
            (poster.to_string(), paper.to_string()),
        ] {
            beside.holds(&poster, &paper);
            runs.take();
            page(&app, &eves, &address).await;
            costs.push(runs.take());
        }
        assert_eq!([costs[1] - costs[0], costs[2] - costs[0]], [2, 2]);

        // A choice is judged, and what the box shows is what is stored.
        let held = async || {
            let drawn = page(&app, &eves, &address).await;
            let fields = drawn["fields"].as_array().cloned().unwrap_or_default();
            let shown = fields
                .into_iter()
                .find(|field| field["key"] == "box-beside")
                .expect("the box");

            (drawn, shown)
        };
        let (drawn, shown) = held().await;
        assert_eq!(shown["fields"][0]["attachment"]["title"], "poster");
        assert_eq!(shown["fields"][0]["attachment"]["width"], 320);
        assert_eq!(shown["fields"][1]["attachment"]["name"], "terms.pdf");
        for wrong in [paper.to_string(), "999999".to_owned(), "+1".to_owned(), "x".to_owned()] {
            let mut values = drawn["values"].clone();
            let typed = json!({ "poster": wrong, "paper": paper.to_string() });
            values["box-beside"] = json!(typed.to_string());
            let sent = app
                .put(&address)
                .json(json!({ "values": values, "seen": drawn["seen"] }))
                .header("accept", "text/html")
                .header("x-inertia", "true")
                .header("x-inertia-version", admin_version(&app).await)
                .with_cookies_from(&eves)
                .await;
            sent.assert_redirect();
            assert_eq!(
                page(&app, &sent, &address).await["errors"],
                json!({ "box-beside-poster": "Choose a picture for Poster from the library." }),
                "{wrong}"
            );
        }

        // One that can't be reached is there by its name, and isn't taken for gone. One that was deleted is.
        kept_on(poster, "media-storage-999").await?;
        bulk(&app, &eves, "delete", &[paper]).await.assert_redirect();
        let (_, shown) = held().await;
        let far = &shown["fields"][0]["attachment"];
        assert_eq!(
            (&far["url"], &far["name"], &far["picture"]),
            (&json!(""), &json!("poster.png"), &json!(true))
        );
        assert_eq!(shown["fields"][1].get("attachment"), None);
        assert_eq!(shown["first"], json!({ "poster": poster.to_string(), "paper": "" }));

        Ok(())
    })
    .await
}

/// Counts the statements that read or write rows.
#[derive(Clone, Default)]
struct Runs(Arc<Mutex<usize>>);

impl Runs {
    fn listen() -> Self {
        let runs = Self::default();
        let counted = runs.clone();
        db::listen(move |query| {
            let sql = query.sql.trim_start().to_lowercase();
            if ["select", "insert", "update", "delete"]
                .iter()
                .any(|verb| sql.starts_with(verb))
            {
                *counted.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            }
        });

        runs
    }

    fn take(&self) -> usize {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
