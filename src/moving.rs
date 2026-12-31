//! One record's files from one storage to another.
//!
//! In this order, so that whatever ends it leaves the file where people see it and nothing that nobody knows of:
//!
//! 1. The record is claimed, and says where the copies will lie. From here on whoever deletes the file removes
//!    them as well.
//! 2. Each file is copied, read again at its new place, and compared ([`copying`](crate::copying)). Nothing of
//!    the database is held meanwhile.
//! 3. In one short transaction the record is turned over: it names the new place, and says of the old files
//!    where they lie and what they are. So does the library's own item.
//!
//! The old files stay. Other pages may show them by their address for as long as somebody has it, so they are
//! removed when the site's owner says so: [`removing`](crate::removing).
//!
//! What was changed while the files were on their way is asked for behind the lock on the record, at the end: a
//! size that was made meanwhile is copied then, and a title that was saved meanwhile is kept.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use laravel::db;
use laravel::model::Model;
use laravel::storage::NotFound;
use spatie_medialibrary::{Media, MediaLibrary};

use crate::claim::{Lost, Run, Step, Taken};
use crate::copying::{self, NotCopied, Sum, Why};
use crate::elsewhere::{Elsewhere, Lies, Named, named};
use crate::item::Item;
use crate::jobs::{self, RemoveCopies};
use crate::place::{self, AtThisMoment, Built, Found, NewFilesGo, NoDisk, Unusable};
use crate::{actor, records};

/// How often a record's files are gone through again because others came meanwhile, before it is left for later.
const TRIES: usize = 5;

/// How long one request for a file's removal may take, with everything the storage client tries.
pub(crate) const A_REMOVAL_TAKES: Duration = Duration::from_secs(120);

/// How long is waited before a storage is asked again whether it has the file that was just written to it, where
/// it said it hasn't.
const SHOWS_WITHIN: Duration = Duration::from_secs(1);

/// Why the whole command stops: what would be so for every other file as well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stops {
    Told,
    /// New files don't go to the new place any more, or did not from the start.
    NewFilesGoElsewhere(String),
    /// No file is stored anywhere now.
    StoresNothing(Unusable),
    /// The storage of this name can't be used.
    NoDisk(String, NoDisk),
    /// The storage of this name doesn't do what every storage has to.
    Fails(String, Why),
    /// One file after the other fails, and it may be the storage of this name.
    FailsAgain(String),
}

/// Why a file stays at its old place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stays {
    /// What its record says of its files at other places can't be read.
    Unreadable,
    /// The file itself is not at its old place.
    NotThere(String),
    /// The file of this path couldn't be copied.
    NotCopied(String, NotCopied),
    /// Some of its files lie in a storage that can't be used.
    NoDisk(String, NoDisk),
    /// Two of its files would lie at the same path.
    OnePathForTwo(String),
    /// The file itself is at the storage of this name, which is private and not the one that is emptied, and the new one
    /// isn't private.
    IsPrivate(String),
    /// Others came each time its files were copied.
    KeepsChanging,
}

/// How it went with one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ended {
    /// It names the new place now. `without`: smaller sizes that weren't at the old place either.
    Moved {
        copied: u64,
        bytes: u64,
        without: Vec<String>,
    },
    /// It doesn't name the old place any more.
    NothingToDo,
    /// It was deleted meanwhile.
    Gone,
    /// The library has no item for it: an upload that isn't finished, or never was.
    NoItem,
    /// Another run is at it, until then.
    Held(i64),
    Stays(Stays),
    Stops(Stops),
}

/// The two storages, and what was learnt of them.
#[derive(Debug)]
pub(crate) struct Between {
    /// The disk files are moved from, as records name it.
    pub(crate) from: String,
    pub(crate) to: NewFilesGo,
    built: Built,
    /// Whether two disks are one place, once that was found out.
    one_place: BTreeMap<(String, String), OnePlace>,
}

/// The disks one record's files lie on and go to, by their names.
pub(crate) type Disks = BTreeMap<String, Found>;

impl Between {
    pub(crate) fn new(from: String, to: NewFilesGo) -> Self {
        Self {
            from,
            to,
            built: Built::default(),
            one_place: BTreeMap::new(),
        }
    }

    /// Whether `media` has a file at the old place.
    pub(crate) fn is_to_move(&self, media: &Media) -> bool {
        (media.disk == self.from || media.conversions_disk == self.from) && !self.is_there(media)
    }

    /// Whether `media` names the new place for all its files.
    pub(crate) fn is_there(&self, media: &Media) -> bool {
        media.disk == self.to.disk && media.conversions_disk == self.to.sizes_disk
    }

    /// The disk a file goes to: the `original`, or a smaller size.
    fn target(&self, original: bool) -> &str {
        if original { &self.to.disk } else { &self.to.sizes_disk }
    }

    /// Reads where new files go at this moment. The files of the library are moved to nowhere else: a file that
    /// is uploaded meanwhile would lie at the old place again.
    pub(crate) async fn looks(&self) -> laravel::Result<Result<AtThisMoment, Stops>> {
        let at = AtThisMoment::read().await?;
        if let Some(why) = place::stores_nothing(at.places()).await? {
            return Ok(Err(Stops::StoresNothing(why)));
        }
        let library = laravel::resolve::<MediaLibrary>().await?;
        let new_files = at.new_files_go(&library).await?;
        if new_files != self.to {
            return Ok(Err(Stops::NewFilesGoElsewhere(new_files.disk)));
        }

        Ok(Ok(at))
    }

    /// The disk of this name, its address looked up and judged anew.
    pub(crate) async fn disk(&mut self, at: &AtThisMoment, name: &str) -> laravel::Result<Result<Found, NoDisk>> {
        at.disk(name, &mut self.built).await
    }

    /// The disks the files of `media` lie on, and those they go to. A storage of the two this is about that
    /// can't be used ends the whole command, and another one only this record.
    async fn disks(&mut self, at: &AtThisMoment, media: &Media) -> laravel::Result<Result<Disks, Ended>> {
        let names: BTreeSet<String> = named(media)
            .into_iter()
            .flat_map(|file| [file.disk, self.target(file.original)])
            .map(ToOwned::to_owned)
            .collect();
        let mut disks = Disks::new();
        for name in names {
            match self.disk(at, &name).await? {
                Ok(found) => {
                    disks.insert(name, found);
                }
                Err(why) if name == self.from || name == self.to.disk || name == self.to.sizes_disk => {
                    return Ok(Err(Ended::Stops(Stops::NoDisk(name, why))));
                }
                Err(why) => return Ok(Err(Ended::Stays(Stays::NoDisk(name, why)))),
            }
        }

        Ok(Ok(disks))
    }

    /// Whether `one` and `other` are one place under two names, such as a bucket that the environment names and
    /// that was added on the Media Settings screen as well. Found out with a small file: it is written to
    /// `other`, looked for at `one`, and removed.
    ///
    /// Copying between the two would be a waste, and "the old file" would be the only one there is.
    pub(crate) async fn is_one_place(&mut self, one: &Found, other: &Found) -> Result<OnePlace, Stops> {
        let pair = (one.name.clone(), other.name.clone());
        if let Some(known) = self.one_place.get(&pair) {
            return Ok(*known);
        }
        let file = format!("storage-test-{}.txt", laravel::str::random(32).to_lowercase());
        let failed = |disk: &Found, error: laravel::Error| {
            tracing::warn!(
                disk = %disk.name,
                reason = %disk.hidden.log(&error),
                "Media: whether two storages are one place could not be found out"
            );
            Stops::Fails(disk.name.clone(), Why::of(&error))
        };
        other
            .disk()
            .put(&other.path(&file), PROBE)
            .await
            .map_err(|error| failed(other, error))?;
        let found = is_the_place_of(one, other, &file).await;
        if let Err(error) = other.disk().delete(&other.path(&file)).await {
            tracing::warn!(
                disk = %other.name,
                file = %file,
                reason = %other.hidden.log(&error),
                "Media: a small file that a test wrote to a storage could not be removed: it may be left there"
            );
        }
        let found = found.map_err(|(disk, error)| failed(disk, error))?;
        self.one_place.insert(pair, found);

        Ok(found)
    }
}

/// What the small file says that finds out whether two storages are one place.
const PROBE: &str = "storage test";

/// Whether two storages are one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnePlace {
    /// They are: what was written to the one was read at the other.
    Yes,
    /// They are, as far as removals go: what was removed at the one was gone at the other. The keys of the one
    /// may not read there.
    ToRemovals,
    No,
    /// The keys of the one may neither read there nor remove.
    Unknown,
}

/// What became of the small `file` that was written to `other`, when `one` is asked for it. With the storage that
/// failed, where one did.
async fn is_the_place_of<'a>(
    one: &'a Found,
    other: &'a Found,
    file: &str,
) -> Result<OnePlace, (&'a Found, laravel::Error)> {
    match is_there_within_a_moment(one, file, true).await {
        Ok(true) => return Ok(OnePlace::Yes),
        Ok(false) => return Ok(OnePlace::No),
        // Keys that may read files and not list them are refused a file that isn't there.
        Err(error) if Why::of(&error) == Why::Refused => {}
        Err(error) => return Err((one, error)),
    }
    if !is_there_within_a_moment(other, file, true)
        .await
        .map_err(|error| (other, error))?
    {
        return Err((other, laravel::Error::msg("a file that was written is not there")));
    }
    match one.disk().delete(&one.path(file)).await {
        Ok(()) => {}
        Err(error) if Why::of(&error) == Why::Refused => return Ok(OnePlace::Unknown),
        Err(error) => return Err((one, error)),
    }

    Ok(match is_there_within_a_moment(other, file, false).await {
        Ok(true) => OnePlace::No,
        // It was there a moment ago: refused now, it is gone.
        Ok(false) | Err(_) => OnePlace::ToRemovals,
    })
}

/// Whether the small `file` is at `disk`. A service may take a moment to show what it was given, or that it is
/// gone: it is asked twice where the first answer is not the `expected` one.
async fn is_there_within_a_moment(disk: &Found, file: &str, expected: bool) -> laravel::Result<bool> {
    let is_there = async || match disk.disk().get_with_limit(&disk.path(file), PROBE.len() as u64).await {
        Ok(read) => Ok(read.as_ref() == PROBE.as_bytes()),
        Err(error) if error.is::<NotFound>() => Ok(false),
        Err(error) => Err(error),
    };
    if is_there().await? == expected {
        return Ok(expected);
    }
    tokio::time::sleep(SHOWS_WITHIN).await;

    is_there().await
}

/// A file that a record names, by the disk and the path it names it with.
pub(crate) type File = (String, String);

/// The files that were copied, each with what it is: `None` for a smaller size that wasn't there.
type Copied = BTreeMap<File, Option<Sum>>;

/// Moves the files of `media` as it was just read: see the module's own words.
///
/// It is kept on the heap: a long chain of calls, which on the stack would take most of a thread's in a program
/// built without optimisation.
pub(crate) async fn moves(run: &Run, between: &mut Between, media: &Media) -> laravel::Result<Ended> {
    Box::pin(moves_them(run, between, media)).await
}

async fn moves_them(run: &Run, between: &mut Between, media: &Media) -> laravel::Result<Ended> {
    let (id, uuid) = (media.id, media.uuid.to_string());
    let mut copied = Copied::new();
    let mut written = BTreeSet::new();
    let mut media = Box::new(media.clone());
    for _ in 0..TRIES {
        let at = match between.looks().await? {
            Ok(at) => at,
            Err(why) => return ends(run, &media, Ended::Stops(why)).await,
        };
        // A record is moved whole, and this one would take its file out of a private storage that nobody spoke of.
        if media.disk != between.from && at.is_private(&media.disk) && !at.is_private(&between.to.disk) {
            return ends(run, &media, Ended::Stays(Stays::IsPrivate(media.disk.clone()))).await;
        }
        let disks = match between.disks(&at, &media).await? {
            Ok(disks) => disks,
            Err(ended) => return ends(run, &media, ended).await,
        };
        let looked_at = match looks_at(between, &disks, &media).await {
            Ok(looked_at) => looked_at,
            Err(ended) => return ends(run, &media, ended).await,
        };
        media = match claims(run, between, &looked_at.to_copy, id, &uuid).await? {
            Taken::Claimed(claimed) => claimed,
            Taken::Held(until) => return Ok(Ended::Held(until)),
            Taken::Unreadable => return Ok(Ended::Stays(Stays::Unreadable)),
            Taken::NotWanted => return ends(run, &media, Ended::NothingToDo).await,
            Taken::Gone => return is_gone(between, &disks, &media, &written).await,
        };
        run.has_reached(Step::Claimed).await;
        let copying = Box::pin(copies(between, &disks, &looked_at.to_copy, &mut copied, &mut written));
        match run.while_it_is_ours(&media, copying).await {
            Ok(Ok(())) => {}
            Ok(Err((file, why))) => match records::find(id, &uuid).await? {
                None => return is_gone(between, &disks, &media, &written).await,
                // Its file was put elsewhere while it was being copied: it is looked at again.
                Some(now) if !still_names(&now, &file) => {
                    *media = now;
                    continue;
                }
                Some(_) => {
                    let stays = match why {
                        NotCopied::Missing => Stays::NotThere(file.1),
                        why => Stays::NotCopied(file.1, why),
                    };

                    return ends(run, &media, Ended::Stays(stays)).await;
                }
            },
            Err(Lost::Gone) => return is_gone(between, &disks, &media, &written).await,
            Err(Lost::Claim) => return Ok(Ended::Held(crate::claim::now())),
            Err(Lost::Stopped) => return ends(run, &media, Ended::Stops(Stops::Told)).await,
        }
        run.has_reached(Step::Copied).await;
        match turns(run, between, &media, &looked_at, &copied).await? {
            Turned::Over => {
                run.has_reached(Step::TurnedOver).await;
                let copied: Vec<_> = copied.into_iter().collect();

                return Ok(Ended::Moved {
                    copied: copied.iter().filter(|(_, sum)| sum.is_some()).count() as u64,
                    bytes: copied.iter().flat_map(|(_, sum)| sum).map(|sum| sum.bytes).sum(),
                    without: copied
                        .into_iter()
                        .filter_map(|((_, path), sum)| sum.is_none().then_some(path))
                        .collect(),
                });
            }
            Turned::Gone => return is_gone(between, &disks, &media, &written).await,
            Turned::NoItem => return ends(run, &media, Ended::NoItem).await,
            Turned::NotOurs => return Ok(Ended::Held(crate::claim::now())),
            // Others came while these were copied: they are copied now.
            Turned::Others(now) => media = now,
        }
    }

    ends(run, &media, Ended::Stays(Stays::KeepsChanging)).await
}

/// What was found out about the files a record names, before any was copied.
struct LookedAt {
    /// Every file it named then.
    all: BTreeSet<File>,
    /// Those that have to be copied.
    to_copy: Vec<Lies>,
}

/// Which files of `media` have to be copied. Those that lie at the new place already don't, also where the
/// record knows that place by another name.
async fn looks_at(between: &mut Between, disks: &Disks, media: &Media) -> Result<LookedAt, Ended> {
    let mut looked_at = LookedAt {
        all: BTreeSet::new(),
        to_copy: Vec::new(),
    };
    let mut paths = BTreeSet::new();
    for file in named(media) {
        let target = between.target(file.original).to_owned();
        if !paths.insert((target.clone(), file.path)) {
            return Err(Ended::Stays(Stays::OnePathForTwo(file.path.to_owned())));
        }
        looked_at.all.insert((file.disk.to_owned(), file.path.to_owned()));
        if file.disk == target {
            continue;
        }
        let (from, to) = (disk_in(disks, file.disk)?, disk_in(disks, &target)?);
        // Where that isn't sure it is copied: over itself, if it comes to that, which changes nothing.
        if between.is_one_place(from, to).await.map_err(Ended::Stops)? != OnePlace::Yes {
            looked_at.to_copy.push(Lies {
                disk: file.disk.to_owned(),
                path: file.path.to_owned(),
                sum: None,
                original: file.original,
            });
        }
    }

    Ok(looked_at)
}

fn disk_in<'a>(disks: &'a Disks, name: &str) -> Result<&'a Found, Ended> {
    disks
        .get(name)
        .ok_or_else(|| Ended::Stays(Stays::NoDisk(name.to_owned(), NoDisk::Unknown)))
}

/// Claims the record, and has it say where the copies of `to_copy` will lie.
async fn claims(run: &Run, between: &Between, to_copy: &[Lies], id: i64, uuid: &str) -> laravel::Result<Taken> {
    run.claims(id, uuid, |media, said| {
        for file in to_copy {
            said.also(between.target(file.original), &file.path);
        }

        between.is_to_move(media)
    })
    .await
}

fn still_names(media: &Media, file: &File) -> bool {
    named(media)
        .iter()
        .any(|named| named.disk == file.0 && named.path == file.1)
}

/// Copies those of `to_copy` that aren't copied yet, one after the other. `written` names the copies from the
/// moment one may be there. A smaller size that isn't at the old place is no reason to stay.
async fn copies(
    between: &Between,
    disks: &Disks,
    to_copy: &[Lies],
    copied: &mut Copied,
    written: &mut BTreeSet<File>,
) -> Result<(), (File, NotCopied)> {
    for file in to_copy {
        let lies = (file.disk.clone(), file.path.clone());
        if copied.contains_key(&lies) {
            continue;
        }
        let target = between.target(file.original);
        let (Some(from), Some(to)) = (disks.get(&file.disk), disks.get(target)) else {
            continue;
        };
        written.insert((target.to_owned(), file.path.clone()));
        match copying::copy(from, to, &file.path).await {
            Ok(sum) => copied.insert(lies, Some(sum)),
            Err(NotCopied::Missing) if !file.original => copied.insert(lies, None),
            Err(why) => return Err((lies, why)),
        };
    }

    Ok(())
}

/// How the turning over of a record ended.
#[derive(Debug)]
enum Turned {
    Over,
    Gone,
    NoItem,
    /// The claim is another run's by now.
    NotOurs,
    /// The record names files that weren't copied. This is what it says.
    Others(Box<Media>),
}

#[derive(Debug, db::FromRow)]
struct Owner {
    #[allow(dead_code)]
    owner: i64,
}

/// Has the record, and the library's item, name the new place: in one transaction, behind the locks a deletion
/// and a save hold as well, the item's row before Spatie's.
async fn turns(
    run: &Run,
    between: &Between,
    claimed: &Media,
    looked_at: &LookedAt,
    copied: &Copied,
) -> laravel::Result<Turned> {
    let (id, uuid) = (claimed.id, claimed.uuid.to_string());
    let spatie_medialibrary::ModelKey::Integer(owner) = claimed.owner.id else {
        return Ok(Turned::NoItem);
    };
    let to = &between.to;
    let ended = actor::change_in_turn(None, actor::TAKES, async |_| {
        let item: Option<Owner> = db::table(Item::META.table)
            .filter(Item::owner.eq(owner))
            .select(["owner"])
            .lock_for_update()
            .first()
            .await?;
        let Some(mut media) = records::held(id, &uuid).await? else {
            return Ok(Turned::Gone);
        };
        if item.is_none() {
            return Ok(Turned::NoItem);
        }
        let Ok(mut said) = Elsewhere::of(&media) else {
            return Ok(Turned::NotOurs);
        };
        if !run.has(&said) {
            return Ok(Turned::NotOurs);
        }
        // Everything it names was looked at, and is copied where it had to be.
        let is_done = |file: &Named<'_>| {
            let is_to_copy = looked_at.to_copy.iter().any(|lies| lies.is_at(file.disk, file.path));
            let file = (file.disk.to_owned(), file.path.to_owned());

            looked_at.all.contains(&file) && (!is_to_copy || copied.contains_key(&file))
        };
        if !named(&media).iter().all(is_done) {
            return Ok(Turned::Others(Box::new(media)));
        }
        for file in named(&media) {
            let sum = copied.get(&(file.disk.to_owned(), file.path.to_owned())).cloned();
            if let Some(Some(sum)) = sum {
                said.files.retain(|lies| !lies.is_at(file.disk, file.path));
                said.files.push(Lies {
                    disk: file.disk.to_owned(),
                    path: file.path.to_owned(),
                    sum: Some(sum.sha256),
                    original: file.original,
                });
            }
        }
        media.disk.clone_from(&to.disk);
        media.conversions_disk.clone_from(&to.sizes_disk);
        media.updated_at = u64::try_from(crate::claim::now())
            .unwrap_or(0)
            .max(media.updated_at.saturating_add(1));
        said.files.retain(|lies| {
            !named(&media)
                .iter()
                .any(|file| lies.is_at(file.disk, file.path))
        });
        said.claim = None;
        said.said_by(&mut media)?;
        if !records::write(&mut media).await? {
            return Err(laravel::Error::msg(format!("the record {id} was changed while it was held")));
        }
        // The table and not the model, which would say that the item was edited.
        db::table(Item::META.table)
            .filter(Item::owner.eq(owner))
            .update(db::Values::new().set("storage", to.storage))
            .await?;

        Ok(Turned::Over)
    })
    .await
    .and_then(|made| {
        made.said(|ended, kept| {
            if matches!(ended, Turned::Over) {
                tracing::info!(media = %id, from = %between.from, to = %to.disk, kept, "Media: a file was moved to another storage");
            }
        })
    });
    match ended {
        Ok(ended) => Ok(ended),
        // The database may not have said whether it kept the change: the record does.
        Err(error) => match records::find(id, &uuid).await {
            Ok(Some(media)) if between.is_there(&media) => Ok(Turned::Over),
            _ => Err(error),
        },
    }
}

/// Lets go of the record, whose files stay where they are, and says how it ended.
async fn ends(run: &Run, media: &Media, ended: Ended) -> laravel::Result<Ended> {
    run.lets_go(media.id, &media.uuid.to_string(), |_| {}).await?;

    Ok(ended)
}

/// The record was deleted while its files were copied. Whoever deleted it removed the files it named then, and
/// has those at the new place removed as well; but this run may have written one since. So it removes what it
/// wrote, which is nobody else's: each path has the record's own uuid in it, or one that Spatie's library made
/// for it alone.
async fn is_gone(between: &Between, disks: &Disks, media: &Media, written: &BTreeSet<File>) -> laravel::Result<Ended> {
    let mut left = Vec::new();
    for (disk, path) in written {
        let Some(found) = disks.get(disk) else {
            continue;
        };
        if let Err(why) = removes(found, path).await {
            tracing::warn!(
                disk = %disk,
                path = %path,
                why = ?why,
                "Media: a file was deleted while it was moved, and its copy could not be removed at this moment: its \
                 removal is queued"
            );
            left.push((disk.clone(), path.clone()));
        }
    }
    if !left.is_empty() {
        let library = laravel::resolve::<MediaLibrary>().await?;
        jobs::remove_copies_later(&library, RemoveCopies::of(media, left, None), None).await?;
    }
    tracing::info!(media = %media.id, to = %between.to.disk, "Media: a file was deleted while it was moved");

    Ok(Ended::Gone)
}

/// Removes the file at `path` of `disk`. One that isn't there is removed.
pub(crate) async fn removes(disk: &Found, path: &str) -> Result<(), Why> {
    match tokio::time::timeout(A_REMOVAL_TAKES, disk.disk().delete(&disk.path(path))).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(copying::warned("removed", disk, path, &error)),
        Err(_) => Err(Why::StoodStill),
    }
}
