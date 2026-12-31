//! The removal of what is left at a storage once a record's files were moved away from it.
//!
//! These are the only copies there were for as long as the library has had them, and after this they are gone. So
//! nothing is removed on the word of a record alone. Each file is read at its new place at this moment, from its
//! first byte to its last, and compared with what the old one was when it was copied; and only behind a claim,
//! so that no other run is moving the same file back meanwhile. A file that isn't whole at its new place keeps
//! its old one.

use std::collections::BTreeSet;

use laravel::storage::NotFound;
use spatie_medialibrary::Media;

use crate::claim::{Lost, Run, Step, Taken};
use crate::copying::{self, Why};
use crate::elsewhere::{Elsewhere, Lies, named};
use crate::moving::{Between, Disks, File, OnePlace, Stops, removes};
use crate::place::Found;

/// Why an old file is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Keeps {
    /// What its record says of its files at other places can't be read.
    Unreadable,
    /// The file of this path isn't at the new place.
    NotThere(String),
    /// It is there, and is not what was copied.
    NotTheSame(String),
    /// The new place couldn't be asked for it.
    NotRead(String, Why),
    /// The old place didn't remove it.
    NotRemoved(String, Why),
    /// Nobody looked up the storage of this name, so nothing is known of the file of this path.
    NoDisk(String, String),
}

/// How it went with one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ended {
    /// So many old files were removed, and why others weren't.
    Removed(u64, Option<Keeps>),
    /// It has nothing at the old place, or was deleted meanwhile.
    Nothing,
    /// Some of its files are at the storage that is emptied still.
    NotMoved,
    /// A run is moving its files, until then.
    Held(i64),
    Stops(Stops),
}

/// Whether `media` has an old file that `between` is about: one at the storage files were moved from, or, once its
/// files are at the new one, one that was left over there while they were moved.
fn has_old_files(between: &Between, media: &Media, said: &Elsewhere) -> bool {
    said.files.iter().any(|lies| is_old(between, media, lies))
}

fn is_old(between: &Between, media: &Media, lies: &Lies) -> bool {
    lies.disk == between.from
        || (between.is_there(media) && [&between.to.disk, &between.to.sizes_disk].contains(&&lies.disk))
}

/// Whether none of the files of `media` is at the storage that is emptied. They may be at the new one or, where they were
/// moved somewhere else since, at any other.
fn is_away(between: &Between, media: &Media) -> bool {
    between.is_there(media) || (media.disk != between.from && media.conversions_disk != between.from)
}

/// Removes what is left of the files of `media`, as it was just read, at the storage they were moved from: see
/// the module's own words. On the heap, as [`moves`](crate::moving::moves).
pub(crate) async fn removes_old(run: &Run, between: &mut Between, media: &Media) -> laravel::Result<Ended> {
    Box::pin(removes_them(run, between, media)).await
}

async fn removes_them(run: &Run, between: &mut Between, media: &Media) -> laravel::Result<Ended> {
    let (id, uuid) = (media.id, media.uuid.to_string());
    let Ok(said) = Elsewhere::of(media) else {
        return Ok(Ended::Removed(0, Some(Keeps::Unreadable)));
    };
    if said.files.is_empty() {
        return Ok(Ended::Nothing);
    }
    if !is_away(between, media) {
        return Ok(Ended::NotMoved);
    }
    if !has_old_files(between, media, &said) {
        return Ok(Ended::Nothing);
    }
    let at = match between.looks().await? {
        Ok(at) => at,
        Err(why) => return Ok(Ended::Stops(why)),
    };
    let mut disks = Disks::new();
    let names: BTreeSet<&str> = said
        .files
        .iter()
        .filter(|lies| is_old(between, media, lies))
        .map(|lies| lies.disk.as_str())
        .chain([media.disk.as_str(), media.conversions_disk.as_str()])
        .collect();
    for name in names {
        match between.disk(&at, name).await? {
            Ok(found) => {
                disks.insert(name.to_owned(), found);
            }
            Err(why) => return Ok(Ended::Stops(Stops::NoDisk(name.to_owned(), why))),
        }
    }
    let taken = run
        .claims(id, &uuid, |media, said| {
            is_away(between, media) && has_old_files(between, media, said)
        })
        .await?;
    let claimed = match taken {
        Taken::Claimed(claimed) => claimed,
        Taken::Held(until) => return Ok(Ended::Held(until)),
        Taken::NotWanted | Taken::Gone => return Ok(Ended::Nothing),
        Taken::Unreadable => return Ok(Ended::Removed(0, Some(Keeps::Unreadable))),
    };
    let said = Elsewhere::of(&claimed).unwrap_or_default();
    let removal = async {
        let alike = match names_of_one_place(between, &disks, &claimed).await {
            Ok(alike) => alike,
            Err(why) => return Err(why),
        };

        Ok(checks_and_removes(run, between, &disks, &alike, &claimed, &said).await)
    };
    let ended = run.while_it_is_ours(&claimed, removal).await;
    let not_old_any_more = match &ended {
        Ok(Ok(done)) => done.removed.union(&done.is_shown).cloned().collect(),
        _ => BTreeSet::new(),
    };
    // What was removed is no word of the record's any more. A run that ends before this leaves a record that
    // names a file which is gone: the next one removes it once more, which is no error.
    let left = run
        .lets_go(id, &uuid, |said| {
            said.files
                .retain(|lies| !not_old_any_more.contains(&(lies.disk.clone(), lies.path.clone())));
        })
        .await?;

    Ok(match ended {
        Ok(Ok(Done { removed, keeps, .. })) => {
            if !removed.is_empty() {
                tracing::info!(
                    media = %id,
                    files = removed.len(),
                    "Media: the old files of one that was moved to another storage were removed"
                );
            }

            Ended::Removed(removed.len() as u64, keeps)
        }
        Ok(Err(why)) => Ended::Stops(why),
        Err(Lost::Stopped) => Ended::Stops(Stops::Told),
        Err(Lost::Claim) if left.is_some() => Ended::Held(crate::claim::now()),
        Err(Lost::Claim | Lost::Gone) => Ended::Nothing,
    })
}

/// The disks among `disks` that are the very place where the record's files lie now, under another name. A file
/// there is no old one. Where that can't be found out nothing is removed.
async fn names_of_one_place(between: &mut Between, disks: &Disks, media: &Media) -> Result<BTreeSet<File>, Stops> {
    let mut alike = BTreeSet::new();
    for now in BTreeSet::from([&media.disk, &media.conversions_disk]) {
        for (name, disk) in disks {
            let Some(present) = disks.get(now).filter(|_| name != now) else {
                continue;
            };
            match between.is_one_place(disk, present).await? {
                OnePlace::Yes | OnePlace::ToRemovals => {
                    alike.insert((name.clone(), now.clone()));
                }
                OnePlace::No => {}
                OnePlace::Unknown => return Err(Stops::Fails(name.clone(), Why::Refused)),
            }
        }
    }

    Ok(alike)
}

/// Whether `lies` is a file that the record names now, by whichever name of its place.
fn is_shown(media: &Media, alike: &BTreeSet<File>, lies: &Lies) -> bool {
    named(media).iter().any(|file| {
        file.path == lies.path && (file.disk == lies.disk || alike.contains(&(lies.disk.clone(), file.disk.to_owned())))
    })
}

/// What was done to a record's old files.
#[derive(Debug, Default)]
pub(crate) struct Done {
    pub(crate) removed: BTreeSet<File>,
    /// Those that the record named as old, and that are the files it shows: another name of the place they lie at.
    is_shown: BTreeSet<File>,
    /// Why others stay.
    pub(crate) keeps: Option<Keeps>,
}

/// Looks at every file the record names, and then removes the old ones. A file whose storage is not among `disks` was
/// not looked at, and counts as one that isn't there.
pub(crate) async fn checks_and_removes(
    run: &Run,
    between: &Between,
    disks: &Disks,
    alike: &BTreeSet<File>,
    media: &Media,
    said: &Elsewhere,
) -> Done {
    let mut done = Done::default();
    let mut kept = BTreeSet::new();
    for file in named(media) {
        let whole = match disks.get(file.disk) {
            Some(disk) => is_whole(disk, file.path, file.original, said).await,
            None => Err(Keeps::NoDisk(file.path.to_owned(), file.disk.to_owned())),
        };
        if let Err(why) = whole {
            // Nothing of a file is removed that isn't there itself. A size that isn't keeps its own old one.
            done.keeps = Some(why);
            if file.original {
                return done;
            }
            kept.insert(file.path);
        }
    }
    run.has_reached(Step::Checked).await;
    for lies in said.files.iter().filter(|lies| is_old(between, media, lies)) {
        let Some(disk) = disks.get(&lies.disk) else {
            done.keeps = Some(Keeps::NoDisk(lies.path.clone(), lies.disk.clone()));
            continue;
        };
        if is_shown(media, alike, lies) {
            done.is_shown.insert((lies.disk.clone(), lies.path.clone()));
            continue;
        }
        if kept.contains(lies.path.as_str()) {
            continue;
        }
        match removes(disk, &lies.path).await {
            Ok(()) => {
                done.removed.insert((lies.disk.clone(), lies.path.clone()));
            }
            Err(why) => done.keeps = Some(Keeps::NotRemoved(lies.path.clone(), why)),
        }
    }
    run.has_reached(Step::Removed).await;

    done
}

/// Whether the file at `path` of `disk` is what was copied there. One that was made or renamed since has no old
/// one of its path: the file itself is then compared with the old original, whatever that was called, and of a
/// size it is asked whether it is there. An old original of which nobody noted what it was is the only one that is
/// known to be whole.
async fn is_whole(disk: &Found, path: &str, original: bool, said: &Elsewhere) -> Result<(), Keeps> {
    let of_path = said.files.iter().filter(|lies| lies.path == path);
    let of_the_original = said.files.iter().filter(|lies| original && lies.original);
    let known = of_path.chain(of_the_original).find_map(|lies| lies.sum.as_deref());
    let Some(known) = known else {
        if original && said.files.iter().any(|lies| lies.original) {
            return Err(Keeps::NotTheSame(path.to_owned()));
        }

        return match disk.disk().metadata(&disk.path(path)).await {
            Ok(_) => Ok(()),
            Err(error) if error.is::<NotFound>() => Err(Keeps::NotThere(path.to_owned())),
            Err(error) => Err(Keeps::NotRead(
                path.to_owned(),
                copying::warned("looked for", disk, path, &error),
            )),
        };
    };
    match copying::sum_of(disk, path).await {
        Ok(Some(sum)) if sum.sha256 == known => Ok(()),
        Ok(Some(_)) => Err(Keeps::NotTheSame(path.to_owned())),
        Ok(None) => Err(Keeps::NotThere(path.to_owned())),
        Err(why) => Err(Keeps::NotRead(path.to_owned(), why)),
    }
}
