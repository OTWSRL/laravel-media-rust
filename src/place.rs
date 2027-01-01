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
use laravel::config::filesystems::{DiskConfig, S3Disk};
use laravel::context::Context;
use laravel::db;
use laravel::model::{Model, model};
use laravel::storage::Disk;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use spatie_medialibrary::{DiskProvider, Error, Media, MediaLibrary, ResolvedDisk};

use crate::MediaConfig;
use crate::closed;
use crate::elsewhere::{self, Elsewhere};
use crate::reach::{self, Refused, Rules};
use crate::said::Hidden;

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

/// How many places are kept at most. Every upload reads them all, and so does every page that
/// shows a file kept in one.
pub(crate) const MOST: usize = 12;

/// The table the places are kept in.
pub(crate) const TABLE: &str = "media_storage";

/// What the row of this server's disk says it is, in the column that says each place once.
pub(crate) const WHAT_THE_DISK_IS: &str = "disk";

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
    /// Whether nobody opens its files without a signed address: see [`crate::standing`].
    pub(crate) private: bool,
    /// The access key and its secret, encrypted. Never shown, never logged.
    #[serde(skip)]
    pub(crate) keys: String,
    /// Whether new files go here: `Some(true)`, or nothing. The table lets one row say so.
    pub(crate) current: Option<bool>,
    pub(crate) since: Option<Timestamp>,
    /// Whether new files ever went here. Such a place may hold files, and is not removed until they were moved
    /// away.
    pub(crate) used: bool,
    /// What the place is, said once: [`Bucket::what`], or [`WHAT_THE_DISK_IS`]. The table
    /// keeps it unique.
    pub(crate) what: String,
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
    pub(crate) private: bool,
}

impl Bucket {
    /// What the keys of this bucket open, as they are bound to it: the service, where it is,
    /// and the bucket. Keys saved for one are never used for another.
    fn opens(&self) -> String {
        format!("{}|{}|{}|{}", self.service, self.endpoint, self.region, self.bucket)
    }

    /// What this bucket is, said once, as the table keeps it unique: the service's address, the
    /// bucket and the folder, with a space between them, which none of the three can hold. In
    /// lowercase, so that every database compares it alike: two folders that differ only in
    /// capitals are one place here.
    pub(crate) fn what(&self) -> String {
        let service = if self.service == AMAZON {
            AMAZON
        } else {
            self.endpoint.as_str()
        };

        format!("{service} {} {}", self.bucket, self.folder).to_lowercase()
    }

    /// The address the storage client connects to for this bucket, as the client itself puts
    /// it together: with the bucket in front of the host's name unless it is in the path.
    ///
    /// A service whoever runs the application named as their own is connected to at the address
    /// they named and at no other: there the bucket is in the path, or the bucket is refused.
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
        if self.path_style {
            return Ok(service);
        }
        if service.is_trusted() {
            return Err(Refused::BucketInFront);
        }
        let origin = service.origin();
        let scheme = origin.split("://").next().unwrap_or("https");

        reach::service(&format!("{scheme}://{}.{}", self.bucket, service.host()), rules)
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
            private: self.private,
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

/// Where the files of a private `disk` are opened: the address of the folder they lie in at the
/// host that a signed address names, taken from one. That is always the bucket's own, whatever
/// public address the disk has. The disk has keys in its settings, so that nothing is asked over
/// the network for it.
pub(crate) async fn signed_from(disk: &Disk) -> laravel::Result<String> {
    let address = disk.temporary_url("x", 1.minutes()).await?;
    let folder = address.split('?').next().unwrap_or_default();

    Ok(folder.strip_suffix('x').unwrap_or(folder).to_owned())
}

/// The same for a disk of the application's settings, which may have no keys there but the ones
/// of the machine it runs on: it is asked with keys that open nothing.
pub(crate) async fn signed_from_as_configured(disk: &DiskConfig) -> laravel::Result<String> {
    let disk = match disk.clone() {
        DiskConfig::S3(disk) => DiskConfig::S3(disk.credentials("unreadable", "unreadable")),
        other => other,
    };

    signed_from(&laravel::storage::build(disk)?).await
}

/// Whether nobody opens the files on the disk that records name `name` without a signed address:
/// said in the row of a place of the screen's, and in `MEDIA_PRIVATE_DISKS` of any other disk.
pub(crate) async fn is_private(name: &str) -> laravel::Result<bool> {
    Ok(match pinned_key(name) {
        Some(key) => places().await?.find(key).is_some_and(|place| place.private),
        None => is_private_as_configured(name),
    })
}

/// The same for a disk that is no place of the screen's.
pub(crate) fn is_private_as_configured(name: &str) -> bool {
    laravel::config::config()
        .section::<MediaConfig>()
        .private_disks
        .iter()
        .any(|private| private == name)
}

/// Whether the application was built to keep files in a bucket at all: with the framework's
/// `s3` feature.
pub(crate) fn takes_buckets() -> bool {
    laravel::storage::build(S3Disk::new("bucket", "us-east-1").credentials("none", "none")).is_ok()
}

/// One row of the table as it was read: the place, or what is known of a row that can't be read as
/// one. A row written from outside the screen may hold what the program can't read: an empty
/// date, a text where a yes or no belongs. Such a row is told apart here, and never takes the
/// whole reading with it: one row must not take the library from everyone.
struct Read(Result<Place, Unread>);

/// A row that can't be read as a place.
struct Unread {
    key: i64,
    /// The columns that the program reads and the table doesn't have: its migration hasn't run yet. Nothing is known to
    /// be wrong with the row then.
    lacks: Vec<&'static str>,
}

impl db::FromRow for Read {
    fn from_row(row: &db::Row) -> laravel::Result<Self> {
        Ok(Self(Place::from_row(row).map_err(|_| Unread::of(row))))
    }
}

impl Unread {
    fn of(row: &db::Row) -> Self {
        let there = row.column_names();
        let read = Place::META.columns.iter().map(|column| column.name);

        Self {
            key: row.try_get("id").unwrap_or_default(),
            lacks: read.filter(|name| !there.contains(name)).collect(),
        }
    }
}

/// What can be said of the place a file is recorded in, when the file is to be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Removal {
    /// A bucket whose keys can be read: its files can be removed.
    Possible,
    /// The table holds no such bucket: nothing here can reach the file, now or later.
    Gone,
    /// The bucket is there, and can't be used at this moment: its keys can't be read, or its
    /// row can't.
    NotNow(Unusable),
}

/// Whether files recorded in a place have an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shows {
    Files,
    /// Not until somebody puts it right: its keys can't be read, and its files are private, or its row can't.
    NotNow,
    /// There is no such place, or it is one that no page writes an address of.
    Never,
}

/// Every place, as the database holds them now, with the disks built of them so far.
#[derive(Debug, Default)]
pub(crate) struct Places {
    rows: Vec<Place>,
    /// The keys of the rows that can't be read as a place.
    unread: Vec<i64>,
    /// The columns the table lacks, where that is why: see [`Unread::lacks`].
    lacks: Vec<&'static str>,
    built: Mutex<BTreeMap<i64, Disk>>,
    /// Whether an address can be written for the files of a place, for each place that was
    /// asked about so far: judged once for a request, however many files of the place it shows.
    shown: Mutex<BTreeMap<i64, Shows>>,
}

impl Places {
    fn of(read: Vec<Read>) -> Self {
        let mut places = Self::default();
        for row in read {
            match row.0 {
                Ok(place) => places.rows.push(place),
                Err(unread) => {
                    places.unread.push(unread.key);
                    places.lacks = unread.lacks;
                }
            }
        }
        match places.unread_because() {
            Some(Unusable::TableIsOlder) => tracing::error!(
                rows = ?places.unread,
                columns = ?places.lacks,
                "Media: the table of storages is from an older version of the library, and lacks a column that this \
                 version reads. Run `migrate`. Change nothing in the table and remove no row: the keys of the storages \
                 lie in them. Until then files in the storages can't be reached, and no file is stored anywhere."
            ),
            Some(_) => tracing::error!(
                rows = ?places.unread,
                "Media: the table of storages holds rows that can't be read. Files in them can't be reached, and no \
                 file is stored anywhere until the rows are put right or removed. Whoever removes a row removes the \
                 keys of that storage with it, and the files that lie there can't be reached any more."
            ),
            None => {}
        }

        places
    }

    /// Why the table holds rows that can't be read as a place, where it does.
    pub(crate) fn unread_because(&self) -> Option<Unusable> {
        if self.unread.is_empty() {
            None
        } else if self.lacks.is_empty() {
            Some(Unusable::RowUnreadable)
        } else {
            Some(Unusable::TableIsOlder)
        }
    }

    /// Why nothing is known of the place `id`: its row is there, and can't be read.
    pub(crate) fn why_unread(&self, id: i64) -> Option<Unusable> {
        self.unread_because().filter(|_| self.unread.contains(&id))
    }

    pub(crate) fn rows(&self) -> &[Place] {
        &self.rows
    }

    /// The keys of the rows the table holds that can't be read as a place.
    pub(crate) fn unread(&self) -> &[i64] {
        &self.unread
    }

    pub(crate) fn find(&self, id: i64) -> Option<&Place> {
        self.rows.iter().find(|place| place.id == id)
    }

    /// The place new files go to, or `None` where the environment decides.
    pub(crate) fn current(&self) -> Option<&Place> {
        self.rows.iter().find(|place| place.takes_new_files())
    }

    /// The addresses the files of the saved buckets are served from.
    pub(crate) fn served_from(&self) -> impl Iterator<Item = &str> {
        self.rows
            .iter()
            .filter(|place| place.is_bucket() && !place.served_from.is_empty())
            .map(|place| place.served_from.as_str())
    }

    /// Whether the files recorded in the place `id` can be removed from it: see [`Removal`].
    /// The keys' reading and the address as it is written, and nothing more: no name is looked
    /// up and no request is sent anywhere.
    pub(crate) fn removal_from(&self, id: i64, rules: &Rules) -> Removal {
        match self.find(id) {
            Some(place) if place.is_bucket() => match (place.opened(), place.as_bucket().connects_to(rules)) {
                (Some(_), Ok(_)) => Removal::Possible,
                (None, _) => Removal::NotNow(Unusable::KeysUnreadable),
                (_, Err(why)) => Removal::NotNow(Unusable::Address(why)),
            },
            Some(_) => Removal::Gone,
            None => self.why_unread(id).map_or(Removal::Gone, Removal::NotNow),
        }
    }

    /// Whether nothing can reach the files of the place `id` ever again: the table has no row of it, or one of a kind the
    /// program doesn't know. One whose row can't be read is there, as is one whose keys can't.
    fn is_gone(&self, id: i64) -> bool {
        !self.unread.contains(&id) && self.find(id).is_none_or(|place| !place.is_bucket())
    }

    /// Whether a page can show the files of the place `id` with an address: the table holds it
    /// as a bucket, and the row does not put the bucket in front of the host of a service
    /// whoever runs the application named as their own. The address such a row's disk would
    /// write names a host nobody named, and no page writes it.
    ///
    /// Nothing else of the address is asked here. A page writes addresses and connects to
    /// nothing, and the files of a bucket whose service is no longer one the rules take are
    /// still where they were stored.
    ///
    /// The address of a private file is signed with the place's keys, so those have to be
    /// readable. Whoever opens a file of a public place needs none.
    fn shows(&self, id: i64) -> Shows {
        let judge = || {
            let Some(place) = self.find(id) else {
                return if self.unread.contains(&id) {
                    Shows::NotNow
                } else {
                    Shows::Never
                };
            };
            if !place.is_bucket()
                || place.as_bucket().connects_to(&Rules::of_application()) == Err(Refused::BucketInFront)
            {
                Shows::Never
            } else if place.private && place.opened().is_none() {
                Shows::NotNow
            } else {
                Shows::Files
            }
        };
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);

        *shown.entry(id).or_insert_with(judge)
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

/// The places, read once for a request or a job however many of its parts ask: one query.
/// Nothing of them is kept from one request to the next, and nothing is read when the
/// application starts.
#[laravel::once]
pub(crate) async fn places() -> laravel::Result<Arc<Places>> {
    let read: Vec<Read> = db::table(TABLE).order_by("id").get().await?;

    Ok(Arc::new(Places::of(read)))
}

/// The key of a place.
#[derive(Debug, Clone, Copy, db::FromRow)]
struct Key {
    #[allow(dead_code)]
    id: i64,
}

/// Every place, held until the transaction ends, in the order of their keys: the one hold of
/// every change to the places. Two changes go one after the other, whatever they change, and
/// there is one order to hold in. Nothing but an administrator's change holds a row of this
/// table, and nothing slow is done under the hold: a bucket is tested before it.
///
/// The places are read once more behind the hold, and that second reading is what is handed
/// back. A statement that waited for a row answers with the rows that were there when it
/// began, on PostgreSQL: a place another change added while this one waited is not among
/// them. The reading that follows sees it, and from then on nothing is added or changed, since
/// whoever would has to hold these rows first.
pub(crate) async fn held() -> laravel::Result<Places> {
    let _held: Vec<Key> = db::table(TABLE)
        .select(["id"])
        .order_by("id")
        .lock_for_update()
        .get()
        .await?;
    let read: Vec<Read> = db::table(TABLE).order_by("id").get().await?;

    Ok(Places::of(read))
}

/// Whether a file recorded on the disk named `name` has an address a page can show: always,
/// for a disk that is no place of the screen's; for a place, when the table holds it as a
/// bucket ([`Places::shows`]). A file whose place is gone, or whose row puts the bucket where
/// the screen would not have, is shown without its file, and takes no page with it.
pub(crate) async fn shows(name: &str) -> laravel::Result<Shows> {
    let Some(key) = pinned_key(name) else {
        return Ok(Shows::Files);
    };

    Ok(places().await?.shows(key))
}

/// Whether one of the disks named `names` is a place of the screen's that is gone ([`Places::is_gone`]).
pub(crate) async fn any_is_gone(names: [&str; 2]) -> laravel::Result<bool> {
    let places = places().await?;

    Ok(names.into_iter().filter_map(pinned_key).any(|key| places.is_gone(key)))
}

/// The key of the place a file recorded on the disk named `name` lies in, when it is one of
/// the screen's.
pub(crate) fn place_of(name: &str) -> Option<i64> {
    pinned_key(name)
}

/// Whether the library's rows are kept in SQLite: asked of the connection they are written on,
/// the application's default one, by the driver it was made with. What the connection is
/// called says nothing: an application names its connections as it likes. An application whose
/// default connection is not defined writes no row anywhere, and keeps none in SQLite.
pub(crate) fn rows_are_in_sqlite() -> bool {
    db::default_connection().is_ok_and(|connection| connection.driver() == db::Driver::Sqlite)
}

/// Whether the disk named `name` in the application's configuration keeps its files anywhere
/// but in a folder of the machine the application runs on: asked of the configuration the
/// framework builds the disk from, by the kind of disk it says, and not of the name or of the
/// setting that named it. A local disk does not; a bucket of any service does; a disk that
/// reads through to another is what the disk that takes its writes is. No disk is built for
/// the question, so that it can be asked when the application starts.
///
/// # Errors
///
/// Fails for a name that is no disk of the application's: such a disk stores nothing.
fn is_a_bucket_as_configured(name: &str) -> laravel::Result<bool> {
    let config = laravel::config::config();
    let mut name = name;
    // A disk that reads through to another names the disk that takes its writes, and that one
    // may do the same: followed a few steps, and taken for a bucket when it doesn't end.
    for _ in 0..8 {
        match config.filesystems.disks.get(name) {
            Some(DiskConfig::Local(_)) => return Ok(false),
            Some(DiskConfig::ReadThrough(through)) => name = &through.primary,
            Some(_) => return Ok(true),
            None => {
                return Err(laravel::Error::msg(format!(
                    "the library's files are set to go to the disk `{name}`, which is no disk of the application's"
                )));
            }
        }
    }

    Ok(true)
}

/// The same of a disk that the application's own provider of disks answered with: asked of the
/// disk itself, which names a folder when it is a local one and none when it is a bucket. A
/// disk that can't say is taken for a bucket.
fn is_a_bucket(disk: &Disk) -> bool {
    !matches!(disk.path(""), Ok(Some(_)))
}

/// Where new files go, as it is asked of [`sqlite_with_a_bucket`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NewFiles {
    /// Where the environment says: `MEDIA_DISK`, and `MEDIA_CONVERSIONS_DISK` for the sizes.
    AsTheEnvironmentSays,
    /// To this server's disk, the framework's `public`.
    ToThisServersDisk,
    /// To a bucket saved on the Media Settings screen.
    ToASavedBucket,
}

impl NewFiles {
    /// Where new files go by the places as they were read: to the one that says so, or where
    /// the environment says. `None` when the row that says so is of a kind the program does
    /// not know: no file goes there, and whoever asks says that.
    pub(crate) fn by(places: &Places) -> Option<Self> {
        match places.current() {
            None => Some(Self::AsTheEnvironmentSays),
            Some(place) if place.kind == DISK => Some(Self::ToThisServersDisk),
            Some(place) if place.is_bucket() => Some(Self::ToASavedBucket),
            Some(_) => None,
        }
    }
}

/// Why the library keeps no file in a bucket while its rows are in SQLite, and what to change.
/// Said when the application starts, to whoever sees the Media Settings screen, and on it.
pub(crate) const NO_BUCKET_ON_SQLITE: &str = "The site's database is SQLite, and with SQLite the library keeps its \
                                              files on this server's disk only. A bucket is for a site that runs as \
                                              several copies; SQLite is one server's file and lets one writer in at \
                                              a time; and the library's file is written inside a database \
                                              transaction, so every request that writes would wait for each file's \
                                              way to the bucket. Keep the files on this server's disk, or run the \
                                              site on PostgreSQL, MySQL or MariaDB.";

/// Whether the application has a provider of disks of its own, which answers for the disks the
/// environment names in the framework's place.
pub(crate) async fn has_its_own_disks() -> laravel::Result<bool> {
    Ok(laravel::resolve::<Theirs>().await?.0.is_some())
}

/// Whether the library's rows are in SQLite and its new files would go to a bucket: the one
/// answer to that question, asked when the application starts, by every upload, and by each
/// door of the Media Settings screen.
///
/// It is judged by what is true. The database is the driver of the connection the rows are
/// written on ([`rows_are_in_sqlite`]). A bucket is what the disk for new files is: for the
/// environment's choice, the disks `MEDIA_DISK` and `MEDIA_CONVERSIONS_DISK` stand for, by the
/// kind of disk the application's configuration says each is, or, when the application has a
/// provider of disks of its own, by the disk that provider answers with; for this server's
/// disk, the framework's `public` disk as it is configured; and a bucket saved on the screen
/// is one. It asks the database nothing.
///
/// # Errors
///
/// Fails when the environment names a disk that the application does not have, and when the
/// application's own provider of disks can't answer.
pub(crate) async fn sqlite_with_a_bucket(new_files: NewFiles) -> laravel::Result<bool> {
    if !rows_are_in_sqlite() {
        return Ok(false);
    }

    Ok(match new_files {
        NewFiles::ToASavedBucket => true,
        NewFiles::ToThisServersDisk => is_a_bucket_as_configured(THIS_SERVER)?,
        NewFiles::AsTheEnvironmentSays => {
            let library = laravel::resolve::<MediaLibrary>().await?;
            let theirs = laravel::resolve::<Theirs>().await?;
            let mut named = vec![library.config.disk.clone()];
            named.extend(library.config.conversions_disk.clone());
            let mut a_bucket = false;
            for name in named {
                a_bucket = a_bucket
                    || match &theirs.0 {
                        Some(theirs) => is_a_bucket(&theirs.resolve(&theirs.pin(&name).await?).await?.disk),
                        None => is_a_bucket_as_configured(&name)?,
                    };
            }

            a_bucket
        }
    })
}

/// Why a place can't be used at this moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unusable {
    /// The keys can't be read with the application's key as it is now.
    KeysUnreadable,
    /// The bucket's address now leads somewhere it may not.
    Address(Refused),
    /// The table holds a row that can't be read as a place.
    RowUnreadable,
    /// The table lacks a column that the program reads: `migrate` hasn't run since the program is a newer one.
    TableIsOlder,
    /// The table holds no such place.
    Gone,
    /// The library's rows are in SQLite, and new files would go to a bucket.
    SqliteWithABucket,
}

/// What someone is told who may not see the Media Settings screen: that it is so, and who can
/// look. Why it is so says something of the server (that its key was changed, where an address
/// leads), and is for the screen's own people and the log.
pub(crate) const NOT_NOW: &str =
    "The library's storage can't be used at the moment. An administrator has to look at Media Settings.";

impl Unusable {
    /// The reason, for someone who holds the screen's capability.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::KeysUnreadable => {
                "The keys of the library's storage can't be read: the application's key (APP_KEY) was changed after \
                 they were saved. Type the keys again under Media Settings."
            }
            Self::Address(_) => {
                "The address of the library's storage can't be used now: its name could not be looked up, or it no \
                 longer leads to the internet. Look at it under Media Settings."
            }
            Self::RowUnreadable => {
                "The table of storages holds a row that can't be read. Whoever runs the site has to put it right in \
                 the database."
            }
            Self::TableIsOlder => {
                "The table of storages is from an older version of the library. Whoever runs the site has to run the \
                 command migrate, and change nothing in the table by hand: the keys of the storages lie in it."
            }
            Self::Gone => "The storage is no longer among the library's storages.",
            Self::SqliteWithABucket => {
                "The site's database is SQLite, and new files are set to go to a bucket. With SQLite the library \
                 keeps its files on this server's disk only: a bucket is for a site that runs as several copies, \
                 SQLite is one server's file and lets one writer in at a time, and the library's file is written \
                 inside a database transaction. Choose this server's disk under Media Settings, or run the site on \
                 PostgreSQL, MySQL or MariaDB."
            }
        }
    }

    /// What `what happened` is said as, to someone who `sees_the_screen` or does not: the
    /// reason, or only that an administrator has to look.
    pub(crate) fn said(self, what_happened: &str, sees_the_screen: bool) -> String {
        if sees_the_screen {
            format!("{what_happened} {}", self.reason())
        } else {
            format!("{what_happened} {NOT_NOW}")
        }
    }
}

/// Whether the bucket `id` may be connected to at this moment: its keys can be read, and its
/// address still stands for the public internet. Looked up once for a request or a job.
#[laravel::once]
pub(crate) async fn usable(id: i64) -> laravel::Result<Result<(), Unusable>> {
    Ok(usable_of(&*places().await?, id).await)
}

/// The same of places that are in hand: looked up each time it is asked.
async fn usable_of(places: &Places, id: i64) -> Result<(), Unusable> {
    let place = match places.find(id) {
        Some(place) if place.is_bucket() => place,
        // This server's disk is reached with no key and at no address.
        Some(_) => return Ok(()),
        None => return Err(places.why_unread(id).unwrap_or(Unusable::Gone)),
    };
    if place.opened().is_none() {
        return Err(Unusable::KeysUnreadable);
    }
    let rules = Rules::of_application();
    let address = place.as_bucket().connects_to(&rules).map_err(Unusable::Address)?;

    address.leads_outside().await.map_err(Unusable::Address)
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
        return Err(Error::Invalid(match places.why_unread(key) {
            Some(why) => format!(
                "the storage `{name}` that holds this file can't be used: {}",
                why.reason()
            ),
            None => format!("the storage `{name}` that holds this file is no longer among the library's places"),
        }));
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

/// Why no new file is stored anywhere by `places`, whatever their storages would answer.
pub(crate) async fn stores_nothing(places: &Places) -> laravel::Result<Option<Unusable>> {
    // A row that can't be read may be the one that says where new files go: with one such row no file is
    // stored anywhere, least of all where the environment says.
    if let Some(why) = places.unread_because() {
        return Ok(Some(why));
    }
    let Some(new_files) = NewFiles::by(places) else {
        // The row that says where new files go is of a kind the program does not know.
        return Ok(Some(Unusable::RowUnreadable));
    };

    // With its rows in SQLite the library keeps no file in a bucket: asked of what is true at this moment,
    // whatever was so when the application started.
    Ok(sqlite_with_a_bucket(new_files)
        .await?
        .then_some(Unusable::SqliteWithABucket))
}

/// The name of the disk new files go to by `places`, or, with `sizes`, their smaller sizes. `disk` and
/// `sizes_disk` are the ones the environment names, which decides where nothing was chosen on the screen.
async fn for_new_files(
    places: &Places,
    sizes: bool,
    disk: &str,
    sizes_disk: Option<&str>,
    theirs: &Theirs,
) -> Result<String, Error> {
    if let Some(place) = places.current() {
        return Ok(place.pinned());
    }
    // Nothing was chosen on the screen: the environment decides, as it always did.
    let named = if sizes { sizes_disk.unwrap_or(disk) } else { disk };
    let Some(theirs) = &theirs.0 else {
        return Ok(named.to_owned());
    };
    let pinned = theirs.pin(named).await?;
    if sizes && closed::is_any_private() {
        closed::are_private_together(&theirs.pin(disk).await?, &pinned).map_err(framework)?;
    }

    Ok(pinned)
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

            for_new_files(
                &places,
                name == NEW_SIZES,
                &self.disk,
                self.sizes_disk.as_deref(),
                &self.theirs,
            )
            .await
        })
    }

    fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<ResolvedDisk, Error>> {
        Box::pin(resolved(name, &self.theirs))
    }
}

/// A disk by the name records have for it, and what the application's own provider puts in front of each path.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub(crate) name: String,
    /// The keys it is asked with.
    pub(crate) hidden: Hidden,
    disk: Disk,
    prefix: Option<String>,
}

impl Found {
    fn of(name: &str, resolved: ResolvedDisk, hidden: Hidden) -> Self {
        Self {
            name: name.to_owned(),
            hidden,
            disk: resolved.disk,
            prefix: resolved.prefix,
        }
    }

    pub(crate) const fn disk(&self) -> &Disk {
        &self.disk
    }

    /// Where on the disk the file lies that a record has at `path`.
    pub(crate) fn path(&self, path: &str) -> String {
        match self.prefix.as_deref().map(|prefix| prefix.trim_matches('/')) {
            Some(prefix) if path.is_empty() => prefix.to_owned(),
            Some(prefix) => format!("{prefix}/{path}"),
            None => path.to_owned(),
        }
    }
}

/// Why a name stands for no disk that can be used at this moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoDisk {
    /// Neither the screen's places nor the application's disks have one of this name.
    Unknown,
    /// It is a place of the screen's that can't be used now.
    Unusable(Unusable),
}

/// Where new files go: the place, when one was chosen on the screen, and the disks of a file and of its sizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewFilesGo {
    pub(crate) storage: Option<i64>,
    pub(crate) disk: String,
    pub(crate) sizes_disk: String,
}

/// The disks a command has built, each for as long as its place is what it was: a disk keeps its connections
/// to the service, and a new one for every file would greet the service anew every time.
#[derive(Debug, Default)]
pub(crate) struct Built(BTreeMap<i64, (Bucket, String, Disk)>);

impl Built {
    fn disk(&mut self, place: &Place) -> laravel::Result<Disk> {
        let bucket = place.as_bucket();
        if let Some((of, with, disk)) = self.0.get(&place.id)
            && *of == bucket
            && *with == place.keys
        {
            return Ok(disk.clone());
        }
        let disk = disk_of(&bucket, place.opened().as_ref(), ATTEMPT_SECONDS)?;
        self.0.insert(place.id, (bucket, place.keys.clone(), disk.clone()));

        Ok(disk)
    }
}

/// The places as the database has them at one moment, for a command that works for hours. A request and a job
/// read them once ([`places`]) and are over soon. A command that did so would go by what was so when it began,
/// though an administrator changed the keys or sent new files elsewhere meanwhile: it reads this again and again.
#[derive(Debug)]
pub(crate) struct AtThisMoment(Places);

impl AtThisMoment {
    /// Read on the connection that writes: a replica may be behind.
    pub(crate) async fn read() -> laravel::Result<Self> {
        let read: Vec<Read> = db::table(TABLE).use_write_connection().order_by("id").get().await?;

        Ok(Self(Places::of(read)))
    }

    pub(crate) fn places(&self) -> &Places {
        &self.0
    }

    /// Whether the files on the disk that records name `name` are private: see [`is_private`].
    pub(crate) fn is_private(&self, name: &str) -> bool {
        match pinned_key(name) {
            Some(key) => self.0.find(key).is_some_and(|place| place.private),
            None => is_private_as_configured(name),
        }
    }

    /// Whether any storage of the screen's, or any disk of the application's settings, is private.
    pub(crate) fn is_any_private(&self) -> bool {
        closed::is_any_private() || self.0.rows().iter().any(|place| place.private)
    }

    /// The disk that records name `name`. The address of a bucket is looked up and judged each time.
    pub(crate) async fn disk(&self, name: &str, built: &mut Built) -> laravel::Result<Result<Found, NoDisk>> {
        if let Some(key) = pinned_key(name) {
            if let Err(why) = usable_of(&self.0, key).await {
                return Ok(Err(NoDisk::Unusable(why)));
            }
            return match self.0.find(key).filter(|place| place.is_bucket()) {
                Some(place) => {
                    let hidden = place.opened().map(|keys| Hidden::of(&keys)).unwrap_or_default();

                    Ok(Ok(Found::of(name, ResolvedDisk::new(built.disk(place)?), hidden)))
                }
                None => Ok(Err(NoDisk::Unusable(Unusable::Gone))),
            };
        }
        let theirs = laravel::resolve::<Theirs>().await?;
        if theirs.0.is_none() && !laravel::config::config().filesystems.disks.contains_key(name) {
            return Ok(Err(NoDisk::Unknown));
        }

        Ok(Ok(Found::of(
            name,
            resolved(name, &theirs).await?,
            Hidden::of_the_settings(),
        )))
    }

    /// Where new files go. `library` is Spatie's, which knows what the environment names.
    pub(crate) async fn new_files_go(&self, library: &MediaLibrary) -> laravel::Result<NewFilesGo> {
        let theirs = laravel::resolve::<Theirs>().await?;
        let (disk, sizes_disk) = (&library.config.disk, library.config.conversions_disk.as_deref());

        Ok(NewFilesGo {
            storage: self.0.current().map(|place| place.id),
            disk: for_new_files(&self.0, false, disk, sizes_disk, &theirs).await?,
            sizes_disk: for_new_files(&self.0, true, disk, sizes_disk, &theirs).await?,
        })
    }
}

/// Removes exactly the files `media` names, each from the disk it is recorded on, as Spatie's
/// own remover of exact files does for disks of the configuration, and those of its files that
/// lie at another place ([`Elsewhere`]).
pub(crate) async fn remove_files(media: &Media) -> laravel::Result<()> {
    for named in elsewhere::named(media) {
        remove_file(named.disk, named.path).await?;
    }
    for lies in Elsewhere::of(media)?.files {
        remove_file(&lies.disk, &lies.path).await?;
    }

    Ok(())
}

/// Removes the one file at `path` of the disk recorded as `disk`. A file that is not there is
/// no error.
pub(crate) async fn remove_file(disk: &str, path: &str) -> laravel::Result<()> {
    if let Some(key) = pinned_key(disk)
        && let Err(why) = usable(key).await?
    {
        return Err(laravel::Error::msg(format!(
            "a file is left in the storage `{disk}`, which is not connected to: {why:?}"
        )));
    }
    let theirs = laravel::resolve::<Theirs>().await?;
    let resolved = resolved(disk, &theirs).await?;
    let path = match &resolved.prefix {
        Some(prefix) => format!("{}/{path}", prefix.trim_matches('/')),
        None => path.to_owned(),
    };

    resolved.disk.delete(&path).await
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
            private: false,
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
        let rules = Rules::read("", "").unwrap();
        let mut bucket = bucket();
        assert_eq!(bucket.connects_to(&rules).unwrap().host(), "files.storage.example.com");
        bucket.path_style = true;
        assert_eq!(bucket.connects_to(&rules).unwrap().host(), "storage.example.com");
        bucket.service = AMAZON.to_owned();
        bucket.region = "eu-west-1".to_owned();
        assert_eq!(bucket.connects_to(&rules).unwrap().host(), "s3.eu-west-1.amazonaws.com");
        bucket.path_style = false;
        assert_eq!(
            bucket.connects_to(&rules).unwrap().host(),
            "files.s3.eu-west-1.amazonaws.com"
        );
    }

    #[test]
    fn a_service_of_the_operators_own_is_connected_to_as_it_was_named_and_at_no_other_host() {
        let rules = Rules::read("http://minio:9000", "").unwrap();
        let mut bucket = bucket();
        bucket.endpoint = "http://minio:9000".to_owned();
        // The bucket in front of the host would be `files.minio`, a host nobody named.
        assert_eq!(bucket.connects_to(&rules), Err(Refused::BucketInFront));
        bucket.path_style = true;
        let address = bucket.connects_to(&rules).unwrap();

        assert!(address.is_trusted());
        assert_eq!(address.origin(), "http://minio:9000");
        assert_eq!(address.written(), "http://minio:9000");
    }

    #[test]
    fn a_place_is_said_once_whatever_capitals_its_folder_has() {
        let mut bucket = bucket();
        assert_eq!(bucket.what(), "https://storage.example.com files site");
        bucket.folder = "Site".to_owned();
        bucket.region = "eu-west-1".to_owned();
        bucket.path_style = true;
        assert_eq!(bucket.what(), "https://storage.example.com files site");
        bucket.service = AMAZON.to_owned();
        bucket.endpoint = String::new();
        assert_eq!(bucket.what(), "amazon files site");
        // The longest of each part fits the column.
        bucket.service = OTHER.to_owned();
        bucket.endpoint = "h".repeat(255);
        bucket.bucket = "b".repeat(63);
        bucket.folder = "f".repeat(200);
        assert!(bucket.what().len() <= 520, "{}", bucket.what().len());
        assert_ne!(bucket.what(), WHAT_THE_DISK_IS);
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
