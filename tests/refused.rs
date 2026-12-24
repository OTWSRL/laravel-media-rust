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
    // Under the 64 kB that the sign-in and a list's action state as their limit: a longer form is
    // the framework's to refuse there, by its length, in front of the admin (413).
    let file = || laravel::http::client::Attachment::from_data(vec![b'a'; 50_000], "notes.pdf");

    // At an address that was not made for files, a form with a file in it is answered from its
    // headers, whoever sends it and whatever it says of where it comes from: the admin takes
    // no such form there (415). The sign-in, a list's action, the address a new record is
    // sent to.
    let cy = enter(&app, "Cy").await;
    for path in ["/admin/login", "/admin/media/bulk", "/admin/media"] {
        app.post(path).attach("file", file()).await.assert_status(415);
        app.post(path)
            .header("sec-fetch-site", "cross-site")
            .attach("file", file())
            .await
            .assert_status(415);
        app.post(path)
            .with_cookies_from(&cy)
            .attach("file", file())
            .await
            .assert_status(415);
    }
    // The same address with a slash after it, which the router reads as the address for uploads,
    // is none of the admin's: nobody's file is taken there, someone's who may upload included.
    let art = enter(&app, "Art").await;
    for cookies in [None, Some(&cy), Some(&art)] {
        let form = app.post("/admin/media/upload/").attach("file", file());
        let answer = match cookies {
            Some(cookies) => form.with_cookies_from(cookies).await,
            None => form.await,
        };
        answer.assert_status(404);
    }
    // At the address for uploads: a stranger whose form proves nothing about where it comes from
    // is refused before anything of it is read, with a browser's word that it comes from
    // elsewhere and with a token that is nobody's. (The test's own client says `same-origin`
    // unless it is told what to say.)
    let path = "/admin/media/upload";
    app.post(path)
        .header("sec-fetch-site", "cross-site")
        .attach("file", file())
        .await
        .assert_forbidden();
    app.post(path)
        .header("sec-fetch-site", "none")
        .header("x-csrf-token", "made-up")
        .attach("file", file())
        .await
        .assert_forbidden();
    // A stranger whose browser says the form comes from this site is sent to sign in.
    app.post(path)
        .attach("file", file())
        .await
        .assert_redirect_to("/admin/login");
    // Someone signed in who may not upload.
    for name in ["Cy", "Sue"] {
        let cookies = enter(&app, name).await;
        app.post(path)
            .with_cookies_from(&cookies)
            .attach("file", file())
            .await
            .assert_forbidden();
    }
    assert_nothing_stored().await;

    Ok(())
}

fn a_million_pixels() -> Application {
    bare()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("MEDIA_MAX_PIXELS", "1000000")
        .create()
}

/// A worker holds a picture decoded, and how much that is depends on more than its pixels: a
/// picture of sixteen bits a channel takes twice what one of eight does. The door holds every
/// picture to four bytes for each pixel the library takes.
#[laravel::test(app = a_million_pixels)]
async fn a_picture_that_takes_more_memory_decoded_than_its_pixels_may_is_refused(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes, takes) in [
        // A million pixels of sixteen bits for each of four channels: eight megabytes.
        ("deep.png", files::png_of_sixteen_bits(1000, 1000, true), "7.6 MB"),
        // The same of three channels: six.
        (
            "deep-opaque.png",
            files::png_of_sixteen_bits(1000, 1000, false),
            "5.7 MB",
        ),
        // One row over half the pixels.
        ("just-over.png", files::png_of_sixteen_bits(1000, 501, true), "3.8 MB"),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(
            said.contains("for the depth of its colours") && said.contains(&format!("it takes {takes}")),
            "{name}: {said}"
        );
        assert!(
            said.contains("at most 3.8 MB are taken") && said.contains("16 bits"),
            "{name}: {said}"
        );
    }
    assert_nothing_stored().await;

    // Taken: the same million pixels at eight bits a channel, half of them at sixteen, and
    // two thirds of them at sixteen without what shows through. Each is stored as it was sent.
    for (name, bytes) in [
        ("shallow.png", files::png_that_shows_through(1000, 1000)),
        ("half.png", files::png_of_sixteen_bits(1000, 500, true)),
        ("two-thirds.png", files::png_of_sixteen_bits(1000, 666, false)),
    ] {
        let id = uploaded(&app, &arts, name, &bytes).await;
        let stored = stored_bytes(&media_of(id).await.expect("the media").original_path).await;
        assert_eq!(stored, bytes, "{name}");
    }

    Ok(())
}

/// The same at the limit a site starts with, by the picture a reviewer sent: 6324 by 6324 of
/// sixteen bits and four channels, which a worker of 256 MB was killed by. A header is all the
/// door reads, so a header is all these files truly hold.
#[laravel::test(app = queued)]
async fn at_the_default_limit_forty_megapixels_of_sixteen_bits_are_refused_and_of_eight_taken(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let no_rows = [0x78, 0x9c, 0x03, 0, 0, 0, 0, 0x01];

    let said = refusal(
        &upload(
            &app,
            &arts,
            "deep.png",
            &files::png_with_data(6324, 6324, 16, 6, &no_rows),
        )
        .await,
    );
    assert!(
        said.contains("it takes 305 MB") && said.contains("at most 152 MB are taken"),
        "{said}"
    );
    // Sixteen bits and three channels: 229 MB.
    let said = refusal(
        &upload(
            &app,
            &arts,
            "deep.png",
            &files::png_with_data(6324, 6324, 16, 2, &no_rows),
        )
        .await,
    );
    assert!(said.contains("it takes 228 MB"), "{said}");
    assert_nothing_stored().await;

    uploaded(
        &app,
        &arts,
        "shallow.png",
        &files::png_with_data(6324, 6324, 8, 6, &no_rows),
    )
    .await;
    uploaded(
        &app,
        &arts,
        "half.png",
        &files::png_with_data(6324, 3162, 16, 6, &no_rows),
    )
    .await;
    assert_eq!(rows("media_items").await, 2);

    Ok(())
}

/// A JPEG is stored up to the mark that ends its picture. One whose end can't be found has no
/// such place: its file was cut short, or a part that follows its first scan says it is longer
/// than what is left of the file, and whatever lies behind that length, an end mark, a page, an
/// archive, can't be told from the picture. It is refused, with the reason, and nothing of it
/// is kept.
#[laravel::test(app = queued)]
async fn a_jpeg_whose_end_cant_be_found_is_refused(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let whole = files::fixture("cmyk.jpg");
    assert!(whole.ends_with(&[0xff, 0xd9]));
    let picture = &whole[..whole.len() - 2];
    let page = &b"<html><script>alert(document.domain)</script>"[..];
    let archive = files::zip();
    let end = &[0xff, 0xd9][..];

    for (name, bytes) in [
        // A comment after the scan that says it is 65,535 bytes long, then a page, the end
        // mark, and an archive.
        (
            "long-comment.jpg",
            [picture, &[0xff, 0xfe, 0xff, 0xff], page, end, &archive].concat(),
        ),
        // The same from every kind of part that says its own length: an application's, a
        // table, a further scan's header.
        (
            "long-record.jpg",
            [picture, &[0xff, 0xe1, 0xff, 0xff], page, end, &archive].concat(),
        ),
        (
            "long-table.jpg",
            [picture, &[0xff, 0xc4, 0xff, 0xff], page, end, &archive].concat(),
        ),
        (
            "long-scan.jpg",
            [picture, &[0xff, 0xda, 0xff, 0xff], page, end, &archive].concat(),
        ),
        // A part that says a length of none.
        ("no-length.jpg", [picture, &[0xff, 0xfe, 0x00, 0x01], end].concat()),
        // The end mark left out: an archive in its place, a page, nothing.
        ("no-end-archive.jpg", [picture, &archive[..]].concat()),
        ("no-end-page.jpg", [picture, page].concat()),
        ("no-end.jpg", picture.to_vec()),
        ("half.jpg", whole[..whole.len() / 2].to_vec()),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(
            said.contains("is incomplete") && said.contains("save it again"),
            "{name}: {said}"
        );
    }
    assert_nothing_stored().await;

    // A picture of each kind that real programs write is taken as it was, to its end mark:
    // one scan, several, restart marks, grey, four colours, lossless, twelve bits.
    for name in [
        "progressive.jpg",
        "restarts.jpg",
        "progressive-restarts.jpg",
        "grey.jpg",
        "cmyk.jpg",
        "cmyk-progressive.jpg",
        "lossless.jpg",
        "twelve.jpg",
    ] {
        let sent = files::fixture(name);
        let id = uploaded(&app, &arts, name, &sent).await;
        let stored = stored_bytes(&media_of(id).await.expect("the media").original_path).await;
        assert_eq!(stored, sent, "{name}");
        assert!(stored.ends_with(end), "{name}");
    }
    // And a photo with a second picture after its end, or a film, is stored as the photo.
    let photo = files::jpeg(120, 80);
    for tail in [&files::jpeg(40, 40)[..], &b"\x00\x00\x00\x18ftypmp42 a film"[..]] {
        let id = uploaded(&app, &arts, "photo.jpg", &[&photo[..], tail].concat()).await;
        let stored = stored_bytes(&media_of(id).await.expect("the media").original_path).await;
        assert_eq!(files::pixels(&stored), files::pixels(&photo));
        assert!(stored.ends_with(end) && stored.len() <= photo.len());
    }

    Ok(())
}

/// The older Word, Excel and PowerPoint documents are compound files, and one is known by the
/// class written on its root entry: a document as a real program writes it is taken as it was
/// sent, and a compound file of another class, or a file that is no compound file, is refused
/// under a document's name.
#[laravel::test(app = queued)]
async fn an_older_office_document_is_known_by_the_class_on_its_root_entry(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    // A few words written by macOS's own converter.
    let words = files::fixture("words.doc");
    assert_eq!(files::with_the_class(&words, files::WORDS_CLASS), words);

    for (name, bytes) in [
        ("installer.doc", files::with_the_class(&words, files::INSTALLERS_CLASS)),
        ("no-class.doc", files::with_the_class(&words, [0; 16])),
        ("words.xls", words.clone()),
        ("words.ppt", words.clone()),
        ("archive.doc", files::docx()),
        ("page.doc", files::html()),
        ("short.doc", words[..600].to_vec()),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(
            said.contains("is not the type of file its name says it is"),
            "{name}: {said}"
        );
    }
    assert_nothing_stored().await;

    let id = uploaded(&app, &arts, "words.doc", &words).await;
    let media = media_of(id).await.expect("the media");
    assert_eq!(stored_bytes(&media.original_path).await, words);
    assert_eq!(item(id).await.expect("the item").mime_type, "application/msword");

    Ok(())
}

/// The host, told that its worker has ImageMagick, taking pictures of a hundred thousand pixels.
fn every_frame_is_resized() -> Application {
    bare()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("MEDIA_IMAGEMAGICK", "true")
        .with_env("MEDIA_MAX_PIXELS", "100000")
        .create()
}

/// Where the worker resizes a GIF and a WebP, it hands them to a program that opens every
/// frame. So there the frames together are held to the limit one picture is held to.
#[laravel::test(app = every_frame_is_resized)]
async fn a_moving_picture_is_held_to_the_limit_for_all_its_frames_where_the_worker_resizes_it(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for (name, bytes, frames) in [
        ("moving.gif", files::gif_of_frames(100, 100, 11), 11),
        ("moving.webp", files::webp_of_frames(100, 100, 11), 11),
        // A megabyte that is sixty frames of twenty-five million pixels each.
        ("sixty.gif", files::gif_of_frames(5000, 5000, 60), 60),
        // The same sixty frames behind a screen of 300 by 200: a frame says its own size, and
        // the program that opens every frame sets aside what each one says.
        (
            "small-screen.gif",
            files::gif_whose_frames_say((300, 200), (5000, 5000), 60),
            60,
        ),
        // One frame that says more than the limit, behind a screen within it.
        (
            "one-frame.gif",
            files::gif_whose_frames_say((100, 100), (400, 300), 1),
            1,
        ),
        // A WebP likewise: three frames within the limit by its canvas, each saying 400 by 300.
        (
            "small-canvas.webp",
            files::webp_whose_frames_say(100, 100, (400, 300), 3),
            3,
        ),
        // Frames smaller than the screen are each counted as the screen: eleven are over.
        (
            "small-frames.gif",
            files::gif_whose_frames_say((100, 100), (10, 10), 11),
            11,
        ),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(
            said.contains("is too large") && (frames == 60 || said.contains(&format!("its {frames} frames"))),
            "{name}: {said}"
        );
    }
    assert_nothing_stored().await;

    // Ten frames of ten thousand pixels are a hundred thousand: taken, each with its sizes queued.
    let id = uploaded(&app, &arts, "moving.gif", &files::gif_of_frames(100, 100, 10)).await;
    assert_eq!(media_of(id).await.expect("the media").collection_name, "file");
    let id = uploaded(&app, &arts, "wide.gif", &files::gif_of_frames(400, 200, 1)).await;
    assert_eq!(media_of(id).await.expect("the media").collection_name, "medium");
    uploaded(&app, &arts, "moving.webp", &files::webp_of_frames(100, 100, 10)).await;
    // Ten small frames behind a screen of ten thousand pixels: a hundred thousand, taken.
    uploaded(
        &app,
        &arts,
        "small-frames.gif",
        &files::gif_whose_frames_say((100, 100), (10, 10), 10),
    )
    .await;

    Ok(())
}

/// Where the worker resizes no such picture, nothing opens its frames: it is taken by its
/// screen alone, kept as it is, and no work is queued for it.
#[laravel::test(app = queued)]
async fn a_moving_picture_the_worker_never_opens_is_taken_by_its_screen_alone(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let sixty = files::gif_of_frames(5000, 5000, 60);
    assert!(sixty.len() < 2 * 1024 * 1024);

    let id = uploaded(&app, &arts, "sixty.gif", &sixty).await;

    let media = media_of(id).await.expect("the media");
    assert_eq!(stored_bytes(&media.original_path).await, sixty);
    assert_eq!(rows("jobs").await, 0);
    // The same behind a small screen, where each frame says a size of its own.
    let behind = files::gif_whose_frames_say((300, 200), (5000, 5000), 60);
    let id = uploaded(&app, &arts, "small-screen.gif", &behind).await;
    assert_eq!(
        stored_bytes(&media_of(id).await.expect("the media").original_path).await,
        behind
    );
    assert_eq!(rows("jobs").await, 0);
    // One frame over the limit for a screen is refused here too.
    let said = refusal(&upload(&app, &arts, "screen.gif", &files::gif_of_frames(6325, 6325, 1)).await);
    assert!(said.contains("is too large a picture"), "{said}");

    Ok(())
}

/// An office document that is a ZIP is taken when it is laid out as that kind of document. One
/// entry under a document's folder, or an entry that names a type, makes no archive a document.
#[laravel::test(app = queued)]
async fn an_archive_given_a_documents_name_and_one_of_its_entries_is_refused(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let text = "application/vnd.oasis.opendocument.text";

    for (name, bytes) in [
        ("paper.docx", files::archive_with_an_entry("word/x")),
        ("paper.docx", files::archive_with_an_entry("word/document.xml")),
        ("paper.docx", files::archive_with_an_entry("[Content_Types].xml")),
        // The part that names the types, and something in the right folder, and no main part.
        (
            "paper.docx",
            files::archive_with_two_entries("[Content_Types].xml", "word/x"),
        ),
        (
            "sheet.xlsx",
            files::archive_with_two_entries("[Content_Types].xml", "xl/styles.xml"),
        ),
        (
            "slides.pptx",
            files::archive_with_two_entries("[Content_Types].xml", "ppt/x"),
        ),
        ("sheet.xlsx", files::archive_with_an_entry("xl/x")),
        ("sheet.xlsx", files::office("word/document.xml")),
        ("slides.pptx", files::archive_with_an_entry("ppt/x")),
        ("slides.ppsx", files::archive_with_an_entry("ppt/presentation.xml")),
        // The type's name packed, or with a byte more, or a spreadsheet's under a text's ending.
        ("text.odt", files::archive_naming_a_type(text, false)),
        ("text.odt", files::archive_naming_a_type(&format!("{text} "), true)),
        (
            "text.odt",
            files::archive_naming_a_type("application/vnd.oasis.opendocument.spreadsheet", true),
        ),
        ("sheet.ods", files::odt()),
    ] {
        let said = refusal(&upload(&app, &arts, name, &bytes).await);
        assert!(
            said.contains("is not the type of file its name says it is"),
            "{name}: {said}"
        );
    }
    assert_nothing_stored().await;

    // Documents as the programs that write them lay them out are taken, as they were sent.
    for (name, bytes) in [
        ("paper.docx", files::docx()),
        ("sheet.xlsx", files::office("xl/workbook.xml")),
        ("slides.pptx", files::office("ppt/presentation.xml")),
        ("show.ppsx", files::office("ppt/presentation.xml")),
        ("text.odt", files::odt()),
    ] {
        let id = uploaded(&app, &arts, name, &bytes).await;
        let stored = stored_bytes(&media_of(id).await.expect("the media").original_path).await;
        assert_eq!(stored, bytes, "{name}");
    }

    Ok(())
}

/// The library's own rule that whoever uploads holds `upload_files` is asked before a file is
/// looked at, whatever let the request this far: a contributor who reaches the library's door
/// past the admin's is refused as someone who may not upload, and not told what their file is.
#[laravel::test(app = queued)]
async fn the_librarys_own_door_refuses_who_may_not_upload_before_it_looks_at_the_file(
    app: Application,
) -> laravel::Result<()> {
    use laravel::http::client::Attachment;

    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let send = async |session: &laravel::testing::TestResponse, name: &str, bytes: Vec<u8>| {
        app.post("/admin/direct/file")
            .with_cookies_from(session)
            .attach("file", Attachment::from_data(bytes, name))
            .await
    };

    for name in ["Cy", "Sue"] {
        let theirs = enter(&app, name).await;
        // A page under a picture's name: the door would say so to whoever may upload.
        let refused = send(&theirs, "page.png", files::html()).await;
        assert_eq!(refused.status().as_u16(), 403, "{name}: {}", refused.text());
        let refused = send(&theirs, "fine.png", files::png(20, 20)).await;
        assert_eq!(refused.status().as_u16(), 403, "{name}: {}", refused.text());
    }
    assert_nothing_stored().await;
    // The control: an author is answered by the door itself, at the same address.
    let arts = enter(&app, "Art").await;
    let looked = send(&arts, "page.png", files::html()).await;
    assert!(looked.text().starts_with("refused"), "{}", looked.text());
    let taken = send(&arts, "fine.png", files::png(20, 20)).await;
    assert_eq!(taken.text(), "taken");
    assert_eq!(rows("media_items").await, 1);

    Ok(())
}

/// The host, told to take pictures of a hundred million pixels.
fn more_than_the_worker_decodes() -> Application {
    bare()
        .with_env("QUEUE_CONNECTION", "database")
        .with_env("MEDIA_MAX_PIXELS", "100000000")
        .create()
}

/// Spatie's library decodes no picture of more than sixty-four million pixels. A picture over
/// that would be taken and never get a size, so the door takes none, whatever it is told.
#[laravel::test(app = more_than_the_worker_decodes)]
async fn no_picture_is_taken_that_the_workers_own_decoder_refuses(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let no_rows = [0x78, 0x9c, 0x03, 0, 0, 0, 0, 0x01];

    let said = refusal(
        &upload(
            &app,
            &arts,
            "over.png",
            &files::png_with_data(8001, 8000, 8, 2, &no_rows),
        )
        .await,
    );
    assert!(said.contains("at most 64 megapixels are taken"), "{said}");
    assert_nothing_stored().await;
    uploaded(&app, &arts, "at.png", &files::png_with_data(8000, 8000, 8, 2, &no_rows)).await;

    Ok(())
}

/// Spatie's provider comes along with this package. It serves the two files of its own upload
/// component, which nothing here uses, and the addresses that component would send files to
/// are not mounted: there is one door for a file, and it is the library's.
#[laravel::test(app = queued)]
async fn spaties_own_upload_addresses_are_not_mounted(app: Application) -> laravel::Result<()> {
    use laravel::http::client::Attachment;

    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    for session in [None, Some(&arts)] {
        let mut sent = app
            .post("/media-library/uploads")
            .attach("file", Attachment::from_data(files::png(20, 20), "photo.png"));
        let mut removed = app.delete("/media-library/uploads/1");
        if let Some(session) = session {
            sent = sent.with_cookies_from(session);
            removed = removed.with_cookies_from(session);
        }
        assert_eq!(sent.await.status().as_u16(), 404);
        assert_eq!(removed.await.status().as_u16(), 404);
    }
    assert_nothing_stored().await;
    assert_eq!(rows("temporary_uploads").await, 0);
    // What the README says is served, is: to anyone.
    for file in ["uploads.js", "uploads.css"] {
        app.get(format!("/vendor/media-library/{file}")).await.assert_ok();
    }

    Ok(())
}
