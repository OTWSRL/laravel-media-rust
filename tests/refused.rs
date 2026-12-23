//! Uploads that must be refused, each with nothing of it stored: no item, no row in Spatie's
//! table, no file on the disk, no work queued.

mod common;

use common::files;
use common::*;
use laravel::testing::prelude::*;

#[laravel::test(app = queued)]
async fn a_type_the_library_does_not_take_is_refused(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes) in [
        ("page.html", files::html()),
        ("page.htm", files::html()),
        ("drawing.svg", files::svg()),
        ("data.xml", files::svg()),
        ("archive.zip", files::zip()),
        ("notes.txt", b"plain text".to_vec()),
        ("run.php", b"<?php echo 1;".to_vec()),
        ("run.js", b"alert(1)".to_vec()),
        ("style.css", b"body{}".to_vec()),
        ("tool.exe", b"MZ\x90\0".to_vec()),
        // A real picture under an ending the library doesn't take.
        ("photo.bmp", files::png(20, 20)),
        ("photo", files::png(20, 20)),
        ("photo.", files::png(20, 20)),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert_eq!(said, "Sorry, you are not allowed to upload this file type.", "{name}");
    }
    assert_nothing_stored().await;

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_file_whose_content_is_not_what_its_name_says_is_refused(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes) in [
        // What a browser would run, named as what it would only draw.
        ("page.jpg", files::html()),
        ("page.png", files::html()),
        ("page.gif", files::html()),
        ("page.pdf", files::html()),
        ("drawing.png", files::svg()),
        ("drawing.webp", files::svg()),
        ("script.jpg", b"alert(document.domain)".to_vec()),
        ("run.png", b"<?php system($_GET['c']);".to_vec()),
        // One kind of file under another's name: a bucket would say what the name says.
        ("photo.png", files::jpeg(20, 20)),
        ("photo.jpg", files::png(20, 20)),
        ("photo.gif", files::png(20, 20)),
        ("photo.webp", files::gif(20, 20)),
        ("paper.pdf", files::png(20, 20)),
        ("paper.docx", files::zip()),
        ("paper.docx", files::pdf()),
        ("sound.mp3", files::wav()),
        ("sound.wav", files::pdf()),
        ("film.mp4", files::wav()),
        ("archive.xlsx", files::docx()),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(
            said.contains("is not the type of file its name says it is"),
            "{name}: {said}"
        );
    }
    assert_nothing_stored().await;

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_name_with_two_endings_or_with_no_name_is_refused(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let photo = files::jpeg(20, 20);

    for name in [
        "shell.php.jpg",
        "shell.PhP.jpg",
        "page.html.jpg",
        "drawing.svg.jpg",
        "photo.png.jpg",
        "photo.jpg.jpg",
        "run.phtml.x.jpg",
    ] {
        let said = refusal(&upload(&app, &arts, name, &photo).await);
        assert!(said.contains("has two endings in its name"), "{name}: {said}");
    }
    for name in [".jpg", "..jpg"] {
        let said = refusal(&upload(&app, &arts, name, &photo).await);
        assert!(said.contains("has no name the library can keep"), "{name}: {said}");
    }
    assert_nothing_stored().await;

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_name_with_folders_in_it_never_becomes_a_path(app: Application) -> laravel::Result<()> {
    let disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let photo = files::jpeg(20, 20);

    // The framework hands on what follows the last slash of a name, so no folder reaches the
    // library: the file is taken under the name that is left, in the item's own folder.
    for (sent, kept) in [
        ("../../etc/escape.jpg", "escape.jpg"),
        ("..\\..\\windows\\escape.jpg", "escape.jpg"),
        ("/var/www/html/escape.jpg", "escape.jpg"),
        ("a/b/c/%2e%2e%2fescape.jpg", "2e-2e-2fescape.jpg"),
    ] {
        let id = uploaded(&app, &arts, sent, &photo).await;
        let media = media_of(id).await.expect("the media");
        assert_eq!(media.file_name, kept, "{sent}");
        assert!(
            media.original_path.starts_with(&format!("{}/", media.id))
                && media.original_path.ends_with(&format!("/{kept}")),
            "{sent} is stored at {}",
            media.original_path
        );
        assert_eq!(media.original_path.split('/').count(), 3, "{}", media.original_path);
        disk.assert_exists(&media.original_path).await;
    }
    // What is left of a name that was only folders is no name.
    for sent in ["../..", "..", "a/..", "/"] {
        let refused = upload(&app, &arts, sent, &photo).await;
        assert_eq!(refused.status().as_u16(), 422, "{sent:?}: {}", refused.text());
    }
    // Nothing lies outside an item's own folder.
    for path in stored_files().await {
        assert!(
            path.split('/')
                .next()
                .is_some_and(|folder| folder.parse::<u64>().is_ok()),
            "{path}"
        );
        assert!(!path.contains(".."), "{path}");
    }
    assert_eq!(rows("media_items").await, 4);

    Ok(())
}

/// The host, taking files of up to a hundred thousand bytes.
fn small() -> Application {
    bare()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("MEDIA_MAX_FILE_SIZE", "100000")
        .create()
}

#[laravel::test(app = small)]
async fn a_file_over_the_limit_and_an_empty_one_are_refused(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    // The upload screen says the limit the application set.
    let screen = page(&app, &arts, "/admin/media/new").await;
    assert_eq!(screen["uploads"]["max_bytes"], 100_000);

    // A PDF one byte over: the admin measures it and refuses, before the library is asked.
    let mut over = files::pdf();
    over.resize(100_001, b'\n');
    let refused = upload(&app, &arts, "long.pdf", &over).await;
    assert_eq!(refused.status().as_u16(), 413, "{}", refused.text());
    // Far over: more than the route reads at all.
    let mut far = files::pdf();
    far.resize(400_000, b'\n');
    assert_eq!(upload(&app, &arts, "longer.pdf", &far).await.status().as_u16(), 413);
    // An empty file.
    let said = refusal(&upload(&app, &arts, "empty.pdf", b"").await);
    assert!(said.contains("is empty"), "{said}");
    assert_nothing_stored().await;

    // At the limit, to the byte, it is taken.
    let mut most = files::pdf();
    most.resize(100_000, b'\n');
    uploaded(&app, &arts, "most.pdf", &most).await;

    Ok(())
}

/// The host, taking pictures of up to ten thousand pixels.
fn few_pixels() -> Application {
    bare()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("MEDIA_MAX_PIXELS", "10000")
        .create()
}

#[laravel::test(app = few_pixels)]
async fn a_picture_over_the_pixel_limit_is_refused(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes) in [
        ("wide.jpg", files::jpeg(101, 100)),
        ("wide.png", files::png(200, 51)),
        ("wide.gif", files::gif(101, 100)),
        ("wide.webp", files::webp(1, 10_001)),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(said.contains("is too large a picture"), "{name}: {said}");
    }
    assert_nothing_stored().await;
    // Ten thousand pixels exactly are taken.
    uploaded(&app, &arts, "fits.png", &files::png(100, 100)).await;

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_picture_whose_header_claims_more_than_any_worker_could_hold_is_refused(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    // A few hundred bytes that claim four hundred million pixels, and one side past any picture's.
    for (width, height) in [(20_000, 20_000), (40_000, 10), (10, 40_000), (6_325, 6_325)] {
        let said = refusal(&upload(&app, &arts, "claims.png", &files::png_claiming(width, height)).await);
        assert!(said.contains("is too large a picture"), "{width} by {height}: {said}");
    }
    let said = refusal(&upload(&app, &arts, "nothing.png", &files::png_claiming(0, 10)).await);
    assert!(said.contains("can't be read as the kind of picture"), "{said}");
    assert_nothing_stored().await;

    Ok(())
}

#[laravel::test(app = queued)]
async fn a_file_that_is_two_things_at_once_is_refused_or_stored_as_the_picture_alone(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    // A page that begins as a picture begins: a picture by its first bytes and by its name,
    // and no picture by its structure. Refused, whichever of the two it is named as.
    for (name, bytes) in [
        ("both.gif", files::page_that_begins_as_a_gif()),
        ("both.jpg", files::page_that_begins_as_a_jpeg()),
        ("both.png", files::page_that_begins_as_a_png()),
        ("both.html", files::page_that_begins_as_a_gif()),
        // A GIF with a whole first picture and a page after it: its header says nothing
        // against it, and its blocks, walked to the end, do.
        ("later.gif", files::gif_that_turns_into_a_page()),
        ("short.gif", files::gif_cut_short()),
    ] {
        let refused = upload(&app, &arts, name, &bytes).await;
        assert_eq!(refused.status().as_u16(), 422, "{name}: {}", refused.text());
    }
    // An archive named as the picture it also is, or the other way round.
    let said = refusal(&upload(&app, &arts, "both.zip", &files::png_then_an_archive()).await);
    assert_eq!(said, "Sorry, you are not allowed to upload this file type.");
    assert_nothing_stored().await;

    // A whole picture with an archive after its end is stored as the picture and nothing
    // else: what is written is the picture's own parts, and the archive is not among them.
    let both = files::png_then_an_archive();
    assert!(files::holds(&both, "index.html"));
    let id = uploaded(&app, &arts, "both.png", &both).await;
    let media = media_of(id).await.expect("the media");
    let stored = stored_bytes(&media.original_path).await;
    assert!(!files::holds(&stored, "index.html") && !files::holds(&stored, "PK\u{3}\u{4}"));
    assert!(
        stored.ends_with(b"IEND\xae\x42\x60\x82"),
        "something follows the picture's end"
    );
    assert_eq!(
        stored,
        files::png(200, 120),
        "the stored file is the picture, byte for byte"
    );
    // The same for a WebP.
    let id = uploaded(&app, &arts, "both.webp", &files::webp_then_an_archive()).await;
    let stored = stored_bytes(&media_of(id).await.expect("the media").original_path).await;
    assert!(!files::holds(&stored, "index.html") && !files::holds(&stored, "PK\u{3}\u{4}"));
    assert_eq!(stored, files::webp(120, 80));
    // And for a JPEG, which is cut off at the mark that ends its picture.
    let both = files::jpeg_then_an_archive();
    assert!(files::holds(&both, "index.html"));
    let id = uploaded(&app, &arts, "both.jpg", &both).await;
    let stored = stored_bytes(&media_of(id).await.expect("the media").original_path).await;
    assert!(!files::holds(&stored, "index.html") && !files::holds(&stored, "PK\u{3}\u{4}"));
    assert!(stored.ends_with(&[0xff, 0xd9]));
    assert_eq!(files::pixels(&stored), files::pixels(&files::jpeg(120, 80)));

    Ok(())
}

/// The framework writes a form's files to the copy's temporary folder as they arrive. With the
/// library installed, the one address that takes a file is the library's, and there only from
/// someone who may upload: nobody else can have a copy store anything.
#[laravel::test(app = queued)]
async fn only_someone_who_may_upload_has_a_copy_take_a_file(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let file = || laravel::http::client::Attachment::from_data(vec![b'a'; 200_000], "notes.pdf");

    // A stranger: at the sign-in address, the form is given up at what a form's text needs;
    // at the address for uploads, nothing of it is read.
    app.post("/admin/login").attach("file", file()).await.assert_status(413);
    app.post("/admin/login")
        .header("sec-fetch-site", "cross-site")
        .attach("file", file())
        .await
        .assert_status(413);
    app.post("/admin/media/upload")
        .attach("file", file())
        .await
        .assert_redirect_to("/admin/login");
    // Someone signed in who may not upload, at either.
    for name in ["Cy", "Sue"] {
        let cookies = enter(&app, name).await;
        app.post("/admin/media/upload")
            .with_cookies_from(&cookies)
            .attach("file", file())
            .await
            .assert_forbidden();
        app.post("/admin/media/bulk")
            .with_cookies_from(&cookies)
            .attach("file", file())
            .await
            .assert_status(413);
    }
    assert_nothing_stored().await;

    Ok(())
}
