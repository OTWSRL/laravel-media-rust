//! Two storages on one machine, for the tests that move files from one to the other: `public`, which new files go
//! to while the screen's "This server's disk" is chosen, and `archive`, which the environment names.

use laravel::config::filesystems::{DiskConfig, LocalDisk};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::storage::FakeDisk;
use laravel::testing::prelude::*;
use serde_json::Value;
use spatie_medialibrary::Media;

use super::{bare, media_of};

/// The host with the two storages, and a worker's queue in the database.
pub fn two_storages() -> Application {
    with_two_storages(bare()).create()
}

pub fn with_two_storages(host: ApplicationBuilder) -> ApplicationBuilder {
    host.with_env("QUEUE_CONNECTION", "database")
        .with_env("MEDIA_DISK", "archive")
        .with_config(|config, _| {
            let folder = LocalDisk::new("storage/app/archive").mount("/archive").public();
            config
                .filesystems
                .disks
                .insert("archive".to_owned(), DiskConfig::Local(folder));
        })
}

/// The two storages' folders, for as long as they are kept.
pub struct Folders {
    _public: FakeDisk,
    _archive: FakeDisk,
}

pub fn folders() -> laravel::Result<Folders> {
    Ok(Folders {
        _public: laravel::storage::fake("public")?,
        _archive: laravel::storage::fake("archive")?,
    })
}

/// Has new files go to `public`, as "This server's disk" on the Media Settings screen does, or hands the choice
/// back to the environment, which names `archive`. The key of the screen's place.
pub async fn new_files_go_to_public(chosen: bool) -> laravel::Result<i64> {
    let place = || db::table("media_storage").filter(db::col("kind").eq("disk"));
    let now = laravel::now().timestamp();
    if place().count().await? == 0 {
        db::table("media_storage")
            .insert(db::values! {
                kind: "disk",
                service: "",
                bucket: "",
                region: "",
                endpoint: "",
                path_style: false,
                folder: "",
                public_url: "",
                served_from: "",
                keys: "",
                used: true,
                what: "disk",
                created_at: now,
                updated_at: now,
            })
            .await?;
    }
    place()
        .update(db::values! { current: chosen.then_some(true), updated_at: now })
        .await?;

    Ok(place().value::<i64>("id").await?.expect("the place"))
}

/// Every file at `disk`, in order.
pub async fn at(disk: &str) -> Vec<String> {
    use futures_util::TryStreamExt;

    let disk = laravel::storage::disk(disk).expect("a disk");
    let mut files: Vec<String> = disk.all_files("").try_collect().await.expect("a listing");
    files.sort();

    files
}

pub async fn bytes_at(disk: &str, path: &str) -> Vec<u8> {
    laravel::storage::disk(disk)
        .expect("a disk")
        .get(path)
        .await
        .unwrap_or_else(|error| panic!("{path} at {disk}: {error}"))
        .to_vec()
}

/// What the record of the item `id` says of its files at other places.
pub async fn elsewhere(id: i64) -> Option<Value> {
    media_of(id)
        .await
        .expect("the record")
        .attributes
        .get("files_elsewhere")
        .cloned()
}

/// The files of `media`: its own first, then its sizes.
pub fn paths(media: &Media) -> Vec<String> {
    let mut paths = vec![media.original_path.clone()];
    paths.extend(media.generated_conversions.values().cloned());
    paths.sort();

    paths
}
