//! The worker's part, with the queue in the database as an application of several copies has
//! it: an upload leaves work there and resizes nothing, the worker makes the sizes, and a
//! deleted file's own files go when the worker has had its turn.

mod common;

use common::files;
use common::*;
use laravel::testing::prelude::*;

/// Lets a worker take everything that is queued for the library, and stop.
async fn work(app: &Application) {
    app.command("queue:work --queue=media --stop-when-empty --sleep=0")
        .await
        .assert_successful();
}

#[laravel::test(app = queued)]
async fn an_upload_leaves_the_resizing_in_the_queue_and_a_worker_does_it(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    let id = uploaded(&app, &arts, "large.jpg", &files::jpeg_from_a_phone(1600, 1200, 1)).await;
    let media = media_of(id).await.expect("the media");
    // The request stored the picture and queued three sizes. It made none.
    assert_eq!(rows("jobs").await, 3);
    assert_eq!(stored_files().await, std::slice::from_ref(&media.original_path));
    assert!(media.generated_conversions.is_empty());
    let queues: Vec<String> = laravel::db::table("jobs").pluck("queue").await?;
    assert!(queues.iter().all(|queue| queue == "media"), "{queues:?}");
    // The library shows the picture meanwhile, with no smaller size to offer.
    let before = page(&app, &arts, "/admin/media").await;
    assert_eq!(before["rows"][0]["file"]["sizes"], serde_json::json!([]));

    work(&app).await;

    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);
    let media = media_of(id).await.expect("the media");
    assert_eq!(media.generated_conversions.len(), 3);
    assert_eq!(stored_files().await.len(), 4);
    let after = page(&app, &arts, "/admin/media").await;
    let sizes: Vec<(u64, u64)> = after["rows"][0]["file"]["sizes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|size| (size["width"].as_u64().unwrap(), size["height"].as_u64().unwrap()))
        .collect();
    assert_eq!(sizes, [(150, 150), (300, 225), (1024, 768)]);
    for (size, measures) in [
        ("thumbnail", (150, 150)),
        ("medium", (300, 225)),
        ("large", (1024, 768)),
    ] {
        let bytes = stored_bytes(&media.generated_conversions[size]).await;
        assert_eq!(files::measures(&bytes), measures, "{size}");
    }

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_deleted_files_own_files_go_with_the_workers_next_turn(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "medium.png", &files::png(640, 480)).await;
    let kept = uploaded(&app, &arts, "kept.png", &files::png(640, 480)).await;
    work(&app).await;
    assert_eq!(stored_files().await.len(), 6);

    bulk(&app, &arts, "delete", &[id]).await.assert_redirect();
    // The rows are gone at once. The files are the worker's to remove, and one job says which.
    assert!(item(id).await.is_none() && media_of(id).await.is_none());
    assert_eq!(rows("jobs").await, 1);
    assert_eq!(stored_files().await.len(), 6);

    work(&app).await;

    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);
    // Only the other file's own are left.
    let left = stored_files().await;
    let other = media_of(kept).await.expect("the other file's media");
    let mut theirs: Vec<String> = other.generated_conversions.values().cloned().collect();
    theirs.push(other.original_path.clone());
    theirs.sort();
    assert_eq!(left, theirs);

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_file_deleted_before_its_sizes_are_made_leaves_nothing_behind(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "gone.jpg", &files::jpeg(640, 480)).await;
    assert_eq!(rows("jobs").await, 2);

    // Deleted while its two sizes are still waiting in the queue.
    bulk(&app, &arts, "delete", &[id]).await.assert_redirect();
    work(&app).await;

    assert_eq!(rows("jobs").await, 0);
    assert_eq!(rows("failed_jobs").await, 0);
    assert_eq!(rows("media").await, 0);
    assert_eq!(stored_files().await, Vec::<String>::new());

    Ok(())
}
