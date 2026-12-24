//! What an application sets of Spatie's media library for itself: what it hands to this package is
//! used, and what it sets where this package would replace it stops the application.

mod common;

use common::files;
use common::*;
use laravel::testing::prelude::*;
use spatie_medialibrary::{Media, MediaLibrary, PathGenerator};

/// An application's own answer to where a file lies in a disk: a folder for a tenant.
struct Tenants;

impl PathGenerator for Tenants {
    fn directory(&self, media: &Media) -> String {
        format!("tenant-7/{}", media.id)
    }
}

fn handed_over() -> Application {
    host(otwdesign_media::service_provider::<Account>().path_generator(Tenants)).create()
}

/// A generator that is handed over decides where every file goes, the sizes too.
#[laravel::test(app = handed_over)]
async fn a_path_generator_that_is_handed_over_decides_where_files_go(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;

    let id = uploaded(&app, &arts, "a photo.png", &files::png(400, 300)).await;

    let media = media_of(id).await.expect("the media");
    let stored = stored_files().await;
    // The picture, its thumbnail and its medium size.
    assert_eq!(stored.len(), 3, "{stored:?}");
    let folder = format!("tenant-7/{}/", media.id);
    assert!(stored.iter().all(|file| file.starts_with(&folder)), "{stored:?}");

    Ok(())
}

/// What an application is told when it starts that set the library up with `configure`.
async fn told_at_start(configure: impl Fn(&mut MediaLibrary) + Send + Sync + 'static) -> Result<(), String> {
    let app = host(otwdesign_media::service_provider::<Account>().library(configure)).create();

    app.boot().await.map_err(|error| format!("{error:#}"))
}

/// Set inside `.library(..)`, where Spatie's own documents set one, a generator would be replaced
/// by this package's, and every file would go to Spatie's default folders: the application does
/// not start, and says what was set and where to hand it over. What an application may set there
/// does not stop it.
#[tokio::test]
async fn an_application_whose_path_generator_would_be_replaced_does_not_start() {
    let told = told_at_start(|library| {
        library.path_generator(Tenants);
    })
    .await
    .expect_err("the application started");
    assert!(
        told.contains("`library.path_generator(..)`")
            && told.contains("`otwdesign_media::service_provider().path_generator(..)`"),
        "{told}"
    );

    told_at_start(|library| {
        library.register_conversion("Article", spatie_medialibrary::Conversion::new("card").width(600));
    })
    .await
    .expect("the application starts with a conversion of its own");
}
