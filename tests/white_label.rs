//! The package under another company's name: nothing an application's database keeps or a screen
//! shows says whose it was. The company is named in the crate's own name and its admin's, in the
//! README and in the notices, and nowhere in what the code writes.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::files;
use common::*;
use laravel::testing::prelude::*;

/// The names the two crates are imported by. Rust code can't refer to a crate without one.
const CRATES: [&str; 2] = ["otwdesign_admin", "otwdesign_media"];

/// A company's name at the start of a word, in any case: `otw_media_items`, `OTW Admin`.
/// A word that only contains the letters, as `notwithstanding` does, is not one.
fn names_the_company(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    for name in ["otw", "bytebunch"] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(name) {
            let at = from + at;
            let before = lower[..at].chars().next_back();
            if !before.is_some_and(|letter| letter.is_ascii_alphabetic()) {
                let start = lower[..at].char_indices().rev().nth(30).map_or(0, |(index, _)| index);
                let end = lower[at..]
                    .char_indices()
                    .nth(40)
                    .map_or(lower.len(), |(index, _)| at + index);
                return Some(lower[start..end].to_owned());
            }
            from = at + name.len();
        }
    }
    None
}

/// A header's value as it is read for a name. Of a cookie that is set, its own name and what
/// follows its value are read, and its value is not: that is encrypted or random text, new
/// with every answer, which spells any three letters once in some dozens of runs.
fn without_a_cookies_value<'a>(header: &str, value: &'a str) -> std::borrow::Cow<'a, str> {
    if !header.eq_ignore_ascii_case("set-cookie") {
        return value.into();
    }
    let (cookie, rest) = value.split_once(';').unwrap_or((value, ""));
    let name = cookie.split_once('=').map_or(cookie, |(name, _)| name);

    format!("{name}=;{rest}").into()
}

fn files_under(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display())) {
        let path = entry.expect("an entry of the folder").path();
        if path.is_dir() {
            files_under(&path, found);
        } else {
            found.push(path);
        }
    }
}

fn shipped(folder: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    files_under(&Path::new(env!("CARGO_MANIFEST_DIR")).join(folder), &mut found);
    assert!(!found.is_empty(), "`{folder}` holds no file");
    found
}

#[test]
fn a_cookies_value_is_not_read_for_a_name_and_the_rest_of_it_is() {
    let set = "XSRF-TOKEN=jc29otwlfze5; Path=/; SameSite=Lax";
    assert_eq!(
        without_a_cookies_value("Set-Cookie", set),
        "XSRF-TOKEN=; Path=/; SameSite=Lax"
    );
    assert_eq!(names_the_company(&without_a_cookies_value("set-cookie", set)), None);
    // A cookie named for the company, or set for a path of its, is still found.
    assert!(names_the_company(&without_a_cookies_value("set-cookie", "otw_session=x; Path=/")).is_some());
    assert!(names_the_company(&without_a_cookies_value("set-cookie", "s=x; Path=/otw")).is_some());
    // Any other header is read whole.
    assert!(names_the_company(&without_a_cookies_value("x-powered-by", "9otw")).is_some());
}

#[test]
fn the_rule_for_a_companys_name_reads_words_not_letters() {
    for named in ["update otw_media_items set", "OTW Admin", "key='otw_x'", "ByteBunch"] {
        assert!(names_the_company(named).is_some(), "`{named}` passed");
    }
    for plain in ["notwithstanding the above", "media_items", "two"] {
        assert_eq!(names_the_company(plain), None, "`{plain}` was taken for a name");
    }
}

#[test]
fn nothing_a_database_keeps_names_the_company() {
    // `migrate` writes a migration's file name into the application's database, and the file
    // names the table and its indexes.
    for file in shipped("database/migrations") {
        let name = file.file_name().expect("a file's name").to_string_lossy().into_owned();
        assert_eq!(names_the_company(&name), None, "the migration {name}");
        let text = fs::read_to_string(&file).expect("a migration");
        assert_eq!(names_the_company(&text), None, "{name} names the company");
    }
}

#[test]
fn the_source_names_the_company_in_the_names_of_the_two_crates_alone() {
    // What the code writes into a database, a bucket, a queue, a log or a page is written in
    // its own lines, and its comments are what the crate's documentation shows. Every line is
    // read, without the two crates' names.
    for file in shipped("src") {
        let text = fs::read_to_string(&file).expect("a source file");
        for line in text.lines().map(str::trim) {
            let mut read = line.to_owned();
            for name in CRATES {
                read = read.replace(name, "");
            }
            assert_eq!(names_the_company(&read), None, "{}: {line}", file.display());
        }
    }
}

/// The usual application, with its admin under another name.
fn renamed() -> Application {
    bare().with_env("ADMIN_NAME", "Gloo Desk").create()
}

#[laravel::test(app = renamed)]
async fn what_a_site_under_another_name_shows_keeps_and_stores_names_that_name_and_no_other(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Eve", "editor").await?;
    let eves = enter(&app, "Eve").await;
    let taken = upload(&app, &eves, "A Photo.jpg", &files::jpeg_from_a_phone(640, 480, 6)).await;
    assert_eq!(names_the_company(&taken.text()), None);
    let id: i64 = taken.json()["row"]["id"].as_str().unwrap().parse().unwrap();
    let refused = upload(&app, &eves, "page.html", &files::html()).await;
    assert_eq!(names_the_company(&refused.text()), None);

    for path in [
        "/admin/media".to_owned(),
        "/admin/media?mode=list&s=photo&filter[kind]=image".to_owned(),
        "/admin/media/new".to_owned(),
        format!("/admin/media/{id}/edit"),
        "/admin/media/pick".to_owned(),
        "/admin/media/0/edit".to_owned(),
        "/admin/roles".to_owned(),
    ] {
        let answered = app.get(&path).with_cookies_from(&eves).await;
        let shown = answered.text();
        if !path.ends_with("/pick") {
            assert!(shown.contains("Gloo Desk"), "{path} doesn't say the name");
        }
        assert_eq!(names_the_company(&shown), None, "{path}");
        // No header of the answer either, the policy that names where pictures come from included.
        for (name, value) in answered.headers() {
            let line = format!(
                "{name}: {}",
                without_a_cookies_value(name.as_str(), value.to_str().unwrap_or_default())
            );
            assert_eq!(names_the_company(&line), None, "{path}");
        }
    }

    // What the database keeps: the item, Spatie's row with the paths of the file and its sizes,
    // and the names of the capabilities.
    let kept = item(id).await.expect("the item");
    let media = media_of(id).await.expect("the media");
    let stored = format!(
        "{} {} {} {} {}",
        kept.file_name,
        kept.title,
        kept.mime_type,
        serde_json::to_string(&media)?,
        [
            otwdesign_media::capability::UPLOAD_FILES,
            otwdesign_media::capability::EDIT_OTHERS_MEDIA,
            otwdesign_media::capability::DELETE_OTHERS_MEDIA,
            otwdesign_media::OWNER,
            otwdesign_media::TABLE,
        ]
        .join(" ")
    );
    assert_eq!(names_the_company(&stored), None);
    // What the disk keeps: each file's path, and each file.
    let paths = stored_files().await;
    assert_eq!(paths.len(), 3, "{paths:?}");
    for path in paths {
        assert_eq!(names_the_company(&path), None);
        let bytes = stored_bytes(&path).await;
        assert!(!files::holds(&bytes, "otw") && !files::holds(&bytes, "OTW"), "{path}");
    }

    Ok(())
}
