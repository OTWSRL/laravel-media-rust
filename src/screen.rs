//! The Media screens: the library as a grid and as a table, the upload screen, a file's own
//! screen, and deleting.

use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::db::{self, Condition};
use laravel::http::UploadedFile;
use laravel::model::{create, update};
use laravel::prelude::Request;
use laravel::time::Timestamp;
use otwdesign_admin::{
    Action, AdminUser, Attachment, BulkAction, Column, Field, Filter, Invalid, ListQuery, Listing, Notice, Resource,
    Row, UploadPlace, Uploads, Values,
};
use spatie_medialibrary::{Media, MediaLibrary, MediaRecord, ModelRef};

use crate::actor::{self, Actor, Rights};
use crate::capability::UPLOAD_FILES;
use crate::config::MediaConfig;
use crate::intake::{self, Limits, Taken};
use crate::item::{Item, TABLE};
use crate::kinds::{self, Kind};
use crate::place::{self, NEW_FILES, NEW_SIZES};
use crate::shown::{self, Facts};
use crate::sizes::{self, OWNER};
use crate::when::{Zone, month_from_key, month_key, month_label};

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

const LISTED: [&str; 10] = [
    "id",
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

/// The media that Spatie's library holds for the items `ids`, by item: one query for all.
async fn media_of(library: &MediaLibrary, ids: &[i64]) -> laravel::Result<BTreeMap<i64, Media>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let owners: Vec<ModelRef> = ids.iter().map(|id| ModelRef::new(OWNER, *id)).collect();
    let stored = library.get_media_for_owners(&owners, "*").await?;

    Ok(ids
        .iter()
        .zip(stored)
        .filter_map(|(id, mut media)| (!media.is_empty()).then(|| (*id, media.swap_remove(0))))
        .collect())
}

/// A row of the list, for a person with `rights`.
fn row(listed: &Listed, file: Option<Attachment>, rights: &Rights) -> Row {
    let row = Row::new(listed.id)
        .cell(TITLE, &listed.title)
        .cell("name", &listed.file_name);
    let row = match file {
        Some(file) => row.attachment(file),
        None => row,
    };

    // Everyone who may upload sees every file, as in WordPress, and opens only what is theirs
    // to edit.
    if rights.may_edit(listed.uploader_id) {
        row
    } else {
        row.locked()
    }
}

/// An item with what its own screen shows of its file, read once for a request however many
/// parts of the screen ask: the item, and what it is shown as.
#[derive(Debug, Clone)]
struct Opened {
    item: Item,
    file: Option<Attachment>,
}

#[laravel::once]
async fn opened(id: i64) -> laravel::Result<Option<Arc<Opened>>> {
    let Some(item) = Item::find(id).await? else {
        return Ok(None);
    };
    let library = laravel::resolve::<MediaLibrary>().await?;
    let media = media_of(&library, &[id]).await?;
    let file = match media.get(&id) {
        Some(media) => Some(shown::attachment(&library, &Facts::of(&item), media).await?),
        None => None,
    };

    Ok(Some(Arc::new(Opened { item, file })))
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

/// A picture's file as it is stored, made from the upload a second time: what the door made
/// the first time was handed to Spatie's library, and the change it was handed over in is
/// being run again. The same upload gives the same file. One that can no longer be read as the
/// picture it was is an error, and is never stored as it was sent.
async fn made_again(file: &UploadedFile, sent: &str, limits: Limits) -> laravel::Result<Vec<u8>> {
    let (file, sent) = (file.clone(), sent.to_owned());
    let looked = laravel::task::spawn_blocking(move || intake::look(file.path(), &sent, &limits)).await;
    match looked {
        Ok(Ok(Ok(Taken { bytes: Some(bytes), .. }))) => Ok(bytes),
        Ok(Err(error)) => Err(error.into()),
        _ => Err(laravel::Error::msg(
            "an uploaded picture could not be read a second time, to run its change again",
        )),
    }
}

/// Adds a file that passed the door: the item's row, then the file itself, through Spatie's
/// media library, in one transaction. `bytes` is a picture's file as it is stored; any other
/// file is added from where the upload lies. `storage` is the place new files go to, as the
/// request read it when it arrived: Spatie's library is told the same place for the file.
async fn add<U: AdminUser>(
    arrived: &Actor,
    taken: &Taken,
    bytes: Option<Vec<u8>>,
    file: &UploadedFile,
    storage: Option<i64>,
) -> laravel::Result<(Item, Media)> {
    // Who is asking, read again inside the transaction that writes.
    let rights = actor::now::<U>(arrived).await?;
    if !rights.uploads {
        laravel::abort!(403);
    }
    let library = laravel::resolve::<MediaLibrary>().await?;
    let now = laravel::now().timestamp();
    let (width, height) = match taken.measures {
        Some((width, height)) => (i32::try_from(width).ok(), i32::try_from(height).ok()),
        None => (None, None),
    };
    let item = create!(Item {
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
        // The uploader is whoever is signed in. Nothing the request sends names one.
        uploader_id: rights.me,
        month: Zone::of_application().month(now),
        storage: storage,
    })
    .await?;
    let owner = ModelRef::new(OWNER, item.id);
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
    let media = adding
        .storing_conversions_on_disk(NEW_SIZES)
        .to_media_collection(collection, Some(NEW_FILES))
        .await?;

    Ok((item, media))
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

/// Holds the rows Spatie's library keeps for the items `ids`, until the transaction ends.
///
/// Spatie's library reads a file's row without holding it, queues the removal of the files that
/// reading names, and then deletes the row. A worker that wrote a size's file in between would
/// leave it in the store, named by nothing. With the row held from before it is read, the
/// worker's own look at the row waits: it then finds the row gone, and removes what it wrote.
///
/// The rows are held through Spatie's own model of its table, and nothing is written to them
/// here. What they hold is handed back: which files each names, as they stand while held.
async fn hold_media(ids: &[i64]) -> laravel::Result<Vec<Media>> {
    let mut keys = Vec::with_capacity(ids.len());
    for id in ids {
        // The owner's key as Spatie's library stores it: its own type, written as JSON.
        keys.push(serde_json::to_string(&ModelRef::new(OWNER, *id).id)?);
    }
    let held: Vec<MediaRecord> = MediaRecord::query()
        .filter(MediaRecord::owner_kind.eq(OWNER))
        .filter(MediaRecord::owner_id.is_in(keys))
        .order_by(MediaRecord::id.asc())
        .lock_for_update()
        .get()
        .await?;

    Ok(held.into_iter().map(|record| record.data).collect())
}

/// What a deletion took away: the items, and Spatie's records of their files as they stood.
#[derive(Debug, Clone, Default)]
struct Deleted {
    items: Vec<i64>,
    media: Vec<Media>,
}

impl<U: AdminUser> Resource for Library<U> {
    fn slug(&self) -> &str {
        SLUG
    }

    fn label(&self) -> &str {
        "Media"
    }

    fn noun(&self) -> (&str, &str) {
        ("file", "files")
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
            Column::new("date", "Date").sortable(),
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

    fn editable(&self) -> bool {
        true
    }

    fn uploads(&self) -> Option<Uploads> {
        Some(Uploads::new(self.largest).accept(kinds::endings()))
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
        let ids: Vec<i64> = page.iter().map(|listed| listed.id).collect();
        let library = laravel::resolve::<MediaLibrary>().await?;
        let media = media_of(&library, &ids).await?;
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
            let file = match media.get(&listed.id) {
                Some(media) => Some(shown::attachment(&library, &listed.facts(), media).await?),
                None => None,
            };
            let mut shown = row(listed, file, &rights);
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
        if let Some(bucket) = places.current().filter(|place| place.is_bucket())
            && let Err(why) = place::usable(bucket.id).await?
        {
            return Ok(Err(Invalid::form(why.said())));
        }
        let file = file.clone();
        // A picture's file, as the door made it, is handed to Spatie's library whole, once: no
        // second copy of it is kept for the case that the change is run again.
        let is_picture = taken.bytes.is_some();
        let made = Mutex::new(taken.bytes.take());
        // The upload's place among the uploads on their way, which the admin counts. The task
        // below holds the file after the request is over, when its sender has hung up: it
        // takes the place with it, so the file it still holds is still counted.
        let place = UploadPlace::of(request);

        actor::to_the_end(async move {
            let _place = place;
            let _turn = turn;
            // What the transaction wrote, kept beside its answer: when it has committed and
            // work that follows a commit then fails, the answer is that failure alone.
            let written = Arc::new(Mutex::new(None));
            // Tried again from the start when the database ends it to break a deadlock, as a
            // save and a deletion are: an upload holds the person's own row while it writes,
            // and a deletion of the same person's may hold what the upload writes next to.
            let added = actor::change(async |_| {
                *written.lock().unwrap_or_else(PoisonError::into_inner) = None;
                let bytes = if is_picture {
                    let made = made.lock().unwrap_or_else(PoisonError::into_inner).take();
                    Some(match made {
                        Some(bytes) => bytes,
                        // Run again: the picture's file is made again from the upload, which
                        // still lies where the framework wrote it.
                        None => made_again(&file, &sent, limits).await?,
                    })
                } else {
                    None
                };
                let added = add::<U>(&arrived, &taken, bytes, &file, storage).await?;
                *written.lock().unwrap_or_else(PoisonError::into_inner) = Some(added.clone());

                Ok(added)
            })
            .await;
            let (item, media) = match added {
                Ok(added) => added,
                Err(error) if refused_by_the_store(&error) => {
                    return Ok(Err(Invalid::form(intake::Refused::NotTaken.said(&sent, &limits))));
                }
                // The file is stored and recorded: the transaction committed. Something that
                // runs after a commit failed, such as a size made inside the request where the
                // queue is `sync`. The person is told what is true: the file is in the library.
                Err(error) if error.downcast_ref::<db::AfterCommitError>().is_some() => {
                    let Some(added) = written.lock().unwrap_or_else(PoisonError::into_inner).take() else {
                        return Err(error);
                    };
                    tracing::warn!(
                        item = %added.0.id,
                        reason = %error,
                        "Media: a file was uploaded and is kept; work that follows its upload failed"
                    );
                    added
                }
                // Not committed: the database refused a character before anything was kept.
                Err(error) if a_character_the_database_cant_keep(&error) => {
                    return Ok(Err(Invalid::form(NOT_KEPT_BY_THE_DATABASE)));
                }
                Err(error) => return Err(error),
            };
            // Said once the file is kept, and by the task that added it.
            tracing::info!(
                actor = %item.uploader_id,
                item = %item.id,
                kind = %item.kind,
                bytes = %item.size,
                "Media: a file was uploaded"
            );
            let library = laravel::resolve::<MediaLibrary>().await?;
            let file = shown::attachment(&library, &Facts::of(&item), &media).await?;

            Ok(Ok(Row::new(item.id)
                .cell(TITLE, &item.title)
                .cell("name", &item.file_name)
                .attachment(file)))
        })
        .await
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
                opened.file.as_ref().map(|file| file.url.clone()).unwrap_or_default(),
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
        let values = values.clone();

        actor::to_the_end(async move {
            let saved = match actor::change(async |_| save::<U>(id, &arrived, &values).await).await {
                Ok(saved) => saved,
                Err(error) if a_character_the_database_cant_keep(&error) => {
                    return Ok(Some(Err(Invalid::form(NOT_KEPT_BY_THE_DATABASE))));
                }
                Err(error) => return Err(error),
            };
            if let Some(actor) = saved {
                tracing::info!(actor = %actor, item = %id, "Media: a file's details were saved");
            }

            Ok(saved.map(|_| Ok(())))
        })
        .await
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

        actor::to_the_end(async move {
            // What the transaction took away, kept beside its answer: see below.
            let taken = Arc::new(Mutex::new(Deleted::default()));
            let done = actor::change(async |_| {
                let deleted = delete::<U>(&arrived, &ids).await?;
                *taken.lock().unwrap_or_else(PoisonError::into_inner) = deleted.clone();

                Ok(deleted)
            })
            .await;
            let deleted = match done {
                Ok(deleted) => deleted.items,
                // The rows are gone: the transaction committed. Spatie's library queues the
                // removal of the files once that is sure, and the queue didn't take it (its
                // table may be away, or may not keep a character of a file's title). Left so,
                // the files would stay at their addresses with nothing that names them. So
                // the request removes them itself: exactly the files a record names, each
                // from the place it is recorded in.
                Err(error) if error.downcast_ref::<db::AfterCommitError>().is_some() => {
                    let taken = std::mem::take(&mut *taken.lock().unwrap_or_else(PoisonError::into_inner));
                    if taken.items.is_empty() {
                        return Err(error);
                    }
                    tracing::warn!(
                        items = ?taken.items,
                        reason = %error,
                        "Media: the removal of deleted files could not be queued; the request removes them itself"
                    );
                    for media in &taken.media {
                        place::remove_files(media).await?;
                    }
                    taken.items
                }
                Err(error) => return Err(error),
            };
            if !deleted.is_empty() {
                tracing::info!(
                    actor = %arrived.id,
                    items = ?deleted,
                    "Media: files were permanently deleted"
                );
            }

            Ok(match deleted.len() {
                0 => Notice::error("No files were deleted: they are no longer there."),
                1 => Notice::success("Media file permanently deleted."),
                count => Notice::success(format!("{count} media files permanently deleted.")),
            })
        })
        .await
    }
}

/// Saves a file's details, inside a transaction, and answers with who saved them. `None` when
/// there is no such file.
async fn save<U: AdminUser>(id: i64, arrived: &Actor, values: &Values) -> laravel::Result<Option<i64>> {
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
        if let Some(mut media) = media_of(&library, &[item.id]).await?.remove(&item.id) {
            media.name = title;
            library.save(&mut media).await?;
        }
    }

    Ok(Some(rights.me))
}

/// Deletes the files `ids`, inside a transaction, and answers with the ones that were there
/// and with what Spatie's library recorded of each.
///
/// Every ticked file is looked at before the first is deleted: one that isn't this person's to
/// delete refuses the whole action, and nothing is changed.
async fn delete<U: AdminUser>(arrived: &Actor, ids: &[i64]) -> laravel::Result<Deleted> {
    let held: Vec<Item> = Item::query()
        .filter(Item::id.is_in(ids.to_vec()))
        .order_by(Item::id.asc())
        .lock_for_update()
        .get()
        .await?;
    // Spatie's rows for them are held too, before anything is read without a hold: see `hold_media`.
    let found: Vec<i64> = held.iter().map(|item| item.id).collect();
    let media = if found.is_empty() {
        Vec::new()
    } else {
        hold_media(&found).await?
    };
    let rights = actor::now::<U>(arrived).await?;
    if held.iter().any(|item| !rights.may_delete(item.uploader_id)) {
        laravel::abort!(403);
    }
    if found.is_empty() {
        return Ok(Deleted::default());
    }
    // Spatie's library forgets each file's media and queues the removal of its files, in this
    // transaction: a worker deletes the file and its sizes once the row is gone for good.
    let library = laravel::resolve::<MediaLibrary>().await?;
    // The items' rows are removed here, in one statement: the listener that removes an item
    // whose media something else deleted is told that this deletion is the library's own.
    crate::gone::by_the_library(async {
        for id in &found {
            library.delete_owner(&ModelRef::new(OWNER, *id), false).await?;
        }

        Ok::<(), laravel::Error>(())
    })
    .await?;
    Item::query().filter(Item::id.is_in(found.clone())).delete().await?;

    Ok(Deleted { items: found, media })
}

#[cfg(test)]
mod tests {
    use super::*;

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
