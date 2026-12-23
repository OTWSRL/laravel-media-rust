//! What is stored of a picture: the picture, which way up it is and its colour profile, and
//! nothing a camera or a program wrote beside it. And the sizes a worker makes of it.

mod common;

use common::files::{self, PROFILE, SECRETS};
use common::*;
use laravel::testing::prelude::*;
use otwdesign_media::MakeSize;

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
        // Cut short, it has no end to cut at: it is refused, with the reason, and nothing of it
        // is kept beside the pictures above.
        let before = (rows("media_items").await, stored_files().await.len());
        let said = refusal(&upload(&app, &arts, name, &whole[..whole.len() - 40]).await);
        assert!(said.contains("is incomplete"), "{name}, cut short: {said}");
        assert_eq!(
            (rows("media_items").await, stored_files().await.len()),
            before,
            "{name}"
        );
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
    queue.assert_pushed_times::<MakeSize>(2);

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
    queue.assert_pushed_times::<MakeSize>(3);
    // On the queue of the sizes, which is not the one a deleted file's removal waits on.
    queue.assert_pushed_where::<MakeSize>(|job| job.job().media_id == media.id && job.queue() == "media-sizes");
    // Each is told to keep the picture's own format, to write a JPEG at WordPress's quality,
    // and to hand the result to no program outside the application.
    for pushed in queue.pushed::<MakeSize>() {
        let told = pushed.job().conversion.clone();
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
    queue.assert_pushed_times::<MakeSize>(2);
    assert!(media_of(id).await.expect("the media").generated_conversions.is_empty());

    Ok(())
}

/// Of a JPEG's segments before its first scan, the ones on the library's list are stored and
/// no other: whatever mark a segment has, and whatever it says it is.
#[laravel::test(app = queued)]
async fn of_a_jpegs_segments_only_the_ones_the_library_lists_are_stored(app: Application) -> laravel::Result<()> {
    use img_parts::jpeg::markers;

    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let plain = files::jpeg(120, 80);
    const HIDDEN: &str = "HIDDEN-IN-A-SEGMENT-NOBODY-DRAWS-WITH";

    for (what, marker, contents) in [
        (
            "a segment of a JPEG extension",
            markers::JPG7,
            HIDDEN.as_bytes().to_vec(),
        ),
        ("another", markers::JPG13, HIDDEN.as_bytes().to_vec()),
        (
            "the first of the JPEG extensions",
            markers::JPG,
            HIDDEN.as_bytes().to_vec(),
        ),
        ("an expand segment", markers::EXP, HIDDEN.as_bytes().to_vec()),
        ("a hierarchical one", markers::DHP, HIDDEN.as_bytes().to_vec()),
        (
            "a number of lines before any scan",
            markers::DNL,
            HIDDEN.as_bytes().to_vec(),
        ),
        ("a comment", markers::COM, HIDDEN.as_bytes().to_vec()),
        (
            "a camera's record",
            markers::APP1,
            [b"Exif\0\0", HIDDEN.as_bytes()].concat(),
        ),
        (
            "a list of further pictures",
            markers::APP2,
            [b"MPF\0", HIDDEN.as_bytes()].concat(),
        ),
        (
            "the plain header's extension",
            markers::APP0,
            [b"JFXX\0\x13", HIDDEN.as_bytes()].concat(),
        ),
        (
            "a segment named nearly as Adobe's",
            markers::APP14,
            [b"adobe", HIDDEN.as_bytes()].concat(),
        ),
        (
            "a segment of some program's own",
            markers::APP15,
            HIDDEN.as_bytes().to_vec(),
        ),
        ("another", markers::APP3, HIDDEN.as_bytes().to_vec()),
    ] {
        let sent = files::jpeg_with_segment(&plain, marker, &contents);
        assert!(files::holds(&sent, HIDDEN));
        // A number of lines where no scan has been yet is no JPEG to the decoder: refused whole.
        if marker == markers::DNL {
            let said = refusal(&upload(&app, &arts, "segment.jpg", &sent).await);
            assert!(said.contains("can't be read as the kind of picture"), "{what}: {said}");
            continue;
        }
        let stored = original(uploaded(&app, &arts, "segment.jpg", &sent).await).await;
        assert!(!files::holds(&stored, HIDDEN), "{what} ({marker:#x}) is stored");
        assert_eq!(stored, plain, "{what} ({marker:#x}): not the picture, byte for byte");
    }
    // The plain header's own small copy of the picture is not copied: the header is written
    // with a thumbnail of no size.
    let sent = files::jpeg_with_a_thumbnail_in_its_header(&plain, 6, 4, HIDDEN.as_bytes());
    assert!(files::holds(&sent, HIDDEN));
    let stored = original(uploaded(&app, &arts, "thumbnail.jpg", &sent).await).await;
    assert_eq!(stored, plain);
    // Adobe's record is written as its twelve bytes: what follows them in its segment is not.
    let record = b"Adobe\0\x64\0\0\0\0\x01";
    let sent = files::jpeg_with_segment(&plain, markers::APP14, &[&record[..], HIDDEN.as_bytes()].concat());
    let stored = original(uploaded(&app, &arts, "adobe.jpg", &sent).await).await;
    assert!(!files::holds(&stored, HIDDEN));
    assert_eq!(stored, files::jpeg_with_segment(&plain, markers::APP14, record));
    assert_eq!(files::pixels(&stored), files::pixels(&sent));
    // A colour profile is kept as it is. What it holds is not read.
    let profile = [b"ICC_PROFILE\0\x01\x01", PROFILE].concat();
    let sent = files::jpeg_with_segment(&plain, markers::APP2, &profile);
    let stored = original(uploaded(&app, &arts, "profile.jpg", &sent).await).await;
    assert_eq!(stored, sent);

    Ok(())
}

/// The kinds of JPEG few programs write, as real encoders write them. Each that the decoder
/// reads is stored as its picture, pixel for pixel, to the mark that ends it, with a film or a
/// second picture after it left out. The one kind no decoder here reads is refused.
#[laravel::test(app = queued)]
async fn jpegs_of_the_rarer_kinds_are_stored_as_their_picture_alone_or_refused(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let film = b"\x00\x00\x00\x18ftypmp42 SECRET-FILM of a few seconds around the photo \xff\xd9 and on";
    let gain_map = files::jpeg_with_segment(&files::jpeg(30, 20), img_parts::jpeg::markers::COM, b"SECRET-GAIN-MAP");

    for name in ["cmyk.jpg", "cmyk-progressive.jpg", "lossless.jpg"] {
        let whole = files::fixture(name);
        let pixels = files::pixels(&whole);
        for tail in [&b""[..], &film[..], &gain_map[..]] {
            let stored = original(uploaded(&app, &arts, name, &[&whole[..], tail].concat()).await).await;
            assert_eq!(
                files::pixels(&stored),
                pixels,
                "{name} with {} bytes after it",
                tail.len()
            );
            assert_eq!(stored, whole, "{name} with {} bytes after it", tail.len());
            assert!(stored.ends_with(&[0xff, 0xd9]));
        }
    }
    // Twelve bits a sample: its header is read and its picture is not decoded here, so what
    // is stored is compared byte for byte.
    let whole = files::fixture("twelve.jpg");
    let stored = original(uploaded(&app, &arts, "twelve.jpg", &[&whole[..], &film[..]].concat()).await).await;
    assert_eq!(stored, whole);
    // A photo as a phone with a bright screen writes it: a list that says a second picture
    // follows, and the second picture after the end of the first.
    let phone = files::jpeg_from_a_phone(320, 240, 1);
    let listed = files::jpeg_with_segment(
        &phone,
        img_parts::jpeg::markers::APP2,
        b"MPF\0II*\0 SECRET-LIST-OF-PICTURES",
    );
    let sent = [&listed[..], &gain_map[..]].concat();
    let stored = original(uploaded(&app, &arts, "bright.jpg", &sent).await).await;
    assert_eq!(files::pixels(&stored), files::pixels(&phone));
    assert!(stored.ends_with(&[0xff, 0xd9]) && stored.len() < listed.len());
    for secret in ["SECRET-GAIN-MAP", "SECRET-LIST-OF-PICTURES", "MPF"] {
        assert!(!files::holds(&stored, secret), "{secret}");
    }

    // Arithmetic coding: the decoder that would make its sizes doesn't read it, and neither
    // does the door.
    let said = refusal(&upload(&app, &arts, "arithmetic.jpg", &files::fixture("arithmetic.jpg")).await);
    assert!(said.contains("can't be read as the kind of picture"), "{said}");
    // A picture whose header leaves its height to a later segment is read as having none.
    let said = refusal(&upload(&app, &arts, "later.jpg", &files::jpeg_whose_height_comes_later()).await);
    assert!(said.contains("can't be read as the kind of picture"), "{said}");

    Ok(())
}

/// Of a PNG's chunks, the ones no browser draws with are left out with the notes.
#[laravel::test(app = queued)]
async fn a_pngs_chunks_that_no_browser_draws_with_are_left_out(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let plain = files::png(200, 120);

    for kind in [b"hIST", b"sBIT", b"bKGD", b"sPLT", b"tEXt", b"zzZz"] {
        let sent = files::png_with_chunk(&plain, kind, b"HIDDEN-IN-A-CHUNK");
        let stored = original(uploaded(&app, &arts, "chunk.png", &sent).await).await;
        assert_eq!(stored, plain, "{}", String::from_utf8_lossy(kind));
    }

    Ok(())
}

/// A GIF is stored up to the mark that ends it. What follows the mark is no part of it.
#[laravel::test(app = queued)]
async fn a_gif_is_stored_to_its_end_and_no_further(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let page = b"<html><body><script>alert(document.domain)</script></body></html>";

    for (what, whole) in [
        ("one frame", files::gif(20, 20)),
        ("the smallest", files::gif(1, 1)),
        ("three frames with a repeat", files::gif_of_frames(64, 48, 3)),
    ] {
        assert_eq!(whole.last(), Some(&0x3b));
        for tail in [
            &page[..],
            &files::zip()[..],
            &[0x3b][..],
            &[0x00, 0x3b, 0x21][..],
            &files::gif(8, 8)[..],
        ] {
            let stored = original(uploaded(&app, &arts, "then.gif", &[&whole[..], tail].concat()).await).await;
            assert_eq!(stored, whole, "{what}, with {} bytes after it", tail.len());
        }
        assert_eq!(
            original(uploaded(&app, &arts, "alone.gif", &whole).await).await,
            whole,
            "{what}"
        );
    }

    Ok(())
}

/// A PNG's colour profile is kept, as a browser draws the picture's colours by it, when it is
/// of a profile's size: it is stored deflated, and one of a few hundred kilobytes can say it
/// is hundreds of megabytes, which whoever opens the picture would then inflate. Such a
/// profile is left out, and the picture is taken without it.
#[laravel::test(app = queued)]
async fn a_pngs_colour_profile_is_kept_when_it_is_of_a_profiles_size(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let plain = files::png(64, 64);

    // A profile of two megabytes, as the largest that programs install are: kept, byte for byte.
    let honest: Vec<u8> = (0..2 * 1024 * 1024u32).map(|byte| (byte % 251) as u8).collect();
    let chunk = files::png_profile(&honest);
    let sent = files::png_with_chunk(&plain, b"iCCP", &chunk);
    let stored = original(uploaded(&app, &arts, "profile.png", &sent).await).await;
    assert_eq!(stored, sent, "a picture with a profile of two megabytes");
    assert!(stored.windows(chunk.len()).any(|window| window == &chunk[..]));

    // Six hundred megabytes of nothing, said in six hundred kilobytes: the picture is taken,
    // the chunk is not, and what is stored is the picture without it, byte for byte.
    let deflated = files::deflated_zeros(600);
    assert!(deflated.len() < 1024 * 1024, "{} bytes", deflated.len());
    // Made as it is, three megabytes of it inflate to three megabytes, whole and with their sum.
    let mut inflated = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::ZlibDecoder::new(&files::deflated_zeros(3)[..]),
        &mut inflated,
    )
    .expect("deflated data that inflates");
    assert!(inflated.len() == 3 * 1024 * 1024 && inflated.iter().all(|byte| *byte == 0));
    let sent = files::png_with_chunk(&plain, b"iCCP", &[&b"x\0\0"[..], &deflated].concat());
    let stored = original(uploaded(&app, &arts, "inflates.png", &sent).await).await;
    assert_eq!(stored, plain, "a picture whose profile says it is 600 MB");
    assert!(!files::holds(&stored, "iCCP"));
    // One byte over the most: left out. And what is no deflated data at all, or says another
    // method, or has no name: left out, with the picture taken.
    let over: Vec<u8> = vec![7; 4 * 1024 * 1024 + 1];
    let not_deflated = [&b"A profile\0\0"[..], &b"KEPT-COLOUR-PROFILE as it is"[..]].concat();
    let mut another_method = files::png_profile(b"a profile");
    another_method[10] = 1;
    for (name, chunk) in [
        ("over.png", files::png_profile(&over)),
        ("plain.png", not_deflated),
        ("method.png", another_method),
        ("nameless.png", files::png_profile(b"a profile")[1..9].to_vec()),
        ("empty.png", Vec::new()),
    ] {
        let sent = files::png_with_chunk(&plain, b"iCCP", &chunk);
        let stored = original(uploaded(&app, &arts, name, &sent).await).await;
        assert_eq!(stored, plain, "{name}");
    }
    // At exactly the most, it is kept.
    let most: Vec<u8> = vec![7; 4 * 1024 * 1024];
    let sent = files::png_with_chunk(&plain, b"iCCP", &files::png_profile(&most));
    let stored = original(uploaded(&app, &arts, "most.png", &sent).await).await;
    assert_eq!(stored, sent);

    // A picture has one profile. Of two, the first is kept and the second left out; and of
    // forty that each inflate to the most there may be, the first alone: every further one is
    // left out without being inflated, since a file of ten megabytes can hold two and a half
    // thousand of them, each of which would be inflated to four megabytes to learn its size.
    let first = files::png_profile(b"the first profile");
    let with_first = files::png_with_chunk(&plain, b"iCCP", &first);
    let second = files::png_with_chunk(&plain, b"iCCP", &files::png_profile(b"a second profile"));
    let both = files::png_with_chunk(&second, b"iCCP", &first);
    assert_eq!(both.windows(4).filter(|kind| kind == b"iCCP").count(), 2);
    let stored = original(uploaded(&app, &arts, "two-profiles.png", &both).await).await;
    assert_eq!(stored, with_first, "a picture with two profiles");
    let at_the_most = [&b"x\0\0"[..], &files::deflated_zeros(4)].concat();
    let mut many = files::png_with_chunk(&plain, b"iCCP", &at_the_most);
    let kept = many.clone();
    for _ in 1..40 {
        many = files::png_with_chunk(&many, b"iCCP", &at_the_most);
    }
    assert_eq!(many.windows(4).filter(|kind| kind == b"iCCP").count(), 40);
    let stored = original(uploaded(&app, &arts, "forty-profiles.png", &many).await).await;
    assert_eq!(stored, kept, "a picture with forty profiles");

    Ok(())
}
