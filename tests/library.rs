//! The library as other packages' forms and the application's own pages read it: the file behind
//! an id, through the admin, and many files in one go. The form here is a package's that knows
//! nothing of this one.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use laravel::prelude::Request;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_admin::{
    Access, Action, Column, Field, Invalid, Library, ListQuery, Listing, RegistersAdmin, Resource, Values,
};
use serde_json::{Value, json};

/// One record with a picture and a file of the admin's library.
#[derive(Clone, Default)]
struct Cover(Arc<Mutex<Values>>);

impl Cover {
    fn holds(&self, key: &str) -> String {
        self.0.lock().unwrap().get(key).cloned().unwrap_or_default()
    }
}

impl Resource for Cover {
    fn slug(&self) -> &str {
        "cover"
    }

    fn label(&self) -> &str {
        "Cover"
    }

    fn capability(&self, _: Action<'_>) -> &str {
        "access_admin"
    }

    fn columns(&self) -> Vec<Column> {
        vec![Column::new("name", "Name")]
    }

    fn editable(&self) -> bool {
        true
    }

    async fn list(&self, _: &Request, _: &ListQuery) -> laravel::Result<Listing> {
        Ok(Listing::default())
    }

    async fn fields(&self, request: &Request, _: Option<&str>) -> laravel::Result<Vec<Field>> {
        let library = match Access::of(request) {
            Some(access) => Library::of(&access).await?,
            None => None,
        };
        let mut fields = Vec::new();
        if let Some(library) = library {
            for mut field in [
                Field::attachment("picture", "Picture").pictures(),
                Field::attachment("file", "File"),
            ] {
                if let Some(file) = library.attachment(request, &self.holds(&field.key)).await? {
                    field = field.shows(file);
                }
                fields.push(field);
            }
        }

        Ok(fields)
    }

    async fn find(&self, _: &Request, _: &str) -> laravel::Result<Option<Values>> {
        Ok(Some(Values::from([
            ("picture".to_owned(), self.holds("picture")),
            ("file".to_owned(), self.holds("file")),
        ])))
    }

    async fn update(&self, _: &Request, _: &str, values: &Values) -> laravel::Result<Option<Result<(), Invalid>>> {
        self.0.lock().unwrap().extend(values.clone());

        Ok(Some(Ok(())))
    }
}

/// The host with the package, and the record's own screen beside it.
fn with_a_cover() -> (Application, Cover) {
    let cover = Cover::default();
    let registered = cover.clone();
    let app = bare()
        .with_services(move |app| {
            app.admin().resource(registered.clone());
        })
        .create();

    (app, cover)
}

async fn fields(app: &Application, session: &TestResponse) -> Value {
    page(app, session, "/admin/cover/1/edit").await["fields"].clone()
}

/// Saves the record, and answers with what is wrong with it by field: `null` when it was saved.
async fn save(app: &Application, session: &TestResponse, picture: &str, file: &str) -> Value {
    let saved = app
        .put("/admin/cover/1/edit")
        .with_cookies_from(session)
        .form([("values[picture]", picture), ("values[file]", file)])
        .await;
    saved.assert_redirect();
    let errors = page(app, &saved, "/admin/cover/1/edit").await["errors"].clone();

    if errors.as_object().is_some_and(serde_json::Map::is_empty) {
        Value::Null
    } else {
        errors
    }
}

#[laravel::test]
async fn a_form_of_another_package_keeps_a_file_of_the_library() -> laravel::Result<()> {
    let (app, cover) = with_a_cover();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        people().await?;
        let eves = enter(&app, "Eve").await;
        let picture = uploaded(&app, &eves, "beach.png", &files::png(320, 200)).await;
        let paper = uploaded(&app, &eves, "terms.pdf", &files::pdf()).await;
        let (picture, paper) = (picture.to_string(), paper.to_string());

        // Neither chosen, and then each of its kind.
        assert_eq!(fields(&app, &eves).await[0].get("attachment"), None);
        assert_eq!(save(&app, &eves, &picture, &paper).await, Value::Null);
        assert_eq!(
            (cover.holds("picture"), cover.holds("file")),
            (picture.clone(), paper.clone())
        );
        let shown = fields(&app, &eves).await;
        assert_eq!(shown[0]["attachment"]["title"], "beach");
        assert_eq!(shown[0]["attachment"]["picture"], true);
        assert_eq!(
            (&shown[0]["attachment"]["width"], &shown[0]["attachment"]["height"]),
            (&json!(320), &json!(200))
        );
        assert_eq!(shown[1]["attachment"]["name"], "terms.pdf");
        assert_eq!(shown[1]["attachment"]["picture"], false);

        // A paper is no picture, and what names no item is no file, however it is written.
        for wrong in [paper.as_str(), "999999", "0", "-1", "+1", "01", "1 1", "1.0", "x"] {
            assert_eq!(
                save(&app, &eves, wrong, &paper).await,
                json!({ "picture": "Choose a picture for Picture from the library." }),
                "{wrong}"
            );
        }
        assert_eq!(cover.holds("picture"), picture);

        // Deleted: the form has nothing to show there, and still the other.
        bulk(&app, &eves, "delete", &[picture.parse().unwrap()])
            .await
            .assert_redirect();
        let shown = fields(&app, &eves).await;
        assert_eq!(shown[0].get("attachment"), None);
        assert_eq!(shown[1]["attachment"]["name"], "terms.pdf");
        // Its id is never another file's.
        let next = uploaded(&app, &eves, "next.png", &files::png(8, 8)).await;
        assert_ne!(next.to_string(), picture);
        assert_eq!(fields(&app, &eves).await[0].get("attachment"), None);

        // Someone who may not upload may not see the library, and has neither field.
        let sues = enter(&app, "Sue").await;
        assert_eq!(fields(&app, &sues).await, json!([]));

        Ok(())
    })
    .await
}

/// A file is there while its item is, also when no address can be written for it: a form that
/// heard "none" would be saved without it, and the storage may come back.
#[laravel::test]
async fn a_file_that_cant_be_reached_is_shown_by_its_name_and_kept() -> laravel::Result<()> {
    let (app, cover) = with_a_cover();
    app.scope(async || {
        let _disk = laravel::storage::fake("public")?;
        people().await?;
        let eves = enter(&app, "Eve").await;
        let item = uploaded(&app, &eves, "far.png", &files::png(8, 8)).await;
        let id = item.to_string();
        assert_eq!(save(&app, &eves, &id, "").await, Value::Null);

        // Kept in a storage that is not among the library's, as a restored database can say.
        kept_on(item, "media-storage-999").await?;
        let shown = fields(&app, &eves).await[0]["attachment"].clone();
        assert_eq!(
            (&shown["url"], &shown["name"], &shown["picture"]),
            (&json!(""), &json!("far.png"), &json!(true))
        );
        // The site's own pages have nothing to show of it.
        assert_eq!(otwdesign_media::attachment(item).await?, None);
        assert!(otwdesign_media::attachments(&[item]).await?.is_empty());
        assert_eq!(save(&app, &eves, &id, "").await, Value::Null);
        assert_eq!(cover.holds("picture"), id);

        // Back again, and so is the picture.
        kept_on(item, "public").await?;
        assert_ne!(fields(&app, &eves).await[0]["attachment"]["url"], "");

        Ok(())
    })
    .await
}

#[laravel::test(app = create)]
async fn a_page_of_the_site_reads_the_files_of_a_list_in_one_go(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let eves = enter(&app, "Eve").await;
    let beach = uploaded(&app, &eves, "beach.png", &files::png(320, 200)).await;
    let terms = uploaded(&app, &eves, "terms.pdf", &files::pdf()).await;
    let gone = uploaded(&app, &eves, "gone.png", &files::png(8, 8)).await;
    bulk(&app, &eves, "delete", &[gone]).await.assert_redirect();

    let files = otwdesign_media::attachments(&[terms, gone, beach, terms, 0, -5]).await?;
    assert_eq!(files.keys().copied().collect::<Vec<_>>(), [beach, terms]);
    // The admin's own function answers the same, for a package that doesn't know which library there is.
    let asked = Library::for_visitors(&[terms, gone, beach, terms, 0, -5]).await?;
    assert_eq!(asked, files);
    // Each is what the reading of one says.
    for id in [beach, terms] {
        assert_eq!(files.get(&id), otwdesign_media::attachment(id).await?.as_ref());
    }
    let shown = &files[&beach];
    assert_eq!(
        (shown.title.as_str(), shown.width, shown.height),
        ("beach", Some(320), Some(200))
    );
    assert!(shown.sizes.iter().any(|size| size.name == "thumbnail"), "{shown:?}");
    assert_eq!(otwdesign_media::attachment(gone).await?, None);

    Ok(())
}

/// What the chooser of a field that takes a picture is sent.
#[laravel::test(app = create)]
async fn the_chooser_of_a_field_of_pictures_lists_the_images(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let eves = enter(&app, "Eve").await;
    uploaded(&app, &eves, "terms.pdf", &files::pdf()).await;
    let pick = async || {
        let read = app
            .get("/admin/media/pick?pictures=1&filter[kind]=document")
            .with_cookies_from(&eves)
            .await;
        read.assert_ok();

        read.json()
    };

    // No image yet: none is listed, and not the paper.
    assert_eq!(titles(&pick().await), Vec::<String>::new());
    uploaded(&app, &eves, "beach.png", &files::png(8, 8)).await;
    let read = pick().await;
    assert_eq!((titles(&read), &read["total"]), (vec!["beach".to_owned()], &json!(1)));
    // The choice of a kind is not the person's to make there; that of a month is.
    assert_eq!(read["filters"].as_array().map(Vec::len), Some(1));
    assert_eq!(read["filters"][0]["key"], "month");

    Ok(())
}
