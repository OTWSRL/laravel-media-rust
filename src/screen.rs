//! The Media screens: the library as a grid and as a table, the upload screen, a file's own
//! screen, and deleting.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::FutureExt;
use laravel::db::{self, Condition, Transaction};
use laravel::http::UploadedFile;
use laravel::model::{Model, create, update};
use laravel::prelude::Request;
use laravel::time::Timestamp;
use otwdesign_admin::{
    Action, AdminUser, Attachment, Boxes, BulkAction, Column, Field, Filter, Invalid, ListQuery, Listing, NotKnown,
    Notice, Resource, Row, Unmade, UploadPlace, Uploads, Values,
};
use spatie_medialibrary::{Media, MediaLibrary, MediaRecord, ModelRef};

use crate::actor::{self, Actor, NotNow, Rights};
use crate::capability::{MANAGE_MEDIA_SETTINGS, UPLOAD_FILES};
use crate::config::MediaConfig;
use crate::elsewhere::Elsewhere;
use crate::intake::{self, Limits, Taken};
use crate::item::{Item, TABLE};
use crate::kinds::{self, Kind};
use crate::place::{self, NEW_FILES, NEW_SIZES, Removal, Unusable};
use crate::shown::{self, Facts};
use crate::sizes::{self, OWNER};
use crate::when::{Zone, month_from_key, month_key, month_label};
use crate::written::{self, Added, Settled};

/// The library's name in addresses: `{admin}/media`.
pub(crate) const SLUG: &str = "media";

/// The key of the "All media items" filter.
const KIND: &str = "kind";

/// The key of the "All dates" filter.
const MONTH: &str = "month";

/// The one bulk action.
const DELETE: &str = "delete";

const TITLE: &str = "title";
const ALT: &str = "alt";
const CAPTION: &str = "caption";
const DESCRIPTION: &str = "description";

/// The Media screens, for an application whose users are `U`. The package's service provider
/// registers it.
pub struct Library<U> {
    /// The largest file taken, in bytes: Spatie's setting.
    largest: u64,
    user: PhantomData<fn() -> U>,
}

impl<U> std::fmt::Debug for Library<U> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Library")
            .field("largest", &self.largest)
            .finish()
    }
}

impl<U> Library<U> {
    /// The library, taking files of up to `largest` bytes.
    #[must_use]
    pub const fn new(largest: u64) -> Self {
        Self {
            largest,
            user: PhantomData,
        }
    }

    /// What an upload is held to: Spatie's largest file, and this package's own settings.
    fn limits(&self) -> Limits {
        let config = laravel::config::config();
        let settings = config.section::<MediaConfig>();

        Limits {
            max_bytes: self.largest,
            max_picture_bytes: self.largest.min(intake::MAX_PICTURE_BYTES),
            // Never more than the worker's own decoder takes.
            max_pixels: settings.max_pixels.min(crate::picture::MOST_PIXELS),
            resizes_every_picture: settings.imagemagick,
        }
    }
}

/// How many items there are, by kind and by month.
#[derive(Debug, Clone, Default)]
struct Summary(Vec<Counted>);

#[derive(Debug, Clone, db::FromRow)]
struct Counted {
    kind: String,
    month: i32,
    items: i64,
}

impl Summary {
    /// How many items are of `kind`, in `month`, where either is chosen.
    fn count(&self, kind: Option<Kind>, month: Option<i32>) -> u64 {
        self.0
            .iter()
            .filter(|counted| kind.is_none_or(|kind| kind.name() == counted.kind))
            .filter(|counted| month.is_none_or(|month| month == counted.month))
            .map(|counted| u64::try_from(counted.items).unwrap_or(0))
            .sum()
    }

    /// The kinds that have items, in the filter's order.
    fn kinds(&self) -> Vec<Kind> {
        Kind::ALL
            .into_iter()
            .filter(|kind| self.0.iter().any(|counted| counted.kind == kind.name()))
            .collect()
    }

    /// The months that have items, newest first.
    fn months(&self) -> Vec<i32> {
        let months: BTreeSet<i32> = self.0.iter().map(|counted| counted.month).collect();

        months.into_iter().rev().collect()
    }
}

/// The counts behind the two filters and behind the list's total, read once for a request
/// however many parts of the page ask: one query, grouped by the database, answered from one
/// index.
#[laravel::once]
async fn summary() -> laravel::Result<Arc<Summary>> {
    let rows: Vec<Counted> = db::table(TABLE)
        .select(("kind", "month", db::col("*").count().alias("items")))
        .group_by(["kind", "month"])
        .get()
        .await?;

    Ok(Arc::new(Summary(rows)))
}

/// One row of the list. The caption and the description are not read: a list shows neither.
#[derive(Debug, Clone, db::FromRow)]
struct Listed {
    id: i64,
    owner: i64,
    title: String,
    alt: String,
    file_name: String,
    mime_type: String,
    kind: String,
    width: Option<i32>,
    height: Option<i32>,
    uploader_id: i64,
    created_at: Option<Timestamp>,
}

impl Listed {
    /// What a screen shows of the row.
    fn facts(&self) -> Facts<'_> {
        let picture = self.kind == Kind::Image.name();

        Facts {
            title: &self.title,
            alt: &self.alt,
            file_name: &self.file_name,
            mime_type: &self.mime_type,
            picture: if picture {
                crate::item::measures(self.width, self.height)
            } else {
                None
            },
        }
    }
}

const LISTED: [&str; 11] = [
    "id",
    "owner",
    "title",
    "alt",
    "file_name",
    "mime_type",
    "kind",
    "width",
    "height",
    "uploader_id",
    "created_at",
];

/// The media that Spatie's library holds for items, by the key each item's media is owned
/// under there (`owners`: an item's `owner`): one query for all.
async fn media_of(library: &MediaLibrary, owners: &[i64]) -> laravel::Result<BTreeMap<i64, Media>> {
    if owners.is_empty() {
        return Ok(BTreeMap::new());
    }
    let asked: Vec<ModelRef> = owners.iter().map(|owner| ModelRef::new(OWNER, *owner)).collect();
    let stored = library.get_media_for_owners(&asked, "*").await?;

    Ok(owners
        .iter()
        .zip(stored)
        .filter_map(|(owner, mut media)| (!media.is_empty()).then(|| (*owner, media.swap_remove(0))))
        .collect())
}

/// The files behind the items `ids`, each by its item's key: see
/// [`attachments`](crate::attachments).
pub(crate) async fn attachments(ids: &[i64]) -> laravel::Result<BTreeMap<i64, Attachment>> {
    let files = files_of(ids).await?.into_iter();

    Ok(files.filter_map(|(item, file)| Some((item.id, file?))).collect())
}

/// The items `ids` that there are, each with its file, or without one that can't be reached: two queries for all.
async fn files_of(ids: &[i64]) -> laravel::Result<Vec<(Listed, Option<Attachment>)>> {
    let ids: BTreeSet<i64> = ids.iter().copied().collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<Listed> = db::table(TABLE)
        .filter(Item::id.is_in(ids))
        .select(LISTED)
        .get()
        .await?;
    let library = laravel::resolve::<MediaLibrary>().await?;
    let owners: Vec<i64> = items.iter().map(|item| item.owner).collect();
    let media = media_of(&library, &owners).await?;
    let mut files = Vec::with_capacity(items.len());
    for item in items {
        let file = match media.get(&item.owner) {
            Some(media) => shown::attachment_if_reachable(&library, &item.facts(), media).await?,
            None => None,
        };
        files.push((item, file));
    }

    Ok(files)
}

/// What is said of a file whose place is no longer among the library's.
const ITS_STORAGE_IS_GONE: &str =
    "its storage is no longer among the library's storages, and the file can't be reached";

/// The same where the place is there, and its files have no address until somebody puts it right. What is the matter with
/// it isn't said: everybody in the library reads this.
const ITS_STORAGE_CANT_BE_USED: &str = "its storage can't be used at the moment, and the file can't be reached";

/// What is said of the file of `media` that is shown as `file`, where that is nothing because it can't be reached. Nothing
/// is asked of the database: the places were read for the file's address.
async fn unreachable(media: Option<&Media>, file: Option<&Attachment>) -> laravel::Result<Option<&'static str>> {
    let (Some(media), None) = (media, file) else {
        return Ok(None);
    };
    let is_gone = place::any_is_gone([&media.disk, &media.conversions_disk]).await?;

    Ok(Some(if is_gone {
        ITS_STORAGE_IS_GONE
    } else {
        ITS_STORAGE_CANT_BE_USED
    }))
}

/// A row of the list, for a person with `rights`. `file` is what the row is shown as, or
/// nothing for a file that can't be reached: such a row is drawn with its title, its name and what
/// `unreachable` says, and can be ticked as any other.
fn row(listed: &Listed, file: Option<Attachment>, unreachable: Option<&str>, rights: &Rights) -> Row {
    let name = match unreachable {
        Some(why) => format!("{} ({why})", listed.file_name),
        None => listed.file_name.clone(),
    };
    let row = Row::new(listed.id).cell(TITLE, &listed.title).cell("name", name);
    let row = match file {
        Some(file) => row.attachment(file),
        None => row,
    };

    // Everyone who may upload sees every file, as in WordPress, opens only what is theirs to edit, and ticks
    // only what they may delete, which is all there is to do with what is ticked.
    match (
        rights.may_delete(listed.uploader_id),
        rights.may_edit(listed.uploader_id),
    ) {
        (true, true) => row,
        (true, false) => row.without_edit(),
        (false, true) => row.without(DELETE),
        (false, false) => row.locked(),
    }
}

/// An item with what its own screen shows of its file, read once for a request however many
/// parts of the screen ask: the item, and what it is shown as.
#[derive(Debug, Clone)]
struct Opened {
    item: Item,
    file: Option<Attachment>,
    /// What is said in place of the file's address, where none can be written for it.
    unreachable: Option<&'static str>,
    /// The key of the row Spatie's library keeps for the file, when it keeps one.
    media: Option<i64>,
}

#[laravel::once]
async fn opened(id: i64) -> laravel::Result<Option<Arc<Opened>>> {
    let Some(item) = Item::find(id).await? else {
        return Ok(None);
    };
    let library = laravel::resolve::<MediaLibrary>().await?;
    let media = media_of(&library, &[item.owner]).await?;
    let media = media.get(&item.owner);
    let file = match media {
        Some(media) => shown::attachment_if_reachable(&library, &Facts::of(&item), media).await?,
        None => None,
    };
    let unreachable = unreachable(media, file.as_ref()).await?;
    let media = media.map(|media| media.id);

    Ok(Some(Arc::new(Opened {
        item,
        file,
        unreachable,
        media,
    })))
}

/// An id from an address or a form, when it could be an item's key.
fn key(id: &str) -> Option<i64> {
    // Digits and nothing else: `+7`, ` 7` and `07` are other texts, and name nothing.
    let plain =
        !id.is_empty() && id.len() <= 18 && id.bytes().all(|byte| byte.is_ascii_digit()) && !id.starts_with('0');

    plain.then(|| id.parse().ok()).flatten()
}

fn value(values: &Values, key: &str) -> String {
    values.get(key).cloned().unwrap_or_default()
}

/// Whether the person who sent an upload may still upload, asked when its file is written and
/// right before its item is kept: a `403` when they may not, or are no longer who the request
/// was let in as.
async fn may_still_upload<U: AdminUser>(arrived: &Actor) -> laravel::Result<()> {
    let rights = actor::now::<U>(arrived).await?;
    if !rights.uploads {
        laravel::abort!(403);
    }

    Ok(())
}

/// What a person is told whose file was not stored for a reason that is the site's and not the
/// file's: the store or the database did not go on with it.
const NOT_STORED: &str = "The file was not stored: the site could not finish storing it. Send it again.";

/// The same where the database didn't say whether it kept the file, and couldn't be asked again.
const NOBODY_KNOWS: &str =
    "The database did not say whether this file was stored. Look in the library before you send it again.";

/// An upload that ended with nothing stored, for a reason that is the site's and not the
/// file's, or of which nobody knows. It is answered `503` in the upload's own JSON, with what it
/// [says](Self::said), and never with the error page: the package's provider says so to the framework.
#[derive(Debug, Clone, Copy)]
pub(crate) enum NotStored {
    Surely,
    AsFarAsAnybodyKnows,
}

impl NotStored {
    pub(crate) const fn said(self) -> &'static str {
        match self {
            Self::Surely => NOT_STORED,
            Self::AsFarAsAnybodyKnows => NOBODY_KNOWS,
        }
    }
}

impl std::fmt::Display for NotStored {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("an upload's file was not stored")
    }
}

impl std::error::Error for NotStored {}

/// Has Spatie's media library add a file that passed the door, and nothing else: Spatie's own
/// transaction, Spatie's own write to the store. `bytes` is a picture's file as it is stored;
/// any other file is added from where the upload lies. `owner` is the key the file's media is
/// owned under, made for this upload.
///
/// No transaction of this package's is open here, and nothing of the database is held by it
/// while the file is on its way: writing a file to a store takes as long as the store takes.
/// What became of a file whose adding failed is settled in [`written::the_file_added`].
async fn store(
    library: &MediaLibrary,
    owner: i64,
    taken: &Taken,
    bytes: Option<Vec<u8>>,
    file: &UploadedFile,
) -> laravel::Result<Added> {
    let owner = ModelRef::new(OWNER, owner);
    let collection = sizes::collection(&taken.planned);
    let mut adding = match bytes {
        // A picture: the file made of it at the door, without what was written beside it.
        Some(bytes) => library.add_media_from_bytes(&owner, taken.named.stored.clone(), bytes),
        // Anything else: the upload as it lies on the disk, under the name made for it.
        None => library
            .add_media_from_upload(&owner, file)?
            .using_file_name(taken.named.stored.clone()),
    }
    .using_name(taken.named.title.clone());
    for size in &taken.planned {
        adding = adding.with_manipulations(size.rule.name, sizes::instructions(size));
    }
    // Where the file goes is asked of the library's own provider of disks, by a name that
    // stands for "where new files go": the place an administrator chose, or the environment's.
    let adding = adding
        .storing_conversions_on_disk(NEW_SIZES)
        .to_media_collection(collection, Some(NEW_FILES));

    Ok(written::the_file_added(library, owner.clone(), adding).await)
}

/// Writes the item of a file that Spatie's library has stored, inside a transaction that
/// begins after the file was written. `storage` is the place new files go to, as the request
/// read it when it arrived.
///
/// Who is asking is read first, and is the transaction's first reading: on every database it
/// sees what became of the person while the file was on its way. A person refused here leaves
/// nothing: the item is not written, and whoever called takes the file back.
async fn keep<U: AdminUser>(arrived: &Actor, taken: &Taken, owner: i64, storage: Option<i64>) -> laravel::Result<Item> {
    may_still_upload::<U>(arrived).await?;

    write(arrived.id, taken, owner, storage).await
}

/// The item's row and nothing else: `uploader` is whoever is signed in.
async fn write(uploader: i64, taken: &Taken, owner: i64, storage: Option<i64>) -> laravel::Result<Item> {
    let now = laravel::now().timestamp();
    let (width, height) = match taken.measures {
        Some((width, height)) => (i32::try_from(width).ok(), i32::try_from(height).ok()),
        None => (None, None),
    };

    create!(Item {
        owner: owner,
        title: taken.named.title.clone(),
        alt: "",
        caption: "",
        description: "",
        file_name: taken.named.stored.clone(),
        mime_type: taken.named.kind.mime,
        kind: taken.named.kind.kind.name(),
        size: i64::try_from(taken.size).unwrap_or(i64::MAX),
        width: width,
        height: height,
        // Nothing the request sends names one.
        uploader_id: uploader,
        month: Zone::of_application().month(now),
        storage: storage,
    })
    .await
}

/// The line of a file that was uploaded, with `kept` where the database didn't say whether its item is.
pub(crate) fn is_uploaded(item: &Item, kept: Option<&'static str>) {
    tracing::info!(
        actor = %item.uploader_id,
        item = %item.id,
        kind = %item.kind,
        bytes = %item.size,
        kept,
        "Media: a file was uploaded"
    );
}

/// Whether what went wrong is Spatie's media library refusing the file by a rule of its own:
/// a size or an ending the application set there. It is then said as a refusal, and nothing
/// was stored.
fn refused_by_the_store(error: &laravel::Error) -> bool {
    matches!(
        error.downcast_ref::<spatie_medialibrary::Error>(),
        Some(
            spatie_medialibrary::Error::Rejected(_)
                | spatie_medialibrary::Error::TooBig { .. }
                | spatie_medialibrary::Error::Invalid(_)
        )
    )
}

/// What a person is told whose save ended with nothing changed, at no fault of what they sent.
fn save_not_now(why: NotNow) -> Invalid {
    Invalid::form(why.said("Nothing was saved", "this file is"))
}

/// How long a deletion of `files` may take, in seconds: a statement or two is sent for each.
fn deletion_takes(files: usize) -> u16 {
    actor::TAKES + u16::try_from(files / 20).unwrap_or(0)
}

/// The same of a deletion.
fn deletion_not_now(why: NotNow) -> String {
    why.said("Nothing was deleted", "one of these files is")
}

/// What a deletion of `ids` that `actor` asked for, and that `ended` with `error`, is answered with: the list stays as it
/// stands, with all that is ticked. The log has one line of it, which says whose it was, of which files, and what ended it.
/// The framework writes that line for a `504`, and nobody else does for a `409`.
fn not_deleted(ended: Unmade, why: NotNow, actor: i64, ids: &impl Debug, error: &laravel::Error) -> laravel::Error {
    let answer = ended.said(deletion_not_now(why));
    if answer.status().is_server_error() {
        return answer.context(format!(
            "Media: a deletion of the files {ids:?} that {actor} asked for ended with: {error}"
        ));
    }
    tracing::warn!(
        %actor,
        items = ?ids,
        reason = %error,
        "Media: a deletion could not wait longer for the database, and nothing was deleted"
    );

    answer
}

/// What a person is told when the site's database can't keep a character they sent.
const NOT_KEPT_BY_THE_DATABASE: &str = "The site's database can't keep a character in this text, such as an emoji: \
                                        nothing was saved. Take the character out and try again. Whoever runs the \
                                        site can change its database to `utf8mb4`, which keeps every character.";

/// Whether what went wrong is the database refusing a character, which a table whose
/// character set is not `utf8mb4` does to a character of four bytes. The two answers that were
/// seen to mean it, by their numbers: MariaDB's 1366, "Incorrect string value", and MySQL's
/// 3988, "Conversion from collation ... impossible for parameter" (`tests/characters.rs`
/// provokes each). The statements this package and Spatie's library send carry numbers as
/// numbers, so 1366 is about a text here. Every other error of the database stays an error.
fn a_character_the_database_cant_keep(error: &laravel::Error) -> bool {
    const REFUSED_CHARACTER: [u16; 2] = [1366, 3988];

    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<db::DatabaseError>(),
            Some(db::DatabaseError::Database(refused))
                if refused.mysql_errno.is_some_and(|number| REFUSED_CHARACTER.contains(&number))
        )
    })
}

/// Holds the rows Spatie's library keeps for items, until the transaction ends. `owners` are
/// the keys the items' media are owned under (an item's `owner`), and `keys` those rows' own
/// keys, as they were read before anything was held.
///
/// Spatie's library reads a file's row without holding it, queues the removal of the files that
/// reading names, and then deletes the row. A worker that wrote a size's file in between would
/// leave it in the store, named by nothing. With the row held from before it is read, the
/// worker's own look at the row waits: it then finds the row gone, and removes what it wrote.
///
/// The rows are held through Spatie's own model of its table, and nothing is written to them
/// here. What they hold is handed back: which files each names, as they stand while held.
///
/// A row is held by its own key and by nothing else. MySQL and MariaDB hold every row that a
/// reading which holds looks at, not only the rows it answers with, and which rows it looks at
/// is the server's choice: asked for the rows of an owner, MariaDB walked the whole table, and
/// so waited for the row of every upload whose file was still on its way to the store. So
/// which rows they are is read beforehand, with nothing held and outside the transaction: on
/// those two servers a transaction answers every plain reading as things stood at its first
/// one, and the first one has to come after the rows are held, or what a worker wrote down
/// while this waited for the row would not be in what Spatie's library then reads.
///
/// `each_by_itself`: one statement for each key, where the database holds what it looks at
/// ([`holds_what_it_looks_at`]). A statement that names one key looks at one row.
pub(crate) async fn hold_media(owners: &[i64], keys: &[i64], each_by_itself: bool) -> laravel::Result<Vec<Media>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let owners = owners_as_stored(owners)?;
    let held: Vec<MediaRecord> = if each_by_itself {
        let mut held = Vec::with_capacity(keys.len());
        for key in keys {
            let row = MediaRecord::query().filter(MediaRecord::id.eq(*key));
            held.extend(row.lock_for_update().get().await?);
        }
        held
    } else {
        MediaRecord::query()
            .filter(MediaRecord::id.is_in(keys.to_vec()))
            .order_by(MediaRecord::id.asc())
            .lock_for_update()
            .get()
            .await?
    };

    // A row is one of these items' by what it says now that it is held.
    Ok(held
        .into_iter()
        .filter(|record| record.owner_kind == OWNER && owners.contains(&record.owner_id))
        .map(|record| record.data)
        .collect())
}

/// The keys of the rows Spatie's library keeps for the items whose media are owned under
/// `owners`: a plain reading, which holds nothing.
async fn media_keys(owners: &[i64]) -> laravel::Result<Vec<i64>> {
    let owners = owners_as_stored(owners)?;
    let rows: Vec<MediaKey> = db::table(MediaRecord::META.table)
        .filter(MediaRecord::owner_kind.eq(OWNER))
        .filter(MediaRecord::owner_id.is_in(owners))
        .order_by(MediaRecord::id.asc())
        .select(["id"])
        .get()
        .await?;

    Ok(rows.into_iter().map(|row| row.id).collect())
}

/// Whether the database holds every row that a statement which holds or deletes looks at,
/// whether or not the row is one of those the statement names: MySQL and MariaDB do, to the end
/// of the transaction. Which rows a statement looks at is the server's choice. Named one key,
/// it looks at that row. Named many, it may read the whole table instead: asked to delete 200
/// rows of 250 by their keys, both servers planned to, and so a deletion of most of a
/// library's files held every file's row and waited for the row of an upload whose file was
/// still on its way to the store. So on these two a change names each row in a statement of
/// its own. PostgreSQL holds the rows a statement answers with and no other, and SQLite has
/// no rows to hold: there one statement names them all.
const fn holds_what_it_looks_at(driver: db::Driver) -> bool {
    matches!(driver, db::Driver::MySql | db::Driver::MariaDb)
}

/// The key of a row Spatie's library keeps for a file.
#[derive(Debug, Clone, Copy, db::FromRow)]
struct MediaKey {
    id: i64,
}

/// The keys `owners` as Spatie's library names the owner of a file in its table: its own
/// type, written as JSON.
fn owners_as_stored(owners: &[i64]) -> laravel::Result<Vec<String>> {
    owners
        .iter()
        .map(|owner| Ok(serde_json::to_string(&ModelRef::new(OWNER, *owner).id)?))
        .collect()
}

/// What a deletion took away: the items, and Spatie's records of their files as they stood.
#[derive(Debug, Clone, Default)]
struct Deleted {
    items: Vec<i64>,
    media: Vec<Media>,
    /// The places some of the files lie in that are no longer among the library's: nothing
    /// here can reach those files, and they are left where they are.
    left: Vec<i64>,
}

/// Why a deletion ended with nothing changed: a file lies in a place that can't be used at
/// this moment. The place's key, and why.
#[derive(Debug)]
struct StorageCantBeUsed(i64, Unusable);

impl std::fmt::Display for StorageCantBeUsed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "a file to be deleted lies in the storage {}, which can't be used now: {:?}",
            self.0, self.1
        )
    }
}

impl std::error::Error for StorageCantBeUsed {}

/// The places that files of `media`, which are to be deleted, lie in and that are no longer among the
/// library's: nothing reaches those files, now or later. The records are deleted, and that their files are
/// left is said.
///
/// Each other place has to be one that files can be removed from. It is asked before anything is kept, by the
/// keys' reading and the address as it is written, with no name looked up and no request to any store. A
/// bucket whose keys can't be read at this moment, or whose address is not one the rules take, ends the
/// deletion here, and the rows are as they were: gone from the library, its file would stay at its address with
/// nothing that could ever remove it.
///
/// # Errors
///
/// Fails with [`StorageCantBeUsed`] for such a bucket.
pub(crate) async fn out_of_reach(media: &[Media]) -> laravel::Result<Vec<i64>> {
    let mut stored = BTreeSet::new();
    for media in media {
        stored.extend(place::place_of(&media.disk));
        stored.extend(place::place_of(&media.conversions_disk));
        // One whose word about other places can't be read keeps nobody from deleting it: the log says it then.
        let elsewhere = Elsewhere::of(media).unwrap_or_default();
        stored.extend(elsewhere.files.iter().filter_map(|lies| place::place_of(&lies.disk)));
    }
    let mut left = Vec::new();
    if !stored.is_empty() {
        let places = place::places().await?;
        let rules = crate::reach::Rules::of_application();
        for key in stored {
            match places.removal_from(key, &rules) {
                Removal::Possible => {}
                Removal::Gone => left.push(key),
                Removal::NotNow(why) => return Err(StorageCantBeUsed(key, why).into()),
            }
        }
    }

    Ok(left)
}

/// Has `queued` say, once the transaction is kept, whether all that waited for that was done: Spatie's
/// library queues the removal of deleted files then. What waits for a commit is done in the order it was
/// asked for, and nothing of it after what failed, so this is asked for last.
pub(crate) async fn notes_the_queueing(
    transaction: &mut Transaction<'_>,
    queued: &Arc<AtomicBool>,
) -> laravel::Result<()> {
    let queued = Arc::clone(queued);
    transaction
        .after_commit(async move || {
            queued.store(true, Ordering::Release);

            Ok(())
        })
        .await
}

/// What a person is told when the library's storage can't be used at this moment, after `what
/// happened`: the reason, when the Media Settings screen is theirs to see, and otherwise only
/// that an administrator has to look. The reason goes to the log in either case.
async fn not_now(arrived: &Actor, storage: Option<i64>, why: Unusable, what_happened: &str) -> laravel::Result<String> {
    tracing::warn!(
        actor = %arrived.id,
        storage = ?storage,
        reason = ?why,
        "Media: the library's storage can't be used at this moment"
    );

    Ok(why.said(what_happened, arrived.held(MANAGE_MEDIA_SETTINGS).await?))
}

impl<U: AdminUser> Resource for Library<U> {
    fn slug(&self) -> &str {
        SLUG
    }

    fn label(&self) -> &str {
        "Media"
    }

    fn noun(&self) -> (&str, &str) {
        ("media file", "media files")
    }

    /// What lets a person into the library at all, as in WordPress. Which files they may then
    /// edit or delete is asked of each file.
    fn capability(&self, _: Action<'_>) -> &str {
        UPLOAD_FILES
    }

    fn columns(&self) -> Vec<Column> {
        vec![
            Column::new(TITLE, "File").sortable(),
            Column::new("name", "File name"),
            Column::new("author", "Author"),
            Column::new("date", "Date").sortable().highest_first().opens_sorted(),
        ]
    }

    fn searchable(&self) -> bool {
        true
    }

    fn per_page(&self) -> u64 {
        40
    }

    fn grid(&self) -> bool {
        true
    }

    /// The file of an item, for a form of any package that keeps the item's id. An item whose
    /// file can't be reached is there all the same, and is answered with no address: were it
    /// `None`, that form would be saved without it.
    async fn attachment(&self, _: &Request, id: &str) -> laravel::Result<Option<Attachment>> {
        let opened = match key(id) {
            Some(id) => opened(id).await?,
            None => None,
        };

        Ok(opened.map(|opened| {
            opened
                .file
                .clone()
                .unwrap_or_else(|| shown::at(String::new(), &Facts::of(&opened.item)))
        }))
    }

    /// The same for several items at once. One whose file can't be reached is among them, with no address.
    async fn attachments(&self, _: &Request, ids: &[String]) -> laravel::Result<Vec<(String, Attachment)>> {
        let ids: Vec<i64> = ids.iter().filter_map(|id| key(id)).collect();
        let files = files_of(&ids).await?.into_iter();

        Ok(files
            .map(|(item, file)| {
                let file = file.unwrap_or_else(|| shown::at(String::new(), &item.facts()));

                (item.id.to_string(), file)
            })
            .collect())
    }

    /// Every file is for everybody: each has its public address from the moment it is stored.
    async fn for_visitors(&self, ids: &[String]) -> laravel::Result<Vec<(String, Attachment)>> {
        let ids: Vec<i64> = ids.iter().filter_map(|id| key(id)).collect();
        let files = attachments(&ids).await?;

        Ok(files.into_iter().map(|(id, file)| (id.to_string(), file)).collect())
    }

    fn pictures(&self) -> Option<(&str, &str)> {
        Some((KIND, Kind::Image.name()))
    }

    fn editable(&self) -> bool {
        true
    }

    /// Yes: a save has the boxes of other packages kept in its own transaction, behind the file's row, and a deletion
    /// has what those keep for it deleted with it.
    fn extendable(&self) -> bool {
        true
    }

    fn uploads(&self) -> Option<Uploads> {
        Some(Uploads::new(self.largest).accept(kinds::endings()))
    }

    /// Where the library's files are served from, when an administrator saved buckets on the
    /// Media Settings screen: the address of each, as the table has them at this moment.
    ///
    /// The admin asks whenever someone comes to one of the library's pages from another page,
    /// or to another screen's form that shows the library's files, and writes what is named
    /// into the policy of that one document. For a coming inside the open page it asks before
    /// anything of the library's page is done: with a bucket named here the answer is a load of
    /// the page as a document, for the admin's own two queries and the one of this reading. A
    /// page that asks for itself, by its search, its paging or the redirect after a save, asks
    /// nobody. The places are read once for a request, so a document of a page that read them to
    /// show a file reads nothing more for this, and one of a page that did not reads them here.
    ///
    /// Nothing is kept of it between two requests and nothing is read when the application
    /// starts: every copy names what the table says when it is asked. The disk the server's
    /// environment names is told to the admin once, at start.
    ///
    /// It is asked for people who may see the library and for nobody else: someone who may open
    /// a form and may not see the library is told nothing of the buckets.
    async fn picture_sources(&self, _: &Request) -> laravel::Result<Vec<String>> {
        Ok(place::places().await?.served_from().map(str::to_owned).collect())
    }

    fn bulk_actions(&self) -> Vec<BulkAction> {
        vec![
            BulkAction::new(DELETE, "Delete permanently")
                .confirm(
                    "You are about to permanently delete these items from your site.\nThis action cannot be \
                     undone.\n'Cancel' to stop, 'OK' to delete.",
                )
                .on_row(),
        ]
    }

    /// "All media items" and "All dates": the kinds and the months that have files.
    async fn filters(&self, _: &Request) -> laravel::Result<Vec<Filter>> {
        let summary = summary().await?;
        let kinds = summary.kinds().into_iter().map(|kind| (kind.name(), kind.label()));
        let months = summary
            .months()
            .into_iter()
            .filter_map(|month| Some((month_key(month), month_label(month)?)));

        Ok(vec![
            Filter::new(KIND, "All media items", kinds),
            Filter::new(MONTH, "All dates", months),
        ])
    }

    async fn list(&self, request: &Request, query: &ListQuery) -> laravel::Result<Listing> {
        let rights = Actor::of(request)?.rights().await?;
        let kind = query.filters.get(KIND).and_then(|name| Kind::named(name));
        let month = query.filters.get(MONTH).and_then(|key| month_from_key(key));
        let mut items = db::table(TABLE);
        if let Some(kind) = kind {
            items = items.filter(Item::kind.eq(kind.name()));
        }
        if let Some(month) = month {
            items = items.filter(Item::month.eq(month));
        }
        // Without a search, the counts already read say how many there are.
        let total = match &query.search {
            Some(search) => {
                let found: Condition = Item::title.contains(search) | Item::file_name.contains(search);
                items = items.filter(found);
                items.count().await?
            }
            None => summary().await?.count(kind, month),
        };
        // Keys grow with time, so the newest file is the one with the largest key: the order by
        // date needs no index of its own. The key also settles the order of equal titles, so a
        // row is on one page and one page only.
        let items = match query.sort.as_ref().map(|sort| (sort.column.as_str(), sort.descending)) {
            Some((TITLE, false)) => items.order_by(Item::title.asc()).order_by(Item::id.asc()),
            Some((TITLE, true)) => items.order_by(Item::title.desc()).order_by(Item::id.desc()),
            Some(("date", false)) => items.order_by(Item::id.asc()),
            _ => items.order_by(Item::id.desc()),
        };
        let page: Vec<Listed> = items.select(LISTED).for_page(query.page, query.per_page).get().await?;
        let owners: Vec<i64> = page.iter().map(|listed| listed.owner).collect();
        let library = laravel::resolve::<MediaLibrary>().await?;
        let media = media_of(&library, &owners).await?;
        // A grid shows a tile and a title. Only the table names who uploaded each file and when.
        let (authors, zone) = if query.grid {
            (BTreeMap::new(), None)
        } else {
            let uploaders: BTreeSet<i64> = page.iter().map(|listed| listed.uploader_id).collect();
            let names = actor::names::<U>(&uploaders.into_iter().collect::<Vec<_>>()).await?;
            (names, Some(Zone::of_application()))
        };
        let mut rows = Vec::with_capacity(page.len());
        for listed in &page {
            let stored = media.get(&listed.owner);
            let file = match stored {
                Some(media) => shown::attachment_if_reachable(&library, &listed.facts(), media).await?,
                None => None,
            };
            let unreachable = unreachable(stored, file.as_ref()).await?;
            let mut shown = row(listed, file, unreachable, &rights);
            if let Some(media) = stored {
                shown = shown.sizes_to_come(shown::sizes_to_come(media));
            }
            if let Some(zone) = &zone {
                let author = authors.get(&listed.uploader_id).map_or("—", String::as_str);
                let date = listed.created_at.map(|at| zone.shown(at)).unwrap_or_default();
                shown = shown.cell("author", author).cell("date", date);
            }
            rows.push(shown);
        }

        Ok(Listing { rows, total })
    }

    async fn upload(&self, request: &Request, file: &UploadedFile) -> laravel::Result<Result<Row, Invalid>> {
        let arrived = Actor::of(request)?;
        let rights = arrived.rights().await?;
        if !rights.uploads {
            laravel::abort!(403);
        }
        let limits = self.limits();
        let sent = file.client_name().to_owned();
        // Its turn: only so many uploads are looked at and stored at once, since each may hold a
        // picture in memory. The turn is kept until the file is stored or refused.
        let turn = intake::turn().await?;
        // The file is looked at on a thread of its own: it is read from the disk, and a picture
        // is held in memory while what was written beside it is taken out.
        let looked = {
            let (file, sent) = (file.clone(), sent.clone());
            laravel::task::spawn_blocking(move || intake::look(file.path(), &sent, &limits)).await
        };
        let mut taken = match looked {
            Ok(Ok(Ok(taken))) => taken,
            Ok(Ok(Err(refused))) => return Ok(Err(Invalid::form(refused.said(&sent, &limits)))),
            Ok(Err(error)) => return Err(error.into()),
            Err(stopped) => {
                return Err(laravel::Error::msg(format!(
                    "an uploaded file could not be looked at: {stopped}"
                )));
            }
        };
        // Where new files go, read once for this request, for a file that passed the door: the
        // place an administrator chose on the Media Settings screen, or none, where the
        // environment decides. A bucket that can't be used now is said here, before anything
        // is stored.
        let places = place::places().await?;
        let storage = places.current().map(|place| place.id);
        let unusable = match (place::stores_nothing(&places).await?, places.current()) {
            (Some(why), _) => Some(why),
            (None, Some(bucket)) if bucket.is_bucket() => place::usable(bucket.id).await?.err(),
            // This server's disk, which is reached with no key and at no address, or wherever the
            // environment says.
            (None, _) => None,
        };
        if let Some(why) = unusable {
            return Ok(Err(Invalid::form(
                not_now(&arrived, storage, why, "The file was not stored.").await?,
            )));
        }
        let file = file.clone();
        // A picture's file, as the door made it, is handed to Spatie's library whole, once.
        let bytes = taken.bytes.take();
        // The upload's place among the uploads on their way, which the admin counts. The task
        // below holds the file after the request is over, when its sender has hung up: it
        // takes the place with it, so the file it still holds is still counted.
        let place = UploadPlace::of(request);

        let upload = async move {
            let _place = place;
            let _turn = turn;
            let library = laravel::resolve::<MediaLibrary>().await?;
            // The file first, by Spatie's library alone, in its own transaction: this package
            // has none open and holds no row and no connection while the file is on its way.
            let owner = written::owner_key();
            let media = match store(&library, owner, &taken, bytes, &file).await? {
                Added::Kept(media) => *media,
                Added::NotKept(error) if refused_by_the_store(&error) => {
                    return Ok(Err(Invalid::form(intake::Refused::NotTaken.said(&sent, &limits))));
                }
                // The database refused a character before anything was kept.
                Added::NotKept(error) if a_character_the_database_cant_keep(&error) => {
                    return Ok(Err(Invalid::form(NOT_KEPT_BY_THE_DATABASE)));
                }
                Added::NotKept(error) => {
                    tracing::error!(
                        actor = %arrived.id,
                        reason = %error,
                        "Media: an upload's file was not stored: the store or the database did not go on with it"
                    );

                    return Err(NotStored::Surely.into());
                }
            };
            // Then the item, in a short transaction that first asks who is sending. Tried again
            // when the database ends it to break a deadlock, as a save and a deletion are: it
            // reads the person again each time, and the file is not written a second time.
            // Its place among the uploads is leave for the connection.
            let kept = actor::change_in_turn(None, actor::TAKES, async |_| {
                keep::<U>(&arrived, &taken, owner, storage).await
            })
            .await
            // Said once the file is kept, and by the task that added it.
            .and_then(|made| made.said(is_uploaded));
            // Whether it is kept, where the database didn't say: nothing is taken back before that is
            // settled, or the item would stand in the library with no file behind it.
            let kept = match kept {
                Err(unsaid) if unsaid.is::<NotKnown>() => {
                    let writes = || write(arrived.id, &taken, owner, storage).boxed();
                    let may_still = || may_still_upload::<U>(&arrived).boxed();
                    match written::settled(owner, media.id, &writes, &may_still).await {
                        Settled::Kept(item) => Ok(*item),
                        Settled::NotKept(error) => Err(error),
                        Settled::NobodyKnows(unasked) => {
                            tracing::error!(
                                actor = %arrived.id,
                                media = %media.id,
                                disk = %media.disk,
                                path = %media.original_path,
                                reason = %unasked,
                                "Media: the database did not say whether an upload's item was kept, and could not be \
                                 asked: its file and its record stay. Whoever sent it is told to look in the library, \
                                 and where that doesn't list it, nobody was told the file's address"
                            );

                            return Err(NotStored::AsFarAsAnybodyKnows.into());
                        }
                    }
                }
                said => said,
            };
            let item = match kept {
                Ok(item) => item,
                Err(error) => {
                    // No item: the file Spatie's library stored is taken back, here, by the task
                    // that runs to its end, outside any transaction.
                    written::take_back(&library, &media, owner, arrived.id).await;
                    // Refused: the person may no longer upload, or is no longer who the request
                    // was let in as. Answered as that.
                    if error.status().is_client_error() {
                        return Err(error);
                    }
                    if a_character_the_database_cant_keep(&error) {
                        return Ok(Err(Invalid::form(NOT_KEPT_BY_THE_DATABASE)));
                    }
                    tracing::error!(
                        actor = %arrived.id,
                        media = %media.id,
                        reason = %error,
                        "Media: an upload's file was stored and its item could not be written; the file was taken back"
                    );

                    return Err(NotStored::Surely.into());
                }
            };
            let file = shown::attachment(&library, &Facts::of(&item), &media).await?;

            Ok(Ok(Row::new(item.id)
                .cell(TITLE, &item.title)
                .cell("name", &item.file_name)
                .attachment(file)
                .sizes_to_come(shown::sizes_to_come(&media))))
        };

        actor::to_the_end(upload, |_| Err(NotStored::Surely.into())).await
    }

    async fn fields(&self, _: &Request, id: Option<&str>) -> laravel::Result<Vec<Field>> {
        let opened = match id.and_then(key) {
            Some(id) => opened(id).await?,
            None => None,
        };
        let mut fields = vec![Field::text(TITLE, "Title").required().max(255).title()];
        let mut file = Field::attachment("file", "File").disabled();
        if let Some(shown) = opened.as_ref().and_then(|opened| opened.file.clone()) {
            file = file.shows(shown);
        }
        fields.push(file);
        let picture = opened.as_ref().is_some_and(|opened| opened.item.is_picture());
        if picture {
            fields.push(
                Field::text(ALT, "Alternative Text")
                    .max(255)
                    .help("Describe the purpose of the image. Leave empty if the image is purely decorative."),
            );
        }
        fields.push(Field::textarea(CAPTION, "Caption").max(2000));
        fields.push(Field::textarea(DESCRIPTION, "Description"));
        // What WordPress shows in the box beside the form: shown, and never read.
        let mut beside = vec![
            ("uploaded_on", "Uploaded on"),
            ("uploaded_by", "Uploaded by"),
            ("file_url", "File URL"),
            ("file_name", "File name"),
            ("file_type", "File type"),
            ("file_size", "File size"),
        ];
        if picture {
            beside.push(("dimensions", "Dimensions"));
        }
        fields.extend(
            beside
                .into_iter()
                .map(|(key, label)| Field::text(key, label).max(2048).disabled().side("Save")),
        );

        Ok(fields)
    }

    async fn find(&self, request: &Request, id: &str) -> laravel::Result<Option<Values>> {
        let Some(id) = key(id) else {
            return Ok(None);
        };
        let rights = Actor::of(request)?.rights().await?;
        let Some(opened) = opened(id).await? else {
            return Ok(None);
        };
        let item = &opened.item;
        // Everyone in the library is shown that the file is there. Opening it is for whoever
        // may edit it.
        if !rights.may_edit(item.uploader_id) {
            laravel::abort!(403);
        }
        let uploader = actor::names::<U>(&[item.uploader_id]).await?.remove(&item.uploader_id);
        let mut values = Values::from([
            (TITLE.to_owned(), item.title.clone()),
            ("file".to_owned(), item.id.to_string()),
            (CAPTION.to_owned(), item.caption.clone()),
            (DESCRIPTION.to_owned(), item.description.clone()),
            ("uploaded_on".to_owned(), Zone::of_application().shown(item.created_at)),
            ("uploaded_by".to_owned(), uploader.unwrap_or_else(|| "—".to_owned())),
            (
                "file_url".to_owned(),
                match (&opened.file, opened.unreachable) {
                    (Some(file), _) => file.url.clone(),
                    (None, Some(why)) => format!("None: {why}."),
                    (None, None) => String::new(),
                },
            ),
            ("file_name".to_owned(), item.file_name.clone()),
            ("file_type".to_owned(), item.mime_type.clone()),
            (
                "file_size".to_owned(),
                intake::in_words(u64::try_from(item.size).unwrap_or(0)),
            ),
        ]);
        if item.is_picture() {
            values.insert(ALT.to_owned(), item.alt.clone());
            if let Some((width, height)) = item.measures() {
                values.insert("dimensions".to_owned(), format!("{width} by {height} pixels"));
            }
        }

        Ok(Some(values))
    }

    async fn update(
        &self,
        request: &Request,
        id: &str,
        values: &Values,
    ) -> laravel::Result<Option<Result<(), Invalid>>> {
        let Some(id) = key(id) else {
            return Ok(None);
        };
        let arrived = Actor::of(request)?;
        // Counted at the door, before anything is asked of the database: see `actor::turn`.
        let Some(turn) = actor::turn(&arrived).await? else {
            return Ok(Some(Err(Invalid::form(actor::ANOTHER_CHANGE))));
        };
        // Whether the file is this person's to edit is settled before its row is held, by what
        // the request arrived with and by the file as the form read it a moment ago: a save
        // that is refused holds nothing of anyone's, and nobody waits for it.
        let Some(opened) = opened(id).await? else {
            return Ok(None);
        };
        if !arrived.rights().await?.may_edit(opened.item.uploader_id) {
            laravel::abort!(403);
        }
        let values = values.clone();
        let boxes = Boxes::of(request);
        // Spatie's row for the file, by its key as the form read it: a save of a new title
        // holds that row, and a row is held by its key.
        let media = opened.media;

        let save = async move {
            let _turn = turn;
            let saved = actor::change_in_turn(Some(&arrived), actor::TAKES, async |_| {
                save::<U>(id, media, &arrived, &values, &boxes).await
            })
            .await
            .and_then(|made| {
                made.said(|saved, kept| {
                    if let Some(actor) = saved {
                        tracing::info!(actor = %actor, item = %id, kept, "Media: a file's details were saved");
                    }
                })
            });
            let saved = match saved {
                Ok(saved) => saved,
                Err(error) if a_character_the_database_cant_keep(&error) => {
                    return Ok(Some(Err(Invalid::form(NOT_KEPT_BY_THE_DATABASE))));
                }
                // The database waited for the file's row as long as it waits, ran out of the
                // time it gives a statement, or ended the save to break a deadlock each time it
                // was tried: nothing was saved, and the form comes back with what was typed and
                // with words to try again.
                Err(error) => match actor::not_now(&error) {
                    Some(NotNow::Unknown) => return Ok(Some(Err(save_not_now(NotNow::Unknown)))),
                    Some(why) => {
                        tracing::warn!(
                            actor = %arrived.id,
                            item = %id,
                            reason = %error,
                            "Media: a save could not wait longer for the database, and nothing was saved"
                        );

                        return Ok(Some(Err(save_not_now(why))));
                    }
                    None => return Err(error),
                },
            };
            Ok(saved.map(|_| Ok(())))
        };

        actor::to_the_end(save, |why| Ok(Some(Err(save_not_now(why))))).await
    }

    async fn bulk(&self, request: &Request, action: &str, ids: &[String]) -> laravel::Result<Notice> {
        // The one action there is, by its name: nothing else is ever run for it.
        if action != DELETE {
            laravel::abort!(403);
        }
        let arrived = Actor::of(request)?;
        let ids: BTreeSet<i64> = ids.iter().filter_map(|id| key(id)).collect();
        if ids.is_empty() {
            return Ok(Notice::error("No files were deleted."));
        }
        let ids: Vec<i64> = ids.into_iter().collect();
        // Counted at the door, before anything is asked of the database: see `actor::turn`.
        let Some(turn) = actor::turn(&arrived).await? else {
            return Ok(Notice::error(actor::ANOTHER_CHANGE));
        };

        let deletion = async move {
            let _turn = turn;
            // Whether Spatie's library had the removal of the files queued: see below.
            let queued = Arc::new(AtomicBool::new(false));
            let seconds = deletion_takes(ids.len());
            let mut tries = 0;
            let done = loop {
                tries += 1;
                // Which of the ticked files are there, and whose each is: read with nothing
                // held, and judged by what the request arrived with. A file that isn't this
                // person's to delete refuses the whole action here, before any row is held:
                // nobody waits for a deletion that is refused.
                let theirs = match deletable(&arrived, &ids).await {
                    Ok(theirs) if theirs.files.is_empty() => break Ok(Deleted::default()),
                    Ok(theirs) => theirs,
                    Err(refused) => break Err(refused),
                };
                let done = actor::change_in_turn(Some(&arrived), seconds, async |transaction: &mut Transaction<'_>| {
                    let each_by_itself = holds_what_it_looks_at(transaction.driver());
                    let deleted = delete::<U>(&arrived, &theirs, each_by_itself).await?;
                    notes_the_queueing(transaction, &queued).await?;

                    Ok(deleted)
                })
                .await
                .and_then(|made| {
                    made.said(|deleted, kept| {
                        if !deleted.items.is_empty() {
                            tracing::info!(
                                actor = %arrived.id,
                                items = ?deleted.items,
                                kept,
                                "Media: files were permanently deleted"
                            );
                        }
                    })
                });
                match done {
                    Ok(deleted) => break Ok(deleted),
                    // One of the files went while this deletion was on its way to it: someone
                    // else deleted it. Nothing was changed, and the files are read again.
                    Err(error) if error.downcast_ref::<SomeoneElseDeleted>().is_some() => {
                        if tries >= LOOKS_AT_A_SELECTION {
                            return Ok(Notice::error(
                                "Some of these files were being deleted by someone else, so nothing was deleted. Try \
                                 again.",
                            ));
                        }
                    }
                    Err(error) => {
                        // The database waited for a file's row as long as it waits, ran out of
                        // the time it gives a statement, or ended the deletion to break a
                        // deadlock each time it was tried: nothing was deleted, and the person
                        // is told to try again, on the page as it stands, with all that is ticked.
                        if let (Some(ended), Some(why)) = (Unmade::of(&error), actor::not_now(&error)) {
                            return Err(not_deleted(ended, why, arrived.id, &ids, &error));
                        }
                        // A file's place can't be used at this moment: nothing was deleted, on
                        // any queue, and the person is told who can look.
                        if let Some(StorageCantBeUsed(storage, why)) = error.downcast_ref() {
                            return Ok(Notice::error(
                                not_now(&arrived, Some(*storage), *why, "Nothing was deleted.").await?,
                            ));
                        }
                        break Err(error);
                    }
                }
            };
            let Deleted {
                items: deleted,
                media,
                mut left,
            } = done?;
            // The rows are gone: the transaction committed. Spatie's library queues the
            // removal of the files once that is sure, and the queue didn't take it (its
            // table may be away, or may not keep a character of a file's title), or has not
            // taken it yet. Left so, the files would stay at their addresses with nothing that
            // names them. So the request removes them itself: exactly the files a record names,
            // each from the place it is recorded in.
            if !deleted.is_empty() && !queued.load(Ordering::Acquire) {
                tracing::warn!(
                    items = ?deleted,
                    "Media: the removal of deleted files could not be queued; the request removes them itself"
                );
                // What can't be removed now stays where it is, with the rows gone for good:
                // said to the person as it is, and to the log with what would remove it.
                for media in &media {
                    if let Err(kept_there) = place::remove_files(media).await {
                        tracing::error!(
                            actor = %arrived.id,
                            media = %media.id,
                            disk = %media.disk,
                            reason = %kept_there,
                            "Media: a file was deleted from the library and could not be removed from its storage: \
                             it is left there, at its address"
                        );
                        // The place's key, or 0 for a disk that is no place of the screen's.
                        left.push(place::place_of(&media.disk).unwrap_or(0));
                    }
                }
            }
            // Each storage once, however many of its files were left and whoever found it so.
            left.sort_unstable();
            left.dedup();
            if !left.is_empty() {
                tracing::warn!(
                    actor = %arrived.id,
                    storages = ?left,
                    "Media: files were deleted from the library whose storage is no longer among the library's \
                     storages, or could not be reached. Those files are left where they are, at their addresses."
                );
            }
            let left_there = if left.is_empty() {
                ""
            } else {
                " The storage of some could not be reached, or is no longer among the library's storages: those files \
                 themselves could not be removed, and are still at their addresses."
            };

            Ok(match deleted.len() {
                0 => Notice::error("No files were deleted: they are no longer there."),
                1 => Notice::success(format!("Media file permanently deleted.{left_there}")),
                count => Notice::success(format!("{count} media files permanently deleted.{left_there}")),
            })
        };

        actor::to_the_end(deletion, |why| Ok(Notice::error(deletion_not_now(why)))).await
    }
}

/// Saves a file's details, inside a transaction, and answers with who saved them. `None` when
/// there is no such file. `media` is the key of Spatie's row for the file, as it was read
/// before anything was held.
async fn save<U: AdminUser>(
    id: i64,
    media: Option<i64>,
    arrived: &Actor,
    values: &Values,
    boxes: &Boxes,
) -> laravel::Result<Option<i64>> {
    let held: Vec<Item> = Item::query()
        .filter(Item::id.eq(id))
        .order_by(Item::id.asc())
        .lock_for_update()
        .get()
        .await?;
    let Some(item) = held.into_iter().next() else {
        return Ok(None);
    };
    // Who is asking, read again now that the file is held.
    let rights = actor::now::<U>(arrived).await?;
    if !rights.may_edit(item.uploader_id) {
        laravel::abort!(403);
    }
    let title = value(values, TITLE);
    // A file that isn't a picture has no alternative text, whatever was sent.
    let alt = if item.is_picture() {
        value(values, ALT)
    } else {
        String::new()
    };
    let row = Item::query().filter(Item::id.eq(item.id));
    update!(row {
        title: title.clone(),
        alt: alt,
        caption: value(values, CAPTION),
        description: value(values, DESCRIPTION),
        updated_at: laravel::now().timestamp(),
    })
    .await?;
    // The title is the name Spatie's media library knows the file by: kept in step, through
    // Spatie's own save, so that whatever else reads its table reads the same.
    if title != item.title {
        let library = laravel::resolve::<MediaLibrary>().await?;
        // Spatie's save takes a record only as its row stands: one read a moment before a
        // worker wrote a size down is refused, and the save with it. So the row is held
        // before it is read, as a deletion holds it: the worker's writing waits that moment,
        // or has been done and is in what is read. A record the hold doesn't reach, in an
        // application whose media have a model and a table of their own, is read as before.
        // One row, named by its one key.
        let held = hold_media(&[item.owner], media.as_slice(), true).await?.pop();
        let media = match held {
            Some(media) => Some(media),
            None => media_of(&library, &[item.owner]).await?.remove(&item.owner),
        };
        if let Some(mut media) = media {
            media.name = title;
            library.save(&mut media).await?;
        }
    }
    boxes.save(id).await?;

    Ok(Some(rights.me))
}

/// How often a deletion looks at the files it was asked for, when someone else deletes one of
/// them while it is on its way.
const LOOKS_AT_A_SELECTION: u32 = 3;

/// One of the files a deletion was asked for, as it was read before anything was held.
#[derive(Debug, Clone, Copy, db::FromRow)]
struct Ticked {
    id: i64,
    /// The key the file's media is owned under in Spatie's library.
    owner: i64,
    uploader_id: i64,
}

/// What a deletion was asked for, as it was read before anything was held: the files, and the
/// keys of the rows Spatie's library keeps for them.
#[derive(Debug, Clone)]
struct Selection {
    files: Vec<Ticked>,
    /// Whose they have to be when they are deleted, where the person may delete nobody else's: a file can be given to somebody
    /// else in between.
    only_of: Option<i64>,
    media: Vec<i64>,
}

/// The files among `ids` that are there, each with who uploaded it, when every one of them is
/// the person's to delete by what their request arrived with: a `403` when one is not. With
/// them, the keys of Spatie's rows for them, which a deletion holds each by its key
/// ([`hold_media`]): one reading more, and only for a deletion that goes on.
///
/// Read with nothing held, and outside any transaction. A deletion that is refused is refused
/// here: it never holds a row of a file its sender may not delete, so nobody who may can be
/// made to wait for it.
async fn deletable(arrived: &Actor, ids: &[i64]) -> laravel::Result<Selection> {
    let rights = arrived.rights().await?;
    let ticked: Vec<Ticked> = db::table(TABLE)
        .filter(Item::id.is_in(ids.to_vec()))
        .order_by(Item::id.asc())
        .select(["id", "owner", "uploader_id"])
        .get()
        .await?;
    if ticked.iter().any(|ticked| !rights.may_delete(ticked.uploader_id)) {
        laravel::abort!(403);
    }
    let media = if ticked.is_empty() {
        Vec::new()
    } else {
        media_keys(&ticked.iter().map(|ticked| ticked.owner).collect::<Vec<_>>()).await?
    };

    Ok(Selection {
        files: ticked,
        only_of: rights.only_of(),
        media,
    })
}

/// Why a deletion ended with nothing changed: one of its files was no longer there when its
/// row was to be removed, or no longer theirs. Someone else deleted it since it was read, or gave it away.
#[derive(Debug)]
struct SomeoneElseDeleted;

impl std::fmt::Display for SomeoneElseDeleted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a file that was to be deleted is no longer there")
    }
}

impl std::error::Error for SomeoneElseDeleted {}

/// Deletes the files of `selection`, inside a transaction, and answers with them and with what
/// Spatie's library recorded of each. It ends with [`SomeoneElseDeleted`], and nothing
/// changed, when one of them was no longer there.
///
/// Every row this holds is one the person could delete when their request arrived
/// ([`deletable`]). Behind those rows the person is asked again, as they are now, and one
/// file that is no longer theirs to delete refuses the whole action: the transaction ends,
/// and the rows are as they were.
///
/// `each_by_itself`: whether each row is named in a statement of its own, as it is where the
/// database holds every row a statement looks at ([`holds_what_it_looks_at`]).
async fn delete<U: AdminUser>(
    arrived: &Actor,
    selection: &Selection,
    each_by_itself: bool,
) -> laravel::Result<Deleted> {
    let ticked = &selection.files;
    let found: Vec<i64> = ticked.iter().map(|ticked| ticked.id).collect();
    // The items' rows go first: gone, they are held from here on, and this waits here for
    // whoever holds one. Only rows that were read are named, in the order of their keys, so
    // two deletions of the same files wait for each other and meet in no deadlock.
    let theirs = |these: Condition| match selection.only_of {
        Some(me) => Item::query().filter(these & Item::uploader_id.eq(me)),
        None => Item::query().filter(these),
    };
    let gone = if each_by_itself {
        let mut gone = 0;
        for id in &found {
            gone += theirs(Item::id.eq(*id)).delete().await?;
        }
        gone
    } else {
        theirs(Item::id.is_in(found.clone())).delete().await?
    };
    if usize::try_from(gone).ok() != Some(found.len()) {
        // An error ends the transaction, and the rows that did go are back.
        return Err(SomeoneElseDeleted.into());
    }
    // Spatie's rows for them are held too, before anything is read without a hold: see `hold_media`.
    let owners: Vec<i64> = ticked.iter().map(|ticked| ticked.owner).collect();
    let media = hold_media(&owners, &selection.media, each_by_itself).await?;
    // Who is asking, read again now that the rows are held.
    let rights = actor::now::<U>(arrived).await?;
    if ticked.iter().any(|ticked| !rights.may_delete(ticked.uploader_id)) {
        laravel::abort!(403);
    }
    // It is asked here and not earlier in the transaction: the places are a plain reading,
    // and the first plain reading has to come after the rows are held (see `hold_media`).
    let left = out_of_reach(&media).await?;
    // Spatie's library forgets each file's media and queues the removal of its files, in this
    // transaction: a worker deletes the file and its sizes once the row is gone for good.
    let library = laravel::resolve::<MediaLibrary>().await?;
    // The items' rows are removed here, by this deletion: the listener that removes an item
    // whose media something else deleted is told that this deletion is the library's own.
    crate::gone::by_the_library(async {
        for owner in &owners {
            library.delete_owner(&ModelRef::new(OWNER, *owner), false).await?;
        }

        Ok::<(), laravel::Error>(())
    })
    .await?;
    Boxes::gone(SLUG, &found).await?;

    Ok(Deleted {
        items: found,
        media,
        left,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deletion_that_came_to_nothing_is_reported_by_whose_it_was_and_of_which_files() {
        let of = |ended, why| {
            let answer = not_deleted(ended, why, 5, &[7, 9], &laravel::Error::msg("what ended it"));
            let says: Vec<String> = answer.chain().map(ToString::to_string).collect();

            (answer.status().as_u16(), says)
        };
        let line = "Media: a deletion of the files [7, 9] that 5 asked for ended with: what ended it";
        for (ended, why) in [
            (Unmade::OutOfTime, NotNow::OutOfTime),
            (Unmade::NotKnown, NotNow::Unknown),
        ] {
            assert_eq!(of(ended, why), (504, vec![line.to_owned(), deletion_not_now(why)]));
        }
        // The framework reports none of these: they are logged here.
        for ended in [Unmade::InTheWay, Unmade::WaitedInVain] {
            let words = deletion_not_now(NotNow::BeingChanged);
            assert_eq!(of(ended, NotNow::BeingChanged), (409, vec![words]));
        }
    }

    #[test]
    fn an_id_is_a_key_written_in_plain_digits() {
        for (id, read) in [
            ("7", Some(7)),
            ("120", Some(120)),
            ("999999999999999999", Some(999_999_999_999_999_999)),
        ] {
            assert_eq!(key(id), read, "{id}");
        }
        for other in [
            "",
            "0",
            "07",
            "+7",
            "-7",
            " 7",
            "7 ",
            "7.0",
            "7e2",
            "0x7",
            "٧",
            "７",
            "1000000000000000000",
            "7; drop table media_items",
            "7 or 1=1",
        ] {
            assert_eq!(key(other), None, "{other:?}");
        }
    }

    #[test]
    fn the_counts_say_how_many_files_each_filter_leaves() {
        let counted = |kind: &str, month: i32, items: i64| Counted {
            kind: kind.to_owned(),
            month,
            items,
        };
        let summary = Summary(vec![
            counted("image", 202_612, 5),
            counted("image", 202_611, 2),
            counted("document", 202_612, 3),
            counted("something else", 202_610, 4),
        ]);

        assert_eq!(summary.count(None, None), 14);
        assert_eq!(summary.count(Some(Kind::Image), None), 7);
        assert_eq!(summary.count(Some(Kind::Image), Some(202_612)), 5);
        assert_eq!(summary.count(None, Some(202_612)), 8);
        assert_eq!(summary.count(Some(Kind::Audio), None), 0);
        assert_eq!(summary.kinds(), [Kind::Image, Kind::Document]);
        assert_eq!(summary.months(), [202_612, 202_611, 202_610]);
        assert_eq!(Summary::default().count(None, None), 0);
    }
}
