//! The screens are there, and a file goes in, is shown, is changed and is deleted.

mod common;

use common::files;
use common::*;
use laravel::testing::prelude::*;

#[laravel::test(app = create)]
async fn an_author_uploads_a_photo_finds_it_in_the_library_edits_it_and_deletes_it(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    let art = account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    // The upload screen, and what it says the library takes.
    let screen = visit(&app, &arts, "/admin/media/new").await;
    screen.assert_ok();
    assert_eq!(screen.json()["component"], "Upload");
    assert_eq!(screen.json()["props"]["uploads"]["max_bytes"], 10 * 1024 * 1024);

    let taken = upload(&app, &arts, "My Holiday Photo.JPG", &files::jpeg(640, 480)).await;
    assert_eq!(taken.status().as_u16(), 201, "{}", taken.text());
    let row = taken.json()["row"].clone();
    let id: i64 = row["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(row["cells"]["title"], "My Holiday Photo");
    assert_eq!(row["file"]["name"], "my-holiday-photo.jpg");
    assert_eq!(row["file"]["mime"], "image/jpeg");
    assert_eq!(row["file"]["picture"], true);
    assert_eq!(
        (row["file"]["width"].as_u64(), row["file"]["height"].as_u64()),
        (Some(640), Some(480))
    );

    // The item, as the table keeps it.
    let kept = item(id).await.expect("the item");
    assert_eq!(kept.title, "My Holiday Photo");
    assert_eq!(kept.file_name, "my-holiday-photo.jpg");
    assert_eq!((kept.kind.as_str(), kept.mime_type.as_str()), ("image", "image/jpeg"));
    assert_eq!((kept.width, kept.height), (Some(640), Some(480)));
    assert_eq!(kept.uploader_id, art.id);
    // Its file, as Spatie's library keeps it: one media, owned by the item.
    let media = media_of(id).await.expect("the item's media");
    assert_eq!(media.file_name, "my-holiday-photo.jpg");
    assert_eq!(media.name, "My Holiday Photo");
    assert_eq!(media.mime_type, "image/jpeg");
    assert_eq!(media.collection_name, "medium");
    assert_eq!(media.size, u64::try_from(kept.size).unwrap());
    assert!(stored_files().await.contains(&media.original_path));

    // The library, as a grid and as a table.
    let grid = page(&app, &arts, "/admin/media").await;
    assert_eq!(grid["shown"]["mode"], "grid");
    assert_eq!(titles(&grid), ["My Holiday Photo"]);
    let file = &grid["rows"][0]["file"];
    assert_eq!(file["title"], "My Holiday Photo");
    let sizes: Vec<(&str, u64, u64)> = file["sizes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|size| {
            (
                size["name"].as_str().unwrap(),
                size["width"].as_u64().unwrap(),
                size["height"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(sizes, [("thumbnail", 150, 150), ("medium", 300, 225)]);
    let table = page(&app, &arts, "/admin/media?mode=list").await;
    assert_eq!(table["rows"][0]["cells"]["author"], "Art");
    assert_eq!(table["rows"][0]["cells"]["name"], "my-holiday-photo.jpg");
    assert!(table["rows"][0]["cells"]["date"].as_str().unwrap().contains(" at "));
    // The two filters offer what there is.
    assert_eq!(
        grid["resource"]["filters"][0]["options"][0],
        serde_json::json!(["image", "Images"])
    );
    assert_eq!(grid["resource"]["filters"][1]["label"], "All dates");

    // Its own screen.
    let edit = page(&app, &arts, &format!("/admin/media/{id}/edit")).await;
    assert_eq!(edit["values"]["title"], "My Holiday Photo");
    assert_eq!(edit["values"]["file_name"], "my-holiday-photo.jpg");
    assert_eq!(edit["values"]["file_type"], "image/jpeg");
    assert_eq!(edit["values"]["dimensions"], "640 by 480 pixels");
    assert_eq!(edit["values"]["uploaded_by"], "Art");
    assert_eq!(edit["values"]["file_url"], file["url"]);
    // A file this site serves itself is named by its path alone, whatever host a request claims.
    let claimed = app
        .get("/admin/media/pick")
        .with_cookies_from(&arts)
        .header("host", "evil.example")
        .await
        .json();
    for address in [
        &claimed["rows"][0]["file"]["url"],
        &claimed["rows"][0]["file"]["sizes"][0]["url"],
    ] {
        let address = address.as_str().expect("an address");
        assert!(
            address.starts_with('/') && !address.contains("evil.example"),
            "{address}"
        );
        assert!(address.ends_with(".jpg"), "{address}");
    }
    assert_eq!(edit["actions"][0]["label"], "Delete permanently");

    save(
        &app,
        &arts,
        id,
        &[
            ("title", "On the beach"),
            ("alt", "Two chairs by the sea"),
            ("caption", "Summer"),
            ("description", "Taken in July."),
        ],
    )
    .await
    .assert_redirect_to(format!("/admin/media/{id}/edit"));
    let kept = item(id).await.expect("the item");
    assert_eq!(
        (
            kept.title.as_str(),
            kept.alt.as_str(),
            kept.caption.as_str(),
            kept.description.as_str()
        ),
        ("On the beach", "Two chairs by the sea", "Summer", "Taken in July.")
    );
    // The file's name in Spatie's table follows its title.
    assert_eq!(media_of(id).await.expect("the media").name, "On the beach");

    // Deleted for good: the row, Spatie's row, and with the worker's turn the files.
    let deleted = bulk(&app, &arts, "delete", &[id]).await;
    deleted.assert_redirect_to("/admin/media");
    assert_eq!(
        notice(&app, &deleted, "/admin/media").await["message"],
        "Media file permanently deleted."
    );
    assert!(item(id).await.is_none());
    assert!(media_of(id).await.is_none());
    assert_eq!(stored_files().await, Vec::<String>::new());

    Ok(())
}
