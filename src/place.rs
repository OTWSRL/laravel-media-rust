//! The places the library keeps its files in, when an administrator chose them on the Media
//! Settings screen, and how Spatie's media library is told of them.
//!
//! Spatie's library writes a disk's name into each file's record and asks for the disk by that
//! name ever after. It lets an application answer both questions itself, through a
//! `DiskProvider`: which name a new file gets, and which disk a name stands for. So a file
//! stored in the place with the key 7 is recorded under `media-storage-7`, and that name is
//! turned into a disk, built from the place's row, each time it is asked for. A file recorded
//! under a disk of the application's own configuration is found there as before.
//!
//! The rows are read from the database once for a request or a job, and nothing of them is
//! kept between two: a change an administrator saves is what the next request reads, in every
//! copy of the application and in every worker.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use laravel::config::filesystems::S3Disk;
use laravel::context::Context;
use laravel::model::model;
use laravel::storage::Disk;
use laravel::time::{Timestamp, ToSpan};
use otwdesign_admin::Admin;
use serde::{Deserialize, Serialize};
use spatie_medialibrary::{DiskProvider, Error, Media, ResolvedDisk};

use crate::reach::{self, Refused, Rules};

/// The name the library asks Spatie's for when it adds a file: no disk is called this, and the
/// provider answers with the disk of the place new files go to.
pub(crate) const NEW_FILES: &str = "media-library";

/// The same for the smaller sizes of a picture.
pub(crate) const NEW_SIZES: &str = "media-library-sizes";

/// What a place's name in Spatie's records begins with; its key follows.
const PINNED: &str = "media-storage-";

/// The framework's disk that is this server's own, served by the application itself.
pub(crate) const THIS_SERVER: &str = "public";

/// A row's `kind` for this server's disk, and for a bucket.
pub(crate) const DISK: &str = "disk";
pub(crate) const BUCKET: &str = "bucket";

/// A row's `service` for Amazon S3, and for another service that speaks S3.
pub(crate) const AMAZON: &str = "amazon";
pub(crate) const OTHER: &str = "other";

/// How many places are kept at most. Each bucket's address is named in the admin's content
/// security policy, which is a header of every page.
pub(crate) const MOST: usize = 12;

/// One place files are kept in.
#[model(table = "media_storage")]
pub(crate) struct Place {
    pub(crate) id: i64,
    pub(crate) kind: String,
    pub(crate) service: String,
    pub(crate) bucket: String,
    pub(crate) region: String,
    pub(crate) endpoint: String,
    pub(crate) path_style: bool,
    pub(crate) folder: String,
    pub(crate) public_url: String,
    pub(crate) served_from: String,
    /// The access key and its secret, encrypted. Never shown, never logged.
    #[serde(skip)]
    pub(crate) keys: String,
    /// Whether new files go here: `Some(true)`, or nothing. The table lets one row say so.
    pub(crate) current: Option<bool>,
    pub(crate) since: Option<Timestamp>,
    pub(crate) created_at: Timestamp,
    pub(crate) updated_at: Timestamp,
}

/// What a bucket is, without what it is reached with: enough to build its disk, and what its
/// keys are bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Bucket {
    pub(crate) service: String,
    pub(crate) bucket: String,
    pub(crate) region: String,
    pub(crate) endpoint: String,
    pub(crate) path_style: bool,
    pub(crate) folder: String,
    pub(crate) public_url: String,
}

impl Bucket {
    /// What the keys of this bucket open, as they are bound to it: the service, where it is,
    /// and the bucket. Keys saved for one are never used for another.
    fn opens(&self) -> String {
        format!("{}|{}|{}|{}", self.service, self.endpoint, self.region, self.bucket)
    }

    /// The address the storage client connects to for this bucket, as the client itself puts
    /// it together: with the bucket in front of the host's name unless it is in the path.
    pub(crate) fn connects_to(&self, rules: &Rules) -> Result<reach::Address, Refused> {
        if self.service == AMAZON {
            let host = if self.path_style {
                format!("https://s3.{}.amazonaws.com", self.region)
            } else {
                format!("https://{}.s3.{}.amazonaws.com", self.bucket, self.region)
            };

            return reach::service(&host, rules);
        }
        let service = reach::service(&self.endpoint, rules)?;
        if self.path_style || service.trusted {
            return Ok(service);
        }
        let scheme = service.origin.split("://").next().unwrap_or("https");

        reach::service(&format!("{scheme}://{}.{}", self.bucket, service.host), rules)
    }
}

/// A bucket's access key and its secret, as they are encrypted into a row.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Keys {
    pub(crate) id: String,
    pub(crate) secret: String,
    /// What they open: see [`Bucket::opens`].
    opens: String,
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Keys { .. }")
    }
}

impl Keys {
    /// The keys `id` and `secret`, for `bucket` and for no other.
    pub(crate) fn of(id: &str, secret: &str, bucket: &Bucket) -> Self {
        Self {
            id: id.to_owned(),
            secret: secret.to_owned(),
            opens: bucket.opens(),
        }
    }

    /// The keys as a row keeps them: encrypted with the application's key, by the framework.
    pub(crate) fn sealed(&self) -> laravel::Result<String> {
        laravel::crypt::encrypt(self)
    }

    /// The access key's last four characters, behind dots: what a screen shows of it.
    pub(crate) fn masked(&self) -> String {
        let shown: String = self
            .id
            .chars()
            .rev()
            .take(if self.id.chars().count() >= 12 { 4 } else { 0 })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        format!("••••••••{shown}")
    }
}

impl Place {
    /// The name Spatie's library records a file of this place under.
    pub(crate) fn pinned(&self) -> String {
        if self.kind == DISK {
            THIS_SERVER.to_owned()
        } else {
            format!("{PINNED}{}", self.id)
        }
    }

    pub(crate) fn takes_new_files(&self) -> bool {
        self.current == Some(true)
    }

    pub(crate) fn is_bucket(&self) -> bool {
        self.kind == BUCKET
    }

    /// The bucket this row describes.
    pub(crate) fn as_bucket(&self) -> Bucket {
        Bucket {
            service: self.service.clone(),
            bucket: self.bucket.clone(),
            region: self.region.clone(),
            endpoint: self.endpoint.clone(),
            path_style: self.path_style,
            folder: self.folder.clone(),
            public_url: self.public_url.clone(),
        }
    }

    /// The bucket's keys, when they can be read with the application's key as it is now, and
    /// were saved for this bucket. `None` after the application's key was changed, and for a
    /// row whose bucket or service was changed from outside the screen.
    pub(crate) fn opened(&self) -> Option<Keys> {
        let keys: Keys = laravel::crypt::decrypt(&self.keys).ok()?;

        (keys.opens == self.as_bucket().opens()).then_some(keys)
    }
}

/// The key of the place a recorded disk's name stands for, when it is one of this module's.
fn pinned_key(name: &str) -> Option<i64> {
    let key = name.strip_prefix(PINNED)?;
    let plain =
        !key.is_empty() && key.len() <= 18 && key.bytes().all(|byte| byte.is_ascii_digit()) && !key.starts_with('0');

    plain.then(|| key.parse().ok()).flatten()
}

/// How long a connection to a bucket may take to open, and how long one attempt at a request.
/// The second covers sending a part of a file, which is 8 MiB at most.
const CONNECT_SECONDS: i64 = 5;
const ATTEMPT_SECONDS: i64 = 120;

/// The disk of `bucket`, built from its settings. It connects to nothing until it is used.
///
/// Without keys the disk is given ones that open nothing. It then still writes its files'
/// addresses, which need no key, and every request it sends is refused by the service: it is
/// never left to look for keys of the machine's own.
pub(crate) fn disk_of(bucket: &Bucket, keys: Option<&Keys>, attempt_seconds: i64) -> laravel::Result<Disk> {
    let mut disk = S3Disk::new(&bucket.bucket, &bucket.region)
        .prefix(&bucket.folder)
        .connect_timeout(CONNECT_SECONDS.seconds())
        .timeout(attempt_seconds.seconds());
    disk = match keys {
        Some(keys) => disk.credentials(&keys.id, &keys.secret),
        None => disk.credentials("unreadable", "unreadable"),
    };
    if bucket.service != AMAZON {
        disk = disk.endpoint(&bucket.endpoint);
    }
    if bucket.path_style {
        disk = disk.path_style();
    }
    if !bucket.public_url.is_empty() {
        disk = disk.public_url(&bucket.public_url);
    }

    laravel::storage::build(disk)
}

/// Where the files of `disk` are served from: the address of the folder they lie in, as the
/// disk itself writes a file's address.
pub(crate) async fn served_from(disk: &Disk) -> laravel::Result<String> {
    let address = disk.url("x").await?;

    Ok(address.strip_suffix('x').unwrap_or(&address).to_owned())
}

/// Whether the application was built to keep files in a bucket at all: with the framework's
/// `s3` feature.
pub(crate) fn takes_buckets() -> bool {
    laravel::storage::build(S3Disk::new("bucket", "us-east-1").credentials("none", "none")).is_ok()
}

/// Every place, as the database holds them now, with the disks built of them so far.
#[derive(Debug, Default)]
pub(crate) struct Places {
    rows: Vec<Place>,
    built: Mutex<BTreeMap<i64, Disk>>,
}

impl Places {
    pub(crate) fn rows(&self) -> &[Place] {
        &self.rows
    }

    pub(crate) fn find(&self, id: i64) -> Option<&Place> {
        self.rows.iter().find(|place| place.id == id)
    }

    /// The place new files go to, or `None` where the environment decides.
    pub(crate) fn current(&self) -> Option<&Place> {
        self.rows.iter().find(|place| place.takes_new_files())
    }

    /// The disk of the bucket `place`, built once for a request.
    fn disk(&self, place: &Place) -> laravel::Result<Disk> {
        let mut built = self.built.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(disk) = built.get(&place.id) {
            return Ok(disk.clone());
        }
        let disk = disk_of(&place.as_bucket(), place.opened().as_ref(), ATTEMPT_SECONDS)?;
        built.insert(place.id, disk.clone());

        Ok(disk)
    }
}

/// Tells the admin where the pictures of each bucket come from, so that its pages may load
/// them. The admin keeps what it was told for as long as the process runs, and telling it
/// again costs a look at a list. `starting` is whether the application is still starting:
/// what is named then is part of the policy from the first page on.
async fn name_picture_sources(rows: &[Place], starting: bool) -> laravel::Result<()> {
    if !rows.iter().any(Place::is_bucket) {
        return Ok(());
    }
    let admin = laravel::resolve::<Admin>().await?;
    for place in rows
        .iter()
        .filter(|place| place.is_bucket() && !place.served_from.is_empty())
    {
        let named = if starting {
            admin.pictures_from(&place.served_from)
        } else {
            admin.pictures_also_from(&place.served_from)
        };
        if let Err(why) = named {
            tracing::debug!(place = %place.id, reason = %why, "Media: a storage's address can't be named to the admin");
        }
    }

    Ok(())
}

/// The places, read once for a request or a job however many of its parts ask: one query.
#[laravel::once]
pub(crate) async fn places() -> laravel::Result<Arc<Places>> {
    let rows: Vec<Place> = Place::query().order_by(Place::id.asc()).get().await?;
    name_picture_sources(&rows, false).await?;

    Ok(Arc::new(Places {
        rows,
        built: Mutex::default(),
    }))
}

/// Names the picture sources of the places saved so far, when the application starts: a page
/// answered before any request read the places then already names them. A database that can't
/// be read yet, as before its first migration, stops nothing.
pub(crate) async fn name_saved_picture_sources() {
    let read = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let rows: Vec<Place> = Place::query().get().await?;

        name_picture_sources(&rows, true).await
    })
    .await;
    match read {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(reason = %error, "Media: the saved storage could not be read at start"),
        Err(_) => tracing::debug!("Media: the saved storage was not read at start: the database took too long"),
    }
}

/// Why a file can't be stored in the place new files go to, as an administrator is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unusable {
    /// The keys can't be read with the application's key as it is now.
    KeysUnreadable,
    /// The bucket's address now leads somewhere it may not.
    Address(Refused),
}

impl Unusable {
    pub(crate) const fn said(self) -> &'static str {
        match self {
            Self::KeysUnreadable => {
                "The file was not stored: the keys of the library's storage can't be read. The application's key \
                 (APP_KEY) was changed after they were saved. An administrator can type the keys again under Media \
                 Settings."
            }
            Self::Address(_) => {
                "The file was not stored: the address of the library's storage no longer leads to the internet. An \
                 administrator can look at it under Media Settings."
            }
        }
    }
}

/// Whether the bucket `id` may be connected to at this moment: its keys can be read, and its
/// address still stands for the public internet. Looked up once for a request or a job.
#[laravel::once]
pub(crate) async fn usable(id: i64) -> laravel::Result<Result<(), Unusable>> {
    let places = places().await?;
    let Some(place) = places.find(id).filter(|place| place.is_bucket()) else {
        return Ok(Ok(()));
    };
    if place.opened().is_none() {
        return Ok(Err(Unusable::KeysUnreadable));
    }
    let rules = Rules::of_application();
    let address = match place.as_bucket().connects_to(&rules) {
        Ok(address) => address,
        Err(why) => return Ok(Err(Unusable::Address(why))),
    };

    Ok(reach::addresses(&address, &rules)
        .await
        .map(|_| ())
        .map_err(Unusable::Address))
}

/// The application's own answer about disks, when it has one: asked for every disk that is not
/// one of this package's places.
#[derive(Clone, Default)]
pub(crate) struct Theirs(pub(crate) Option<Arc<dyn DiskProvider>>);

fn framework(error: laravel::Error) -> Error {
    Error::from(error)
}

/// The disk a recorded name stands for: a place's, built from its row, or one of the
/// application's own.
async fn resolved(name: &str, theirs: &Theirs) -> Result<ResolvedDisk, Error> {
    let Some(key) = pinned_key(name) else {
        return match &theirs.0 {
            Some(theirs) => theirs.resolve(name).await,
            None => Ok(ResolvedDisk::new(laravel::storage::disk(name)?)),
        };
    };
    let places = places().await.map_err(framework)?;
    let Some(place) = places.find(key).filter(|place| place.is_bucket()) else {
        return Err(Error::Invalid(format!(
            "the storage `{name}` that holds this file is no longer among the library's places"
        )));
    };
    // A worker's job connects to what it asks for. A page only writes addresses, and looks
    // nothing up; the requests that store and remove ask for themselves.
    if !Context::current().is_some_and(|context| context.is_request())
        && let Err(why) = usable(key).await.map_err(framework)?
    {
        return Err(Error::Invalid(format!(
            "the storage `{name}` is not connected to: {why:?}"
        )));
    }

    Ok(ResolvedDisk::new(places.disk(place).map_err(framework)?))
}

/// What Spatie's library asks about disks: see the module's own words.
pub(crate) struct Disks {
    /// The disk, and the disk of sizes, that the environment names.
    pub(crate) disk: String,
    pub(crate) sizes_disk: Option<String>,
    pub(crate) theirs: Theirs,
}

impl DiskProvider for Disks {
    fn pin<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<String, Error>> {
        Box::pin(async move {
            if name != NEW_FILES && name != NEW_SIZES {
                return match &self.theirs.0 {
                    Some(theirs) => theirs.pin(name).await,
                    None => Ok(name.to_owned()),
                };
            }
            let places = places().await.map_err(framework)?;
            if let Some(place) = places.current() {
                return Ok(place.pinned());
            }
            // Nothing was chosen on the screen: the environment decides, as it always did.
            let named = match (name == NEW_SIZES, &self.sizes_disk) {
                (true, Some(sizes)) => sizes,
                _ => &self.disk,
            };
            match &self.theirs.0 {
                Some(theirs) => theirs.pin(named).await,
                None => Ok(named.clone()),
            }
        })
    }

    fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<ResolvedDisk, Error>> {
        Box::pin(resolved(name, &self.theirs))
    }
}

/// Removes exactly the files `media` names, each from the disk it is recorded on, as Spatie's
/// own remover of exact files does for disks of the configuration.
pub(crate) async fn remove_files(media: &Media) -> laravel::Result<()> {
    let theirs = laravel::resolve::<Theirs>().await?;
    let mut files = vec![(&media.disk, &media.original_path)];
    files.extend(
        media
            .generated_conversions
            .values()
            .map(|path| (&media.conversions_disk, path)),
    );
    files.extend(
        media
            .responsive_images
            .values()
            .flatten()
            .map(|image| (&media.conversions_disk, &image.path)),
    );
    files.sort();
    files.dedup();
    for (disk, path) in files {
        if let Some(key) = pinned_key(disk)
            && let Err(why) = usable(key).await?
        {
            return Err(laravel::Error::msg(format!(
                "the files of a deleted item are left in the storage `{disk}`, which is not connected to: {why:?}"
            )));
        }
        let resolved = resolved(disk, &theirs).await?;
        let path = match &resolved.prefix {
            Some(prefix) => format!("{}/{path}", prefix.trim_matches('/')),
            None => path.clone(),
        };
        resolved.disk.delete(&path).await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket() -> Bucket {
        Bucket {
            service: OTHER.to_owned(),
            bucket: "files".to_owned(),
            region: "us-east-1".to_owned(),
            endpoint: "https://storage.example.com".to_owned(),
            path_style: false,
            folder: "site".to_owned(),
            public_url: String::new(),
        }
    }

    #[test]
    fn a_recorded_name_is_a_places_key_only_when_written_as_this_module_writes_it() {
        assert_eq!(pinned_key("media-storage-7"), Some(7));
        assert_eq!(pinned_key("media-storage-120"), Some(120));
        for other in [
            "public",
            "s3",
            "media-storage-",
            "media-storage-0",
            "media-storage-07",
            "media-storage--7",
            "media-storage-+7",
            "media-storage-7 ",
            "media-storage-7/..",
            "media-storage-٧",
            "media-storage-1000000000000000000",
            "Media-Storage-7",
            " media-storage-7",
            NEW_FILES,
            NEW_SIZES,
        ] {
            assert_eq!(pinned_key(other), None, "{other:?}");
        }
    }

    #[test]
    fn the_address_connected_to_has_the_bucket_in_front_unless_it_is_in_the_path() {
        let rules = Rules::default();
        let mut bucket = bucket();
        assert_eq!(bucket.connects_to(&rules).unwrap().host, "files.storage.example.com");
        bucket.path_style = true;
        assert_eq!(bucket.connects_to(&rules).unwrap().host, "storage.example.com");
        bucket.service = AMAZON.to_owned();
        bucket.region = "eu-west-1".to_owned();
        assert_eq!(bucket.connects_to(&rules).unwrap().host, "s3.eu-west-1.amazonaws.com");
        bucket.path_style = false;
        assert_eq!(
            bucket.connects_to(&rules).unwrap().host,
            "files.s3.eu-west-1.amazonaws.com"
        );
    }

    #[test]
    fn a_service_of_the_operators_own_is_connected_to_as_it_was_named() {
        let rules = Rules::read("http://minio:9000", "").unwrap();
        let mut bucket = bucket();
        bucket.endpoint = "http://minio:9000".to_owned();
        let address = bucket.connects_to(&rules).unwrap();

        assert!(address.trusted);
        assert_eq!(address.origin, "http://minio:9000");
    }

    #[test]
    fn keys_show_their_last_four_characters_and_never_themselves() {
        let keys = Keys::of(
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            &bucket(),
        );

        assert_eq!(keys.masked(), "••••••••MPLE");
        assert_eq!(format!("{keys:?}"), "Keys { .. }");
        // A short key would be shown almost whole: none of it is.
        assert_eq!(Keys::of("short", "secret", &bucket()).masked(), "••••••••");
    }
}
