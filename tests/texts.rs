//! `media:move --texts`: the addresses of files that were moved, in texts that other packages keep. They are listed
//! first and changed when it is told so, and the old files stay for as long as a text shows them.

mod common;

use common::letters::{Does, Letters};
use common::two_storages::*;
use common::*;
use common::{files, rows};
use laravel::console::Signal;
use laravel::testing::prelude::*;
use otwdesign_admin::RegistersAdmin;

const MOVE: &str = "media:move --from public --to archive";
const TEXTS: &str = "media:move --from public --to archive --texts";
const REPLACE: &str = "media:move --from public --to archive --texts --replace";
const REMOVE: &str = "media:move --from public --to archive --remove-old";

/// A site with letters, and with a picture whose sizes are made and a paper, uploaded to `public`.
struct Site {
    app: Application,
    letters: Letters,
}

fn site() -> Site {
    let letters = Letters::default();
    let theirs = letters.clone();
    let app = with_two_storages(bare())
        .with_services(move |app| {
            app.admin().texts(theirs.clone());
        })
        .create();

    Site { app, letters }
}

/// Uploads a picture and makes its sizes, and moves nothing yet. New files go to `archive` afterwards.
async fn a_picture(app: &Application) -> laravel::Result<i64> {
    new_files_go_to_public(true).await?;
    account_as("Ada", "administrator").await?;
    let ada = enter(app, "Ada").await;
    let photo = uploaded(app, &ada, "a photo.png", &files::png(400, 300)).await;
    app.command(&format!("{WORKER} --stop-when-empty --sleep=0"))
        .await
        .assert_successful();
    new_files_go_to_public(false).await?;

    Ok(photo)
}

/// The addresses a picture is inserted into a text with: its own, and those of its sizes.
async fn addresses(item: i64) -> laravel::Result<Vec<String>> {
    let shown = serde_json::to_value(otwdesign_media::attachment(item).await?.expect("it is shown"))?;
    let mut all = vec![shown["url"].as_str().expect("an address").to_owned()];
    all.extend(
        shown["sizes"]
            .as_array()
            .expect("sizes")
            .iter()
            .filter_map(|size| size["url"].as_str().map(str::to_owned)),
    );
    all.sort();
    all.dedup();

    Ok(all)
}

/// A picture, its sizes and a paper that was uploaded and deleted, as letters show them. The letters are listed and nothing is
/// changed; the old files stay; the letters are changed when it is told so, each address to the one the library
/// shows the file at, and nothing else of a letter; and then the old files go.
#[laravel::test]
async fn texts_are_listed_then_changed_and_only_then_the_old_files_go() -> laravel::Result<()> {
    let Site { app, letters } = site();
    app.scope(async || {
        let _folders = folders()?;
        let photo = a_picture(&app).await?;
        let old = addresses(photo).await?;
        assert_eq!(old.len(), 3, "{old:?}");
        assert!(old.iter().all(|address| address.starts_with("/storage/")), "{old:?}");
        let host = laravel::config::config().app.url.clone();
        let [a, b, c] = &old[..] else { unreachable!() };
        let gone = "/storage/987654/u/gone.png";
        let own = format!("<p><img src=\"{a}\" srcset=\"{b} 300w, {host}{c} 600w\"> as at {host}{a}.</p>");
        let elsewhere = format!("<img src=\"https://other.example{a}\">");
        let nothing = "Nothing of it, and not /storage either";
        let gone = format!("<img src='{gone}'>");
        let all = [&own, &*elsewhere, nothing, &gone, a];
        letters.are(&all);
        app.command(TEXTS)
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("0 addresses in 0 texts")
            .assert_error_output_contains("Not changed: 5 addresses of files that are still at `public`.");
        app.command(MOVE)
            .await
            .assert_exit_code(0)
            .assert_error_output_contains(TEXTS);

        let said = app.command(TEXTS).await;

        said.assert_exit_code(0)
            .assert_error_output_contains("Letter 1: 4 addresses")
            .assert_error_output_contains("Letter 5: 1 address")
            .assert_error_output_contains(
                "Old addresses of files that lie at another storage now: 5 addresses in 2 texts.",
            )
            .assert_error_output_contains("Not changed: 1 address under `public` that no file of the library has.")
            .assert_error_output_contains(REPLACE);
        assert_eq!(letters.now(), all);
        let there = at("public").await;
        app.command(REMOVE)
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("2 texts still hold 5 addresses of files at `public`")
            .assert_error_output_contains(TEXTS)
            .assert_error_output_contains("--ignore-texts");
        for (alone, holds) in [
            (&own, "1 text still holds 4 addresses"),
            (a, "1 text still holds 1 address"),
        ] {
            letters.are(&[alone]);
            app.command(REMOVE)
                .await
                .assert_exit_code(1)
                .assert_error_output_contains(&format!("{holds} of files at `public`, and would show nothing"));
        }
        letters.are(&all);
        assert_eq!(at("public").await, there);

        app.command(REPLACE)
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("Changed: 5 addresses in 2 texts.");

        let new = addresses(photo).await?;
        let [x, y, z] = &new[..] else { unreachable!("{new:?}") };
        assert!(new.iter().all(|address| address.starts_with("/archive/")), "{new:?}");
        let expected = [
            format!("<p><img src=\"{x}\" srcset=\"{y} 300w, {z} 600w\"> as at {x}.</p>"),
            elsewhere.clone(),
            nothing.to_owned(),
            gone.clone(),
            x.clone(),
        ];
        assert_eq!(letters.now(), expected);
        app.command(REPLACE)
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("Changed: 0 addresses in 0 texts.");
        app.command(REMOVE)
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("3 old files removed");
        assert_eq!((at("public").await.len(), rows("media").await), (0, 1));
        // They are found also when the old files are gone already.
        letters.are(&[a]);
        app.command(REPLACE).await.assert_exit_code(0);
        assert_eq!(letters.now(), [x.as_str()]);

        Ok(())
    })
    .await
}

/// A letter that somebody saves at the same moment is read and written again. One that is saved each time is said, and
/// nothing somebody wrote is lost.
#[laravel::test]
async fn a_text_that_is_saved_at_the_same_moment_is_written_again() -> laravel::Result<()> {
    let Site { app, letters } = site();
    app.scope(async || {
        let _folders = folders()?;
        let photo = a_picture(&app).await?;
        let old = addresses(photo).await?[0].clone();
        app.command(MOVE).await.assert_exit_code(0);
        let new = addresses(photo).await?[0].clone();

        letters.are(&[&old, &old]);
        letters.does(Does::IsSavedMeanwhile(3));
        app.command(REPLACE)
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("Changed: 2 addresses in 2 texts.");
        assert_eq!(letters.now(), [format!("{new}!!"), format!("{new}!")]);

        letters.are(&[&old]);
        letters.does(Does::IsSavedMeanwhile(9));
        app.command(REPLACE)
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("Not changed: 1 text that somebody was saving. Run this again.");
        assert_eq!(letters.now(), [format!("{old}!!!")]);

        Ok(())
    })
    .await
}

/// Texts that can't be gone through may hold old addresses: the old files stay until it is told otherwise. Where one after the
/// other can't be written it stops, and where it is told to.
#[laravel::test]
async fn where_texts_can_not_be_read_or_written_the_old_files_stay() -> laravel::Result<()> {
    let Site { app, letters } = site();
    app.scope(async || {
        let _folders = folders()?;
        let photo = a_picture(&app).await?;
        let old = addresses(photo).await?[0].clone();
        app.command(MOVE).await.assert_exit_code(0);
        letters.are(&[&*old; 5]);

        letters.does(Does::WritesNothing);
        app.command(REPLACE)
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("Letter 3: it could not be written.")
            .assert_error_output_contains("3 texts failed one after the other")
            .assert_error_output_contains("Changed: 0 addresses in 0 texts.");
        assert_eq!(letters.now(), [&*old; 5]);

        letters.does(Does::AsItShould);
        app.command(REPLACE)
            .sends_signal(Signal::Terminate)
            .await
            .assert_exit_code(130)
            .assert_error_output_contains("Stopped, as asked.");

        letters.are(&[&old]);
        letters.does(Does::ReadsNothing);
        app.command(TEXTS)
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("Not all texts could be looked through.");
        app.command(REMOVE)
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("Nothing was removed, since they may hold addresses of the old files.");
        assert_eq!(at("public").await.len(), 3);
        app.command(&format!("{REMOVE} --ignore-texts"))
            .await
            .assert_exit_code(0)
            .assert_error_output_contains("3 old files removed");
        assert_eq!(at("public").await.len(), 0);

        Ok(())
    })
    .await
}

/// No package says which texts it keeps: that is said, and it is not taken for texts without old addresses.
#[laravel::test(app = two_storages)]
async fn a_site_whose_packages_keep_no_texts_is_told_so(app: Application) -> laravel::Result<()> {
    let _folders = folders()?;
    a_picture(&app).await?;
    app.command(MOVE).await.assert_exit_code(0);

    app.command(TEXTS)
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("No package of this site says which texts it keeps");
    app.command(REMOVE)
        .await
        .assert_exit_code(0)
        .assert_error_output_contains("No package of this site says which texts it keeps")
        .assert_error_output_contains("3 old files removed");

    Ok(())
}

/// The options that make no sense together are refused before anything is looked at.
#[laravel::test(app = two_storages)]
async fn options_that_do_not_go_together_are_refused(app: Application) {
    for options in [
        "--replace",
        "--ignore-texts",
        "--texts --remove-old",
        "--texts --ignore-texts",
    ] {
        let said = app.command(&format!("{MOVE} {options}")).await;

        assert_eq!(said.exit_code(), 2, "{options}");
    }
    assert_eq!(app.command("media:move --texts").await.exit_code(), 2);
}
