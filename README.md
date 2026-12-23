# OTW Media for Laravel Rust

The media library for [OTW Admin](https://crates.io/crates/otwdesign-laravel-admin), the WordPress-style admin panel
for [Laravel Rust](https://laravel.com/rust): WordPress's Media screens, uploads, and the "Add Media" button of the
editor.

Files are stored, and pictures resized, by [Spatie's media library](https://github.com/spatie/laravel-medialibrary-rust)
(`spatie-laravel-medialibrary`). This package uses its storage, its conversions and its table, and writes into none of
them by hand: whatever else in the application uses Spatie's library finds the files there as Spatie keeps them. What
the package adds is the list of what was uploaded, the rules for what may be, and the screens.

It is a Rust-only package. Everything a browser runs for it is part of the admin, which fetches it only on the
screens that use it.

It is early, and so is everything under it: Laravel Rust is in beta (0.4), and Spatie's crate is at 0.1.

## Installing

Add the crate beside the admin, with Spatie's media library and the framework's `s3` feature when the files go to a
bucket:

```toml
[dependencies]
laravel-rust = { version = "0.4", default-features = false, features = ["inertia", "minijinja", "s3"] }
otwdesign-laravel-admin = "0.2"
otwdesign-laravel-media = "0.1"
spatie-laravel-medialibrary = "=0.1.14"
```

**The lock file has to hold one version of the framework.** Spatie's crates take any Laravel Rust from 0.3 up, and the
admin takes 0.4. Laravel Rust 0.5 was published on 22 December 2026, so a lock file made anew holds 0.5 for Spatie's
crates beside the 0.4 the admin asks for, and the build fails with dozens of errors about types that look alike. Put it
right once, and commit the lock file:

```sh
cargo update -p laravel-rust@0.5.0 --precise 0.4.0
```

Register the provider after the admin's own, naming the same user type:

```rust
.with_providers(|providers| {
    providers.add(otwdesign_admin::service_provider::<User>());
    providers.add(otwdesign_media::service_provider::<User>());
})
```

It brings Spatie's provider along, with Spatie's `media` table, and its own table, `media_items`. The queue needs the
framework's `jobs` and `failed_jobs` tables (`laravel::queue::tables!()` in a migration of the application). Then:

```sh
cargo run -- migrate
cargo run -- admin:install        # creates the three capabilities below and gives them to the roles
cargo run -- queue:work --queue=media,default     # the worker that makes a picture's smaller sizes
```

The worker is part of the installation, not an extra: nothing is resized inside the request that uploads a file. It
is the application's own binary, run with `queue:work`. Spatie's library puts its work on a queue named `media`
(`MEDIA_QUEUE`), so the worker is told to take that queue too.

### One media library for the application

An application has one `MediaLibrary`, and this package builds it: from Spatie's settings, then with whatever the
application adds, then with the library's own collections and sizes. An application that uses Spatie's library for its
own models as well registers their collections and conversions here:

```rust
providers.add(otwdesign_media::service_provider::<User>().library(|library| {
    library.register_conversion("Article", Conversion::new("card").fit(Fit::Crop, 600, 400));
}));
```

Don't put a `MediaLibrary` of the application's own into the container: it would take this one's place, and pictures
would be kept in no smaller size. The application doesn't start in that case, and says why.

## The screens

**Media** in the menu, at `{admin}/media`, for everyone who may upload:

- **The library**, as a grid of tiles, which is what a plain visit shows, and as a table (`?mode=list`), with a search
  over titles and file names, and two filters: "All media items" (Images, Audio, Video, Documents, Spreadsheets) and
  "All dates" (the months that have files).
- **Upload New Media**, at `{admin}/media/new`: a box to drop files on, or a button that opens the file chooser.
  Several files go one after another, each with its own progress and its own answer.
- **A file's own screen**: its preview, its title, its alternative text (for a picture), its caption and its
  description, and beside them when and by whom it was uploaded, its address, its name, its type, its size and, for a
  picture, its width and height.
- **Delete permanently**, under a row of the table, on a file's own screen, and for several ticked files at once.
  There is no Trash, as there is none in WordPress's library unless a site switches it on.
- **Add Media**, above the admin's editor for formatted text, on any screen that has one: it opens the library in a
  dialog to choose a file or upload one, and puts the picture into the text with its alternative text, in the size
  and on the side chosen. Any other file goes in as a link.

## Roles and capabilities

`admin:install` creates three capabilities. They are Spatie permissions: the Roles screen and Spatie decide who holds
what afterwards.

| Capability | Lets a person | Starts with |
| --- | --- | --- |
| `upload_files` | see the library, add files, and edit and delete the files they uploaded themselves | Administrator, Editor, Author |
| `edit_others_media` | edit the details of files someone else uploaded | Administrator, Editor |
| `delete_others_media` | delete files someone else uploaded | Administrator, Editor |

`upload_files` is WordPress's own. WordPress then asks its capabilities for posts when a file is someone else's; this
package can't lean on a package for posts being installed, so it brings the two others.

As in WordPress:

- A contributor and a subscriber can't upload and aren't shown the library, on any of its addresses. Their editor has
  no "Add Media" button.
- Everyone who may upload sees every file in the library and may put any of them into a text. An author opens, edits
  and deletes only what they uploaded: someone else's row has no way into its screen, and the screen, the save and
  the deletion each refuse.
- The two capabilities over other people's files open nothing without `upload_files`.
- Deleting several files at once looks at every ticked file before it deletes the first: one that isn't the person's
  to delete refuses the whole action, and nothing is changed.

Every change reads who is asking again inside its transaction, with the file's row held, and is refused when the
account was taken back in the meantime (a new password) or lost the right.

## What the library takes

A list of types, and nothing that isn't on it:

| | Endings |
| --- | --- |
| Pictures | `jpg`, `jpeg`, `png`, `gif`, `webp` |
| Documents | `pdf`, `doc`, `docx`, `odt`, `ppt`, `pptx`, `ppsx`, `odp` |
| Spreadsheets | `xls`, `xlsx`, `ods` |
| Audio | `mp3`, `m4a`, `ogg`, `oga`, `wav`, `flac` |
| Video | `mp4`, `m4v`, `mov`, `webm`, `ogv` |

No SVG, no HTML, no XML, no script, no style sheet, no plain text, no archive: nothing a browser runs, and nothing
that can't be told from something a browser runs.

A file is taken when all of this holds, asked in this order before Spatie's library sees the file:

1. **Its name is a name with one ending, and the ending is on the list.** A name with a second ending before the last
   (`shell.php.jpg`, `page.html.png`, `photo.jpg.png`) is refused. `report.v2.pdf` is not: `v2` is the ending of
   nothing.
2. **It is not empty and no larger than the largest file taken** (`MEDIA_MAX_FILE_SIZE`, Spatie's setting: 10 MB
   unless set). The admin reads no more of a request than that and a little for the form around it, and reads nothing
   at all of an upload from someone who may not upload.
3. **Its content is the type its ending stands for.** The content is read, never the type a browser claimed. A
   picture named as another kind of picture is refused too.
4. **A picture can be read as that kind of picture**, by its header and by its structure, and has no more pixels
   than `MEDIA_MAX_PIXELS`, nor a side longer than 32,768.

A refused upload leaves nothing behind: no row, no file, no queued work.

**The name a file is stored under is made by the library, never taken from the upload**: lowercase letters, digits,
`-` and `_`, then one dot and the ending. `My Holiday Photo.JPG` is stored as `my-holiday-photo.jpg`, and its title
starts as `My Holiday Photo`. A stored name has no second dot, no space and no character that means something in an
address. Each file lies in a folder of its own (`{media id}/{a random UUID}/`), so two files of one name never meet,
and a file's address can't be guessed from another's.

### Why the name and the content have to agree

A bucket, and a local disk, tell a browser what a file is **by the ending of its name**. A browser then does what the
type says: draws a picture, shows a PDF in its viewer, offers a download, and for HTML or SVG runs whatever scripts the
file holds, in the name of the site it came from. So the ending decides what a file can do to whoever opens it, and
the library makes sure of two things: the ending is of a type a browser only shows or downloads, and the file is that
type and not something else wearing its name.

What is left, and what to do about it:

- **A file that is two things at once.** A page that merely begins like a picture is refused: its structure is read,
  not only its first bytes. A JPEG, a PNG or a WebP with something appended after its end (an archive, say), or tucked
  into a comment or a part of some program's own, is stored without it, because such a picture is written again from
  its own parts (below). A GIF is walked block by block to its end and stored as it was. A PDF, an office document,
  a sound or a film is checked by its beginning and stored as it was. Such a file can still hold anything further in.
  It is served under its own type, which no current browser reads as a page. The one way it could run is a page that
  names it as a script, on a site whose own content security policy allows scripts from where the library's files
  are served.
- **So never allow scripts from the library's address.** The admin's own policy names that address for pictures and
  for nothing else. On a local disk the framework serves each file with `X-Content-Type-Options: nosniff` and a
  sandbox. On a bucket nothing sets those: put a content delivery network in front that adds `nosniff`, and serve the
  library from a host name of its own, not from the site's.
- **A PDF or an office document is whatever its author made it.** The library says nothing about macros or links
  inside. WordPress takes the same files.
- **Whoever may upload can publish.** A file has a public address the moment it is stored, whether or not anything
  links to it, and the address is as hard to guess as a random UUID, not secret. `upload_files` is a right to put
  files on the site's public storage.

## What is stored of a picture

A JPEG, a PNG or a WebP is taken apart into its segments and written again **without decoding the picture**: the
stored picture is, pixel for pixel, the one that was sent. Left out on the way is everything a camera, a phone or an
editing program wrote beside it:

- where the photo was taken (GPS), when, with which camera, and the small copies of the uncropped original a camera
  record can hold (EXIF);
- an editing program's notes (XMP, IPTC, Photoshop's block), comments, text chunks and time stamps;
- every part the library has no name for;
- anything after the picture's end: the few seconds of film a phone's motion photo carries, a second picture, an
  archive.

Kept, because a browser draws the picture by them: **the colour profile** and **which way up the picture is**. The
orientation is the one thing kept of a camera's record, written as a new record of that one number, so a photo taken
with the phone on its side is still drawn upright.

This is done with [`img-parts`](https://crates.io/crates/img-parts), and the picture's header is read with the `image`
crate. The library has no parser of its own for a camera's record. One thing it reads itself: where a JPEG's picture
ends. `img-parts` keeps a JPEG's scans and whatever follows them as one piece, so the library walks JPEG's own
outermost marks through that piece, to the one that ends the picture, and cuts there. A JPEG that was cut short has
no such mark and is stored as it came.

What follows from it, and what is not done:

- **A photo with a second picture after it is stored as its first.** Some phones append a gain map for bright
  screens (an "HDR" photo). The stored photo is the ordinary one, as every other program shows it.
- **A GIF** is stored as it was sent. It can carry a comment and an editing program's notes, though not a camera's
  record.
- **A PDF, an office document, a sound or a film** is stored as it was sent, with whatever its author's program
  wrote into it: an author's name, a place.

The work is done on a thread of its own, never on one that answers requests. A picture is held in memory while it is
done, twice over for a moment: up to twice the largest file for each picture being uploaded at that moment. Other
files are never held in memory by this package.

## Sizes

As WordPress names and measures them:

| Size | |
| --- | --- |
| `thumbnail` | cropped to 150 × 150 |
| `medium` | at most 300 wide and 300 high |
| `large` | at most 1024 wide and 1024 high |

A size is made only of a picture larger than it, and nothing is ever made larger than it was: a picture of 200 × 100
gets a thumbnail of 150 × 100 and no other size. Until a size is made, and for a picture that has none, the picture
itself is what the library shows and what the editor offers.

Spatie's library makes the sizes **on the queue worker**. They are queued whatever `QUEUE_CONVERSIONS_BY_DEFAULT`
says. Each keeps its picture's format (a PNG stays a PNG, with what shows through it), a JPEG is written at
WordPress's quality of 82, and none is handed to an optimizer.

**A JPEG and a PNG are resized inside the application.** A GIF and a WebP are not: Spatie's library resizes those
with ImageMagick 7, a program outside the application. By default nothing outside the application is ever run, and a
GIF or a WebP is kept as it is and shown as it is at every size. To give them sizes, install ImageMagick 7 (`magick`)
in the worker's image and set `MEDIA_IMAGEMAGICK=true`. Spatie's documentation says to sandbox it: it then runs on
bytes that were uploaded. This package's tests don't run ImageMagick.

A copy looks at four uploads at a time, and further ones wait their turn: each may hold a picture in memory twice
over, so uploads take at most eight times the largest picture of a copy's memory. A picture's file is at most 64 MB
however large `MEDIA_MAX_FILE_SIZE` is set: a film is handed on as a stream, a picture is not.

A worker holds one picture at a time (`--concurrency`), decoded, at about four bytes a pixel: 160 MB for the largest
picture the default `MEDIA_MAX_PIXELS` takes, and each size is a job of its own that reads the picture again. Set
`MEDIA_MAX_PIXELS` to what the worker's memory allows: 24,000,000 for about 100 MB. A job that runs out of memory or
time is tried three times and then lies in `failed_jobs`; the file stays in the library, shown as it is.

## Several copies, and where the files are

The package keeps nothing in a process and nothing on a copy's disk. Rows are in the database, files where
`MEDIA_DISK` says, and the work of resizing in the queue.

- **Files go to a bucket**: `MEDIA_DISK=s3`, with the framework's `AWS_BUCKET`, `AWS_DEFAULT_REGION`,
  `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, and for a store that isn't Amazon's `AWS_ENDPOINT` and
  `AWS_USE_PATH_STYLE_ENDPOINT=true`. `AWS_URL` is the address a browser reaches the files at, such as a content
  delivery network's. The framework sends no ACL with a file: the bucket's own policy decides who reads it. Let
  anyone read a file by its address, and nobody list the bucket.
- **The local disk** (`public`, the default) is for one server and for development. The framework serves it under
  `/storage`, and the library then names each file by its path alone, whatever host a request claimed.
- **The queue is in the database** (`QUEUE_CONNECTION=database`) or in Redis, where the worker finds it. With `sync`
  there is no worker, and every size is made inside the upload's request: fine for looking at the screens on a
  laptop, wrong for a site.
- **Sessions and the cache are shared too**, as the admin asks.
- **Each copy needs a temporary folder it can write** (`/tmp`, or `TMPDIR`): the framework writes each upload to a
  temporary file there as it arrives, and Spatie's library writes a second one while it adds a file that isn't a
  picture. Both are removed when the request ends. In a container whose own files can't be written, mount memory or
  an empty volume there, with room for twice the largest file times the uploads in flight. Only someone who may
  upload can have a copy write there: the admin reads a form with a file in it at the address for uploads alone,
  and there only for someone who may add to the library.
- **The admin's pages are told where pictures come from.** When the library's files are served from another site
  than the application (a bucket, a content delivery network), the package reads that address from the disk as the
  application starts and names it in the admin's content security policy, for pictures and for nothing else.

What several copies cost, as Spatie's library works:

- An upload holds one database connection while the file is written to the store, since the file is written inside
  the transaction that records it.
- A deleted file's row is gone at once, and its files when the worker has had its turn: until then the address still
  answers. A cleanup that fails five times leaves the files, and a line in `failed_jobs`.
- A copy that dies between writing a file to the store and recording it leaves a file nothing points to. Spatie's
  `media-library:clean` finds such files; it asks for every writer to be stopped while it runs.

## The editor

A screen with a formatted text gets an "Add Media" button when the person may see the library. What the dialog puts
into the text is WordPress's own markup:

```html
<img class="alignleft size-medium wp-image-12" src="…/photo-medium.jpg" alt="Two chairs by the sea" width="300" height="225" />
```

The admin's filter for people whose HTML is filtered (an author is) keeps a picture's address, its text, its width and
height, and of its classes exactly these: one of `alignleft`, `aligncenter`, `alignright`, `alignnone`; one of
`size-thumbnail`, `size-medium`, `size-large`, `size-full`; and `wp-image-` with a number. No other class is ever
written, on a picture or on anything else.

The site's own pages need a few lines of style for the three sides, as a WordPress theme has them:

```css
.alignleft { float: left; margin: 0 1em 1em 0; }
.alignright { float: right; margin: 0 0 1em 1em; }
.aligncenter { display: block; margin-left: auto; margin-right: auto; }
```

## Reading the library from your own pages

```rust
// A file as a page shows it: its address, its type, its title and alternative text, and for a
// picture its width, its height and the sizes that are made of it.
if let Some(file) = otwdesign_media::attachment(id).await? {
    let medium = file.sizes.iter().find(|size| size.name == "medium");
    // …
}
```

Everything in it is text to escape where it is printed. `otwdesign_media::Item` is the row itself, a Laravel model
over `media_items`; the file belongs to Spatie's library, under the owner kind `media_item` and the item's key.

## Settings

| Variable | Default | What it sets |
| --- | --- | --- |
| `MEDIA_MAX_PIXELS` | `40000000` | The most pixels a picture may have. |
| `MEDIA_IMAGEMAGICK` | `false` | Whether the worker has ImageMagick 7, so that a GIF and a WebP get sizes too. |
| `MEDIA_TIMEZONE` | `UTC` | The time zone the "All dates" filter counts months in, and dates are shown in. |

Spatie's own, which this package reads through Spatie's library:

| Variable | Default | What it sets |
| --- | --- | --- |
| `MEDIA_DISK` | `public` | The disk the files are kept on. |
| `MEDIA_CONVERSIONS_DISK` | the same | Another disk for the sizes. |
| `MEDIA_MAX_FILE_SIZE` | `10485760` | The largest file taken, in bytes. A picture is held in memory twice over while it is uploaded, and once, decoded, while a size is made of it. |
| `MEDIA_QUEUE` | `media` | The queue the sizes and the clean-ups are put on. |
| `MEDIA_QUEUE_CONNECTION` | the application's | The queue connection. |

An application that raises the largest file also raises what stands in front of the application, a proxy's own
limit on a request's size, and the framework's `SERVER_BODY_TIMEOUT`: a request's body has sixty seconds to arrive
unless that is set, which is ten megabytes at 1.4 megabits a second.

## What a request costs

The admin's own two queries come first on every page: the signed-in user, and everything they hold.

| Page | Queries |
| --- | --- |
| The library as a grid, a page of it, with either filter, and the chooser in the editor | 5 |
| The same with a search | 6 |
| The library as a table | 6 |
| The upload screen | 2 |
| A file's own screen | 5 |
| An upload | 9, and what the queue writes for each size |
| A refused upload | 2 |
| A save | 9, and 4 more when the title changed |
| Deleting one file | 10, and 3 more for each further file, and what the queue writes for each |

The three of a grid page are: the counts behind the two filters and the total, grouped by the database and answered
from one index; the page of items; and their media, from Spatie's table, in one query for the page. The table adds
one for the names of the uploaders. None grows with the number of files, and `tests/queries.rs` holds each to its
number. On MySQL, which can't hand back a row it wrote, an upload is two more.

**What it adds to a build.** Measured on an application with the admin alone, built for release on an M2 Max
with three jobs, other work running beside: the package and what it brings (Spatie's library, the decoders and encoders for pictures) added
about a minute to a build from nothing (244 s to 301 s) and 14 MB to the binary (52 MB to 65 MB). The framework's
`s3` feature, which a bucket needs, added four minutes and 21 MB more.

Spatie's library keeps a file's details as JSON in one column, reads every media of an owner whenever one is added,
and has no list with pages. That is why each item of the library is a row of this package's own table that owns
exactly one media: the lists never read Spatie's column to search or sort, and adding a file reads no other file.

## Under another name

Nothing a browser receives, a database keeps or a store holds names the company: the table is `media_items`, the
capabilities are WordPress's words, the owner kind is `media_item`, and a stored file's name is its own.
`tests/white_label.rs` holds it.

## Not in this version

A featured image on a post, cropping and rotating, replacing a file, galleries, players for sound and film, and
attaching a file to a post. A file can't be renamed after it is uploaded, and there is no Trash.

## Developing

`./test-all.sh --quick` is the check before a push, a few minutes long and with no Docker: the lock file, format,
lint, the Rust tests on SQLite with the files in a folder, and the crate as it is packed.

`./test-all.sh` is the check before a release. It also runs the Rust tests on PostgreSQL, MySQL and MariaDB with the
tests of the library in a real bucket, the browser tests of the library's screens (`e2e/media.spec.ts`, Playwright,
against the example site in `site/` on SQLite), and the two-copy test: the example site built into an image, two web
copies behind a load balancer and a queue worker, with their rows in PostgreSQL and their files in MinIO, asked to
behave as one copy with a disk would. It needs Node, a browser for Playwright (`npx playwright install chromium`)
and the four servers of `tests/databases.yml`:

```sh
./tests/servers.sh up       # PostgreSQL 54961, MySQL 33961, MariaDB 33962, MinIO 9961, on 127.0.0.1
./test-all.sh
./tests/servers.sh down
```

The script starts and removes only the two-copy stack, by a label with the run's own number, and makes and drops only
its own databases and its own folder of the bucket.

To look at the screens in a browser:

```sh
E2E_PASSWORD='<a password you choose>' ./e2e/serve.sh
```

Then open http://127.0.0.1:8961/admin and sign in as `admin@example.test`, `editor@example.test`,
`author@example.test`, `contributor@example.test` or `subscriber@example.test` with that password. The script
empties the database it runs on, so it runs on its own SQLite file or, with `E2E_DATABASE`, on `media_e2e` on one of
the three servers, and takes no address.

## License

GNU General Public License, version 2 or (at your option) any later version; see [LICENSE](LICENSE) and
[NOTICE](NOTICE). Copyright 2026 OTW SRL.

The admin this package is built with is under that licence because the editor it ships, TinyMCE, is. Some crates the
framework is built with are under the Apache License 2.0 alone, which goes with version 3 of the GPL and not with
version 2, so a program built from all of them is distributed under version 3 or later.
