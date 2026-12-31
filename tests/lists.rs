//! The library's list: its two filters, its search, its order and its pages, and the counts
//! that say how many files each of them leaves.

mod common;

use common::files;
use common::*;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use otwdesign_media::Item;
use serde_json::Value;

/// A file written straight to the table, as a fixture: the list reads this table alone. It
/// has no media, so its row carries no file.
async fn plant(title: &str, file_name: &str, kind: &str, month: i32, uploader: &Account) -> laravel::Result<Item> {
    // The key its media would be owned under: none is, and each row has its own.
    static OWNERS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

    create!(Item {
        owner: OWNERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        title: title,
        alt: "",
        caption: "",
        description: "",
        file_name: file_name,
        mime_type: "application/octet-stream",
        kind: kind,
        size: 10,
        uploader_id: uploader.id,
        month: month,
    })
    .await
}

fn total(props: &Value) -> u64 {
    props["shown"]["total"].as_u64().expect("a total")
}

#[laravel::test(app = create)]
async fn the_filters_the_search_and_the_order_each_narrow_and_sort_the_list(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let eves = enter(&app, "Eve").await;
    plant("Beach", "beach.jpg", "image", 202_612, &people.editor).await?;
    plant("Alps", "mountains.jpg", "image", 202_611, &people.author).await?;
    plant("Contract", "signed-contract.pdf", "document", 202_612, &people.editor).await?;
    plant("Dictation", "memo.mp3", "audio", 202_611, &people.editor).await?;
    plant("Budget", "numbers.xlsx", "spreadsheet", 202_610, &people.author).await?;
    // A row of a kind this version doesn't know is listed, and is in neither kind's count.
    plant("Elsewhere", "thing.bin", "hologram", 202_610, &people.author).await?;

    let list = async |query: &str| page(&app, &eves, &format!("/admin/media?mode=list{query}")).await;

    // Everything, newest first: the order they were added in, turned round.
    let all = list("").await;
    assert_eq!(
        titles(&all),
        ["Elsewhere", "Budget", "Dictation", "Contract", "Alps", "Beach"]
    );
    assert_eq!(total(&all), 6);
    // The filters offer the kinds and the months that have files, and no other.
    let filters = &all["resource"]["filters"];
    assert_eq!(
        filters[0]["options"],
        serde_json::json!([
            ["image", "Images"],
            ["audio", "Audio"],
            ["document", "Documents"],
            ["spreadsheet", "Spreadsheets"]
        ])
    );
    assert_eq!(
        filters[1]["options"],
        serde_json::json!([
            ["2026-12", "December 2026"],
            ["2026-11", "November 2026"],
            ["2026-10", "October 2026"]
        ])
    );

    // Each filter alone, and both together, with the count that goes with them.
    for (query, shown) in [
        ("&filter[kind]=image", vec!["Alps", "Beach"]),
        ("&filter[kind]=document", vec!["Contract"]),
        (
            "&filter[kind]=video",
            vec!["Elsewhere", "Budget", "Dictation", "Contract", "Alps", "Beach"],
        ),
        ("&filter[month]=2026-12", vec!["Contract", "Beach"]),
        ("&filter[month]=2026-10", vec!["Elsewhere", "Budget"]),
        ("&filter[kind]=image&filter[month]=2026-11", vec!["Alps"]),
        ("&filter[kind]=audio&filter[month]=2026-12", vec![]),
        // A month nobody was offered is no filter.
        (
            "&filter[month]=2025-01",
            vec!["Elsewhere", "Budget", "Dictation", "Contract", "Alps", "Beach"],
        ),
        (
            "&filter[month]=2026-12%27%20or%201=1",
            vec!["Elsewhere", "Budget", "Dictation", "Contract", "Alps", "Beach"],
        ),
    ] {
        let narrowed = list(query).await;
        assert_eq!(titles(&narrowed), shown, "{query}");
        assert_eq!(total(&narrowed), shown.len() as u64, "{query}");
    }

    // The search reads titles and file names, with or without a filter, and counts what it finds.
    for (query, shown) in [
        ("&s=beach", vec!["Beach"]),
        ("&s=mountains", vec!["Alps"]),
        ("&s=contract", vec!["Contract"]),
        ("&s=.jpg", vec!["Alps", "Beach"]),
        ("&s=.jpg&filter[month]=2026-11", vec!["Alps"]),
        ("&s=nothing-like-it", vec![]),
        // What a search's own marks would mean to a database means nothing here.
        ("&s=%25", vec![]),
        ("&s=_", vec![]),
        ("&s=%27%20or%201=1--", vec![]),
    ] {
        let found = list(query).await;
        assert_eq!(titles(&found), shown, "{query}");
        assert_eq!(total(&found), shown.len() as u64, "{query}");
    }

    // A search tells no capitals apart, on any database.
    assert_eq!(titles(&list("&s=BEACH").await), ["Beach"]);
    assert_eq!(titles(&list("&s=MOUNTAINS").await), ["Alps"]);

    // The two orders, each way.
    for (query, shown) in [
        (
            "&orderby=title&order=asc",
            ["Alps", "Beach", "Budget", "Contract", "Dictation", "Elsewhere"],
        ),
        (
            "&orderby=title&order=desc",
            ["Elsewhere", "Dictation", "Contract", "Budget", "Beach", "Alps"],
        ),
        (
            "&orderby=date&order=asc",
            ["Beach", "Alps", "Contract", "Dictation", "Budget", "Elsewhere"],
        ),
        (
            "&orderby=date&order=desc",
            ["Elsewhere", "Budget", "Dictation", "Contract", "Alps", "Beach"],
        ),
        // A column that sorts nothing leaves the list's own order.
        (
            "&orderby=name&order=asc",
            ["Elsewhere", "Budget", "Dictation", "Contract", "Alps", "Beach"],
        ),
        (
            "&orderby=uploader_id%3Bdrop&order=asc",
            ["Elsewhere", "Budget", "Dictation", "Contract", "Alps", "Beach"],
        ),
    ] {
        assert_eq!(titles(&list(query).await), shown, "{query}");
    }
    // The table opens with the latest first and says so at the head of "Date", whose first click then turns it round.
    let columns = all["resource"]["columns"].as_array().unwrap();
    let sorts: Vec<&Value> = columns.iter().filter(|column| column["sortable"] == true).collect();
    assert_eq!(
        json!(sorts),
        json!([
            { "key": "title", "label": "File", "sortable": true, "numeric": false },
            {
                "key": "date", "label": "Date", "sortable": true, "highest_first": true, "opens_sorted": true,
                "numeric": false
            },
        ])
    );
    // The table names who uploaded each file; a row with no media carries no file.
    assert_eq!(all["rows"][1]["cells"]["author"], "Art");
    assert_eq!(all["rows"][2]["cells"]["author"], "Eve");
    assert_eq!(all["rows"][0]["file"], Value::Null);
    // The chooser reads the same list, by the same filters.
    let picked = app
        .get("/admin/media/pick?filter[kind]=image&s=beach")
        .with_cookies_from(&eves)
        .await
        .json();
    assert_eq!(picked["total"], 1);

    Ok(())
}

#[laravel::test(app = create)]
async fn the_list_is_shown_a_page_at_a_time_and_a_file_is_on_one_page_only(app: Application) -> laravel::Result<()> {
    let people = people().await?;
    let eves = enter(&app, "Eve").await;
    // Ninety files of two titles: the order of equal titles is settled by their keys.
    for number in 0..90 {
        let title = if number % 2 == 0 { "Even" } else { "Odd" };
        plant(
            title,
            &format!("file-{number:02}.jpg"),
            "image",
            202_612,
            &people.editor,
        )
        .await?;
    }

    for query in [
        "",
        "&orderby=title&order=asc",
        "&orderby=title&order=desc",
        "&orderby=date&order=asc",
    ] {
        let mut seen = Vec::new();
        for paged in 1..=3 {
            let shown = page(&app, &eves, &format!("/admin/media?paged={paged}{query}")).await;
            assert_eq!(shown["shown"]["pages"], 3, "{query}");
            assert_eq!(total(&shown), 90, "{query}");
            let ids: Vec<String> = shown["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(ids.len(), if paged == 3 { 10 } else { 40 }, "{query}, page {paged}");
            seen.extend(ids);
        }
        // Files of one title stand in the order of their keys, turned round with the list: an
        // order a database doesn't choose by itself.
        if query.contains("orderby=title") {
            let falling = query.contains("order=desc");
            let keys: Vec<i64> = seen.iter().map(|id| id.parse().unwrap()).collect();
            for half in keys.chunks(45) {
                assert!(
                    half.windows(2).all(|pair| (pair[0] > pair[1]) == falling),
                    "{query}: {half:?}"
                );
            }
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 90, "{query}: a file was on two pages, or on none");
    }
    // A page past the end is the last page.
    app.get("/admin/media?paged=9")
        .with_cookies_from(&eves)
        .await
        .assert_redirect_to("/admin/media?paged=3");

    Ok(())
}

/// Files are filed and dated in the site's zone, the admin's, unless this package is set to one of its own.
#[laravel::test]
async fn a_file_is_filed_in_the_month_it_is_on_the_site() -> laravel::Result<()> {
    for (own, month, on) in [
        (None, 202_701, "2027/01/01 at 12:30 am"),
        (Some(""), 202_701, "2027/01/01 at 12:30 am"),
        (Some("America/New_York"), 202_612, "2026/12/31 at 6:30 pm"),
    ] {
        let app = bare().with_env("ADMIN_TIMEZONE", "Europe/Rome");
        let app = match own {
            Some(own) => app.with_env("MEDIA_TIMEZONE", own),
            None => app,
        };
        let app = app.create();
        app.scope(async || {
            let _disk = laravel::storage::fake("public")?;
            app.travel_to("2026-12-31T23:30:00Z".parse::<Timestamp>().unwrap());
            account_as("Art", "author").await?;
            let arts = enter(&app, "Art").await;
            let id = uploaded(&app, &arts, "new-year.png", &files::png(4, 4)).await;
            assert_eq!(item(id).await.unwrap().month, month, "{own:?}");
            let form = page(&app, &arts, &format!("/admin/media/{id}/edit")).await;
            assert_eq!(form["values"]["uploaded_on"], on, "{own:?}");

            Ok::<_, laravel::Error>(())
        })
        .await?;
    }

    Ok(())
}

/// A zone nobody knows stops the application where its owner sees it.
#[laravel::test]
async fn an_unknown_time_zone_stops_the_application_from_starting() {
    let booted = bare().with_env("MEDIA_TIMEZONE", "Mars/Olympus").create().boot().await;
    let said = booted.expect_err("no such zone").to_string();
    assert!(
        said.contains("MEDIA_TIMEZONE") && said.contains("Mars/Olympus"),
        "{said}"
    );
}
