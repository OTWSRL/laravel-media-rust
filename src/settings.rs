//! The Media Settings screen: where the library keeps its files.
//!
//! It is a list of places, as every list of the admin is one: the place the server's
//! environment names, this server's disk, and each bucket an administrator added. The list says
//! where new files go, since when, and how many files each place holds. A bucket is added and
//! changed on a form, and saved only when a test of exactly what is being saved passes
//! (`proof`). Under each row: "Store new files here", "Test connection", and "Remove", which
//! removes a bucket that was added and never used, or was emptied since.
//!
//! Changing where new files go moves no file. A file stays where it was stored and is served
//! from there, which is why a place that took new files is not removed before the command
//! `media:move` has taken its files to another one ([`frees`]).
//!
//! Every change holds every place first, in the order of their keys, and then asks again who
//! is asking: two changes go one after the other, and there is one order to hold in. Nothing
//! slow is done under that hold: a bucket is tested, and this server's disk tried, before it.

use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;

use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::Request;
use laravel::time::Timestamp;
use otwdesign_admin::{
    Action, Admin, AdminUser, BulkAction, Column, Field, Invalid, ListQuery, Listing, Notice, Resource, Row, Unfit,
    Values,
};
use spatie_medialibrary::MediaLibrary;

use crate::actor::{self, Actor, NotNow, Turn};
use crate::capability::MANAGE_MEDIA_SETTINGS;
use crate::place::{self, AMAZON, BUCKET, Bucket, DISK, Keys, NewFiles, OTHER, Place, Places, Unusable, places};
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
const PRIVATE: &str = "private";
const KEY_ID: &str = "key_id";
const SECRET: &str = "secret";
const USE_NOW: &str = "use_now";
const ABOUT: &str = "about";
const CONFIRM: &str = "confirm";

/// The region a service that names none is signed for.
const NO_REGION: &str = "us-east-1";

/// What the form on which a bucket is added says of the service it is on. The storage client
/// reads what a service answers without a limit of size, and nothing in this package can give
/// it one: so whoever adds a service is told what adding it means.
const TRUSTED_LIKE_THE_DATABASE: &str = "A storage service you add here is trusted as the site's database is. While \
                                         it answers, it can make the site use memory without bound, and only the \
                                         memory limit of the site's container ends that: add a service only if you \
                                         trust it so.";

/// What it means that a bucket's files are private, said at the box that makes them so.
const PRIVATE_MEANS: &str = "The bucket stays closed, and each file gets an address on this site. Whoever has that address \
                             can open the file, for as long as the file is there. The site sends them on to the \
                             service's own address, which browsers have to be able to reach. The access key ID stands \
                             in it for everyone to see, and the secret never does: use a key that opens this bucket \
                             only and may do nothing else.";

/// What is added to that once files went to the bucket: some are shown in texts with the addresses they had.
const PRIVATE_FOR_GOOD: &str = "It can't be changed any more, since new files were stored here. For the other kind, add \
                                another storage. Whoever runs the site moves the files there with the command media:move.";

/// What choosing this server's disk means, asked on the disk's own screen before it is chosen.
const ON_THIS_SERVERS_DISK: &str = "Tick this to keep new files in a folder of the machine this copy of the site runs \
                                    on. On a site that runs as several copies, or in a container whose disk can't \
                                    be written or is not kept, a file stored here is not found by the other copies \
                                    and is lost with the container. Files already in the library stay where they are.";

/// What a change is told when a row of the table can't be read: nothing is changed beside it.
const A_ROW_CANT_BE_READ: &str = "Nothing was changed: the table of storages holds a row that can't be read. Whoever \
                                  runs the site has to put it right in the database first.";

/// What it is told when the table is one from before, and `migrate` hasn't run.
const THE_TABLE_IS_OLDER: &str = "Nothing was changed: the table of storages is from an older version of the library. \
                                  Whoever runs the site has to run the command migrate first, and change nothing in \
                                  the table by hand: the keys of the storages lie in it.";

/// What a change is told when the table refused it because another change was saved at the
/// same moment: the same place added twice, or two places chosen for new files.
const AT_THE_SAME_MOMENT: &str = "Nothing was saved: another change to the storages was saved at the same moment. \
                                  Look at the list, and try again if this storage is not there.";

const NO_LONGER_THERE: &str = "That storage is no longer there.";

/// What a change of the storages is told that ended with nothing changed, at no fault of what
/// was sent, or that may have been made and may not.
fn not_now(why: NotNow) -> String {
    why.said("Nothing was changed", "the storages are")
}

/// The same, when that is why the database ended a change of `actor`'s, which the log then says.
fn ended_by_the_database(actor: i64, error: &laravel::Error) -> Option<String> {
    let why = actor::not_now(error)?;
    // One that may have been made has its own line, which says so.
    if why != NotNow::Unknown {
        tracing::warn!(
            actor = %actor,
            reason = %error,
            "Media: a change of the storages was ended by the database, which would not wait longer, and nothing was \
             changed"
        );
    }

    Some(not_now(why))
}

/// The key of the row that says, where the site's database is SQLite, why no bucket is added
/// and none takes new files.
const ON_SQLITE: &str = "sqlite";

/// What a bucket's row says of new files where the site's database is SQLite: that none go
/// there, and, for one that was chosen while the site ran on another database, that none is
/// stored anywhere until this server's disk is chosen.
const NO_NEW_FILES_ON_SQLITE: &str = "None: the site's database is SQLite";
const CHOSEN_AND_NOT_USED_ON_SQLITE: &str = "Chosen, and no file is stored: the site's database is SQLite. Open \
                                             \"This server's disk\" and tick its box";

/// What a change that would send new files to a bucket is told where the site's database is
/// SQLite: the reason, and that nothing was changed.
fn refused_on_sqlite() -> String {
    format!("Nothing was changed. {}", place::NO_BUCKET_ON_SQLITE)
}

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

/// The public address as it is kept: read once, and written again from what was read. Private files have none: an
/// address is signed for the service's own host, and another host in front would refuse it.
fn public_address(typed: &str, private: bool, rules: &Rules) -> Result<String, Invalid> {
    if typed.is_empty() {
        return Ok(String::new());
    }
    if private {
        return Err(Invalid::field(
            PUBLIC_URL,
            "Private files are opened at the service's own address, and nothing can stand in front of it. Leave this \
             empty, or untick \"Files are private\".",
        ));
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
            .map(|address| address.origin())
            .map_err(|why| Invalid::field(ENDPOINT, why.said()))?,
    };
    let Some(folder) = folder(value(values, FOLDER)) else {
        return Err(Invalid::field(
            FOLDER,
            "A folder is letters, digits, dots, hyphens, underscores and ~, with single slashes between its parts.",
        ));
    };

    let private = value(values, PRIVATE) == "1";
    let described = Bucket {
        service: service.to_owned(),
        bucket: bucket.to_owned(),
        region: region.to_owned(),
        endpoint,
        path_style,
        folder,
        public_url: public_address(value(values, PUBLIC_URL), private, rules)?,
        private,
    };
    in_the_path_where_it_has_to_be(&described, rules)?;

    Ok(described)
}

/// A service whoever runs the site named as their own is reached at the address they named:
/// a bucket in front of its host's name would be another host, so there the bucket is part of
/// the path, and the form says so at the box that decides it.
fn in_the_path_where_it_has_to_be(bucket: &Bucket, rules: &Rules) -> Result<(), Invalid> {
    match bucket.connects_to(rules) {
        Err(why @ reach::Refused::BucketInFront) => Err(Invalid::field(PATH_STYLE, why.said())),
        // Anything else that is wrong with the address is said by the test, which reads it too.
        _ => Ok(()),
    }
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

/// What the disk that records name `name` is, for a person: a place's own name, or that the application's
/// settings define it.
pub(crate) fn what_is(places: &Places, name: &str) -> String {
    match place::place_of(name) {
        Some(id) => match places.find(id) {
            Some(place) => {
                let mut what = named(place);
                if !place.folder.is_empty() {
                    what += &format!(", folder {}", place.folder);
                }
                if place.private {
                    what += ", private";
                }

                what
            }
            None => "A storage that is no longer among the library's".to_owned(),
        },
        None if name == place::THIS_SERVER => "This server's disk".to_owned(),
        None if place::is_private_as_configured(name) => "A disk of the application's settings, private".to_owned(),
        None => "A disk of the application's settings".to_owned(),
    }
}

/// Where the files of a bucket are opened, as the list says it.
fn served(place: &Place) -> String {
    if place.private {
        format!("This site, which leads to {}", place.served_from)
    } else {
        place.served_from.clone()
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

/// Whether one answer of the admin can name the address `this` beside the addresses of
/// `others`, the places that are there already: asked of the admin itself, which writes them
/// into one header of a page and knows how long that header may be.
///
/// An address among `others` that the admin can't name at all, as one written into the table
/// from outside may be, is left out of every page by the admin and is left out here.
async fn fits(others: Vec<&str>, this: &str) -> laravel::Result<Result<(), Invalid>> {
    let admin = laravel::resolve::<Admin>().await?;
    let mut all: Vec<&str> = others
        .into_iter()
        .filter(|other| !matches!(admin.pictures_fit([*other]), Err(Unfit::Unnamed { .. })))
        .collect();
    all.push(this);

    Ok(match admin.pictures_fit(all.iter().copied()) {
        Ok(()) => Ok(()),
        Err(Unfit::TooLong) => Err(Invalid::form(
            "The address this storage's files would be served from is too long to be named beside the other \
             storages' addresses in the admin's pages: pictures from it would not show there. Shorten its public \
             address or its folder, or remove a storage that holds nothing.",
        )),
        Err(Unfit::Unnamed { why, .. }) => Err(Invalid::form(format!(
            "The address this storage's files would be served from can't be named in the admin's pages: {why}."
        ))),
    })
}

/// The addresses the files of every bucket but `except` are served from.
fn others(places: &Places, except: Option<i64>) -> Vec<&str> {
    places
        .rows()
        .iter()
        .filter(|place| place.is_bucket() && Some(place.id) != except && !place.served_from.is_empty())
        .map(|place| place.served_from.as_str())
        .collect()
}

/// Why nothing is changed beside `places`: one of their rows can't be read, and may be the one that says where new files
/// go.
fn nothing_is_changed(places: &Places) -> Option<&'static str> {
    places.unread_because().map(|why| match why {
        Unusable::TableIsOlder => THE_TABLE_IS_OLDER,
        _ => A_ROW_CANT_BE_READ,
    })
}

/// Whether `bucket` may be added beside `places`: there is room for it, and it is not one of
/// them already.
fn may_be_added(places: &Places, bucket: &Bucket) -> Result<(), Invalid> {
    if let Some(why) = nothing_is_changed(places) {
        return Err(Invalid::form(why));
    }
    if places.rows().len() >= place::MOST {
        return Err(Invalid::form(format!(
            "The library keeps at most {} storages. Remove one that holds nothing, and add this one then.",
            place::MOST
        )));
    }
    let what = bucket.what();
    if places
        .rows()
        .iter()
        .any(|place| place.what == what || (place.is_bucket() && place.as_bucket().what() == what))
    {
        return Err(Invalid::form(
            "This bucket and folder are already among the storages. Open it there to change its keys or its \
             public address.",
        ));
    }

    Ok(())
}

/// Whether the person who sent the request holds the screen's capability at this moment, read
/// again inside the change's transaction, behind its hold.
async fn still_allowed<U: AdminUser>(arrived: &Actor) -> laravel::Result<()> {
    if !actor::holds_now::<U>(arrived, MANAGE_MEDIA_SETTINGS).await? {
        laravel::abort!(403);
    }

    Ok(())
}

/// Makes `chosen` the place new files go to, or, with `None`, hands the choice back to the
/// environment. Inside a transaction in which every place is held (`held`): two people who
/// choose at once go one after the other, and no moment has two places that say so. The table
/// itself lets no second row say so either. A place that is chosen is marked as used in the
/// same statement, for good. The answer says whether anything was changed.
async fn store_new_files_in(held: &Places, chosen: Option<i64>) -> laravel::Result<bool> {
    let now = laravel::now().timestamp();
    // Chosen again, the place that takes new files goes on taking them since when it did.
    let chosen_already = match chosen {
        Some(id) => held
            .rows()
            .iter()
            .any(|place| place.id == id && place.takes_new_files()),
        None => held.current().is_none(),
    };
    if chosen_already {
        return Ok(false);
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
            used: true,
            updated_at: now,
        })
        .await?;
    }

    Ok(true)
}

/// Whether a small file can be written to this server's disk and removed again at this moment,
/// or why it was not tried. The trial runs to its end whatever becomes of the request that
/// asked, so that the file is removed.
async fn this_servers_disk_takes_a_file() -> laravel::Result<Result<bool, NotNow>> {
    let Ok(disk) = laravel::storage::disk(place::THIS_SERVER) else {
        return Ok(Ok(false));
    };
    let file = format!("storage-test-{}.txt", laravel::str::random(32).to_lowercase());
    let trial = async move {
        let written = disk.put(&file, "a test of this server's disk").await.is_ok();
        // Tried whatever became of the write: a write that failed halfway may have left the file.
        let removed = disk.delete(&file).await.is_ok();

        Ok(Ok(written && removed))
    };

    actor::to_the_end(trial, |why| Ok(Err(why))).await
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

    /// The screen decides where every new file goes and holds a bucket's keys. Its forms and
    /// every change ask for the password again. The list does not: it is shown to an
    /// administrator's open session, with each storage's service and bucket, its folder, the
    /// address its files are served from, how many files it holds and since when, and with no
    /// key and no part of one.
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

    /// A bucket is added here, on every database but SQLite: there the list has no way to a
    /// form for one, and the route that takes such a form refuses it (`create`).
    fn creatable(&self) -> bool {
        !place::rows_are_in_sqlite()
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
                    "You are about to remove this storage's settings from your site. Only a storage that never \
                     took new files, or whose files were moved to another one, can be removed.\n'Cancel' to stop, \
                     'OK' to remove.",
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
        // With the rows in SQLite the library keeps its files on this server's disk only: the
        // list says so first, and at each bucket.
        let on_sqlite = place::rows_are_in_sqlite();
        let mut rows = Vec::new();
        if on_sqlite {
            let state = if NewFiles::by(&places) == Some(NewFiles::ToASavedBucket) {
                " New files are set to go to a bucket, so no file is stored at the moment: open \"This server's \
                 disk\" and tick its box."
            } else {
                ""
            };
            rows.push(
                Row::new(ON_SQLITE)
                    .cell(
                        "place",
                        format!(
                            "{} No bucket is added here, and none takes new files. Files already in a bucket are still \
                             shown, and can be deleted.{state}",
                            place::NO_BUCKET_ON_SQLITE
                        ),
                    )
                    .cell("folder", "")
                    .cell("served", "")
                    .cell("files", "")
                    .cell("new", "—")
                    .locked(),
            );
        }
        rows.extend([
            Row::new(ENVIRONMENT)
                .cell(
                    "place",
                    format!("As the server is set up (the disk `{}`)", library.config.disk),
                )
                .cell("folder", "")
                .cell("served", "")
                .cell("files", files(None))
                .cell(
                    "new",
                    // Beside a row that can't be read nothing is stored anywhere: it may be the one that takes new files.
                    new_files_say(places.unread().is_empty() && places.current().is_none(), None, &zone),
                ),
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
        ]);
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
                    .cell("served", served(place))
                    .cell("files", files(Some(place.id)))
                    .cell(
                        "new",
                        match (on_sqlite, place.takes_new_files()) {
                            (true, true) => CHOSEN_AND_NOT_USED_ON_SQLITE.to_owned(),
                            (true, false) => NO_NEW_FILES_ON_SQLITE.to_owned(),
                            (false, current) => new_files_say(current, place.since, &zone),
                        },
                    ),
            );
        }
        // A row the program can't read is said, so that someone looks: it is no place to anyone
        // until it is put right, and nothing here can change it.
        let why = if places.unread_because() == Some(Unusable::TableIsOlder) {
            "A storage that can't be read until the command migrate has run: the table of storages is from an older \
             version of the library. Whoever runs the site has to run it, and change nothing in the table by hand: the \
             keys of the storages lie in it. Until then no file is stored anywhere."
        } else {
            "A row of the table of storages that can't be read. Whoever runs the site has to put it right in the \
             database: until then no file is stored anywhere."
        };
        for key in places.unread() {
            rows.push(
                Row::new(format!("unreadable-{key}"))
                    .cell("place", why)
                    .cell("folder", "")
                    .cell("served", "")
                    .cell("files", files(Some(*key)))
                    .cell("new", "—")
                    .locked(),
            );
        }
        let total = rows.len() as u64;

        Ok(Listing { rows, total })
    }

    async fn fields(&self, _: &Request, id: Option<&str>) -> laravel::Result<Vec<Field>> {
        // The two places that are no bucket have nothing to fill in. The environment's screen
        // says what it is. This server's disk is chosen on its own screen, by a box that says
        // what choosing it means.
        match id {
            Some(ENVIRONMENT) => {
                return Ok(vec![Field::text(ABOUT, "Storage").disabled().max(255).help(
                    "Nothing is set here. Choose \"Store new files here\" to keep new files in this place. Files \
                     already in the library stay where they are.",
                )]);
            }
            Some(THIS_SERVER) => {
                return Ok(vec![
                    Field::text(ABOUT, "Storage").disabled().max(255),
                    Field::checkbox(CONFIRM, "Store new files on this server's disk").help(ON_THIS_SERVERS_DISK),
                ]);
            }
            _ => {}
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
        let address_help = "For a service that isn't Amazon's: where it is reached, such as \
                            https://storage.example.com. Leave it empty for Amazon S3.";
        let private = Field::checkbox(PRIVATE, "Files are private");
        let private = if saved.as_ref().is_some_and(|place| place.used) {
            private.help(format!("{PRIVATE_MEANS} {PRIVATE_FOR_GOOD}")).disabled()
        } else {
            private.help(PRIVATE_MEANS)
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
            // Said where a service is added, and on no other page.
            fixed(Field::text(ENDPOINT, "Address").max(255).help(if adding {
                format!("{address_help} {TRUSTED_LIKE_THE_DATABASE}")
            } else {
                address_help.to_owned()
            })),
            Field::checkbox(PATH_STYLE, "The bucket is part of the path").help(
                "Tick it for a service that is reached at its own address with the bucket after it, as in \
                 https://storage.example.com/bucket.",
            ),
            fixed(Field::text(FOLDER, "Folder").max(200).help(
                "A folder inside the bucket for the library's files. Empty keeps them at the top of the bucket.",
            )),
            private,
            Field::text(PUBLIC_URL, "Public address").max(500).help(
                "The address browsers load the bucket from, when it isn't the bucket's own, such as a content \
                 delivery network in front of it: https://cdn.example.com. The folder is added to it. Empty means \
                 the bucket's own address. Everyone has to be able to read the files there. Leave it empty where \
                 files are private.",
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
        match id {
            ENVIRONMENT => {
                let library = laravel::resolve::<MediaLibrary>().await?;

                return Ok(Some(Values::from([(
                    ABOUT.to_owned(),
                    format!("As the server is set up (the disk `{}`)", library.config.disk),
                )])));
            }
            THIS_SERVER => {
                let chosen = places().await?.current().is_some_and(|place| place.kind == DISK);

                return Ok(Some(Values::from([
                    (ABOUT.to_owned(), "This server's disk".to_owned()),
                    (CONFIRM.to_owned(), if chosen { "1" } else { "" }.to_owned()),
                ])));
            }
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
            (PRIVATE.to_owned(), if place.private { "1" } else { "" }.to_owned()),
            (PUBLIC_URL.to_owned(), place.public_url.clone()),
        ])))
    }

    async fn create(&self, request: &Request, values: &Values) -> laravel::Result<Result<String, Invalid>> {
        let arrived = Actor::of(request)?;
        // No bucket is added where the site's database is SQLite: refused here, at the route,
        // whatever sent the form, before anything is read of it or sent to any service.
        if place::sqlite_with_a_bucket(NewFiles::ToASavedBucket).await? {
            return Ok(Err(Invalid::form(refused_on_sqlite())));
        }
        // Counted at the door: see `actor::turn`.
        let Some(turn) = actor::turn(&arrived).await? else {
            return Ok(Err(Invalid::form(actor::ANOTHER_CHANGE)));
        };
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
        // Looked at first as the request read the places, so that what can't be saved is not
        // tested either. Each is asked again where it is written.
        let places = places().await?;
        if let Err(invalid) = may_be_added(&places, &bucket) {
            return Ok(Err(invalid));
        }
        let served_from = match proof::serves(&bucket, &keys, &rules).await {
            Ok(served) => served.from(),
            Err(failed) => return Ok(Err(Invalid::form(failed.said()))),
        };
        if let Err(invalid) = fits(others(&places, None), &served_from).await? {
            return Ok(Err(invalid));
        }
        // Tested with exactly what is saved below.
        let proven = match proof::test(bucket.clone(), keys.clone()).await? {
            Ok(proven) => proven,
            Err(failed) => return Ok(Err(Invalid::form(failed.said()))),
        };
        let use_now = value(values, USE_NOW) == "1";
        let sealed = keys.sealed()?;

        let add = async move {
            let _turn = turn;
            let saved = actor::change_in_turn(Some(&arrived), actor::TAKES, async |_| {
                let held = place::held().await?;
                still_allowed::<U>(&arrived).await?;
                // Asked again where it is written, behind the hold: two administrators may be
                // adding at once, and each saw the places as they were before the other's.
                if let Err(invalid) = may_be_added(&held, &bucket) {
                    return Ok(Err(invalid));
                }
                if let Err(invalid) = fits(others(&held, None), &proven.served_from).await? {
                    return Ok(Err(invalid));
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
                    private: bucket.private,
                    keys: sealed.clone(),
                    current: None::<bool>,
                    used: false,
                    what: bucket.what(),
                })
                .await?;
                if use_now {
                    store_new_files_in(&held, Some(place.id)).await?;
                }

                Ok(Ok(place.id))
            })
            .await
            .and_then(|made| {
                made.said(|saved, kept| {
                    if let Ok(id) = saved {
                        tracing::warn!(
                            actor = %arrived.id,
                            storage = %id,
                            served_from = %proven.served_from,
                            private = bucket.private,
                            takes_new_files = use_now,
                            kept,
                            "Media: a storage was added"
                        );
                    }
                })
            });
            let id = match saved {
                Ok(Ok(id)) => id,
                Ok(Err(invalid)) => return Ok(Err(invalid)),
                // The table refused it: where nothing could be held (an empty table), two
                // changes at once are told apart by the table's own unique columns.
                Err(error) if actor::said_twice(&error) => return Ok(Err(Invalid::form(AT_THE_SAME_MOMENT))),
                Err(error) => match ended_by_the_database(arrived.id, &error) {
                    Some(said) => return Ok(Err(Invalid::form(said))),
                    None => return Err(error),
                },
            };

            Ok(Ok(id.to_string()))
        };

        actor::to_the_end(add, |why| Ok(Err(Invalid::form(not_now(why))))).await
    }

    async fn update(
        &self,
        request: &Request,
        id: &str,
        values: &Values,
    ) -> laravel::Result<Option<Result<(), Invalid>>> {
        let arrived = Actor::of(request)?;
        match id {
            // Nothing of the environment's place can be saved: its form has no box.
            ENVIRONMENT => return Ok(Some(Ok(()))),
            // This server's disk is chosen here, by the box that says what that means.
            THIS_SERVER => {
                if value(values, CONFIRM) != "1" {
                    return Ok(Some(Err(Invalid::field(
                        CONFIRM,
                        "Tick the box to store new files on this server's disk, or leave this screen without saving.",
                    ))));
                }
                let Some(turn) = actor::turn(&arrived).await? else {
                    return Ok(Some(Err(Invalid::form(actor::ANOTHER_CHANGE))));
                };

                return Ok(Some(
                    choose::<U>(arrived, turn, Chosen::ThisServer)
                        .await?
                        .map_err(Invalid::form),
                ));
            }
            _ => {}
        }
        let Some(id) = key(id) else {
            return Ok(None);
        };
        let Some(turn) = actor::turn(&arrived).await? else {
            return Ok(Some(Err(Invalid::form(actor::ANOTHER_CHANGE))));
        };
        let rules = Rules::of_application();
        let places = places().await?;
        let Some(place) = places.find(id).filter(|place| place.is_bucket()).cloned() else {
            return Ok(None);
        };
        // Which bucket it is stays as it was saved. What can change: how it is addressed, where
        // browsers load its files from, and its keys.
        let mut bucket = place.as_bucket();
        bucket.path_style = value(values, PATH_STYLE) == "1";
        // A place that files went to stays what it is: texts show them with the addresses they had.
        if !place.used {
            bucket.private = value(values, PRIVATE) == "1";
        }
        bucket.public_url = match public_address(value(values, PUBLIC_URL), bucket.private, &rules) {
            Ok(address) => address,
            Err(invalid) => return Ok(Some(Err(invalid))),
        };
        if !is_bucket_name(&bucket.bucket, bucket.path_style) {
            return Ok(Some(Err(Invalid::field(
                PATH_STYLE,
                "This bucket's name has a dot in it, so it is reached only as part of the path.",
            ))));
        }
        if let Err(invalid) = in_the_path_where_it_has_to_be(&bucket, &rules) {
            return Ok(Some(Err(invalid)));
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
        let served_from = match proof::serves(&bucket, &keys, &rules).await {
            Ok(served) => served.from(),
            Err(failed) => return Ok(Some(Err(Invalid::form(failed.said())))),
        };
        if let Err(invalid) = fits(others(&places, Some(id)), &served_from).await? {
            return Ok(Some(Err(invalid)));
        }
        let proven = match proof::test(bucket.clone(), keys.clone()).await? {
            Ok(proven) => proven,
            Err(failed) => return Ok(Some(Err(Invalid::form(failed.said())))),
        };
        let sealed = keys.sealed()?;

        let save = async move {
            let _turn = turn;
            let saved = actor::change_in_turn(Some(&arrived), actor::TAKES, async |_| {
                let held = place::held().await?;
                still_allowed::<U>(&arrived).await?;
                if let Some(why) = nothing_is_changed(&held) {
                    return Ok(Some(Err(Invalid::form(why))));
                }
                let Some(now) = held.find(id).filter(|place| place.is_bucket()) else {
                    return Ok(None);
                };
                // Someone else saved it while this was being tested: nothing is written over theirs.
                if now.updated_at != place.updated_at || now.used != place.used {
                    return Ok(Some(Err(Invalid::stale())));
                }
                if let Err(invalid) = fits(others(&held, Some(id)), &proven.served_from).await? {
                    return Ok(Some(Err(invalid)));
                }
                let row = Place::query().filter(Place::id.eq(id));
                update!(row {
                    path_style: bucket.path_style,
                    public_url: bucket.public_url.clone(),
                    served_from: proven.served_from.clone(),
                    private: bucket.private,
                    keys: sealed.clone(),
                    updated_at: laravel::now().timestamp(),
                })
                .await?;

                Ok(Some(Ok(())))
            })
            .await
            .and_then(|made| {
                made.said(|saved, kept| {
                    if matches!(saved, Some(Ok(()))) {
                        tracing::warn!(
                            actor = %arrived.id,
                            storage = %id,
                            served_from = %proven.served_from,
                            served_from_before = %place.served_from,
                            private = bucket.private,
                            kept,
                            "Media: a storage's settings were saved"
                        );
                    }
                })
            });

            match saved {
                Ok(saved) => Ok(saved),
                Err(error) => match ended_by_the_database(arrived.id, &error) {
                    Some(said) => Ok(Some(Err(Invalid::form(said)))),
                    None => Err(error),
                },
            }
        };

        actor::to_the_end(save, |why| Ok(Some(Err(Invalid::form(not_now(why)))))).await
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
                if action == TEST {
                    return test(id).await;
                }
                let chosen = match (key(id), id) {
                    (Some(key), _) => Chosen::Bucket(key),
                    (None, ENVIRONMENT) => Chosen::Environment,
                    // Asked on the disk's own screen, where what it means is said first.
                    (None, THIS_SERVER) => {
                        return Ok(Notice::error(
                            "This server's disk is chosen on its own screen: open it, read what choosing it means, \
                             and tick the box there. Nothing was changed.",
                        ));
                    }
                    (None, _) => return Ok(Notice::error(NO_LONGER_THERE)),
                };
                let Some(turn) = actor::turn(&arrived).await? else {
                    return Ok(Notice::error(actor::ANOTHER_CHANGE));
                };

                Ok(match choose::<U>(arrived, turn, chosen).await? {
                    Ok(()) => Notice::success(
                        "New files are stored there from now on. Files already in the library stay where they are.",
                    ),
                    Err(why) => Notice::error(why),
                })
            }
            REMOVE => {
                let keys: Vec<i64> = ids.iter().filter_map(|id| key(id)).collect();
                if keys.len() != ids.len() || keys.is_empty() {
                    return Ok(Notice::error(
                        "Only a bucket that was added here can be removed. Nothing was removed.",
                    ));
                }
                let Some(turn) = actor::turn(&arrived).await? else {
                    return Ok(Notice::error(actor::ANOTHER_CHANGE));
                };

                remove::<U>(arrived, turn, keys).await
            }
            // The three actions there are, by their names: nothing else is ever run.
            _ => laravel::abort!(403),
        }
    }
}

/// The saved bucket `id` with its keys, tested as it is saved.
async fn tested(id: i64) -> laravel::Result<Result<Place, String>> {
    let places = places().await?;
    let Some(place) = places.find(id).filter(|place| place.is_bucket()).cloned() else {
        return Ok(Err(match places.why_unread(id) {
            Some(Unusable::TableIsOlder) => THE_TABLE_IS_OLDER.to_owned(),
            _ => NO_LONGER_THERE.to_owned(),
        }));
    };
    let Some(keys) = place.opened() else {
        return Ok(Err(
            "This storage's keys can't be read: the application's key (APP_KEY) was changed after they were saved. \
             Open the storage and type its keys again."
                .to_owned(),
        ));
    };

    Ok(match proof::test(place.as_bucket(), keys).await? {
        Ok(_) => Ok(place),
        Err(failed) => Err(failed.said()),
    })
}

/// "Test connection", for one row. The rows that are no bucket are told apart: the list has the
/// action under each of them.
async fn test(id: &str) -> laravel::Result<Notice> {
    let Some(id) = key(id) else {
        return Ok(match id {
            ENVIRONMENT | THIS_SERVER => Notice::success(
                "Nothing to test: this storage is the server's own, and is not reached over the network from here.",
            ),
            ON_SQLITE => Notice::error(
                "Nothing was tested: this row is no storage. It says why, with the site's database in SQLite, no \
                 bucket is added here.",
            ),
            _ => Notice::error(NO_LONGER_THERE),
        });
    };

    Ok(match tested(id).await? {
        Ok(place) if place.private => Notice::success(
            "The connection works: a test file was written, read back, opened with a signed address and deleted. \
             Without one it could not be opened, and the folder could not be listed.",
        ),
        Ok(_) => Notice::success(
            "The connection works: a test file was written, read back, loaded from the public address and deleted.",
        ),
        Err(why) => Notice::error(why),
    })
}

/// What "Store new files here" was asked of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chosen {
    /// The place the server's environment names: no row says that new files go to it.
    Environment,
    /// This server's disk.
    ThisServer,
    /// The bucket with this key.
    Bucket(i64),
}

/// "Store new files here". `Err` says why nothing was changed.
///
/// What may take long comes first, with nothing held: a bucket takes new files only when it can
/// be reached with its keys as they are saved, and this server's disk only when a small file can
/// be written to it and removed again at this moment.
async fn choose<U: AdminUser>(arrived: Actor, turn: Turn, chosen: Chosen) -> laravel::Result<Result<(), String>> {
    // Where the site's database is SQLite no bucket takes new files: not a saved one, and not
    // the environment's place or this server's disk where that is a bucket in truth. Asked
    // first, before a bucket is tested or the disk tried.
    let asked_for = match chosen {
        Chosen::Environment => NewFiles::AsTheEnvironmentSays,
        Chosen::ThisServer => NewFiles::ToThisServersDisk,
        Chosen::Bucket(_) => NewFiles::ToASavedBucket,
    };
    if place::sqlite_with_a_bucket(asked_for).await? {
        return Ok(Err(refused_on_sqlite()));
    }
    match chosen {
        Chosen::Bucket(key) => {
            if let Err(why) = tested(key).await? {
                return Ok(Err(why));
            }
        }
        Chosen::ThisServer => match this_servers_disk_takes_a_file().await? {
            Ok(true) => {}
            Ok(false) => {
                return Ok(Err(
                    "Nothing was changed: a small test file could not be written to this server's disk and \
                     removed again at this moment. A disk that can't be written keeps no file."
                        .to_owned(),
                ));
            }
            Err(why) => return Ok(Err(not_now(why))),
        },
        Chosen::Environment => {}
    }

    let choice = async move {
        let _turn = turn;
        let changed = actor::change_in_turn(Some(&arrived), actor::TAKES, async |_| {
            let held = place::held().await?;
            still_allowed::<U>(&arrived).await?;
            if let Some(why) = nothing_is_changed(&held) {
                return Ok(Err(why.to_owned()));
            }
            let place = match chosen {
                Chosen::Environment => None,
                Chosen::Bucket(key) => match held.find(key).filter(|place| place.is_bucket()) {
                    Some(place) => Some((place.id, place.served_from.clone())),
                    None => return Ok(Err(NO_LONGER_THERE.to_owned())),
                },
                // This server's disk has a row from the first time it is chosen.
                Chosen::ThisServer => Some((
                    match held.rows().iter().find(|place| place.kind == DISK) {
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
                                private: false,
                                keys: "",
                                current: None::<bool>,
                                used: false,
                                what: place::WHAT_THE_DISK_IS,
                            })
                            .await?
                            .id
                        }
                    },
                    "this site".to_owned(),
                )),
            };
            let changed = store_new_files_in(&held, place.as_ref().map(|(id, _)| *id)).await?;

            Ok(Ok((place, changed)))
        })
        .await
        .and_then(|made| {
            made.said(|chosen, kept| {
                // Said when it was changed, and not when what was chosen took new files already.
                let Ok((place, true)) = chosen else { return };
                let (storage, served_from) = match place {
                    Some((id, served_from)) => (id.to_string(), served_from.as_str()),
                    None => (ENVIRONMENT.to_owned(), "as the server is set up"),
                };
                tracing::warn!(
                    actor = %arrived.id,
                    storage = %storage,
                    served_from = %served_from,
                    kept,
                    "Media: where new files are stored was changed"
                );
            })
        });

        match changed {
            Ok(chosen) => Ok(chosen.map(|_| ())),
            Err(error) if actor::said_twice(&error) => Ok(Err(AT_THE_SAME_MOMENT.to_owned())),
            Err(error) => match ended_by_the_database(arrived.id, &error) {
                Some(said) => Ok(Err(said)),
                None => Err(error),
            },
        }
    };

    actor::to_the_end(choice, |why| Ok(Err(not_now(why)))).await
}

/// How long after a storage stopped taking new files an upload may still be on its way to it, in seconds: far longer
/// than any request may take.
const AN_UPLOAD_TAKES: i64 = 60 * 60;

/// What became of the wish to have a storage that was used count as one that wasn't.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Freed {
    /// "Remove" on the screen takes it now.
    Yes,
    /// It is where new files go, or was until a short time ago.
    NotYet,
    /// Files of the library's name it.
    StillNamed,
    /// There is no such storage, or it is none that was added on the screen.
    NoSuch,
}

/// Has the storage `id` count as one that never took new files, so that the screen removes it. Whoever asks has
/// looked through every record, and through the storage itself, and found nothing there any more. What could come
/// since is asked here once more, behind the hold of every change to the storages.
pub(crate) async fn frees(id: i64) -> laravel::Result<Freed> {
    actor::change_in_turn(None, actor::TAKES, async |_| {
        let held = place::held().await?;
        let Some(place) = held.find(id).filter(|place| place.is_bucket()) else {
            return Ok(Freed::NoSuch);
        };
        let changed = laravel::now().timestamp().as_second() - place.updated_at.as_second();
        if place.takes_new_files() || (place.used && changed < AN_UPLOAD_TAKES) {
            return Ok(Freed::NotYet);
        }
        let holding = db::table(crate::item::TABLE)
            .filter(crate::item::Item::storage.eq(id))
            .count()
            .await?;
        if holding > 0 {
            return Ok(Freed::StillNamed);
        }
        let its = Place::query().filter(Place::id.eq(id));
        update!(its { used: false, updated_at: place.updated_at }).await?;

        Ok(Freed::Yes)
    })
    .await?
    .said(|freed, kept| {
        if *freed == Freed::Yes {
            tracing::info!(storage = %id, kept, "Media: a storage that was used holds nothing any more, and can be removed");
        }
    })
}

/// "Remove", for buckets that were added and never used, or hold nothing any more.
///
/// A place that ever took new files is not removed: files may lie in it, an upload that read
/// it as the place may still be on its way, and the removal of a deleted file may still wait
/// in the queue with nothing else that knows the bucket's keys. Whether it ever took new files
/// is what its row says (`used`), written in the change that made it take them, and taken back once
/// `media:move` has moved its files away and found nothing there ([`frees`]).
async fn remove<U: AdminUser>(arrived: Actor, turn: Turn, ids: Vec<i64>) -> laravel::Result<Notice> {
    let removal = async move {
        let _turn = turn;
        let removed = actor::change_in_turn(Some(&arrived), actor::TAKES, async |_| {
            let held = place::held().await?;
            still_allowed::<U>(&arrived).await?;
            if let Some(why) = nothing_is_changed(&held) {
                return Ok(Err(why));
            }
            let found: Vec<&Place> = held.rows().iter().filter(|place| ids.contains(&place.id)).collect();
            if found.is_empty() {
                return Ok(Err(NO_LONGER_THERE));
            }
            if found.iter().any(|place| !place.is_bucket()) {
                return Ok(Err(
                    "Only a bucket that was added here can be removed. Nothing was removed.",
                ));
            }
            if found.iter().any(|place| place.used || place.takes_new_files()) {
                return Ok(Err(
                    "A storage that takes new files, or ever took them, is not removed: files may lie in it, and a \
                     deleted file's removal may still be waiting for it. Whoever runs the site moves its files to \
                     another storage first, with the command media:move. Nothing was removed.",
                ));
            }
            let found: Vec<i64> = found.iter().map(|place| place.id).collect();
            // Whatever wrote the rows: a storage that a file names is kept.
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
        .await
        .and_then(|made| {
            made.said(|removed, kept| {
                if let Ok(removed) = removed {
                    tracing::warn!(actor = %arrived.id, storages = ?removed, kept, "Media: storages were removed");
                }
            })
        });

        match removed {
            Ok(Ok(_)) => Ok(Notice::success("Storage removed.")),
            Ok(Err(why)) => Ok(Notice::error(why)),
            Err(error) => match ended_by_the_database(arrived.id, &error) {
                Some(said) => Ok(Notice::error(said)),
                None => Err(error),
            },
        }
    };

    actor::to_the_end(removal, |why| Ok(Notice::error(not_now(why)))).await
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
            private: false,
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
