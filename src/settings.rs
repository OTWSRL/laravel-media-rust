//! The Media Settings screen: where the library keeps its files.
//!
//! It is a list of places, as every list of the admin is one: the place the server's
//! environment names, this server's disk, and each bucket an administrator added. The list says
//! where new files go, since when, and how many files each place holds. A bucket is added and
//! changed on a form, and saved only when a test of exactly what is being saved passes
//! (`proof`). Under each row: "Store new files here", "Test connection", and "Remove" for a
//! bucket that holds nothing.
//!
//! Changing where new files go moves no file. A file stays where it was stored and is served
//! from there, which is why a place that holds files can't be removed.

use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;

use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::Request;
use laravel::time::Timestamp;
use otwdesign_admin::{
    Action, Admin, AdminUser, BulkAction, Column, Field, Invalid, ListQuery, Listing, Notice, Resource, Row, Values,
};
use spatie_medialibrary::MediaLibrary;

use crate::actor::{self, Actor};
use crate::capability::MANAGE_MEDIA_SETTINGS;
use crate::place::{self, AMAZON, BUCKET, Bucket, DISK, Keys, OTHER, Place, places};
use crate::proof;
use crate::reach::{self, Rules};
use crate::when::Zone;

/// The screen's name in addresses: `{admin}/media-settings`.
pub(crate) const SLUG: &str = "media-settings";

/// The row of the place the server's environment names, and of this server's disk.
const ENVIRONMENT: &str = "environment";
const THIS_SERVER: &str = "disk";

const USE: &str = "use";
const TEST: &str = "test";
const REMOVE: &str = "remove";

const SERVICE: &str = "service";
const BUCKET_NAME: &str = "bucket";
const REGION: &str = "region";
const ENDPOINT: &str = "endpoint";
const PATH_STYLE: &str = "path_style";
const FOLDER: &str = "folder";
const PUBLIC_URL: &str = "public_url";
const KEY_ID: &str = "key_id";
const SECRET: &str = "secret";
const USE_NOW: &str = "use_now";
const ABOUT: &str = "about";

/// The region a service that names none is signed for.
const NO_REGION: &str = "us-east-1";

/// How long a place that took new files until a moment ago is kept, in seconds: longer than an
/// upload that was on its way to it can still take.
const KEPT_AFTER_USE: i64 = 15 * 60;

/// The Media Settings screen, for an application whose users are `U`.
pub(crate) struct Storage<U>(PhantomData<fn() -> U>);

impl<U> Storage<U> {
    pub(crate) const fn new() -> Self {
        Self(PhantomData)
    }
}

/// An id from an address or a form, when it could be a bucket's key.
fn key(id: &str) -> Option<i64> {
    let plain =
        !id.is_empty() && id.len() <= 18 && id.bytes().all(|byte| byte.is_ascii_digit()) && !id.starts_with('0');

    plain.then(|| id.parse().ok()).flatten()
}

fn value<'a>(values: &'a Values, key: &str) -> &'a str {
    values.get(key).map_or("", String::as_str)
}

/// Whether `name` can be a bucket's name: three to sixty-three lowercase letters, digits and
/// hyphens, beginning and ending with a letter or a digit. A dot is taken only between such
/// parts and only where the bucket is in the path: in front of a host's name it would make
/// another host of it.
fn is_bucket_name(name: &str, in_path: bool) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };

    (3..=63).contains(&name.len()) && name.split('.').all(part) && (in_path || !name.contains('.'))
}

fn is_region(region: &str) -> bool {
    (1..=40).contains(&region.len())
        && region
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !region.starts_with('-')
        && !region.ends_with('-')
}

/// A folder as it is kept: its steps with single slashes between them and none at either end.
fn folder(typed: &str) -> Option<String> {
    let folder = typed.trim_matches('/');
    let step = |step: &str| {
        !step.is_empty()
            && step != "."
            && step != ".."
            && step
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-'))
    };

    (folder.is_empty() || (folder.len() <= 200 && folder.split('/').all(step))).then(|| folder.to_owned())
}

/// Whether `text` can be an access key or its secret: what a keyboard types, with no space.
fn is_key(text: &str, least: usize, most: usize) -> bool {
    (least..=most).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_graphic())
}

/// The keys typed on a form: both, or neither.
fn typed_keys(values: &Values, bucket: &Bucket) -> Result<Option<Keys>, Invalid> {
    let (id, secret) = (value(values, KEY_ID), value(values, SECRET));
    match (id.is_empty(), secret.is_empty()) {
        (true, true) => Ok(None),
        (false, false) => {
            if !is_key(id, 3, 128) {
                return Err(Invalid::field(
                    KEY_ID,
                    "An access key ID is 3 to 128 letters, digits and signs, with no space.",
                ));
            }
            if !is_key(secret, 8, 256) {
                return Err(Invalid::field(
                    SECRET,
                    "A secret access key is 8 to 256 letters, digits and signs, with no space.",
                ));
            }

            Ok(Some(Keys::of(id, secret, bucket)))
        }
        (true, false) => Err(Invalid::field(
            KEY_ID,
            "Type the access key ID that belongs to the secret.",
        )),
        (false, true) => Err(Invalid::field(
            SECRET,
            "Type the secret access key that belongs to the ID.",
        )),
    }
}

/// The public address as it is kept: read once, and written again from what was read.
fn public_address(typed: &str, rules: &Rules) -> Result<String, Invalid> {
    if typed.is_empty() {
        return Ok(String::new());
    }

    reach::read(typed, rules)
        .map(|address| address.written())
        .map_err(|why| Invalid::field(PUBLIC_URL, why.said()))
}

/// A new bucket as a form describes it, or what is wrong with the form.
fn described(values: &Values, rules: &Rules) -> Result<Bucket, Invalid> {
    let service = match value(values, SERVICE) {
        AMAZON => AMAZON,
        OTHER => OTHER,
        _ => return Err(Invalid::field(SERVICE, "Choose the service.")),
    };
    let path_style = value(values, PATH_STYLE) == "1";
    let bucket = value(values, BUCKET_NAME);
    if !is_bucket_name(bucket, path_style) {
        return Err(Invalid::field(
            BUCKET_NAME,
            "A bucket's name is 3 to 63 lowercase letters, digits and hyphens. A name with a dot in it is taken only \
             where the bucket is part of the path.",
        ));
    }
    let region = match (value(values, REGION), service) {
        ("", OTHER) => NO_REGION,
        ("", _) => {
            return Err(Invalid::field(
                REGION,
                "Amazon S3 needs the bucket's region, such as eu-west-1.",
            ));
        }
        (region, _) if is_region(region) => region,
        _ => {
            return Err(Invalid::field(
                REGION,
                "A region is lowercase letters, digits and hyphens, such as eu-west-1.",
            ));
        }
    };
    let endpoint = match (value(values, ENDPOINT), service) {
        ("", AMAZON) => String::new(),
        (_, AMAZON) => {
            return Err(Invalid::field(
                ENDPOINT,
                "Leave the address empty for Amazon S3, or choose \"Another S3-compatible service\".",
            ));
        }
        ("", _) => {
            return Err(Invalid::field(
                ENDPOINT,
                "Type the service's address, such as https://storage.example.com.",
            ));
        }
        (typed, _) => reach::service(typed, rules)
            .map(|address| address.origin)
            .map_err(|why| Invalid::field(ENDPOINT, why.said()))?,
    };
    let Some(folder) = folder(value(values, FOLDER)) else {
        return Err(Invalid::field(
            FOLDER,
            "A folder is letters, digits, dots, hyphens, underscores and ~, with single slashes between its parts.",
        ));
    };

    Ok(Bucket {
        service: service.to_owned(),
        bucket: bucket.to_owned(),
        region: region.to_owned(),
        endpoint,
        path_style,
        folder,
        public_url: public_address(value(values, PUBLIC_URL), rules)?,
    })
}

/// A bucket as the list names it: `photos at storage.example.com`.
fn named(place: &Place) -> String {
    if place.service == AMAZON {
        format!("{} at Amazon S3 ({})", place.bucket, place.region)
    } else {
        let host = place.endpoint.split("://").nth(1).unwrap_or(&place.endpoint);

        format!("{} at {host}", place.bucket)
    }
}

/// How many files each place holds: one query, grouped by the database, from one index.
#[derive(Debug, Clone, db::FromRow)]
struct Held {
    storage: Option<i64>,
    files: i64,
}

async fn held() -> laravel::Result<BTreeMap<Option<i64>, u64>> {
    let rows: Vec<Held> = db::table(crate::item::TABLE)
        .select(("storage", db::col("*").count().alias("files")))
        .group_by(["storage"])
        .get()
        .await?;

    Ok(rows
        .into_iter()
        .map(|held| (held.storage, u64::try_from(held.files).unwrap_or(0)))
        .collect())
}

/// What the list says of the place new files go to, and of every other.
fn new_files_say(current: bool, since: Option<Timestamp>, zone: &Zone) -> String {
    match (current, since) {
        (true, Some(since)) => format!("Stored here since {}", zone.shown(since)),
        (true, None) => "Stored here".to_owned(),
        (false, _) => "—".to_owned(),
    }
}

/// The address the files of a new or changed bucket will be served under, told to the admin
/// so that its pages may load pictures from it.
async fn name_to_the_admin(served_from: &str) -> laravel::Result<()> {
    if let Err(why) = laravel::resolve::<Admin>().await?.pictures_also_from(served_from) {
        tracing::warn!(reason = %why, "Media: a storage was saved whose pictures the admin's pages can't load");
    }

    Ok(())
}

/// Whether the person who sent the request holds the screen's capability at this moment, read
/// again inside the change's transaction.
async fn still_allowed<U: AdminUser>(arrived: &Actor) -> laravel::Result<()> {
    if !actor::holds_now::<U>(arrived, MANAGE_MEDIA_SETTINGS).await? {
        laravel::abort!(403);
    }

    Ok(())
}

/// Makes `chosen` the place new files go to, or, with `None`, hands the choice back to the
/// environment. Inside a transaction, with every place held first: two people who choose at
/// once go one after the other, and no moment has two places that say so. The table itself
/// lets no second row say so either.
async fn store_new_files_in(chosen: Option<i64>) -> laravel::Result<()> {
    let now = laravel::now().timestamp();
    let held: Vec<Place> = Place::query().order_by(Place::id.asc()).lock_for_update().get().await?;
    // Chosen again, the place that takes new files goes on taking them since when it did.
    if chosen.is_some_and(|id| held.iter().any(|place| place.id == id && place.takes_new_files())) {
        return Ok(());
    }
    let others = Place::query().filter(Place::current.eq(true));
    update!(others {
        current: None::<bool>,
        updated_at: now,
    })
    .await?;
    if let Some(id) = chosen {
        let chosen = Place::query().filter(Place::id.eq(id));
        update!(chosen {
            current: Some(true),
            since: Some(now),
            updated_at: now,
        })
        .await?;
    }

    Ok(())
}

impl<U: AdminUser> Resource for Storage<U> {
    fn slug(&self) -> &str {
        SLUG
    }

    fn label(&self) -> &str {
        "Media Settings"
    }

    fn noun(&self) -> (&str, &str) {
        ("storage", "storages")
    }

    /// One capability for everything on the screen: seeing where files go, adding and changing
    /// a bucket, and choosing where new files go.
    fn capability(&self, _: Action<'_>) -> &str {
        MANAGE_MEDIA_SETTINGS
    }

    /// The screen decides where every new file goes and holds a bucket's keys: an open session
    /// alone is not enough for it.
    fn confirms_password(&self) -> bool {
        true
    }

    fn columns(&self) -> Vec<Column> {
        vec![
            Column::new("place", "Storage"),
            Column::new("folder", "Folder"),
            Column::new("served", "Files are served from"),
            Column::new("files", "Files"),
            Column::new("new", "New files"),
        ]
    }

    fn creatable(&self) -> bool {
        true
    }

    fn editable(&self) -> bool {
        true
    }

    fn bulk_actions(&self) -> Vec<BulkAction> {
        vec![
            BulkAction::new(USE, "Store new files here").on_row(),
            BulkAction::new(TEST, "Test connection").on_row(),
            BulkAction::new(REMOVE, "Remove")
                .confirm(
                    "You are about to remove this storage's settings from your site.\n'Cancel' to stop, 'OK' to \
                     remove.",
                )
                .on_row(),
        ]
    }

    async fn list(&self, _: &Request, _: &ListQuery) -> laravel::Result<Listing> {
        let places = places().await?;
        let held = held().await?;
        let zone = Zone::of_application();
        let library = laravel::resolve::<MediaLibrary>().await?;
        let files = |storage: Option<i64>| held.get(&storage).copied().unwrap_or(0);
        let this_server = places.rows().iter().find(|place| place.kind == DISK);
        let mut rows = vec![
            Row::new(ENVIRONMENT)
                .cell(
                    "place",
                    format!("As the server is set up (the disk `{}`)", library.config.disk),
                )
                .cell("folder", "")
                .cell("served", "")
                .cell("files", files(None))
                .cell("new", new_files_say(places.current().is_none(), None, &zone)),
            Row::new(THIS_SERVER)
                .cell("place", "This server's disk")
                .cell("folder", "")
                .cell("served", "")
                .cell("files", this_server.map_or(0, |place| files(Some(place.id))))
                .cell(
                    "new",
                    new_files_say(
                        this_server.is_some_and(Place::takes_new_files),
                        this_server.and_then(|place| place.since),
                        &zone,
                    ),
                ),
        ];
        for place in places.rows().iter().filter(|place| place.is_bucket()) {
            let name = if place.opened().is_some() {
                named(place)
            } else {
                format!("{} (its keys can't be read: open it and type them again)", named(place))
            };
            rows.push(
                Row::new(place.id)
                    .cell("place", name)
                    .cell("folder", &place.folder)
                    .cell("served", &place.served_from)
                    .cell("files", files(Some(place.id)))
                    .cell("new", new_files_say(place.takes_new_files(), place.since, &zone)),
            );
        }
        let total = rows.len() as u64;

        Ok(Listing { rows, total })
    }

    async fn fields(&self, _: &Request, id: Option<&str>) -> laravel::Result<Vec<Field>> {
        // The two places that are no bucket have nothing to fill in: their screen says what
        // they are, and carries "Store new files here" beside its button.
        if matches!(id, Some(ENVIRONMENT | THIS_SERVER)) {
            return Ok(vec![Field::text(ABOUT, "Storage").disabled().max(255).help(
                "Nothing is set here. Choose \"Store new files here\" to keep new files in this place. Files \
                 already in the library stay where they are.",
            )]);
        }
        let saved = match id.and_then(key) {
            Some(id) => places().await?.find(id).filter(|place| place.is_bucket()).cloned(),
            None => None,
        };
        let adding = id.is_none();
        // What says which bucket it is can't be changed once files may lie in it: another
        // bucket is another storage, added beside this one.
        let fixed = |field: Field| if adding { field } else { field.disabled() };
        let keys_help = match saved.as_ref().map(Place::opened) {
            None => "The key the service gave you for this bucket.".to_owned(),
            Some(Some(keys)) => format!(
                "A key is saved: {}. Leave both boxes empty to keep it, or type a new key and its secret.",
                keys.masked()
            ),
            Some(None) => "The saved keys can't be read: the application's key (APP_KEY) was changed after they were \
                           saved. Type the access key ID and its secret again."
                .to_owned(),
        };
        let mut fields = vec![
            fixed(
                Field::select(
                    SERVICE,
                    "Service",
                    [(AMAZON, "Amazon S3"), (OTHER, "Another S3-compatible service")],
                )
                .required(),
            ),
            fixed(Field::text(BUCKET_NAME, "Bucket").required().max(63)),
            fixed(
                Field::text(REGION, "Region")
                    .max(40)
                    .help("Such as eu-west-1. Amazon S3 needs it. Leave it empty for a service that names none."),
            ),
            fixed(Field::text(ENDPOINT, "Address").max(255).help(
                "For a service that isn't Amazon's: where it is reached, such as https://storage.example.com. Leave \
                 it empty for Amazon S3.",
            )),
            Field::checkbox(PATH_STYLE, "The bucket is part of the path").help(
                "Tick it for a service that is reached at its own address with the bucket after it, as in \
                 https://storage.example.com/bucket.",
            ),
            fixed(Field::text(FOLDER, "Folder").max(200).help(
                "A folder inside the bucket for the library's files. Empty keeps them at the top of the bucket.",
            )),
            Field::text(PUBLIC_URL, "Public address").max(500).help(
                "The address browsers load the bucket from, when it isn't the bucket's own, such as a content \
                 delivery network in front of it: https://cdn.example.com. The folder is added to it. Empty means \
                 the bucket's own address.",
            ),
            Field::password(KEY_ID, "Access key ID").max(128).help(keys_help),
            Field::password(SECRET, "Secret access key")
                .max(256)
                .help("It is kept encrypted and never shown again."),
        ];
        if adding {
            fields.push(
                Field::checkbox(USE_NOW, "Store new files here")
                    .initial("1")
                    .help("Files already in the library stay where they are and are served from there."),
            );
        }

        Ok(fields)
    }

    async fn find(&self, _: &Request, id: &str) -> laravel::Result<Option<Values>> {
        let about = |about: String| Ok(Some(Values::from([(ABOUT.to_owned(), about)])));
        match id {
            ENVIRONMENT => {
                let library = laravel::resolve::<MediaLibrary>().await?;

                return about(format!("As the server is set up (the disk `{}`)", library.config.disk));
            }
            THIS_SERVER => return about("This server's disk".to_owned()),
            _ => {}
        }
        let Some(id) = key(id) else {
            return Ok(None);
        };
        let places = places().await?;
        let Some(place) = places.find(id).filter(|place| place.is_bucket()) else {
            return Ok(None);
        };

        Ok(Some(Values::from([
            (SERVICE.to_owned(), place.service.clone()),
            (BUCKET_NAME.to_owned(), place.bucket.clone()),
            (REGION.to_owned(), place.region.clone()),
            (ENDPOINT.to_owned(), place.endpoint.clone()),
            (
                PATH_STYLE.to_owned(),
                if place.path_style { "1" } else { "" }.to_owned(),
            ),
            (FOLDER.to_owned(), place.folder.clone()),
            (PUBLIC_URL.to_owned(), place.public_url.clone()),
        ])))
    }

    async fn create(&self, request: &Request, values: &Values) -> laravel::Result<Result<String, Invalid>> {
        let arrived = Actor::of(request)?;
        let rules = Rules::of_application();
        let bucket = match described(values, &rules) {
            Ok(bucket) => bucket,
            Err(invalid) => return Ok(Err(invalid)),
        };
        let keys = match typed_keys(values, &bucket) {
            Ok(Some(keys)) => keys,
            Ok(None) => return Ok(Err(Invalid::field(KEY_ID, "Access key ID is required."))),
            Err(invalid) => return Ok(Err(invalid)),
        };
        let places = places().await?;
        if places.rows().len() >= place::MOST {
            return Ok(Err(Invalid::form(format!(
                "The library keeps at most {} storages. Remove one that holds no files, and add this one then.",
                place::MOST
            ))));
        }
        let same = |place: &&Place| {
            place.is_bucket()
                && (place.service.as_str(), place.endpoint.as_str(), place.region.as_str())
                    == (
                        bucket.service.as_str(),
                        bucket.endpoint.as_str(),
                        bucket.region.as_str(),
                    )
                && (place.bucket.as_str(), place.folder.as_str()) == (bucket.bucket.as_str(), bucket.folder.as_str())
        };
        if places.rows().iter().any(|place| same(&place)) {
            return Ok(Err(Invalid::form(
                "This bucket and folder are already among the storages. Open it there to change its keys or its \
                 public address.",
            )));
        }
        // Tested with exactly what is saved below.
        let proven = match proof::test(bucket.clone(), keys.clone()).await? {
            Ok(proven) => proven,
            Err(failed) => return Ok(Err(Invalid::form(failed.said()))),
        };
        let use_now = value(values, USE_NOW) == "1";
        let sealed = keys.sealed()?;
        let served_from = proven.served_from.clone();

        actor::to_the_end(async move {
            let saved = actor::change(async |_| {
                still_allowed::<U>(&arrived).await?;
                // Counted again where it is written: two administrators may be adding at once.
                if Place::query().count().await? >= place::MOST as u64 {
                    return Ok(None);
                }
                let place = create!(Place {
                    kind: BUCKET,
                    service: bucket.service.clone(),
                    bucket: bucket.bucket.clone(),
                    region: bucket.region.clone(),
                    endpoint: bucket.endpoint.clone(),
                    path_style: bucket.path_style,
                    folder: bucket.folder.clone(),
                    public_url: bucket.public_url.clone(),
                    served_from: proven.served_from.clone(),
                    keys: sealed.clone(),
                    current: None::<bool>,
                })
                .await?;
                if use_now {
                    store_new_files_in(Some(place.id)).await?;
                }

                Ok(Some(place.id))
            })
            .await?;
            let Some(id) = saved else {
                return Ok(Err(Invalid::form(format!(
                    "The library keeps at most {} storages. Remove one that holds no files, and add this one then.",
                    place::MOST
                ))));
            };
            tracing::info!(
                actor = %arrived.id,
                storage = %id,
                served_from = %served_from,
                takes_new_files = use_now,
                "Media: a storage was added"
            );
            name_to_the_admin(&served_from).await?;

            Ok(Ok(id.to_string()))
        })
        .await
    }

    async fn update(
        &self,
        request: &Request,
        id: &str,
        values: &Values,
    ) -> laravel::Result<Option<Result<(), Invalid>>> {
        // Nothing of the two places that are no bucket can be saved: their form has no box.
        if matches!(id, ENVIRONMENT | THIS_SERVER) {
            return Ok(Some(Ok(())));
        }
        let Some(id) = key(id) else {
            return Ok(None);
        };
        let arrived = Actor::of(request)?;
        let rules = Rules::of_application();
        let places = places().await?;
        let Some(place) = places.find(id).filter(|place| place.is_bucket()).cloned() else {
            return Ok(None);
        };
        // Which bucket it is stays as it was saved. What can change: how it is addressed, where
        // browsers load its files from, and its keys.
        let mut bucket = place.as_bucket();
        bucket.path_style = value(values, PATH_STYLE) == "1";
        bucket.public_url = match public_address(value(values, PUBLIC_URL), &rules) {
            Ok(address) => address,
            Err(invalid) => return Ok(Some(Err(invalid))),
        };
        if !is_bucket_name(&bucket.bucket, bucket.path_style) {
            return Ok(Some(Err(Invalid::field(
                PATH_STYLE,
                "This bucket's name has a dot in it, so it is reached only as part of the path.",
            ))));
        }
        let keys = match typed_keys(values, &bucket) {
            Ok(Some(keys)) => keys,
            // Kept as they are saved, when they can still be read.
            Ok(None) => match place.opened() {
                Some(keys) => keys,
                None => {
                    return Ok(Some(Err(Invalid::field(
                        KEY_ID,
                        "The saved keys can't be read, so they can't be kept: type the access key ID and its secret \
                         again.",
                    ))));
                }
            },
            Err(invalid) => return Ok(Some(Err(invalid))),
        };
        let proven = match proof::test(bucket.clone(), keys.clone()).await? {
            Ok(proven) => proven,
            Err(failed) => return Ok(Some(Err(Invalid::form(failed.said())))),
        };
        let sealed = keys.sealed()?;
        let served_from = proven.served_from.clone();

        actor::to_the_end(async move {
            let saved = actor::change(async |_| {
                let held: Vec<Place> = Place::query()
                    .filter(Place::id.eq(id))
                    .order_by(Place::id.asc())
                    .lock_for_update()
                    .get()
                    .await?;
                let Some(now) = held.into_iter().next() else {
                    return Ok(None);
                };
                still_allowed::<U>(&arrived).await?;
                // Someone else saved it while this was being tested: nothing is written over theirs.
                if now.updated_at != place.updated_at {
                    return Ok(Some(false));
                }
                let row = Place::query().filter(Place::id.eq(id));
                update!(row {
                    path_style: bucket.path_style,
                    public_url: bucket.public_url.clone(),
                    served_from: proven.served_from.clone(),
                    keys: sealed.clone(),
                    updated_at: laravel::now().timestamp(),
                })
                .await?;

                Ok(Some(true))
            })
            .await?;
            match saved {
                None => Ok(None),
                Some(false) => Ok(Some(Err(Invalid::stale()))),
                Some(true) => {
                    tracing::info!(
                        actor = %arrived.id,
                        storage = %id,
                        served_from = %served_from,
                        "Media: a storage's settings were saved"
                    );
                    name_to_the_admin(&served_from).await?;

                    Ok(Some(Ok(())))
                }
            }
        })
        .await
    }

    async fn bulk(&self, request: &Request, action: &str, ids: &[String]) -> laravel::Result<Notice> {
        let arrived = Actor::of(request)?;
        let ids: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        match action {
            USE | TEST => {
                let mut ids = ids.into_iter();
                let (Some(id), None) = (ids.next(), ids.next()) else {
                    return Ok(Notice::error("Choose one storage for this."));
                };
                if action == USE {
                    choose::<U>(arrived, id.to_owned()).await
                } else {
                    test(id).await
                }
            }
            REMOVE => {
                let keys: Vec<i64> = ids.iter().filter_map(|id| key(id)).collect();
                if keys.len() != ids.len() || keys.is_empty() {
                    return Ok(Notice::error(
                        "Only a bucket that was added here can be removed. Nothing was removed.",
                    ));
                }

                remove::<U>(arrived, keys).await
            }
            // The three actions there are, by their names: nothing else is ever run.
            _ => laravel::abort!(403),
        }
    }
}

/// The saved bucket `id` with its keys, tested as it is saved.
async fn tested(id: i64) -> laravel::Result<Result<Place, Notice>> {
    let places = places().await?;
    let Some(place) = places.find(id).filter(|place| place.is_bucket()).cloned() else {
        return Ok(Err(Notice::error("That storage is no longer there.")));
    };
    let Some(keys) = place.opened() else {
        return Ok(Err(Notice::error(
            "This storage's keys can't be read: the application's key (APP_KEY) was changed after they were saved. \
             Open the storage and type its keys again.",
        )));
    };

    Ok(match proof::test(place.as_bucket(), keys).await? {
        Ok(_) => Ok(place),
        Err(failed) => Err(Notice::error(failed.said())),
    })
}

/// "Test connection", for one row.
async fn test(id: &str) -> laravel::Result<Notice> {
    let Some(id) = key(id) else {
        return Ok(Notice::success(
            "Nothing to test: this storage is the server's own, and is not reached over the network from here.",
        ));
    };

    Ok(match tested(id).await? {
        Ok(_) => Notice::success(
            "The connection works: a test file was written, read back, loaded from the public address and deleted.",
        ),
        Err(notice) => notice,
    })
}

/// "Store new files here", for one row.
async fn choose<U: AdminUser>(arrived: Actor, id: String) -> laravel::Result<Notice> {
    // A bucket takes new files only when it can be reached with its keys as they are saved.
    let bucket = match key(&id) {
        Some(key) => match tested(key).await? {
            Ok(place) => Some(place.id),
            Err(notice) => return Ok(notice),
        },
        None if id == ENVIRONMENT || id == THIS_SERVER => None,
        None => return Ok(Notice::error("That storage is no longer there.")),
    };

    actor::to_the_end(async move {
        let chosen = actor::change(async |_| {
            still_allowed::<U>(&arrived).await?;
            let chosen = match (bucket, id.as_str()) {
                (Some(bucket), _) => Some(bucket),
                (None, ENVIRONMENT) => None,
                // This server's disk has a row from the first time it is chosen.
                (None, _) => {
                    let rows: Vec<Place> = Place::query()
                        .filter(Place::kind.eq(DISK))
                        .order_by(Place::id.asc())
                        .lock_for_update()
                        .get()
                        .await?;
                    Some(match rows.into_iter().next() {
                        Some(row) => row.id,
                        None => {
                            create!(Place {
                                kind: DISK,
                                service: "",
                                bucket: "",
                                region: "",
                                endpoint: "",
                                path_style: false,
                                folder: "",
                                public_url: "",
                                served_from: "",
                                keys: "",
                                current: None::<bool>,
                            })
                            .await?
                            .id
                        }
                    })
                }
            };
            store_new_files_in(chosen).await?;

            Ok(chosen)
        })
        .await?;
        tracing::info!(
            actor = %arrived.id,
            storage = %chosen.map_or_else(|| ENVIRONMENT.to_owned(), |id| id.to_string()),
            "Media: where new files are stored was changed"
        );

        Ok(Notice::success(
            "New files are stored there from now on. Files already in the library stay where they are.",
        ))
    })
    .await
}

/// "Remove", for buckets that hold no file and take none.
async fn remove<U: AdminUser>(arrived: Actor, ids: Vec<i64>) -> laravel::Result<Notice> {
    actor::to_the_end(async move {
        let removed = actor::change(async |_| {
            let held: Vec<Place> = Place::query()
                .filter(Place::id.is_in(ids.clone()))
                .order_by(Place::id.asc())
                .lock_for_update()
                .get()
                .await?;
            still_allowed::<U>(&arrived).await?;
            let found: Vec<i64> = held.iter().map(|place| place.id).collect();
            if found.is_empty() {
                return Ok(Err("That storage is no longer there."));
            }
            let lately = laravel::now().timestamp().as_second() - KEPT_AFTER_USE;
            if held
                .iter()
                .any(|place| place.takes_new_files() || place.updated_at.as_second() > lately)
            {
                return Ok(Err(
                    "A storage that takes new files, or took them until a moment ago, can't be removed: an upload may \
                     still be on its way to it. Choose another storage for new files, and remove this one in a quarter \
                     of an hour.",
                ));
            }
            let holding = db::table(crate::item::TABLE)
                .filter(crate::item::Item::storage.is_in(found.clone()))
                .count()
                .await?;
            if holding > 0 {
                return Ok(Err(
                    "A storage that still holds files can't be removed: they are served from it. Nothing was removed.",
                ));
            }
            Place::query().filter(Place::id.is_in(found.clone())).delete().await?;

            Ok(Ok(found))
        })
        .await?;

        Ok(match removed {
            Ok(removed) => {
                tracing::info!(actor = %arrived.id, storages = ?removed, "Media: storages were removed");
                Notice::success("Storage removed.")
            }
            Err(why) => Notice::error(why),
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buckets_name_is_what_can_stand_in_front_of_a_hosts_name() {
        for name in ["abc", "my-bucket", "photos2026", "a1b", &"a".repeat(63)] {
            assert!(is_bucket_name(name, false), "{name}");
        }
        for name in [
            "",
            "ab",
            &"a".repeat(64),
            "My-Bucket",
            "my_bucket",
            "-bucket",
            "bucket-",
            "my.bucket",
            "evil.example.com",
            "a/b",
            "a b",
            "bucket#",
            "bucket@host",
            "bücket",
            "a..b",
        ] {
            assert!(!is_bucket_name(name, false), "{name}");
        }
        // In the path a dot is a dot, between parts that are each a name.
        assert!(is_bucket_name("www.example.com", true));
        for name in ["a..b", ".ab", "ab.", "a.-b", "..", "a/../b"] {
            assert!(!is_bucket_name(name, true), "{name}");
        }
    }

    #[test]
    fn a_region_is_one_plain_word() {
        for region in ["eu-west-1", "us-east-1", "auto", "fra1"] {
            assert!(is_region(region), "{region}");
        }
        for region in [
            "",
            "EU",
            "eu west",
            "eu.west",
            "eu-west-1.evil.example",
            "-eu",
            "eu-",
            "a/b",
            "a#b",
            &"a".repeat(41),
        ] {
            assert!(!is_region(region), "{region}");
        }
    }

    #[test]
    fn a_folder_is_plain_steps_between_single_slashes() {
        for (typed, kept) in [
            ("", ""),
            ("/", ""),
            ("site", "site"),
            ("/a/b/", "a/b"),
            ("a_b/c-d/e.f~", "a_b/c-d/e.f~"),
        ] {
            assert_eq!(folder(typed).as_deref(), Some(kept), "{typed}");
        }
        for typed in [
            "a//b",
            "../x",
            "a/../b",
            "a/./b",
            ".",
            "a b",
            "a%2fb",
            "a\\b",
            "a?b",
            "a#b",
            "ü",
            &"a/".repeat(120),
        ] {
            assert_eq!(folder(typed), None, "{typed}");
        }
    }

    #[test]
    fn keys_are_typed_together_or_not_at_all() {
        let bucket = Bucket {
            service: OTHER.to_owned(),
            bucket: "files".to_owned(),
            region: NO_REGION.to_owned(),
            endpoint: "https://storage.example.com".to_owned(),
            path_style: true,
            folder: String::new(),
            public_url: String::new(),
        };
        let typed = |id: &str, secret: &str| {
            typed_keys(
                &Values::from([
                    (KEY_ID.to_owned(), id.to_owned()),
                    (SECRET.to_owned(), secret.to_owned()),
                ]),
                &bucket,
            )
        };

        assert!(matches!(typed("", ""), Ok(None)));
        assert!(matches!(typed("AKIAEXAMPLE", "a-long-secret/+="), Ok(Some(_))));
        for (id, secret) in [
            ("AKIAEXAMPLE", ""),
            ("", "a-long-secret"),
            ("ab", "a-long-secret"),
            ("AKIA EXAMPLE", "a-long-secret"),
            ("AKIAEXAMPLE", "short"),
            ("AKIAEXAMPLE", "with space in it"),
        ] {
            assert!(typed(id, secret).is_err(), "{id:?} {secret:?}");
        }
    }

    #[test]
    fn an_id_is_a_key_written_in_plain_digits_or_one_of_the_two_names() {
        assert_eq!(key("7"), Some(7));
        for other in [
            "",
            "0",
            "07",
            "+7",
            " 7",
            "7 ",
            "environment",
            "disk",
            "7; drop table media_storage",
        ] {
            assert_eq!(key(other), None, "{other:?}");
        }
    }
}
