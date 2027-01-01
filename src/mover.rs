//! `media:move`: the files of the library from one storage to another, and later the removal of what is left at
//! the old one.
//!
//! New files go to a storage from the moment it is chosen, and each file stays where it was stored. This command
//! takes the old ones along. It works while the site is used, record by record ([`moving`](crate::moving)), and
//! may be stopped or killed at any moment, and run again, or several times at once: what is left to do is what
//! still names the old storage, and nothing else has to be remembered.
//!
//! It goes through Spatie's table a page at a time, as long as there is one, and keeps no list of what it found
//! but the keys of what went wrong.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use laravel::console::{Command, Console, clap};
use laravel::db;
use laravel::model::Model;
use spatie_medialibrary::{Media, MediaLibrary, MediaRecord, ModelKey};
use tokio::time::Instant;

use crate::claim::Run;
use crate::copying::{self, NotCopied, Why};
use crate::elsewhere::{Elsewhere, named};
use crate::intake;
use crate::item::Item;
use crate::moving::{self, Between, Stays, Stops};
use crate::place::{self, AtThisMoment, Built, NewFilesGo, NoDisk, Unusable};
use crate::records::{self, printable};
use crate::removing::{self, Keeps};
use crate::said::for_the_log;
use crate::settings;
use crate::sizes::OWNER;
use crate::texts;

/// How many records are read at once.
const A_PAGE: u64 = 100;

/// How many files in a row may fail before the command stops: what is so for these is so for the rest.
const IN_A_ROW: usize = 3;

/// How long it waits before it looks again at a file that another run was at.
const LOOKED_AT_AGAIN: Duration = Duration::from_secs(2);

/// How often it says how far it is.
const SAID_EVERY: Duration = Duration::from_secs(30);

/// What a command answers that was told to stop, as a shell does.
pub(crate) const STOPPED: u8 = 130;

/// Move the library's files from one storage to another.
///
/// Without options it lists the storages, by the names the options take. Files are moved to where new files
/// go, which is chosen on the Media Settings screen. Each file is copied, read again at its new place and
/// compared before the library shows it from there. The old files stay until this is run with --remove-old. It
/// can be stopped and run again at any time.
#[derive(clap::Parser)]
#[command(name = "media:move")]
pub(crate) struct MoveFiles {
    /// The storage the files are moved from
    #[arg(long, value_name = "STORAGE", requires = "to")]
    from: Option<String>,

    /// The storage they are moved to
    #[arg(long, value_name = "STORAGE", requires = "from")]
    to: Option<String>,

    /// Remove the old files of what was moved, each after its new one was read and compared once more
    #[arg(long, requires = "from")]
    remove_old: bool,

    /// Look for the old addresses of files that were moved in posts, pages and other texts of the site, and list where
    /// they stand. Nothing is changed
    #[arg(long, requires = "from", conflicts_with = "remove_old")]
    texts: bool,

    /// With --texts: write the new addresses in the place of the old ones
    #[arg(long, requires = "texts")]
    replace: bool,

    /// With --remove-old: remove the old files also while texts still show them
    #[arg(long, requires = "remove_old", conflicts_with = "texts")]
    ignore_texts: bool,
}

/// What lies on one disk, by what the records say.
#[derive(Debug, Default, Clone)]
struct OnDisk {
    /// The library's files, and how long they are together.
    files: u64,
    bytes: u64,
    /// The smaller sizes of the library's pictures.
    sizes: u64,
    /// The old files, and unfinished copies, of files that lie elsewhere now.
    old: u64,
    /// Files of the application's own models.
    others: u64,
    /// The library's records that name it: for the file itself, or for its smaller sizes, also where none is made.
    records: u64,
    /// What is here in the open, where it isn't private.
    open: Open,
}

/// What lies, or will lie, in the open of files that are private themselves.
#[derive(Debug, Default, Clone)]
struct Open {
    /// Private files whose smaller sizes go here, and how many of those are made.
    files: u64,
    sizes: u64,
    /// Old files and unfinished copies.
    old: u64,
}

/// What a look through the whole table found.
#[derive(Debug, Default)]
struct Survey {
    disks: BTreeMap<String, OnDisk>,
    /// The library's records.
    records: u64,
    unread: Vec<i64>,
}

impl Survey {
    fn of(&self, disk: &str) -> OnDisk {
        self.disks.get(disk).cloned().unwrap_or_default()
    }

    fn at(&mut self, disk: &str) -> &mut OnDisk {
        self.disks.entry(disk.to_owned()).or_default()
    }
}

async fn look_through(at: &AtThisMoment) -> laravel::Result<Survey> {
    let mut survey = Survey::default();
    let mut after = 0;
    loop {
        let page = records::page(after, A_PAGE).await?;
        let Some((last, _)) = page.last() else {
            return Ok(survey);
        };
        after = *last;
        for (id, media) in page {
            let Some(media) = media else {
                survey.unread.push(id);
                continue;
            };
            let ours = media.owner.kind == OWNER;
            if ours {
                survey.records += 1;
                for disk in BTreeSet::from([&media.disk, &media.conversions_disk]) {
                    survey.at(disk).records += 1;
                }
            }
            // What lies where everybody may open it, of a file that is private.
            let private = ours && at.is_private(&media.disk);
            let in_the_open = |disk: &str| private && !at.is_private(disk);
            if in_the_open(&media.conversions_disk) {
                survey.at(&media.conversions_disk).open.files += 1;
            }
            for file in named(&media) {
                let on = survey.at(file.disk);
                match (ours, file.original) {
                    (true, true) => {
                        on.files += 1;
                        on.bytes += media.size;
                    }
                    (true, false) => {
                        on.sizes += 1;
                        on.open.sizes += u64::from(in_the_open(file.disk));
                    }
                    (false, _) => on.others += 1,
                }
            }
            for lies in Elsewhere::of(&media).unwrap_or_default().files {
                let on = survey.at(&lies.disk);
                on.old += 1;
                on.open.old += u64::from(in_the_open(&lies.disk));
            }
        }
    }
}

/// `1 file`, `12 files`.
fn files(count: u64) -> String {
    counted(count, "file", "files")
}

fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

impl Command for MoveFiles {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let (Some(from), Some(to)) = (&self.from, &self.to) else {
            return overview(console).await;
        };
        let mut between = match between(from, to).await? {
            Ok(between) => between,
            Err(why) => {
                console.error(why);

                return Ok(1);
            }
        };
        let run = Run::new(Some(console.trap_shutdown()?));

        if self.texts {
            return texts::all(&run, &mut between, console, self.replace).await;
        }
        if self.remove_old
            && !self.ignore_texts
            && let Some(code) = texts::keep_the_old_files(&run, &mut between, console).await?
        {
            return Ok(code);
        }
        if self.remove_old {
            RemovesOld::new(run, between).all(console).await
        } else {
            Moves::new(run, between).all(console).await
        }
    }
}

/// Why the command says nothing of the storages and moves nothing between them: their table is one from before, so none of
/// its rows is read, and where new files go isn't known.
fn of_an_older_table(at: &AtThisMoment) -> Option<&'static str> {
    at.places()
        .unread_because()
        .filter(|why| *why == Unusable::TableIsOlder)
        .map(Unusable::reason)
}

/// The two storages by the names that were typed, or what is wrong with them.
async fn between(from: &str, to: &str) -> laravel::Result<Result<Between, String>> {
    let at = AtThisMoment::read().await?;
    if let Some(why) = of_an_older_table(&at) {
        return Ok(Err(why.to_owned()));
    }
    let library = laravel::resolve::<MediaLibrary>().await?;
    let new_files = at.new_files_go(&library).await?;
    if to != new_files.disk {
        return Ok(Err(format!(
            "New files go to `{}`, and files are moved to where new files go: moved to another place, the library \
             would grow at both. To move them to `{}`, choose it on the Media Settings screen first, or in \
             MEDIA_DISK where the server's own settings decide.",
            printable(&new_files.disk),
            printable(to)
        )));
    }
    let mut between = Between::new(from.to_owned(), new_files);
    if from == between.to.disk && from == between.to.sizes_disk {
        return Ok(Err(format!("`{}` is where new files go already.", printable(from))));
    }

    Ok(match between.disk(&at, from).await? {
        Ok(_) => Ok(between),
        Err(why) => Err(stops_with(&Stops::NoDisk(from.to_owned(), why))),
    })
}

/// The storages, by the names records have for them, and what lies in each.
async fn overview(console: &mut Console) -> laravel::Result<u8> {
    let at = AtThisMoment::read().await?;
    if let Some(why) = of_an_older_table(&at) {
        console.error(why);

        return Ok(1);
    }
    let library = laravel::resolve::<MediaLibrary>().await?;
    let new_files = at.new_files_go(&library).await?;
    let mut survey = look_through(&at).await?;
    survey.at(&new_files.disk);
    for place in at.places().rows() {
        survey.at(&place.pinned());
    }
    let rows: Vec<[String; 5]> = survey
        .disks
        .iter()
        .map(|(name, on)| {
            [
                printable(name),
                printable(&settings::what_is(at.places(), name)),
                format!("{} ({})", on.files, intake::in_words(on.bytes)),
                on.old.to_string(),
                if *name == new_files.disk { "yes" } else { "" }.to_owned(),
            ]
        })
        .collect();
    console.table(
        ["Storage", "What it is", "Files", "Old files", "New files go here"],
        rows,
    );
    console.info(format!(
        "To move the files of one of them to where new files go: media:move --from <STORAGE> --to {}",
        printable(&new_files.disk)
    ));
    says_what_is_open(console, &at, &survey, &new_files);

    Ok(0)
}

/// Says what lies in the open of files that are private, at each storage, and what closes it. `new_files` is where new
/// files go, and so where files are moved to.
fn says_what_is_open(console: &mut Console, at: &AtThisMoment, survey: &Survey, new_files: &NewFilesGo) {
    let to = printable(&new_files.disk);
    let goes_to_a_private_one = at.is_private(&new_files.disk);
    let mut has_to_be_chosen = false;
    for (name, on) in &survey.disks {
        let (from, open) = (printable(name), &on.open);
        let moves = format!("media:move --from {from} --to {to}");
        if open.files > 0 {
            let there = match open.sizes {
                0 => "None is there now: none is made there any more.".to_owned(),
                1 => "1 is there now: whoever has its address can open it.".to_owned(),
                sizes => format!("{sizes} are there now: whoever has the address of one can open it."),
            };
            console.warn(format!(
                "`{from}` isn't private, and the smaller sizes, if any, of {} go there. {there}",
                counted(open.files, "private file", "private files")
            ));
            if goes_to_a_private_one {
                console.info("To bring them to their files, run these, one after the other:");
                for also in ["", " --texts --replace", " --remove-old"] {
                    console.info(format!("  {moves}{also}"));
                }
            }
        }
        if open.old > 0 {
            console.warn(format!(
                "`{from}` isn't private, and {} there: whoever has the address of one can open it.",
                counted(open.old, "old file of private ones is", "old files of private ones are")
            ));
            if *name != new_files.disk {
                console.info("To remove them, run these, one after the other:");
                for also in [" --texts --replace", " --remove-old"] {
                    console.info(format!("  {moves}{also}"));
                }
            }
        }
        has_to_be_chosen |= !goes_to_a_private_one && (open.files > 0 || (open.old > 0 && *name == new_files.disk));
    }
    if has_to_be_chosen {
        console.info(format!(
            "New files go to `{to}`, which isn't private either, and files are moved to nowhere else. To close that, have \
             new files go to a private storage first, on the Media Settings screen or in MEDIA_DISK, and run media:move \
             again."
        ));
    }
}

/// What a page of records has to do with the library: those of its own, and which of them have an item.
async fn with_items(page: &[(i64, Media)]) -> laravel::Result<BTreeSet<i64>> {
    #[derive(Debug, db::FromRow)]
    struct Owner {
        owner: i64,
    }

    let owners: Vec<i64> = page.iter().filter_map(|(_, media)| owner(media)).collect();
    if owners.is_empty() {
        return Ok(BTreeSet::new());
    }
    let items: Vec<Owner> = db::table(Item::META.table)
        .use_write_connection()
        .filter(Item::owner.is_in(owners))
        .select(["owner"])
        .get()
        .await?;

    Ok(items.into_iter().map(|item| item.owner).collect())
}

fn owner(media: &Media) -> Option<i64> {
    match media.owner.id {
        ModelKey::Integer(owner) => Some(owner),
        ModelKey::String(_) => None,
    }
}

/// The records of the library on the next page after the key `after`, which is put forward: `None` after the
/// last. `unread` is told of those that can't be read.
async fn next_page(after: &mut i64, unread: &mut BTreeSet<i64>) -> laravel::Result<Option<Vec<(i64, Media)>>> {
    let page = records::page(*after, A_PAGE).await?;
    let Some((last, _)) = page.last() else {
        return Ok(None);
    };
    *after = *last;
    let mut ours = Vec::with_capacity(page.len());
    for (id, media) in page {
        match media {
            Some(media) if media.owner.kind == OWNER => ours.push((id, media)),
            Some(_) => {}
            None => {
                unread.insert(id);
            }
        }
    }

    Ok(Some(ours))
}

/// Says how far a run is, every now and then.
struct Says {
    last: Instant,
}

impl Says {
    fn new() -> Self {
        Self { last: Instant::now() }
    }

    fn now(&mut self, console: &mut Console, so_far: impl FnOnce() -> String) {
        if self.last.elapsed() >= SAID_EVERY {
            self.last = Instant::now();
            console.info(so_far());
        }
    }
}

/// Files that other runs are at, as the last look through the table met them.
#[derive(Debug, Default)]
struct ByOthers {
    /// Until when each was claimed when it was first met.
    met: BTreeMap<i64, i64>,
    /// What the look before had met.
    before: BTreeMap<i64, i64>,
    /// Those whose run has said again that it is at it: it is alive, and moves them itself.
    alive: BTreeSet<i64>,
}

impl ByOthers {
    /// Another look through the table begins. A file that nobody is at any more isn't met in it, and is forgotten.
    fn begins(&mut self) {
        self.before = std::mem::take(&mut self.met);
        self.alive.clear();
    }

    fn meets(&mut self, id: i64, until: i64) {
        let first = self.before.get(&id).copied().unwrap_or(until);
        if *self.met.entry(id).or_insert(first) < until {
            self.alive.insert(id);
        }
    }

    fn is_done(&mut self, id: i64) {
        self.met.remove(&id);
        self.alive.remove(&id);
    }

    /// Those whose run may be gone.
    fn to_wait_for(&self) -> Vec<i64> {
        let may_be_gone = |id: &&i64| !self.alive.contains(id);

        self.met.keys().filter(may_be_gone).copied().collect()
    }
}

/// The moving of all files.
struct Moves {
    run: Run,
    between: Between,
    moved: u64,
    copied: u64,
    bytes: u64,
    /// Those that stay, which were said when they were met.
    stays: BTreeSet<i64>,
    unread: BTreeSet<i64>,
    by_others: ByOthers,
    /// Records without an item, as the last look through the table found them.
    without_an_item: u64,
    in_a_row: usize,
}

impl Moves {
    fn new(run: Run, between: Between) -> Self {
        Self {
            run,
            between,
            moved: 0,
            copied: 0,
            bytes: 0,
            stays: BTreeSet::new(),
            unread: BTreeSet::new(),
            by_others: ByOthers::default(),
            without_an_item: 0,
            in_a_row: 0,
        }
    }

    async fn all(mut self, console: &mut Console) -> laravel::Result<u8> {
        let at = match self.between.looks().await? {
            Ok(at) => at,
            Err(why) => {
                console.error(stops_with(&why));

                return Ok(1);
            }
        };
        let survey = look_through(&at).await?;
        let on = survey.of(&self.between.from);
        let (from, to) = (printable(&self.between.from), printable(&self.between.to.disk));
        if on.records == 0 {
            let code = nothing_there(console, &survey, &from).await?;
            says_what_is_open(console, &at, &survey, &self.between.to);

            return Ok(code);
        }
        console.info(format!(
            "Moving {} ({}) and {} from `{from}` to `{to}`. Each is copied, read again at its new place and compared. \
             The old files stay.",
            files(on.files),
            intake::in_words(on.bytes),
            counted(on.sizes, "smaller size", "smaller sizes"),
        ));
        if at.is_private(&self.between.from) && !at.is_private(&self.between.to.disk) {
            console.warn(format!(
                "`{from}` is private, and `{to}` isn't: whoever has a file's address at `{to}` can open it there."
            ));
        }
        let mut says = Says::new();
        // Until a look through the whole table finds nothing to do any more: files are uploaded meanwhile, and
        // another run, or one that was killed, may have been at some.
        loop {
            let before = self.moved;
            if let Some(why) = self.round(console, &mut says).await? {
                return Ok(self.stops(console, &why));
            }
            if let Some(why) = self.waits_for_others(console).await? {
                return Ok(self.stops(console, &why));
            }
            if self.moved == before {
                let at = AtThisMoment::read().await?;
                let code = self.ends(console, (&from, at.is_private(&self.between.from)), &to);
                if at.is_any_private() {
                    says_what_is_open(console, &at, &look_through(&at).await?, &self.between.to);
                }

                return Ok(code);
            }
        }
    }

    /// Looks again at each file that another run was at, until that run is known to be alive, has moved it, or is gone:
    /// then it is moved here. Says why the command stops, where it does.
    async fn waits_for_others(&mut self, console: &mut Console) -> laravel::Result<Option<Stops>> {
        for look in 0.. {
            let left = self.by_others.to_wait_for();
            if left.is_empty() {
                break;
            }
            if look == 1 {
                console.info(
                    "Another run was at a file when it ended, or still is. That takes three minutes at most to find out.",
                );
            }
            tokio::select! {
                () = self.run.is_stopped() => return Ok(Some(Stops::Told)),
                () = tokio::time::sleep(LOOKED_AT_AGAIN) => {}
            }
            for ids in left.chunks(A_PAGE as usize) {
                let mut now = records::read_all(ids).await?;
                for id in ids {
                    match now.remove(id).flatten() {
                        Some(media) if self.between.is_to_move(&media) => {
                            if let Some(why) = self.one(console, *id, &media).await {
                                return Ok(Some(why));
                            }
                        }
                        _ => self.by_others.is_done(*id),
                    }
                }
            }
        }

        Ok(None)
    }

    fn stops(&self, console: &mut Console, why: &Stops) -> u8 {
        self.sums_up(console);
        console.error(format!("{} Run this again to go on.", stops_with(why)));

        if *why == Stops::Told { STOPPED } else { 1 }
    }

    /// One look through the whole table. Says why the command stops, where it does.
    async fn round(&mut self, console: &mut Console, says: &mut Says) -> laravel::Result<Option<Stops>> {
        self.without_an_item = 0;
        self.by_others.begins();
        let mut after = 0;
        while let Some(page) = next_page(&mut after, &mut self.unread).await? {
            let page: Vec<(i64, Media)> = page
                .into_iter()
                .filter(|(id, media)| self.between.is_to_move(media) && !self.stays.contains(id))
                .collect();
            let there = with_items(&page).await?;
            for (id, media) in page {
                if self.run.is_told_to_stop() {
                    return Ok(Some(Stops::Told));
                }
                if !owner(&media).is_some_and(|owner| there.contains(&owner)) {
                    self.without_an_item += 1;
                    continue;
                }
                if let Some(why) = self.one(console, id, &media).await {
                    return Ok(Some(why));
                }
                says.now(console, || {
                    format!("{} moved so far ({}).", files(self.moved), intake::in_words(self.bytes))
                });
            }
        }

        Ok(None)
    }

    async fn one(&mut self, console: &mut Console, id: i64, media: &Media) -> Option<Stops> {
        let ended = match moving::moves(&self.run, &mut self.between, media).await {
            Ok(ended) => ended,
            Err(error) => {
                tracing::error!(media = %id, reason = %for_the_log(&error), "Media: a file could not be moved");
                console.error(format!(
                    "{id}  {}: it could not be moved. The application's log says why.",
                    printable(&media.original_path)
                ));
                self.stays.insert(id);
                self.by_others.is_done(id);

                return self.failed();
            }
        };
        if !matches!(ended, moving::Ended::Held(_)) {
            self.by_others.is_done(id);
        }
        match ended {
            moving::Ended::Moved { copied, bytes, without } => {
                self.moved += 1;
                self.copied += copied;
                self.bytes += bytes;
                self.in_a_row = 0;
                if !without.is_empty() {
                    console.warn(format!(
                        "{id}  {} is moved, without {} of its smaller sizes: they were not at the old storage either. \
                         To have them made: media-library:regenerate --ids {id} --only-missing --force",
                        printable(&media.original_path),
                        without.len()
                    ));
                }
            }
            moving::Ended::NothingToDo | moving::Ended::Gone => {}
            moving::Ended::NoItem => self.without_an_item += 1,
            moving::Ended::Held(until) => self.by_others.meets(id, until),
            moving::Ended::Stays(why) => {
                let is_the_storages = matches!(why, Stays::NotCopied(..));
                console.error(format!(
                    "{id}  {}",
                    stays_with(&why, &media.original_path, &self.between)
                ));
                self.stays.insert(id);
                if is_the_storages {
                    return self.failed();
                }
            }
            moving::Ended::Stops(why) => return Some(why),
        }

        None
    }

    /// One more failed that may be a storage's, or the database's, and not the file's.
    fn failed(&mut self) -> Option<Stops> {
        self.in_a_row += 1;

        (self.in_a_row >= IN_A_ROW).then(|| Stops::FailsAgain(self.between.to.disk.clone()))
    }

    fn sums_up(&self, console: &mut Console) {
        console.info(format!(
            "{} moved, {} counting their smaller sizes ({}).",
            files(self.moved),
            self.copied,
            intake::in_words(self.bytes)
        ));
    }

    fn ends(&self, console: &mut Console, (from, private): (&str, bool), to: &str) -> u8 {
        self.sums_up(console);
        let unread = self.unread.len() as u64;
        let (stay, others) = (self.stays.len() as u64, self.by_others.alive.len() as u64);
        if unread > 0 {
            console.error(cant_be_read(&self.unread));
        }
        if self.without_an_item > 0 {
            console.warn(format!(
                "Still at `{from}`: {} of uploads that aren't finished, or never were. An upload that is on its way is \
                 moved when this is run again, and media:leftovers lists the others.",
                files(self.without_an_item)
            ));
        }
        if others > 0 {
            console.warn(format!(
                "Another run of this command is moving {} at this moment.",
                files(others)
            ));
        }
        if stay > 0 {
            console.error(format!(
                "Still at `{from}`: {} that could not be moved. See above.",
                files(stay)
            ));
        }
        if stay + others + unread > 0 {
            return 1;
        }
        if private {
            console.info(format!(
                "The old files are still at `{from}`. Posts show them with addresses on this site, which go on working. A \
                 browser that asked for one keeps the way to the old file for half an hour, and a film that is open goes \
                 on being read there. After that: media:move --from {from} --to {to} --remove-old"
            ));

            return 0;
        }
        console.info(format!(
            "The old files are still at `{from}`. Posts, feeds and other sites may show them by their address. To see \
             which posts do: media:move --from {from} --to {to} --texts. Once nothing shows them any more: media:move \
             --from {from} --to {to} --remove-old"
        ));

        0
    }
}

/// Nothing lies at the old storage: says so, and where the library's records aren't where they are looked for.
async fn nothing_there(console: &mut Console, survey: &Survey, from: &str) -> laravel::Result<u8> {
    if !survey.unread.is_empty() {
        console.error(cant_be_read(&survey.unread.iter().copied().collect()));

        return Ok(1);
    }
    if survey.records == 0 {
        let items = Item::query().count().await?;
        if items > 0 {
            console.error(format!(
                "The library has {}, and none of their records is in the table `{}`. This command moves nothing where \
                 the application keeps them in a table of its own.",
                files(items),
                MediaRecord::META.table
            ));

            return Ok(1);
        }
    }
    let on = survey.of(from);
    console.info(format!(
        "No file of the library lies at `{from}`: there is nothing to move."
    ));
    if on.old > 0 {
        console.info(format!(
            "Left there: {} of files that were moved.",
            counted(on.old, "old file", "old files")
        ));
    }
    if on.others > 0 {
        console.info(format!(
            "This command moves the library's files only. Not moved: {} of the application's own models.",
            files(on.others)
        ));
    }

    Ok(0)
}

fn cant_be_read(unread: &BTreeSet<i64>) -> String {
    let some: Vec<String> = unread.iter().take(10).map(ToString::to_string).collect();

    format!(
        "{} of the table of files can't be read, and nothing is known of their files: {}{}",
        counted(unread.len() as u64, "row", "rows"),
        some.join(", "),
        if unread.len() > some.len() { ", …" } else { "" }
    )
}

/// The removal of what was moved, at the old storage.
struct RemovesOld {
    run: Run,
    between: Between,
    removed: u64,
    kept: BTreeSet<i64>,
    unread: BTreeSet<i64>,
    not_moved: u64,
    by_others: u64,
    in_a_row: usize,
}

impl RemovesOld {
    fn new(run: Run, between: Between) -> Self {
        Self {
            run,
            between,
            removed: 0,
            kept: BTreeSet::new(),
            unread: BTreeSet::new(),
            not_moved: 0,
            by_others: 0,
            in_a_row: 0,
        }
    }

    async fn all(mut self, console: &mut Console) -> laravel::Result<u8> {
        if let Err(why) = self.between.looks().await? {
            console.error(stops_with(&why));

            return Ok(1);
        }
        let mut says = Says::new();
        let mut after = 0;
        while let Some(page) = next_page(&mut after, &mut self.unread).await? {
            for (id, media) in page {
                if self.run.is_told_to_stop() {
                    return Ok(self.stops(console, &Stops::Told));
                }
                self.not_moved += u64::from(self.between.is_to_move(&media));
                if let Some(why) = self.one(console, id, &media).await {
                    return Ok(self.stops(console, &why));
                }
                says.now(console, || {
                    format!("{} removed so far.", counted(self.removed, "old file", "old files"))
                });
            }
        }

        self.ends(console).await
    }

    async fn one(&mut self, console: &mut Console, id: i64, media: &Media) -> Option<Stops> {
        match removing::removes_old(&self.run, &mut self.between, media).await {
            Ok(removing::Ended::Removed(removed, None)) => {
                self.removed += removed;
                self.in_a_row = 0;
            }
            Ok(removing::Ended::Removed(removed, Some(why))) => {
                self.removed += removed;
                self.kept.insert(id);
                console.error(format!("{id}  {}", kept_with(&why, &media.original_path)));
                if matches!(why, Keeps::NotRead(..) | Keeps::NotRemoved(..) | Keeps::NoDisk(..)) {
                    return self.failed();
                }
            }
            Ok(removing::Ended::Nothing | removing::Ended::NotMoved) => {}
            Ok(removing::Ended::Held(_)) => self.by_others += 1,
            Ok(removing::Ended::Stops(why)) => return Some(why),
            Err(error) => {
                tracing::error!(
                    media = %id,
                    reason = %for_the_log(&error),
                    "Media: the old files of one that was moved could not be removed"
                );
                console.error(format!(
                    "{id}  {}: its old files could not be removed. The application's log says why.",
                    printable(&media.original_path)
                ));
                self.kept.insert(id);

                return self.failed();
            }
        }

        None
    }

    fn failed(&mut self) -> Option<Stops> {
        self.in_a_row += 1;

        (self.in_a_row >= IN_A_ROW).then(|| Stops::FailsAgain(self.between.from.clone()))
    }

    fn sums_up(&self, console: &mut Console) {
        console.info(format!(
            "{} removed at `{}`.",
            counted(self.removed, "old file", "old files"),
            printable(&self.between.from)
        ));
    }

    fn stops(&self, console: &mut Console, why: &Stops) -> u8 {
        self.sums_up(console);
        console.error(format!("{} Run this again to go on.", stops_with(why)));

        if *why == Stops::Told { STOPPED } else { 1 }
    }

    async fn ends(&self, console: &mut Console) -> laravel::Result<u8> {
        self.sums_up(console);
        let from = printable(&self.between.from);
        if !self.unread.is_empty() {
            console.error(cant_be_read(&self.unread));
        }
        if self.not_moved > 0 {
            console.warn(format!(
                "Not moved yet, and still at `{from}`: {}. To move them: media:move --from {from} --to {}",
                files(self.not_moved),
                printable(&self.between.to.disk)
            ));
        }
        if self.by_others > 0 {
            console.warn(format!(
                "Another run of this command is moving {} at this moment: the old files stay.",
                files(self.by_others)
            ));
        }
        if !self.kept.is_empty() {
            console.error(format!(
                "The old files of {} stay: see above.",
                files(self.kept.len() as u64)
            ));
        }
        let left = self.not_moved + self.by_others + (self.kept.len() + self.unread.len()) as u64;
        let is_done = left == 0 && self.frees(console).await?;
        let at = AtThisMoment::read().await?;
        if at.is_any_private() {
            says_what_is_open(console, &at, &look_through(&at).await?, &self.between.to);
        }

        Ok(u8::from(!is_done))
    }

    /// Has the screen remove the old storage when whoever runs it says so, where it was added there and holds
    /// nothing any more: no record names it, the application's own models' included, and its folder is empty. Answers
    /// whether that could be found out.
    async fn frees(&self, console: &mut Console) -> laravel::Result<bool> {
        let from = printable(&self.between.from);
        let Some(id) = place::place_of(&self.between.from) else {
            return Ok(true);
        };
        let at = AtThisMoment::read().await?;
        let on = look_through(&at).await?.of(&self.between.from);
        let named = on.files + on.sizes + on.old + on.others;
        if named > 0 {
            console.info(format!(
                "The storage `{from}` stays on the Media Settings screen: {} there.",
                counted(named, "file is still named", "files are still named")
            ));

            return Ok(true);
        }
        let found = match at.disk(&self.between.from, &mut Built::default()).await? {
            Ok(found) => copying::some_files(&found, 5).await,
            Err(why) => {
                console.error(stops_with(&Stops::NoDisk(self.between.from.clone(), why)));

                return Ok(false);
            }
        };
        match found {
            Ok(files) if files.is_empty() => {}
            Ok(files) => {
                let some: Vec<String> = files.iter().map(|file| printable(file)).collect();
                console.info(format!(
                    "The storage `{from}` stays on the Media Settings screen: files lie in its folder that no record \
                     names, such as {}. If they are the library's, uploads that failed left them, and \
                     media-library:clean removes them; see the README.",
                    some.join(", ")
                ));

                return Ok(true);
            }
            Err(Why::Refused) => {
                console.error(format!(
                    "`{from}` refused to say what else lies there: its key needs the right to list the bucket, \
                     `s3:ListBucket`. Until then the storage can't be removed on the Media Settings screen. Allow the key \
                     that, and run this again."
                ));

                return Ok(false);
            }
            Err(why) => {
                console.error(format!(
                    "{} Whether anything else lies there isn't known, and the storage can't be removed on the Media \
                     Settings screen until it is. Run this again.",
                    stops_with(&Stops::Fails(self.between.from.clone(), why))
                ));

                return Ok(false);
            }
        }
        console.info(match settings::frees(id).await? {
            settings::Freed::Yes => {
                format!("Nothing is left at `{from}`: the storage can be removed on the Media Settings screen now.")
            }
            settings::Freed::NotYet => format!(
                "Nothing is left at `{from}`. New files went there until less than an hour ago, and an upload may \
                 still be on its way: run this again later to have the storage removable on the Media Settings screen."
            ),
            settings::Freed::StillNamed => format!("The storage `{from}` was given a file since: run this again."),
            settings::Freed::NoSuch => format!("There is no storage `{from}` any more."),
        });

        Ok(true)
    }
}

/// Why the command stops, in words.
fn stops_with(why: &Stops) -> String {
    match why {
        Stops::Told => "Stopped, as asked. The file it was at stays where it was.".to_owned(),
        Stops::NewFilesGoElsewhere(disk) => format!(
            "New files go to `{}` now, so nothing more is moved to where they went before.",
            printable(disk)
        ),
        Stops::StoresNothing(why) => why.reason().to_owned(),
        Stops::NoDisk(name, NoDisk::Unknown) => format!(
            "There is no storage called `{}`. media:move without options lists them.",
            printable(name)
        ),
        Stops::NoDisk(name, NoDisk::Unusable(why)) => {
            format!("The storage `{}` can't be used. {}", printable(name), why.reason())
        }
        Stops::FailsAgain(name) => format!(
            "{IN_A_ROW} files failed one after the other: see above. If it is the storage `{}`, the others would fail \
             as well.",
            printable(name)
        ),
        Stops::Fails(name, why) => format!("The storage `{}` {}.", printable(name), why.said()),
    }
}

/// Why a file stays at its old place, in words. `original` is the path of the file itself.
fn stays_with(why: &Stays, original: &str, between: &Between) -> String {
    let (from, to) = (printable(&between.from), printable(&between.to.disk));
    let of = |path: &str| {
        if path == original {
            printable(path)
        } else {
            format!("{} (a smaller size of {})", printable(path), printable(original))
        }
    };
    match why {
        Stays::Unreadable => format!(
            "{}: what its record says of its copies can't be read, so it is left alone.",
            printable(original)
        ),
        Stays::NotThere(path) => format!(
            "{} is not at `{from}`. Put the file back there, or delete it from the library.",
            of(path)
        ),
        Stays::NotCopied(path, NotCopied::Missing) => format!("{} is not at `{from}`.", of(path)),
        Stays::NotCopied(path, NotCopied::Unread(why)) => {
            format!("{} could not be read: `{from}` {}.", of(path), why.said())
        }
        Stays::NotCopied(path, NotCopied::Unwritten(why)) => {
            format!("{} could not be written: `{to}` {}.", of(path), why.said())
        }
        Stays::NotCopied(path, NotCopied::UnreadThere(why)) => format!(
            "{} was written and could not be read back: `{to}` {}.",
            of(path),
            why.said()
        ),
        Stays::NotCopied(path, NotCopied::AnotherFile) => format!(
            "{} was written to `{to}`, and what was read back is not the same. The library goes on showing the old one.",
            of(path)
        ),
        Stays::NoDisk(name, why) => format!(
            "{}: some of its files lie elsewhere. {}",
            printable(original),
            stops_with(&Stops::NoDisk(name.clone(), *why))
        ),
        Stays::OnePathForTwo(path) => format!(
            "{} and another file of the same picture would lie at one path at `{to}`: it is left alone.",
            of(path)
        ),
        Stays::IsPrivate(disk) => format!(
            "{}: the file itself is at `{}`, which is private, and `{to}` isn't. It is left alone.",
            printable(original),
            printable(disk)
        ),
        Stays::KeepsChanging => format!(
            "{} was changed each time it was copied. Run this again.",
            printable(original)
        ),
    }
}

/// Why an old file is kept, in words.
fn kept_with(why: &Keeps, original: &str) -> String {
    let original = printable(original);
    match why {
        Keeps::Unreadable => format!("{original}: what its record says of its old files can't be read. They stay."),
        Keeps::NotThere(path) => format!(
            "{original}: {} is not at its new place. Its old file stays.",
            printable(path)
        ),
        Keeps::NotTheSame(path) => format!(
            "{original}: {} is not at its new place what it was at the old one. Its old file stays.",
            printable(path)
        ),
        Keeps::NotRead(path, why) => format!(
            "{original}: {} could not be read at its new place, which {}. Its old file stays.",
            printable(path),
            why.said()
        ),
        Keeps::NotRemoved(path, why) => format!(
            "{original}: the old file {} could not be removed. Its storage {}.",
            printable(path),
            why.said()
        ),
        Keeps::NoDisk(path, disk) => format!(
            "{original}: the storage `{}` of {} could not be asked. The old file stays.",
            printable(disk),
            printable(path)
        ),
    }
}
