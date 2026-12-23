//! What is stored of a picture: the picture, which way up it is and its colour profile, and
//! nothing a camera or a program wrote beside it. And the sizes a worker makes of it.

mod common;

use common::files::{self, PROFILE, SECRETS};
use common::*;
use laravel::testing::prelude::*;
use spatie_medialibrary::MediaJob;

/// The stored file of the item `id`.
async fn original(id: i64) -> Vec<u8> {
    let media = media_of(id).await.expect("the media");

    stored_bytes(&media.original_path).await
}

#[laravel::test(app = create)]
async fn a_photo_is_stored_without_where_and_with_what_it_was_taken(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, sent) in [
        ("phone.jpg", files::jpeg_from_a_phone(320, 240, 1)),
        ("drawn.png", files::png_with_notes(320, 240, 1)),
        ("saved.webp", files::webp_with_notes(320, 240, 1)),
    ] {
        // The file that is sent holds all of it: the test would pass on nothing otherwise.
        let planted: Vec<&str> = SECRETS
            .into_iter()
            .filter(|secret| files::holds(&sent, secret))
            .collect();
        assert!(planted.len() >= 3, "{name} holds only {planted:?}");

        let id = uploaded(&app, &arts, name, &sent).await;
        let stored = original(id).await;
        for secret in SECRETS {
            assert!(!files::holds(&stored, secret), "{name} is stored with {secret}");
        }
        assert!(
            !files::holds(&stored, "Exif"),
            "{name} is stored with a camera's record"
        );
        assert!(
            !files::holds(&stored, "xmpmeta"),
            "{name} is stored with an editing program's notes"
        );
        // The picture itself is untouched: the same pixels, to the last one.
        assert_eq!(files::pixels(&stored), files::pixels(&sent), "{name}");
        assert!(stored.len() < sent.len(), "{name}");
        // And the item's size is the stored file's, as is Spatie's.
        let kept = item(id).await.expect("the item");
        assert_eq!(kept.size, stored.len() as i64, "{name}");
        assert_eq!(media_of(id).await.expect("the media").size, stored.len() as u64);
    }
    // What a browser draws the colours by stays.
    for (name, sent) in [
        ("profile.jpg", files::jpeg_from_a_phone(64, 64, 1)),
        ("profile.png", files::png_with_notes(64, 64, 1)),
    ] {
        assert!(files::holds(&sent, std::str::from_utf8(PROFILE).unwrap()) || name.ends_with(".png"));
        let stored = original(uploaded(&app, &arts, name, &sent).await).await;
        if name.ends_with(".jpg") {
            assert!(
                files::holds(&stored, std::str::from_utf8(PROFILE).unwrap()),
                "{name} lost its colour profile"
            );
        } else {
            assert!(files::holds(&stored, "iCCP"), "{name} lost its colour profile");
        }
    }

    Ok(())
}

#[laravel::test(app = create)]
async fn a_photo_taken_with_the_camera_on_its_side_stays_the_way_up_it_was(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for orientation in 1..=8u16 {
        for (name, sent) in [
            ("turned.jpg", files::jpeg_from_a_phone(400, 200, orientation)),
            ("turned.png", files::png_with_notes(400, 200, orientation)),
            ("turned.webp", files::webp_with_notes(400, 200, orientation)),
        ] {
            assert_eq!(files::orientation(&sent), orientation as u8, "{name} as it is sent");
            let id = uploaded(&app, &arts, name, &sent).await;
            let stored = original(id).await;
            // The one thing kept of the camera's record: which way up.
            assert_eq!(
                files::orientation(&stored),
                orientation as u8,
                "{name}, orientation {orientation}"
            );
            for secret in SECRETS {
                assert!(!files::holds(&stored, secret), "{name} is stored with {secret}");
            }
            // The library measures the picture as it is drawn: on its side, its width is its rows' height.
            let kept = item(id).await.expect("the item");
            let drawn = if orientation >= 5 { (200, 400) } else { (400, 200) };
            assert_eq!(
                (kept.width, kept.height),
                (Some(drawn.0), Some(drawn.1)),
                "{name}, orientation {orientation}"
            );
        }
    }
    // A picture that was the right way up is given no record at all.
    let plain = original(uploaded(&app, &arts, "plain.jpg", &files::jpeg_from_a_phone(40, 40, 1)).await).await;
    assert!(!files::holds(&plain, "II*"));

    Ok(())
}

#[laravel::test(app = create)]
async fn a_jpeg_of_several_scans_is_stored_whole_and_what_follows_its_picture_is_not(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let fixture =
        |name: &str| std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).expect("a fixture");

    for name in [
        "progressive.jpg",
        "restarts.jpg",
        "progressive-restarts.jpg",
        "grey.jpg",
    ] {
        let whole = fixture(name);
        // As it is: stored to the byte. Nothing of the picture is taken for something after it,
        // however many scans and restart marks it has.
        let stored = original(uploaded(&app, &arts, name, &whole).await).await;
        assert_eq!(stored, whole, "{name}");
        // With a film after its end, as a phone's motion photo has one; with a second picture,
        // as one with a gain map has; with an archive; and with bytes that look like the mark
        // that ends a picture. What is stored is the picture, to the byte, and nothing else.
        let second = files::jpeg(40, 40);
        for tail in [
            &b"\x00\x00\x00\x18ftypmp42 SECRET-FILM of a few seconds around the photo"[..],
            &second[..],
            &files::zip()[..],
            &[0xff, 0xd9, 0xff, 0xd9, 0xff, 0x00, 0xff, 0xd9][..],
            &[0x00][..],
        ] {
            let mut sent = whole.clone();
            sent.extend_from_slice(tail);
            let stored = original(uploaded(&app, &arts, name, &sent).await).await;
            assert_eq!(stored, whole, "{name} with {} bytes after it", tail.len());
        }
        // Cut short, it has no end to cut at: it is stored as it came, a picture as far as it goes.
        let short = &whole[..whole.len() - 40];
        let stored = original(uploaded(&app, &arts, name, short).await).await;
        assert_eq!(stored, short, "{name}, cut short");
    }
    // A photo from a phone, with a film after it: neither the camera's record nor the film.
    let mut sent = files::jpeg_from_a_phone(320, 240, 6);
    let plain_pixels = files::pixels(&sent);
    sent.extend_from_slice(b"SECRET-TEXT: a film");
    let stored = original(uploaded(&app, &arts, "motion.jpg", &sent).await).await;
    for secret in SECRETS {
        assert!(!files::holds(&stored, secret), "{secret}");
    }
    assert_eq!(files::pixels(&stored), plain_pixels);
    assert_eq!(files::orientation(&stored), 6);
    assert!(stored.ends_with(&[0xff, 0xd9]));

    Ok(())
}

/// The sizes of the item `id`, as the library shows them: name, width, height.
async fn sizes_shown(app: &Application, session: &laravel::testing::TestResponse, id: i64) -> Vec<(String, u64, u64)> {
    let list = page(app, session, "/admin/media").await;
    let row = list["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"].as_str() == Some(id.to_string().as_str()))
        .expect("the item's row")
        .clone();

    row["file"]["sizes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|size| {
            (
                size["name"].as_str().unwrap().to_owned(),
                size["width"].as_u64().unwrap(),
                size["height"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[laravel::test(app = create)]
async fn a_picture_is_kept_in_wordpresss_sizes_and_never_made_larger(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let size = |name: &str, width: u64, height: u64| (name.to_owned(), width, height);

    for (name, (width, height), expected) in [
        (
            "large.jpg",
            (1600, 1200),
            vec![
                size("thumbnail", 150, 150),
                size("medium", 300, 225),
                size("large", 1024, 768),
            ],
        ),
        (
            "medium.png",
            (640, 480),
            vec![size("thumbnail", 150, 150), size("medium", 300, 225)],
        ),
        ("strip.png", (200, 100), vec![size("thumbnail", 150, 100)]),
        (
            "tall.jpg",
            (100, 400),
            vec![size("thumbnail", 100, 150), size("medium", 75, 300)],
        ),
        ("small.png", (150, 150), vec![]),
        ("tiny.jpg", (10, 10), vec![]),
    ] {
        let sent = if name.ends_with(".png") {
            files::png(width, height)
        } else {
            files::jpeg(width, height)
        };
        let id = uploaded(&app, &arts, name, &sent).await;
        // What the library says each size measures is what the worker made, to the pixel.
        assert_eq!(sizes_shown(&app, &arts, id).await, expected, "{name}");
        let media = media_of(id).await.expect("the media");
        assert_eq!(media.generated_conversions.len(), expected.len(), "{name}");
        for (made, wide, high) in &expected {
            let bytes = stored_bytes(&media.generated_conversions[made]).await;
            assert_eq!(files::measures(&bytes), (*wide as u32, *high as u32), "{name}, {made}");
            assert!(
                *wide <= u64::from(width) && *high <= u64::from(height),
                "{name}, {made} was made larger"
            );
            // A size keeps its picture's kind: a PNG stays one, with what shows through it.
            let kind = if name.ends_with(".png") { "png" } else { "jpg" };
            assert!(
                media.generated_conversions[made].ends_with(&format!("-{made}.{kind}")),
                "{name}, {made}"
            );
        }
    }
    // A photo on its side is measured, and resized, as it is drawn.
    let id = uploaded(&app, &arts, "side.jpg", &files::jpeg_from_a_phone(800, 400, 6)).await;
    assert_eq!(
        sizes_shown(&app, &arts, id).await,
        [size("thumbnail", 150, 150), size("medium", 150, 300)]
    );
    let media = media_of(id).await.expect("the media");
    let medium = stored_bytes(&media.generated_conversions["medium"]).await;
    assert_eq!(files::measures(&medium), (150, 300));
    // And nothing of the camera's record is in a size either.
    for secret in SECRETS {
        assert!(!files::holds(&medium, secret));
    }

    Ok(())
}

#[laravel::test(app = create)]
async fn a_picture_no_worker_here_can_resize_is_kept_as_it_is_with_no_work_queued(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let queue = laravel::queue::fake();

    for (name, sent) in [
        ("moving.gif", files::gif(640, 480)),
        ("modern.webp", files::webp(640, 480)),
    ] {
        let id = uploaded(&app, &arts, name, &sent).await;
        let kept = item(id).await.expect("the item");
        assert_eq!((kept.width, kept.height), (Some(640), Some(480)), "{name}");
        let media = media_of(id).await.expect("the media");
        assert_eq!(media.collection_name, "file", "{name}");
        assert!(media.manipulations.is_empty(), "{name}");
        assert_eq!(sizes_shown(&app, &arts, id).await, [], "{name}");
    }
    // A GIF is stored as it was sent: nothing is taken out of it.
    let gif = files::gif(30, 30);
    assert_eq!(original(uploaded(&app, &arts, "same.gif", &gif).await).await, gif);
    queue.assert_nothing_pushed();

    Ok(())
}

/// The host, told that its worker has ImageMagick.
fn with_imagemagick() -> Application {
    bare().with_env("MEDIA_IMAGEMAGICK", "true").create()
}

#[laravel::test(app = with_imagemagick)]
async fn with_imagemagick_on_the_worker_every_picture_gets_its_sizes(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let queue = laravel::queue::fake();

    let id = uploaded(&app, &arts, "moving.gif", &files::gif(640, 480)).await;
    assert_eq!(media_of(id).await.expect("the media").collection_name, "medium");
    queue.assert_pushed_times::<MediaJob>(2);

    Ok(())
}

#[laravel::test(app = create)]
async fn resizing_is_queued_for_a_worker_and_never_done_by_the_upload(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let queue = laravel::queue::fake();

    let id = uploaded(&app, &arts, "large.jpg", &files::jpeg(1600, 1200)).await;
    // Three sizes, three jobs, each for this item's media and on the library's own queue.
    let media = media_of(id).await.expect("the media");
    queue.assert_pushed_times::<MediaJob>(3);
    queue.assert_pushed_where::<MediaJob>(|job| job.job().media_id == media.id && job.queue() == "media");
    // Each is told to keep the picture's own format, to write a JPEG at WordPress's quality,
    // and to hand the result to no program outside the application.
    for pushed in queue.pushed::<MediaJob>() {
        let told = pushed.job().conversion.clone().expect("a size to make");
        assert!(!told.optimize, "{} is handed to an optimizer", told.name);
        assert!(told.keep_original_format, "{}", told.name);
        assert_eq!(told.quality, 82, "{}", told.name);
        assert!(["thumbnail", "medium", "large"].contains(&told.name.as_str()));
    }
    // And nothing was resized by the request: one file is stored, the picture itself.
    assert!(media.generated_conversions.is_empty());
    assert_eq!(stored_files().await, std::slice::from_ref(&media.original_path));
    // Until the worker has had its turn, the library shows the picture itself at every size.
    let list = page(&app, &arts, "/admin/media").await;
    assert_eq!(list["rows"][0]["file"]["sizes"], serde_json::json!([]));
    assert_eq!(list["rows"][0]["file"]["picture"], true);

    Ok(())
}

/// The host, with the application's own default turned against queueing.
fn told_not_to_queue() -> Application {
    bare().with_env("QUEUE_CONVERSIONS_BY_DEFAULT", "false").create()
}

#[laravel::test(app = told_not_to_queue)]
async fn resizing_is_queued_whatever_the_applications_default_says(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let queue = laravel::queue::fake();

    let id = uploaded(&app, &arts, "large.jpg", &files::jpeg(400, 300)).await;
    queue.assert_pushed_times::<MediaJob>(2);
    assert!(media_of(id).await.expect("the media").generated_conversions.is_empty());

    Ok(())
}
