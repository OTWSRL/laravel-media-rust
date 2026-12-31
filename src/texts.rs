//! The addresses of files that were moved, in the texts of the site: found, and changed to where the files lie now.
//!
//! A post that shows a picture holds the picture's address. The texts are other packages' own: each says how they are
//! gone through and how one is written ([`Texts`](otwdesign_admin::Texts)). An address is changed when it is exactly the
//! one a file of the library had at the old storage, and that file lies somewhere else now. Everything else that looks
//! like one stays as it is, and is counted.
//!
//! A private file is shown by an address on this site ([`standing`]), which goes on working wherever the file is moved to.
//! Texts are given such addresses, and one they hold is never changed.

use std::collections::{BTreeMap, BTreeSet};

use laravel::config::config;
use laravel::console::Console;
use laravel::container::Inject;
use otwdesign_admin::{Admin, FoundText};
use spatie_medialibrary::Media;

use crate::claim::Run;
use crate::elsewhere::named;
use crate::mover::STOPPED;
use crate::moving::{Between, Stops};
use crate::place::{AtThisMoment, Found};
use crate::records::{self, printable};
use crate::said::for_the_log;
use crate::shown::{path_of, served_here};
use crate::sizes::OWNER;
use crate::standing;

/// How many records are read at once.
const AT_ONCE: usize = 100;

/// How often the texts are gone through at most, where some were saved by somebody at the same moment.
const ROUNDS: u32 = 3;

/// How many texts in a row may fail to be written before it stops.
const IN_A_ROW: usize = 3;

/// The addresses of the files at one place, as a text may hold them: `front`, then `words`, then the file's path.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Addresses {
    /// The part that every form has: the path of the folder for one on this site, and the host with it for another.
    words: String,
    /// What may stand in front of it, the longest first. Without any of them nothing that belongs to an address may.
    fronts: Vec<String>,
}

impl Addresses {
    /// Those of a folder at `address`, which ends in `/`, on the site at `site`.
    fn at(address: &str, site: &str) -> Self {
        let on_the_site = |origin: &str| {
            let (_, host) = origin.split_once("://").unwrap_or(("", origin));

            vec![format!("https://{host}"), format!("http://{host}"), format!("//{host}")]
        };
        let origin = origin(site);
        match address.strip_prefix(origin).filter(|_| !origin.is_empty()) {
            Some(path) => Self {
                words: path.to_owned(),
                fronts: on_the_site(origin),
            },
            None if address.starts_with('/') && !address.starts_with("//") => Self {
                words: address.to_owned(),
                fronts: if origin.is_empty() {
                    Vec::new()
                } else {
                    on_the_site(origin)
                },
            },
            None => Self {
                words: address.find("//").map_or(address, |at| &address[at..]).to_owned(),
                fronts: vec!["https:".to_owned(), "http:".to_owned()],
            },
        }
    }

    /// Where in `text` the next address begins, and where the path of its file does. Looked for from `after` on.
    fn next(&self, text: &str, after: usize) -> Option<(usize, usize)> {
        let mut from = after;
        while let Some(at) = text
            .get(from..)
            .and_then(|rest| rest.find(&self.words))
            .map(|at| at + from)
        {
            let (before, path) = (&text[after..at], at + self.words.len());
            let begins = |before: &str| !before.chars().next_back().is_some_and(belongs_to_an_address);
            let fronted = self.fronts.iter().find_map(|front| {
                let before = before.strip_suffix(front.as_str())?;

                // One that begins with the host may be the end of another address, and one that names its scheme isn't.
                (!front.starts_with("//") || begins(before)).then_some(front.len())
            });
            if let Some(front) = fronted {
                return Some((at - front, path));
            }
            if begins(before) {
                return Some((at, path));
            }
            from = path;
        }

        None
    }
}

/// `https://example.com` of `https://example.com/blog`, and nothing of an address without a host.
fn origin(address: &str) -> &str {
    let Some(at) = address.find("://").map(|at| at + 3) else {
        return "";
    };

    &address[..address[at..].find('/').map_or(address.len(), |end| at + end)]
}

/// Whether an address goes on with this character. What stands before one that begins with a path is judged by it: with
/// a letter there it is the address of another site.
const fn belongs_to_an_address(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '/' | ':' | '.' | '-' | '_' | '~' | '%' | '@')
}

/// What stands from `path` on in `text`, as far as it may be the path of a file.
fn path_at(text: &str, path: usize) -> &str {
    let ends =
        |character: char| character.is_whitespace() || matches!(character, '"' | '\'' | '<' | '>' | '?' | '#' | '\\');
    let rest = &text[path..];

    &rest[..rest.find(ends).unwrap_or(rest.len())]
}

/// Whether `rest` of a text begins with the path `file`, and not with that of another file whose name is longer.
fn is_of(rest: &str, file: &str) -> bool {
    rest.strip_prefix(file).is_some_and(|rest| {
        let mut rest = rest.chars();
        match rest.next() {
            // The end of a sentence, and not another file's ending.
            Some('.') => !rest.next().is_some_and(belongs_to_an_address),
            next => !next.is_some_and(belongs_to_an_address),
        }
    })
}

/// The records a path may be of: the numbers among its parts. The library keeps a file under its record's.
fn may_be_of(path: &str) -> impl Iterator<Item = i64> {
    path.split('/').filter_map(|part| part.parse().ok())
}

/// What a text holds.
#[derive(Debug, Default)]
struct Judged {
    /// The text with the new addresses, and how many there are.
    new: String,
    changed: u64,
    /// Those of files that lie at the old storage still.
    not_moved: u64,
    /// Those that no file of the library has.
    nobodys: u64,
}

/// The address of a file as a text holds it at the old place, written both ways, and where the file is shown now. No
/// address where it is still there.
#[derive(Debug, Clone)]
struct Shown {
    was: [String; 2],
    now: Option<String>,
}

fn judged(text: &str, old: &Addresses, new: &str, files: &BTreeMap<i64, Vec<Shown>>) -> Judged {
    let mut judged = Judged::default();
    let mut after = 0;
    while let Some((begins, path)) = old.next(text, after) {
        judged.new.push_str(&text[after..begins]);
        let file = may_be_of(path_at(text, path))
            .filter_map(|id| files.get(&id))
            .flatten()
            .find_map(|file| {
                file.was
                    .iter()
                    .find(|was| is_of(&text[path..], was))
                    .map(|was| (file, was))
            });
        after = match file {
            Some((Shown { now: Some(now), .. }, was)) => {
                judged.new.push_str(now);
                judged.changed += 1;
                path + was.len()
            }
            Some((Shown { now: None, .. }, _)) => {
                judged.not_moved += 1;
                path
            }
            // The new storage's addresses may begin as the old one's do, and so may those on this site.
            None => {
                let on_this_site = text[path - old.words.len()..].starts_with(standing::BEGINS);
                judged.nobodys += u64::from(!on_this_site && !text[begins..].starts_with(new));
                path
            }
        };
        if file.is_none_or(|(file, _)| file.now.is_none()) {
            judged.new.push_str(&text[begins..path]);
        }
    }
    judged.new.push_str(&text[after..]);

    judged
}

/// What was found in all texts, or in those gone through so far.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Counted {
    /// The texts that hold addresses of files that lie elsewhere now, and how many addresses.
    texts: u64,
    addresses: u64,
    /// Addresses of files that weren't moved.
    not_moved: u64,
    /// Addresses that no file of the library has.
    nobodys: u64,
    /// Texts that somebody saved between their reading and their writing.
    saved_meanwhile: u64,
    /// Texts that could not be written, and packages whose texts could not be gone through.
    failed: u64,
}

/// What is done with a text that holds an old address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// It is said.
    Says,
    /// It is counted.
    Counts,
    /// It is written with the new ones.
    Writes,
}

/// The texts of the site, looked through for the addresses that files had at the old storage.
struct InTexts<'a> {
    run: &'a Run,
    between: &'a mut Between,
    /// The disks files lie on, by the names their records have for them.
    disks: BTreeMap<String, Option<Found>>,
    admin: Inject<Admin>,
}

/// How the look through all texts ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Looked {
    Through(Counted),
    /// Both storages have the same addresses.
    TheSame,
    /// No package says which texts it keeps.
    NoTexts,
    /// It was told to stop, or one after the other failed.
    Stopped(Counted, Stops),
}

impl<'a> InTexts<'a> {
    async fn new(run: &'a Run, between: &'a mut Between) -> laravel::Result<Self> {
        Ok(Self {
            run,
            between,
            disks: BTreeMap::new(),
            admin: laravel::resolve::<Admin>().await?,
        })
    }

    /// Goes through all of them.
    async fn go_through(&mut self, console: &mut Console, does: Does) -> laravel::Result<Looked> {
        let at = AtThisMoment::read().await?;
        let (from, to) = (self.between.from.clone(), self.between.to.disk.clone());
        let old = self.folder(&at, &from).await?;
        let new = if at.is_private(&to) {
            standing::BEGINS.to_owned()
        } else {
            self.folder(&at, &to).await?
        };
        if old == new {
            return Ok(Looked::TheSame);
        }
        let old = Addresses::at(&old, &config().app.url);
        if self.admin.texts_holding(&old.words).packages().is_empty() {
            return Ok(Looked::NoTexts);
        }
        let mut counted = Counted::default();
        for _ in 0..if does == Does::Writes { ROUNDS } else { 1 } {
            // What was written before stays counted, and the rest is counted by the last look.
            counted = Counted {
                texts: counted.texts,
                addresses: counted.addresses,
                ..Counted::default()
            };
            if let Some(why) = self.round(console, (&at, does), (&old, &new), &mut counted).await? {
                return Ok(Looked::Stopped(counted, why));
            }
            if counted.saved_meanwhile == 0 {
                break;
            }
        }

        Ok(Looked::Through(counted))
    }

    async fn round(
        &mut self,
        console: &mut Console,
        (at, does): (&AtThisMoment, Does),
        (old, new): (&Addresses, &str),
        counted: &mut Counted,
    ) -> laravel::Result<Option<Stops>> {
        let mut in_a_row = 0;
        let mut texts = self.admin.texts_holding(&old.words);
        loop {
            let found = match texts.next().await {
                Ok(Some(found)) => found,
                Ok(None) => return Ok(None),
                Err(error) => {
                    tracing::error!(reason = %for_the_log(&error), "Media: texts could not be looked through for addresses of files that were moved");
                    console.error("Not all texts could be looked through. The application's log says why.");
                    counted.failed += 1;
                    continue;
                }
            };
            if self.run.is_told_to_stop() {
                return Ok(Some(Stops::Told));
            }
            let files = self.files(at, old, &found).await?;
            for text in found {
                let judged = judged(text.text(), old, new, &files);
                counted.not_moved += judged.not_moved;
                counted.nobodys += judged.nobodys;
                if judged.changed == 0 {
                    continue;
                }
                let title = printable(text.title());
                let many = addresses(judged.changed);
                match does {
                    Does::Counts => {}
                    Does::Says => console.info(format!("{title}: {many}")),
                    Does::Writes => match text.rewrite(&judged.new).await {
                        Ok(true) => {
                            in_a_row = 0;
                            console.info(format!("{title}: {many} changed"));
                        }
                        Ok(false) => {
                            counted.saved_meanwhile += 1;
                            continue;
                        }
                        Err(error) => {
                            tracing::error!(reason = %for_the_log(&error), "Media: a text could not be given the new addresses of files that were moved");
                            console.error(format!(
                                "{title}: it could not be written. The application's log says why."
                            ));
                            counted.failed += 1;
                            in_a_row += 1;
                            if in_a_row == IN_A_ROW {
                                return Ok(Some(Stops::FailsAgain(self.between.from.clone())));
                            }
                            continue;
                        }
                    },
                }
                counted.texts += 1;
                counted.addresses += judged.changed;
            }
        }
    }

    /// The files that the addresses in these texts may be of, by their records' keys.
    async fn files(
        &mut self,
        at: &AtThisMoment,
        old: &Addresses,
        texts: &[FoundText],
    ) -> laravel::Result<BTreeMap<i64, Vec<Shown>>> {
        let mut ids = BTreeSet::new();
        for text in texts {
            let (text, mut after) = (text.text(), 0);
            while let Some((_, path)) = old.next(text, after) {
                ids.extend(may_be_of(path_at(text, path)));
                after = path;
            }
        }
        let ids: Vec<i64> = ids.into_iter().collect();
        let mut files = BTreeMap::new();
        for ids in ids.chunks(AT_ONCE) {
            for (id, media) in records::read_all(ids).await? {
                if let Some(media) = media.filter(|media| media.owner.kind == OWNER) {
                    files.insert(id, self.shown(at, &media).await?);
                }
            }
        }

        Ok(files)
    }

    async fn shown(&mut self, at: &AtThisMoment, media: &Media) -> laravel::Result<Vec<Shown>> {
        let from = self.between.from.clone();
        let folder = self.folder(at, &from).await?;
        let mut shown = Vec::new();
        for file in named(media) {
            let was = self.address(at, &from, file.path).await?;
            let was = was.strip_prefix(&folder).unwrap_or(file.path).to_owned();
            // One on a disk that can't be used is left as it is, as one that wasn't moved.
            let now = if file.disk == from || self.disk(at, file.disk).await?.is_none() {
                None
            } else if at.is_private(file.disk) {
                // What the library asks for by no name has no address on this site.
                let Some(size) = file.size else { continue };
                Some(standing::address(media, size, file.path))
            } else {
                Some(self.address(at, file.disk, file.path).await?)
            };
            shown.push(Shown {
                was: [was, file.path.to_owned()],
                now,
            });
        }

        Ok(shown)
    }

    /// The address of the folder that the files on `disk` lie in, as a text holds it.
    async fn folder(&mut self, at: &AtThisMoment, disk: &str) -> laravel::Result<String> {
        let one = self.address(at, disk, "x").await?;

        one.strip_suffix('x').map(str::to_owned).ok_or_else(|| {
            laravel::Error::msg(format!(
                "the addresses of files at `{}` don't end in their names, and can't be looked for",
                printable(disk)
            ))
        })
    }

    async fn disk(&mut self, at: &AtThisMoment, disk: &str) -> laravel::Result<Option<&Found>> {
        if !self.disks.contains_key(disk) {
            let found = self.between.disk(at, disk).await?.ok();
            self.disks.insert(disk.to_owned(), found);
        }

        Ok(self.disks.get(disk).and_then(Option::as_ref))
    }

    /// The address of the file at `path` on `disk`, as the library hands it to whoever writes a text.
    async fn address(&mut self, at: &AtThisMoment, disk: &str, path: &str) -> laravel::Result<String> {
        let Some(found) = self.disk(at, disk).await? else {
            return Err(laravel::Error::msg(format!(
                "the storage `{}` can't be used",
                printable(disk)
            )));
        };
        let address = found.disk().url(&found.path(path)).await?;

        Ok(if served_here(disk) {
            path_of(&address).to_owned()
        } else {
            address
        })
    }
}

/// `media:move --texts`: says which texts hold old addresses, or gives them the new ones.
pub(crate) async fn all(run: &Run, between: &mut Between, console: &mut Console, writes: bool) -> laravel::Result<u8> {
    let from_disk = between.from.clone();
    let (from, to) = (printable(&between.from), printable(&between.to.disk));
    let does = if writes { Does::Writes } else { Does::Says };
    let (counted, stopped) = match InTexts::new(run, between).await?.go_through(console, does).await? {
        Looked::Through(counted) => (counted, None),
        Looked::Stopped(counted, why) => (counted, Some(why)),
        Looked::TheSame => {
            console.info(format!(
                "Files have the same addresses at `{from}` and at `{to}`: no text has to change."
            ));

            return Ok(0);
        }
        Looked::NoTexts => {
            console.warn(NO_TEXTS);

            return Ok(1);
        }
    };
    let found = format!("{} in {}", addresses(counted.addresses), texts(counted.texts));
    if writes {
        console.info(format!("Changed: {found}."));
    } else {
        console.info(format!(
            "Old addresses of files that lie at another storage now: {found}."
        ));
    }
    if AtThisMoment::read().await?.is_private(&from_disk) {
        console.info(format!(
            "`{from}` is private: texts show its files with addresses on this site, and those go on working."
        ));
    }
    if counted.not_moved > 0 {
        console.warn(format!(
            "Not changed: {} of files that are still at `{from}`. Move them first: media:move --from {from} --to {to}",
            addresses(counted.not_moved)
        ));
    }
    if counted.nobodys > 0 {
        console.warn(format!(
            "Not changed: {} under `{from}` that no file of the library has. Their files were deleted or replaced, or were \
             never the library's.",
            addresses(counted.nobodys)
        ));
    }
    if counted.saved_meanwhile > 0 {
        console.warn(format!(
            "Not changed: {} that somebody was saving. Run this again.",
            texts(counted.saved_meanwhile)
        ));
    }
    match stopped {
        Some(Stops::Told) => {
            console.error("Stopped, as asked. Run this again to go on.");

            return Ok(STOPPED);
        }
        Some(_) => {
            console.error(format!(
                "{IN_A_ROW} texts failed one after the other: see above. Run this again to go on."
            ));

            return Ok(1);
        }
        None => {}
    }
    if !writes && counted.addresses > 0 {
        console.info(format!(
            "Nothing was changed. Make a backup of the database first, then: media:move --from {from} --to {to} --texts \
             --replace"
        ));
    }

    Ok(u8::from(counted.failed + counted.saved_meanwhile > 0))
}

/// Said where nothing can be looked through.
const NO_TEXTS: &str = "No package of this site says which texts it keeps, so none were looked through. A newer version of \
     Posts and Pages does.";

/// Whether texts still hold addresses that would show nothing once the old files are gone: says so then, and where it
/// can't be found out.
pub(crate) async fn keep_the_old_files(
    run: &Run,
    between: &mut Between,
    console: &mut Console,
) -> laravel::Result<Option<u8>> {
    let (from, to) = (printable(&between.from), printable(&between.to.disk));
    let counted = match InTexts::new(run, between)
        .await?
        .go_through(console, Does::Counts)
        .await?
    {
        Looked::Through(counted) => counted,
        Looked::TheSame => return Ok(None),
        Looked::NoTexts => {
            console.warn(NO_TEXTS);

            return Ok(None);
        }
        Looked::Stopped(..) => {
            console.error("Stopped, as asked. Nothing was removed.");

            return Ok(Some(STOPPED));
        }
    };
    if counted.addresses > 0 {
        console.error(format!(
            "{} still {} {} of files at `{from}`, and would show nothing once those are removed. Nothing was removed. To \
             see them: media:move --from {from} --to {to} --texts",
            texts(counted.texts),
            if counted.texts == 1 { "holds" } else { "hold" },
            addresses(counted.addresses)
        ));
    } else if counted.failed > 0 {
        console.error("Nothing was removed, since they may hold addresses of the old files.");
    } else {
        return Ok(None);
    }
    console.info("To remove the old files all the same, add --ignore-texts.");

    Ok(Some(1))
}

fn texts(count: u64) -> String {
    format!("{count} {}", if count == 1 { "text" } else { "texts" })
}

/// `1 address`, `12 addresses`.
fn addresses(count: u64) -> String {
    format!("{count} {}", if count == 1 { "address" } else { "addresses" })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "https://site.example";

    fn file(path: &str, now: Option<&str>) -> Shown {
        Shown {
            was: [path.replace(' ', "%20"), path.to_owned()],
            now: now.map(str::to_owned),
        }
    }

    /// A photo with a size, which were moved to a bucket, and a paper that wasn't.
    fn files() -> BTreeMap<i64, Vec<Shown>> {
        BTreeMap::from([
            (
                7,
                vec![
                    file("7/u/a photo.png", Some("https://cdn.example/7/u/a%20photo.png")),
                    file(
                        "7/c/v/a photo-medium.png",
                        Some("https://cdn.example/7/c/v/a%20photo-medium.png"),
                    ),
                ],
            ),
            (8, vec![file("8/u/paper.pdf", None)]),
        ])
    }

    fn changed(old: &str, text: &str) -> (String, u64, u64, u64) {
        let judged = judged(text, &Addresses::at(old, SITE), "https://cdn.example/", &files());

        (judged.new, judged.changed, judged.not_moved, judged.nobodys)
    }

    /// Every form in which an address on this site stands in a text, and nothing that only looks like one.
    #[test]
    fn an_address_on_this_site_is_known_in_each_of_its_forms() {
        const NEW: &str = "https://cdn.example/7/u/a%20photo.png";
        for front in ["", "https://site.example", "http://site.example", "//site.example"] {
            for path in ["7/u/a%20photo.png", "7/u/a photo.png"] {
                for (before, after) in [
                    ("<img src=\"", "\">"),
                    ("<img src='", "'>"),
                    ("", ""),
                    ("(", ")"),
                    ("srcset=\"", " 300w, x 2x\""),
                    ("srcset=\"", ", x 2x\""),
                    ("url(", ")"),
                    ("&quot;", "&quot;"),
                    ("see ", "."),
                    ("see ", ". And"),
                    ("href=\"", "?v=3\""),
                    ("href=\"", "#top\""),
                    ("é", "é"),
                ] {
                    let text = format!("{before}{front}/storage/{path}{after}");

                    assert_eq!(
                        changed("/storage/", &text),
                        (format!("{before}{NEW}{after}"), 1, 0, 0),
                        "{text}"
                    );
                }
            }
        }
        for not_ours in [
            "https://other.example/storage/7/u/a%20photo.png",
            "//other.example/storage/7/u/a%20photo.png",
            "/blog/storage/7/u/a%20photo.png",
            "https://other.example//site.example/storage/7/u/a%20photo.png",
            "https://site.example.org/storage/7/u/a%20photo.png",
            "nothing",
            "",
        ] {
            assert_eq!(
                changed("/storage/", not_ours),
                (not_ours.to_owned(), 0, 0, 0),
                "{not_ours}"
            );
        }
    }

    #[test]
    fn a_bucket_is_known_by_its_host_whatever_the_scheme() {
        for scheme in ["https:", "http:", ""] {
            let text = format!("<a href=\"{scheme}//b.example/f/7/c/v/a%20photo-medium.png\">");
            let new = "<a href=\"https://cdn.example/7/c/v/a%20photo-medium.png\">".to_owned();

            assert_eq!(changed("https://b.example/f/", &text), (new, 1, 0, 0));
        }
        for not_ours in [
            "https://evil.example//b.example/f/7/u/a%20photo.png",
            "https://b.example/7/u/a%20photo.png",
        ] {
            assert_eq!(changed("https://b.example/f/", not_ours).1, 0, "{not_ours}");
        }
    }

    /// An address that no file has, one of a file that wasn't moved, and one that goes on.
    #[test]
    fn what_is_not_exactly_a_moved_files_address_stays() {
        for (path, not_moved, nobodys) in [
            ("7/u/another.png", 0, 1),
            ("7/u/a%20photo.png.webp", 0, 1),
            ("7/u/a%20photo.pngx", 0, 1),
            ("7/u/a%20photo.png/x", 0, 1),
            ("9/u/a%20photo.png", 0, 1),
            ("999999999999999999999/u/a.png", 0, 1),
            ("", 0, 1),
            ("8/u/paper.pdf", 1, 0),
        ] {
            let text = format!("<a href=\"/storage/{path}\">");

            assert_eq!(
                changed("/storage/", &text),
                (text.clone(), 0, not_moved, nobodys),
                "{text}"
            );
        }
    }

    #[test]
    fn many_in_one_text_are_each_judged_by_themselves() {
        let text = "/storage/7/u/a photo.png /storage/8/u/paper.pdf https://site.example/storage/7/u/a%20photo.png \
                    http://x.example/storage/7/u/a%20photo.png /storage/7/u/gone.png";
        let new = "https://cdn.example/7/u/a%20photo.png /storage/8/u/paper.pdf https://cdn.example/7/u/a%20photo.png \
                   http://x.example/storage/7/u/a%20photo.png /storage/7/u/gone.png";

        assert_eq!(changed("/storage/", text), (new.to_owned(), 2, 1, 1));
    }

    /// The new storage is a folder of the old one's bucket: what was changed already is no address of nobody's.
    #[test]
    fn an_address_of_the_new_storage_is_not_counted_where_it_begins_as_the_old_ones() {
        let old = Addresses::at("https://cdn.example/", SITE);
        let text = "https://cdn.example/new/7/u/a.png https://cdn.example/7/u/b.png";
        let judged = judged(text, &old, "https://cdn.example/new/", &files());

        assert_eq!((judged.new.as_str(), judged.changed, judged.nobodys), (text, 0, 1));
    }

    #[test]
    fn a_site_without_an_address_has_paths_alone() {
        let on_the_site = Addresses::at("/storage/", "");

        assert_eq!(
            on_the_site,
            Addresses {
                words: "/storage/".to_owned(),
                fronts: Vec::new()
            }
        );
        assert_eq!(
            Addresses::at("https://site.example/files/", "https://site.example/blog").words,
            "/files/"
        );
        assert_eq!(origin("https://site.example:8443/blog"), "https://site.example:8443");
    }
}
