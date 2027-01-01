# OTW Media for Laravel Rust

The media library for [OTW Admin](https://crates.io/crates/otwdesign-laravel-admin), the WordPress-style admin panel
for [Laravel Rust](https://laravel.com/rust): WordPress's Media screens, uploads, and the "Add Media" button of the
editor.

Files are stored, and pictures resized, by [Spatie's media library](https://github.com/spatie/laravel-medialibrary-rust)
(`spatie-laravel-medialibrary`). This package uses its storage, its conversions and its table, and writes into none of
them by hand: whatever else in the application uses Spatie's library finds the files there as Spatie keeps them. What
the package adds is the list of what was uploaded, the rules for what may be, and the screens.

It is a Rust-only package. What a browser runs for its screens is part of the admin, which fetches it on the screens
that use it. Spatie's provider, which comes along, also serves the script and the style sheet of its own upload
component to anyone, at `/vendor/media-library/uploads.js` and `uploads.css`. This package doesn't use them, and the
addresses that component would send files to are not mounted.

It is early, and so is everything under it: Laravel Rust is in beta (0.7), and Spatie's crate is at 0.1.

## Installing

Add the crate beside the admin, with Spatie's media library and the framework's `s3` feature when the files go to a
bucket:

```toml
[dependencies]
laravel-rust = { version = "0.7", default-features = false, features = ["inertia", "minijinja", "s3"] }
otwdesign-laravel-admin = "0.4"
otwdesign-laravel-media = "0.3"
spatie-laravel-medialibrary = "=0.1.15"
```

The admin and this package are built on Laravel Rust 0.7, and **the lock file has to hold that one version of the
framework.** Spatie's crates take any from 0.3 up, so there can be a second one in it for them, and the build then fails
with dozens of errors about types that look alike. The admin's README says under "Installing" when there are two, and
the step that puts it right.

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
cargo run -- queue:work --queue=media,default,media-sizes   # the worker: removals, then the rest, then sizes
```

The worker is part of the installation, not an extra: a picture's sizes are made by it, and so is the removal of a
deleted file's own files. It is the application's own binary, run with `queue:work`, and it takes the queues in the
order they are named: the order is a list of what waits for what, for the whole application. Name them in this
order:

- `media` (`MEDIA_QUEUE`, Spatie's setting): the removal of deleted files.
- `default`: the application's own work, its mail and its notices.
- `media-sizes`: the sizes of new pictures. The name is fixed.

A deleted file's address answers until its removal has run, so the removals go first: with the sizes on the same
queue, or named before it, one person's pictures would keep a file someone deleted at its address until every one of
their sizes was made. The sizes go last: named before `default`, every picture anyone uploads would stand in front
of the application's own work, and a picture is shown at full size until its sizes are made, so the sizes are what
can wait. A job on `default` is the worker's next when the one it is on has ended, however many sizes wait, and a
removal goes before both (`tests/queue.rs`).

So a size waits for every removal and for the application's own work. Where that keeps pictures without their
sizes for too long, give the sizes a worker of their own beside the first: `queue:work --queue=media-sizes`. It is
then that worker which needs the memory measured under "Sizes", and the first needs little.

While you develop, `laravel dev` starts a worker too, and a new application's looks into `default` alone: no size is
made, and a deleted file stays at its address. Put the three names behind `queue:work` at the end of the line
`"dev:queue"` in the application's `package.json`: `queue:work --queue=media,default,media-sizes`.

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

Two things of Spatie's library are handed to the provider itself: a `DiskProvider` of the application's own
(`.disk_provider(..)`: the package sets its own, which asks the application's for every disk that is no place of the
Media Settings screen), and a `PathGenerator` (`.path_generator(..)`: the package sets its own around it, which
decides no path and notes the one an upload's file is written to, so that the file can be removed when the upload
fails after it was written). Spatie's documents set both on the library itself. Set so inside `.library(..)` they
would be replaced by the package's, and every file would go to Spatie's default folders or disks: **the application
does not start then**, and the error names what was set and where to hand it over. The same holds for the job that
makes a size (`library.conversion_job(..)`), which is this package's for every model and has nowhere to be handed
to, and for a collection of the owner kind `media_item` under one of the library's own names. A copy of the library
that is kept inside `.library(..)` stops the application too: it has nothing of what the package adds, and while it
is there the package can't tell what the library itself holds. Take the library from the container instead, once the
application has started (`laravel::resolve::<MediaLibrary>()`). `src/own.rs` and `tests/own.rs` hold each.

## Upgrading from 0.2

- **It needs the admin's 0.4.** Change the lines of all the admin's packages in your `Cargo.toml` at once: each is made for one
  version of the admin.
- **The files of the library can be moved to another storage now**, with `media:move`: "Moving the files to another storage". A
  storage that took files can be removed on the Media Settings screen once they were moved away.
- **Run it only when every copy of the site and every worker is on the new version.** An older one that deletes a file which
  was moved knows nothing of what lies at the other place and leaves it there, and an older worker can't do the job that
  removes it.
- **A bucket that nobody can read without a key can keep the library's files now**: "Private buckets". Add one only when every
  copy of the site is on the new version. An older one writes the bucket's own addresses into its pages, and the bucket
  refuses them.
- **Run `migrate` before the new version serves the site or works on the queue**: the table of the storages has a new column, which
  says of each storage you have that it is not private. Where a storage was added or chosen on the Media Settings screen, no file is
  stored until then, none that lies in such a storage is reached, and the log says "the table of storages is from an older version of
  the library". Nothing is wrong with the table's rows, and the keys of your storages lie in them: change none and remove none. As soon
  as `migrate` has run everything goes on, without a restart. Where none ever was, files are stored as before, and only adding or
  choosing one fails.
- **`MEDIA_PRIVATE_DISKS` is a new setting, and empty.**
- **Addresses that begin with `/media/file-` and have three more parts belong to the library**: "An address on this site". An application
  that has a route of exactly this form doesn't start until its route is another.

## Upgrading from 0.1

- **Change the line of Spatie's media library in your `Cargo.toml` with the one of this package:**
  `spatie-laravel-medialibrary = "=0.1.15"`. "Installing" asks for that one version, and with the one before it cargo finds none
  that fits both.
- **`MEDIA_TIMEZONE` is empty unless it is set, and then the site's zone counts,** the admin's `ADMIN_TIMEZONE`, which is UTC
  unless it is set. A site that sets `MEDIA_TIMEZONE` goes on by it.
- **A file of the library is a "media file" on its screens,** as in WordPress: "Add Media File", "Media file updated.". A test of
  yours that goes by "Add File" or "File updated." finds those.
- **A deletion that came to nothing leaves the library as it stands,** with what is ticked. A program that sends one is answered `409`
  where another change was in the way, or `504` where time ran out, and no longer sent to the list with a `302` as after one that
  was made.
- **`media:leftovers` lists the records of uploads that were never finished,** and removes them with `--delete`. Read its list
  first: "What becomes of a file whose upload is not kept".
- **For packages: visitors get a file of the library through the admin,** with `Library::for_visitors`.
- No table changes, and no setting is new.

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

**Media Settings** under Media in the menu, at `{admin}/media-settings`, for administrators: where the library keeps
its files. See "Where the files are kept" below.

## Roles and capabilities

`admin:install` creates four capabilities. They are Spatie permissions: the Roles screen and Spatie decide who holds
what afterwards.

| Capability | Lets a person | Starts with |
| --- | --- | --- |
| `upload_files` | see the library, add files, and edit and delete the files they uploaded themselves | Administrator, Editor, Author |
| `edit_others_media` | edit the details of files someone else uploaded | Administrator, Editor |
| `delete_others_media` | delete files someone else uploaded | Administrator, Editor |
| `manage_media_settings` | see and change where the library keeps its files: add a bucket and its keys, and choose where new files go | Administrator |

`upload_files` is WordPress's own. WordPress then asks its capabilities for posts when a file is someone else's; this
package can't lean on a package for posts being installed, so it brings the two others.

As in WordPress:

- A contributor and a subscriber can't upload and aren't shown the library, on any of its addresses. Their editor has
  no "Add Media" button.
- Everyone who may upload sees every file in the library and may put any of them into a text. An author opens, edits
  and deletes only what they uploaded: someone else's row has no way into its screen, and the screen, the save and
  the deletion each refuse.
- The two capabilities over other people's files open nothing without `upload_files`.
- A file has a box in the list only for whoever may delete it, so "Select all" chooses nothing that is refused. And
  deleting several files at once looks at every ticked file before it deletes the first: one that isn't the person's to
  delete refuses the whole action, and nothing is changed.

**A change asks who is asking again, as late as it can.** A request carries what was true when it arrived, and a
change takes time: it may wait for a row someone else holds, or for its turn, and an upload's file takes as long
to reach the store as the store takes. So each change asks again inside its transaction: a save and a deletion
once the rows they change are held, an upload when its file is written, in a transaction that begins after the
write. They ask the admin's own function for it (`Access::now`), which answers `403` unless the person

- is still a user the admin knows,
- has the password the request was let in with (a new password takes the account back from whoever holds a
  session of it),
- came in on a session that is still stored (they have not signed out, and nobody ended it),
- may still enter the admin (`access_admin`),

and the library then asks for the right the change needs: `upload_files`, and for someone else's file
`edit_others_media` or `delete_others_media`. A save or a deletion that is refused changes nothing: its
transaction is undone. An upload that is refused when its file is written has stored the file by then: the record
Spatie's library made of it is deleted through Spatie's library, and the request removes the file from the store
itself, before it answers. `tests/waits/waits.py` makes a save, a deletion and an upload wait on PostgreSQL, MySQL
and MariaDB, changes the person in each of these ways meanwhile, and finds each refused, with no item and no file
left.

**An upload is three steps, and the library holds nothing of the database while the file is on its way.** The
file's own checks, with no database. Then Spatie's library alone: it adds the file in a transaction of its own,
which writes the file's record, then the file, and keeps both. Then one short transaction of the library's: who is
sending, read again, and the item's row. No transaction of the library's is open while the file is written, and
the library has written no row by then: while a file of nine megabytes was nine seconds on its way to a store made
slow, the one transaction the site had open was Spatie's, which had written to Spatie's table and to no other
(`tests/waits/slow.py`, asked of each of the three servers). The same holds at the library's other doors to a
store: a bucket that is added, changed, tested or chosen on the Media Settings screen is tested before the change's
transaction begins, and a deleted file is removed once the deletion's is kept. `tests/storage.rs` asks it of a
storage service of its own, which notes for each request how many transactions the application has open: none at
each of those doors, and one, Spatie's, while an upload's file is written (on the three servers).

Since the look stands in a transaction that begins after the write, it sees what became of the person while the
file was on its way, **on every database**: a person who gets a role without the right, loses the right from their
role, is deleted, gets a new password or signs out meanwhile is refused when the file is written, and nothing of
the upload is left: no item, no record of Spatie's, no file in the bucket, and the work that was queued for it
(its sizes, and the removal Spatie's library queues) ends with nothing made and nothing failed.
`tests/waits/slow.py` asks each of the five on PostgreSQL, MySQL and MariaDB, with the file three seconds on its
way to a bucket; on SQLite, where a file is not long on its way, it holds the database's one writer back while the
account is deleted, given another password or loses its sessions; and `tests/kept.rs` takes the right away at the
moment the file is written, on each of the four databases, in the quick check too. (Until this version an upload
was one transaction around Spatie's, and on MySQL and MariaDB such a change was noticed one request late.)

**What becomes of a file whose upload is not kept.**

- *Refused, or its item can't be written*: as above, the record goes through Spatie's library and the file by
  the request's own removal, in the work that runs the upload to its end, outside any transaction. The record
  is held by its key before it is read, as a deletion holds it, so that a size a worker writes down at that
  moment is removed with the file (`tests/waits/waits.py`, on the three servers, with a worker held at that
  moment). Were the item there all the same, it would go with the record. Taking an upload back runs four
  queries, and what the queue writes. Where the database goes away at just that moment, the file is removed and
  the record can't be: it stays, with no item, and names a file that is gone (`tests/waits/stops.py`).
  `media:leftovers`, below, finds it and removes it.
- *The database doesn't say whether it kept the item*, as when a connection is cut during a commit, or when the
  commit takes longer than the five seconds it is waited for. The item is then written once more, and that settles it:
  the table takes one item of an upload and no second, so the database has the second wait for the first, up to eight
  seconds, and refuses it where the first is there. The file is in the library then, and its sender is told so. Where
  the first was there and somebody deleted it meanwhile, its record is gone with it, and the item isn't made again:
  its sender reads that the file was not stored. Where the database can't be asked, or takes longer still, nothing is
  taken away, since the item may be there: the file and its record stay, and the log has their place. Whoever sent it
  reads "The database did not say whether this file was stored. Look in the library before you send it again.", or,
  with the sessions in that same database while it is away, the framework's own error: it can't store the session
  either. Where the library doesn't list the file then, it lies in the store at an address that nobody was
  told, and `media:leftovers` finds its record.
- *Spatie's library itself fails once the file is written.* Its transaction is one that is idle while the file
  is on its way, and a database can end such a session by a limit of its own: PostgreSQL's
  `idle_in_transaction_session_timeout`, MariaDB's `idle_transaction_timeout`, a pooler's, a failover. The file is
  then in the store and its record is not kept. Spatie's library looks for the record afterwards and removes the
  file itself when there is none. (Inside a transaction of the library's that look failed with the session, and
  the file was left: that is what this version took out.) When Spatie's library can't ask either, because the
  database is away, the library removes the file: it notes the one path Spatie's library asked about for that
  upload (through its path generator, with the upload's own task and nowhere else), and removes that path unless
  Spatie's library answers that the record was kept. A path of another upload is never touched, and a file that
  is not there is no error. Where the store does not let the file be removed at that moment either, its removal is
  queued on `MEDIA_QUEUE` as a job of this package's own (`media.remove`), which is tried eight times over six and a
  half hours and leaves the file where it is when it finds a record of it; after the last try it lies in
  `failed_jobs` with the file's path, and `queue:retry` runs it again. Where the queue doesn't take the job, the log names the file that is left, as an
  error. The upload is answered `503` in its own JSON, "The file was not stored: the site could
  not finish storing it. Send it again.", and not with the error page, wherever the site can still answer.
  `tests/waits/slow.py` sets each of the two limits to three seconds, on PostgreSQL and on MariaDB, and sends a
  file that is six seconds on its way: `503`, those words, and nothing left in the bucket; a file that is there
  within the limit is taken. And on each of the three servers it takes the database away while a file is on its
  way, every connection ended and none let in: the bucket holds nothing more afterwards, and no record and no item
  are there when the database is back. **A limit on idle transactions shorter than a file's way to the store
  means that file can't be uploaded**: the write inside the transaction is Spatie's, and stays.
- *Its sender hangs up.* An upload that was read whole runs to its end as work of its own: it is stored and
  recorded, or neither (`tests/waits/slow.py` hangs up at four moments of a file's way, on the three servers).
- *Its copy is told to stop*, as a deployment does it: SIGTERM, and up to twenty seconds for what is on its way
  (`SERVER_SHUTDOWN_TIMEOUT`). Whatever stops the copy has to give it longer than that before it kills it:
  `tests/stack/compose.yml` gives thirty seconds. Docker, told nothing, gives a few: a container that ignored the
  signal was killed after three (Docker 29.8). The framework waits for its requests, and for the background work of requests whose
  sender has gone, and an upload is such work, with the line it leaves in the log. So is a save, a deletion with
  the files it removes itself, each change of the storages, and a connection test with the removal of its file. An
  upload whose last bytes arrive once the copy is stopping is stored too. (From the moment it is stopping the
  framework takes no background work, and does take what follows a commit: the change is then run as that, behind a
  transaction with nothing in it, one begin and one commit more.) Where the database doesn't let that transaction
  begin, nothing is changed: an upload is answered `503` as above, and a save, a deletion, a change of the storages
  and a connection test say that the site was being stopped or restarted just then, and to try again.
  `tests/waits/stops.py` holds each of them at such a moment, with its sender gone, sends the copy SIGTERM, and
  counts the store, both tables and the log's lines when it has ended, on each of the four databases.
- *Its copy is killed, or the stop comes to its deadline.* What is on its way then is cut where it is. Cut before
  Spatie's commit, an upload can leave the file and nothing that names it ("Files that no record names", below). Cut
  between Spatie's commit and the item's, it leaves the file, at its public address, and Spatie's record of it, and
  no item; a worker makes a picture's sizes all the same. **No screen lists it, nothing removes it by itself, and the
  log has no line about it.** `media:leftovers` finds it once it is a day old (`tests/waits/stops.py` cuts an
  upload so and runs the command, on each of the four databases).
- *A large file is cut on its way to a bucket*, by a kill or at the stop's deadline. A file of more than 8 MB is sent
  in parts, and what the store has of them can stay there as an unfinished upload, which no listing of files shows
  and a storage service charges for. Nothing in this package removes it: **that is the bucket's own to do, and the
  operator's to see to** (`tests/waits/stops.py` leaves one in the test store, on the three servers).
  MinIO removes such an upload by itself a day after it began, and refuses a rule for it. Amazon S3 keeps it until a
  rule of the bucket's says otherwise: in the bucket's lifecycle rules, one that deletes incomplete multipart uploads
  after a day (`AbortIncompleteMultipartUpload`, `DaysAfterInitiation: 1`). For another service, look for the same in
  its documentation. What is there now is listed, and removed one by one, with Amazon's own tool:

  ```sh
  aws s3api list-multipart-uploads --bucket my-bucket
  aws s3api abort-multipart-upload --bucket my-bucket --key <Key> --upload-id <UploadId>
  ```

  (Both commands, and MinIO's own removal with its day set to twenty seconds, were run against MinIO; Amazon's rule was
  not run.)

**`media:leftovers` lists the records of uploads that were never finished, and removes them.**

```sh
cargo run -- media:leftovers            # each one's key, its age, its size, and where its file lies
cargo run -- media:leftovers --delete   # the same list, and then they are removed; the worker takes their files away
```

It names each record in Spatie's table of a file of this library that no item belongs to and that is older than a day,
which no upload on its way is. Without `--delete` it changes nothing. It can run beside the site. Run it by hand, after
a copy was killed or the database went away, and not with `--delete` on a schedule: it removes files, and whoever reads
its list first is the only one who looks at them.

- *It removes a hundred at most by itself.* Where the table of items was emptied, or put back from an older backup, the
  library's own files look just like this. So where it finds more than a hundred, or the library has no item at all,
  it removes none, says how many there are, and ends with 1. Whoever has looked gives the number:
  `media:leftovers --delete --at-most 5000`. It can't tell when a hundred or fewer are missing: after such a backup was
  put back, read the list before it runs with `--delete` again.
- *It asks again before it removes*: for the item and for the age, in a transaction that holds the record. An item that
  arrives meanwhile keeps its record, and two runs at once remove a record once (`tests/waits/waits.py`, on the three
  servers). One that can't be removed is named and keeps none of the others, and the run ends with 1.
- *It leaves alone what isn't this library's.* If a model of the application's own is called `media_item` as well, its
  files stay where they are in a collection of another name, or where the owner's key is below 2^30: the keys that
  this library makes for its files are random numbers of 62 bits.
- *It finds no file that no record names*: one whose copy was killed while the file was being stored, one the store
  would not let go of to the last try, and a size whose worker was killed. Spatie's `media-library:clean` finds those,
  once the library's files have a folder of their own, and only with the site and its workers stopped ("Files that no
  record names", below). An unfinished upload of a large file is the bucket's own to remove.

No page and no upload runs a statement for it, and it asks the store nothing. It reads a thousand records at a time, in
two statements: 100,000 files took a second or less, and less than 45 MB of memory (a release build on an M2 Max, on
each of the four databases).

**It is a look, and it holds nothing.** The person's own row is read and not locked, so no request of theirs, and
nobody else's, waits for a change of theirs: while one person's file of nine megabytes was nine seconds on its way
to a store made slow, and fourteen small changes of the same person arrived, another author's upload, an editor's
page, an editor's save and a stranger's sign-in page were each answered in 0.04 s or less, as fast as with
nothing on its way (`tests/waits/slow.py`, on the three servers, with the example site built for development on an
M2 Max; the test asks for under three seconds, and that each was answered while the file was still on its way). A
save and a deletion ask inside a transaction that has read before: on MySQL and MariaDB such a transaction answers
every question as things stood at its first reading, which for both comes once the rows are held, so what became
of the person while the change waited for a row is seen on all three, and what becomes of them in the moment
between that reading and the commit is seen by their next request.

What is not noticed on any of them: **a session that was ended while the change was on its way, where the admin
can't ask the session's store.** It asks for `SESSION_DRIVER=database`. With `redis`, `memory` or a
driver of the application's own the framework gives no way to ask, and such a change goes through, for as long as its
request may take: thirty seconds, and an upload's five minutes; the next
request of that session is turned away as usual. Sessions kept in a cookie can't be ended by the server at all,
and one kept in a file comes back when a request that was on its way ends,
which is why the admin doesn't run on either unless told to run on the first.

**What a change holds, and whom it can make wait.** A save holds the file's row, and Spatie's row for the file when
the title changed. A deletion holds the rows of the files it deletes, and Spatie's rows for them. An upload holds no
row of the library's: Spatie's library holds the record it writes, which nobody else knows of, while the file is
written. So a change waits for another change of the same file, and for nothing else; nothing slow is done while a row
of an existing file is held, since only an upload writes to the store.
Every row is held by its own key, and on MySQL and MariaDB by a statement that names that one key: those two hold each
row that a statement which holds or deletes looks at, whether or not it is one of the rows named, and which rows it
looks at is the server's choice. Asked for Spatie's rows by their owner, MariaDB walked that whole table; asked to
delete most of a library's files by their keys in one statement (120 of 130), both read every row. Either way the
change then waited for the row of an upload whose file was still on its way to a store made slow, with every row it
had passed held: an editor's deletion waited until that file was written, and on MySQL every other save waited with
it. A statement that names one key looks at one row, so there each row has a statement of its own (two more for each
file of a deletion); PostgreSQL holds only the rows a statement answers with, and one statement names them all.
`tests/waits/slow.py` sends a save of a title, a deletion of one file and a deletion of sixty beside an upload on its
way, on the three servers, and none waits for it; `tests/queries.rs` holds every statement of a save and of a deletion
that holds rows to naming them by their key, one key each on those two. Whether a file is the person's to change is
settled before any of its rows is held, by what the request arrived with: a save or a deletion that is refused for
that holds nothing, and nobody waits for it (`tests/waits/waits.py` holds the rows such a change would need and finds
it refused at once, on the three servers; `tests/queries.rs`: no statement of it holds a row). Through the admin's
screens a save is refused by the reading of the file for its form, which comes first; the library's own refusal behind
it is asked with nothing in front, by a save handed straight to the library: it runs four queries on every database,
none of which holds a row or reads the person again (`tests/queries.rs`, in the quick check). The right is then
asked once more behind the rows.

**One person has two changes on their way in a copy; a third is refused at the door.** A change that waits for a
row another change holds keeps one of the copy's connections of the database while it waits (ten a copy, unless
the application set another). Nothing slow is done while the library holds a row, so the wait for another change of its
is as long as that change: at the most a deletion of two hundred files, the most one request names, which is a second or a few. One person
could send that deletion and, beside it, many saves of the files it deletes: those saves waited for it, nine of them
took every connection the copy had left, and everyone else's requests waited until the deletion was done. So each
copy counts the changes each person has on their way: a save, a deletion, and each change on the Media Settings
screen, counted when it arrives and before anything is asked of the database for it. Two may be on their way at
once. A third is answered at once, as a form or an action that is refused, with the words "two other changes of
yours are still on their way", and it holds nothing. The count is given back when a change ends, however it ends:
done, refused, failed, or with its sender gone. It is kept in the running application and nowhere else, since what
it protects is that copy's own connections; who can fill a person's two is that person, for themselves.

**All people's changes go in turn with what other packages change, and none waits for longer than eight seconds.** What
holds a file's row may be the application's own, such as an import, and may hold it for minutes. Five people who each
saved such a file twice once took every connection the copy has, and no page was answered until the import let go. So a
save and a deletion are made with the admin's `access.tried_within`: of a pool of ten, seven of them at the most, together
with the saves of other packages, hold a connection, and the next waits for its turn without one. A change has eight
seconds from the moment it has its turn, a deletion one more for every twenty of its files, and what is left of its
request's thirty in any case. The database's server is told the same and ends what is left a second later. The person is
then told "Nothing was saved: the database did not finish it in time. Try again in a moment.", or the same of a
deletion. An upload is counted while its file is on its way to the store, with the connection it holds there: four at the
most of a pool of ten (the admin's README, "Files" and the table beside `DB_MAX_CONNECTIONS`). `tests/waits/waits.py` has six people press
Update twice each on files whose rows it holds, on the three servers: seven wait at the most, a stranger's sign-in page, an
administrator's screens and a sign-out are answered meanwhile, and the twelve are told so while the rows are held still.
The changes on the Media Settings screen go the same way: an administrator's two are counted at their door, and each has
its turn and eight seconds.

`tests/waits/waits.py` asks it on the three servers: an author's deletion of two hundred files is kept on its way,
and twelve saves of those files arrive from the same author. Eleven are refused at the door, one waits for a row, so
the author has two connections out; an editor's page, a stranger's sign-in page, another author's save and another
author's upload are answered meanwhile in under a tenth of a second on each of the three (0.01 to 0.07 s in the runs
that were kept, where they take 0.01 to 0.02 s alone; the example site built for development, on an M2 Max busy
with other work). With the count taken out, the same test found ten statements waiting on PostgreSQL and the
editor's page answered after 21.9 s, when the deletion had been let go. What honest people lose: someone who sends
a third change while two of their own are still running, from a second window or by clicking three rows' "Delete
permanently" in a row, is told to send it again.

Two changes of the same files wait for each other and meet in no deadlock. Where the database ends a change to
break one all the same (another program of the application that holds the same rows in another order; the places
between rows that MySQL and MariaDB hold beside the rows), or for a serialization failure, the library runs it
again from the start, up to five times (`Access::tried_within` of the admin's), and all its tries together have the
change's time: `tests/waits/waits.py` makes such a deadlock with a second connection on
each of the three servers, for a save, and the save that was ended is answered as saved. An upload holds no row of
the library's while it waits for one, so the two holds that ended an upload on MySQL and MariaDB end nothing now
(the same test), and its file is never written a second time: only the short transaction of its item is run again.

**A wait that the database itself ends is not run again.** The database waits for a row as long as
whoever runs it lets it, and no longer than the change has: `innodb_lock_wait_timeout` on MySQL and MariaDB (fifty
seconds as they come), `lock_timeout` on PostgreSQL. SQLite has one writer at a time, and a change that has not begun goes on
waiting for it, however short the connection's own busy timeout. When the wait is given up (1205, 55P03, SQLite's busy), the change
ends there, with nothing changed, and the person is told in the form their address answers a refusal: a save's
form comes back with what was typed and "Nothing was saved: this file is being changed by someone else just now.
Try again in a moment."; a deletion says the same where the list stands, which keeps what is ticked, and a change of
the storages says it as its notice. To a program that asks for a deletion as JSON the answer is a `409`, or a `504`
where time ran out, with these words as its `message` and `nothing_changed`. Until 0.1 it was sent to the list with a `302`, as
after a deletion that was made. The log has one line of it, with who asked, which files, and what ended it: a warning, or an
error where time ran out.
A database can also limit how long one statement takes, a wait included: `statement_timeout` on PostgreSQL (57014),
`max_statement_time` on MariaDB (1969), and `max_execution_time` on MySQL (3024), which ends a reading and so a
save at its first statement. The statement may have waited for someone, or the database was slow, and it doesn't
say which, so the words are "Nothing was saved: the database did not finish it in time. Try again in a moment.",
and it is not run again either. `tests/waits/waits.py` sets
each limit to two seconds on each of the three servers and holds a file's row from a second connection: a save and
a deletion are each answered after one wait, with those words, and nothing is changed; `tests/waits/places.py`
asks the same of each change of the storages. Two limits end in the error page, with nothing changed.
PostgreSQL's `transaction_timeout` closes the connection, and the library can't tell that from a connection that was
lost. And on SQLite with the sessions in the database, a writer that is held for longer than the change's eight seconds and one
busy timeout more (thirteen seconds as it comes) lets the library say its words and then has the framework's own saving of the session fail.
(Run again as a deadlock is, a save and a deletion were answered
with the error page after five waits: ten seconds on MariaDB with the limit at two, which is four minutes at that
server's own fifty.)

**A deleted user's files go to whoever they are given to, or stay in the library.** An item keeps the key of the user
who uploaded it. The page that asks once more before a user is deleted says how many files are theirs, and somebody else
can be given them there, with the posts and whatever else the installed packages keep: they are that person's uploads from
then on, to edit and to delete. A file that is still on its way when its sender is deleted is refused at its end, as from
anybody who is gone; one that is stored in the very moment of the deletion can stay behind with nobody.

Files that are given to nobody are still there, shown without a name, for whoever may edit and delete other people's
files. Where an application's users table gives a deleted user's key to the next new user (a SQLite table made
without `AUTOINCREMENT` does), the new user is taken for the uploader of those files. Give a user's files to somebody,
delete them, or keep their key from being given out again.

## What the library takes

A list of types, and nothing that isn't on it:

| | Endings |
| --- | --- |
| Pictures | `jpg`, `jpeg`, `png`, `gif`, `webp` |
| Documents | `pdf`, `doc`, `docx`, `odt`, `ppt`, `pptx`, `ppsx`, `odp` |
| Spreadsheets | `xls`, `xlsx`, `ods` |
| Audio | `mp3`, `m4a`, `ogg`, `oga`, `wav`, `flac` |
| Video | `mp4`, `m4v`, `mov`, `webm`, `ogv` |

No SVG, no HTML, no XML, no script, no style sheet and no plain text: what a browser runs, and what can't be told
from it, is not on the list. A plain ZIP is not on it either. The newer office documents (`docx`, `xlsx`, `pptx`,
`ppsx`, `odt`, `ods`, `odp`) are ZIP archives by design: see point 3.

A file is taken when all of this holds, asked in this order before Spatie's library sees the file:

1. **Its name is a name with one ending, and the ending is on the list.** A name with a second ending before the last
   (`shell.php.jpg`, `page.html.png`, `photo.jpg.png`) is refused. `report.v2.pdf` is not: `v2` is the ending of
   nothing.
2. **It is not empty and no larger than the largest file taken** (`MEDIA_MAX_FILE_SIZE`, Spatie's setting: 10 MB
   unless set). The admin reads no more of a request than that and a little for the form around it, and reads nothing
   at all of an upload from someone who may not upload.
3. **Its content is the type its ending stands for.** The content is read, not the type a browser claimed. A
   picture named as another kind of picture is refused too. An office document that is a ZIP must be laid out as
   that kind of document: the part that names its parts' types and its main part (`word/document.xml`,
   `xl/workbook.xml`, `ppt/presentation.xml`), or, for OpenDocument, a first entry named `mimetype`, stored as it
   is, that holds exactly the type. What else such an archive holds is not looked at. The older documents (`doc`,
   `xls`, `ppt`) are compound files, and one is known by the class its program wrote on it, Word's, Excel's or
   PowerPoint's, which is what its first bytes are read as: the streams such a file holds are not looked at, and
   a document that a program wrote without that class is refused.
4. **A picture can be read as that kind of picture**, by its header and by its structure. It has no more pixels than
   `MEDIA_MAX_PIXELS`, nor a side longer than 32,768, and decoded it takes no more than four bytes for each of
   those pixels: a picture of 16 bits a channel takes twice what one of 8 does, so it is taken up to half the
   pixels. The header is what is read. A picture whose header is true and whose data no decoder makes a picture
   of is taken, stored and shown as it is, and gets no sizes.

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
  not only its first bytes. A picture that is also something else after its end is not refused: it is stored as the
  picture alone. A JPEG, a PNG, a WebP or a GIF with something appended after its end (an archive, a page) is stored
  up to its end. A JPEG whose end can't be found is refused: one that was cut short, or in which a part after the
  first scan says it is longer than what is left of the file, so that an end mark, a page or an archive behind it
  could not be told from the picture. A JPEG, a PNG or a WebP is written again from the parts on a list (below), so a comment or a part of
  some program's own is left out. The parts that are kept are kept as they are, and what they hold is not read: a
  colour profile, a table and the picture's own data can each carry bytes that are no part of the picture. A PDF, a
  sound or a film is checked by its beginning, an office document by its layout, and each is stored as it was. Such
  a file can hold anything further in. It is served under its own type, which no current browser reads as a page.
  The one way it could run is a page that names it as a script, on a site whose own content security policy allows
  scripts from where the library's files are served.
- **So don't allow scripts from the library's address.** The admin's own policy names that address for pictures, in
  `img-src` alone. On a local disk the framework serves each file with `X-Content-Type-Options: nosniff` and a
  sandbox. On a bucket nothing sets those: put a content delivery network in front that adds `nosniff`, and serve the
  library from a host name of its own, not from the site's.
- **A PDF or an office document is whatever its author made it.** The library says nothing about macros or links
  inside. WordPress takes the same files.
- **Whoever may upload can publish.** A file has a public address the moment it is stored, whether or not anything
  links to it, and the address is as hard to guess as a random UUID, not secret. `upload_files` is a right to put
  files on the site's public storage.

## What is stored of a picture

A JPEG, a PNG or a WebP is taken apart into its segments and written again **without decoding the picture**: the
stored picture is, pixel for pixel, the one that was sent. What is written is a list of parts for each kind, and a
part that is not on the list is left out:

- **A JPEG**: of the segments before its first scan, the frame's header, the tables (Huffman, arithmetic,
  quantisation), the restart interval and the scan's header are kept; so is a colour profile, and the plain header
  (`JFIF`) and Adobe's record of the colours, each written as its fixed fields alone. Left out are a camera's record
  (EXIF: where the photo was taken, when, with which camera, and the small copies of the uncropped original it can
  hold), the plain header's own thumbnail, an editing program's notes (XMP, IPTC, Photoshop's block), comments, and
  every segment with another mark. From the first scan to the mark that ends the picture, the file is kept as it
  is: what lies between the scans of a progressive picture is not sorted.
- **A PNG**: the header, the palette, the picture's data, what shows through, the colour chunks a browser draws by
  (`gAMA`, `cHRM`, `sRGB`, `iCCP`, `cICP`, `mDCV`, `cLLI`), `pHYs` and the chunks of an animation are kept. Text
  chunks, time stamps, the camera's record and every other chunk are left out, `hIST`, `sBIT` and `bKGD` among them.
  The colour profile (`iCCP`) is kept when it inflates to no more than 4 MB: it is stored deflated, and a few hundred
  kilobytes can say they are hundreds of megabytes, which whoever opens the picture would inflate. The largest
  profile among those Adobe's and Apple's programs install is 2 MB; one over 4 MB, or one that doesn't inflate, is
  left out, and the picture is taken without it. A picture has one profile: the first is looked at, and every
  further `iCCP` chunk is left out unread, since each would be inflated to learn its size and a file of 10 MB can
  hold 2,400 of them.
- **A WebP**: the picture, what shows through, a colour profile and the chunks of an animation are kept.
- **What follows the picture's end is left out**, for these three and for a GIF: the few seconds of film a phone's
  motion photo carries, the second picture of a photo for bright screens (an "HDR" gain map), an archive, a page.

A part that is kept is kept as it is. What a colour profile, a table or the picture's data holds is not read.

Kept, because a browser draws the picture by them: **the colour profile** and **which way up the picture is**. The
orientation is the one thing kept of a camera's record, written as a new record of that one number, so a photo taken
with the phone on its side is still drawn upright.

This is done with [`img-parts`](https://crates.io/crates/img-parts), and the picture's header is read with the `image`
crate. The library has no parser of its own for a camera's record. One thing it reads itself: where a JPEG's picture
ends. `img-parts` keeps a JPEG's scans and whatever follows them as one piece, so the library walks JPEG's own
outermost marks through that piece, to the one that ends the picture, and cuts there. A JPEG in which the walk
finds no such mark is refused: it was cut short, or a part of it says it is longer than what is left of the file,
and nothing then says where the picture stops. The refusal says to open it in a picture program and save it again.

What follows from it, and what is not done:

- **A photo with a second picture after it is stored as its first.** The stored photo is the ordinary one, as every
  other program shows it.
- **A JPEG the decoder doesn't read is refused or gets no sizes.** One with arithmetic coding is refused: its header
  can't be read. One of twelve bits a sample is taken, stored and shown as it is, and gets no sizes. Baseline,
  progressive, lossless and four-channel (CMYK) JPEGs are stored and resized (`tests/pictures.rs`, on files written
  by libjpeg-turbo and ImageMagick).
- **A GIF** is stored as it was sent, up to the mark that ends it. It can carry a comment and an editing program's
  notes, though not a camera's record.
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

"Add Media" offers the sizes of a picture that was just uploaded as soon as the worker has made them, while the dialog stands
open: for an hour after the upload the library says which are still to come, and the dialog asks again for the one picture that
is chosen, eight times in a minute at the most. Each time is two queries of the library's, beside the admin's two. A size that
isn't there after an hour is waited for no more.

Spatie's library makes the sizes **on the queue worker**. They are queued whatever `QUEUE_CONVERSIONS_BY_DEFAULT`
says. Each keeps its picture's format (a PNG stays a PNG, with what shows through it), a JPEG is written at
WordPress's quality of 82, and none is handed to an optimizer.

**A JPEG and a PNG are resized inside the application.** A GIF and a WebP are not: Spatie's library resizes those
with ImageMagick 7, a program outside the application. By default nothing outside the application is ever run, and a
GIF or a WebP is kept as it is and shown as it is at every size. To give them sizes, install ImageMagick 7 (`magick`)
in the worker's image and set `MEDIA_IMAGEMAGICK=true`. Spatie's documentation says to sandbox it: it then runs on
bytes that were uploaded. This package's tests don't run ImageMagick.

With it on, a GIF or a WebP that moves is opened frame by frame, so the pixel limit then counts every frame: each
at the size it says or at the size of the whole picture, whichever is larger, and all of them together are held to
`MEDIA_MAX_PIXELS`. A frame says a size of its own, and nothing in the file holds it to the screen. Spatie's
library starts `magick`, and this package can't bound what that program takes. Give the worker's environment
ImageMagick's own limits: `MAGICK_MEMORY_LIMIT`, `MAGICK_DISK_LIMIT` (its temporary files, in the worker's `/tmp`)
and `MAGICK_TIME_LIMIT`.

ImageMagick writes its work into the worker's temporary folder, and for a GIF that is far more than the file.
Measured with ImageMagick 7.1.1 on the example's stack, the largest GIFs the door takes at the default limit (one
frame of 6324 × 6324, 27 kB; ten frames of 2000 × 2000, 38 kB) took 0.3 and 0.85 GB there.
**The example's `/tmp` of 96 MB is sized for uploads, without ImageMagick**: on it such a GIF gets no sizes and
leaves three failed jobs. A worker that runs ImageMagick needs a temporary folder on a disk, of a gigabyte or
more, and `MAGICK_DISK_LIMIT` set below its size.

A copy looks at four uploads at a time, and further ones wait their turn: each may hold a picture in memory twice
over, so uploads take at most eight times the largest picture of a copy's memory. A picture's file is at most 64 MB
however large `MEDIA_MAX_FILE_SIZE` is set: a film is handed on as a stream, a picture is not.

Two numbers bound an upload, and they are different things. The admin's **places** (`ADMIN_UPLOADS_AT_ONCE`, 4
unless set) are how many uploads may be on their way to a copy, so they are at most what lies in its temporary
folder ("Several copies", below). The library's four **turns** are how many of those are looked at and stored at
the same time, so they are at most what is in its memory. As a copy comes, the two are equal and an upload that
found a place has a turn at once. A site that gives a copy more places has the further uploads wait for a turn
with their files already in the folder, which is what the folder's sum counts. Measured on the example's stack with
eight places: while two people kept two uploads of the largest file each on their way to one copy, a third
person's small upload was answered in 0.04 s at the most (0.01 s alone), and the largest upload itself took up to
a second.

**What a worker's memory has to be.** A worker holds one picture at a time (`--concurrency`, which is 1 unless
set), decoded, and each size is a job of its own that reads the picture again. How much that takes was measured.
Each picture below was uploaded once to a worker container started for it, at the largest the default
`MEDIA_MAX_PIXELS` lets in (6324 × 6324, 40.0 megapixels, unless said), and got its three sizes; the number is the
most memory the container held, as the kernel counted it (`memory.peak`). The build was the example site's image
(`tests/stack/Dockerfile`: Debian, the `stack` profile, `opt-level = 1`), in Docker Desktop on an Apple M2 Max
(linux/arm64), on 23 December 2026. The pictures were of one colour, a few hundred kilobytes each.

| Picture | Most memory |
| --- | --- |
| none: a worker that waits | 14 MB |
| PNG, 8-bit grey | 148 MB |
| PNG, 8-bit colour, interlaced or not | 227 MB |
| PNG, 8-bit colour with what shows through; a palette with it; 16-bit grey with it | 266 MB |
| PNG, 16-bit colour, 5163 × 5163 (26.7 megapixels: the most taken at six bytes a pixel) | 250 MB |
| PNG, 16-bit colour with what shows through, 6324 × 3162 (20.0 megapixels: the most at eight) | 217 MB |
| each of the last three, with a record that says the camera was on its side | 318 MB |
| JPEG, baseline, of three or of four channels | 229 MB |
| JPEG, progressive, of three channels, two of them at half size (as most programs write a photo) | 243 MB |
| JPEG, progressive, of three channels at full size | 360 MB |
| JPEG, progressive, of four channels (CMYK), two of them at half size | 320 MB |
| JPEG, progressive, of four channels at full size, upright or on its side | 435 MB |
| a worker that goes on working: the four heaviest kinds and a small picture in turn, eight times over | 465 MB |

The heaviest picture is a progressive JPEG whose four channels are all at full size: its decoder keeps the numbers
of every block of every channel while it reads the scans. That came to about eleven bytes a pixel. A worker that
has resized such pictures before holds a little more for the next one than a new worker does: over eight turns the
most it held rose to 465 MB in the second turn and stayed there.

What a worker needs is a sum, not one figure: **twelve bytes for each pixel of `MEDIA_MAX_PIXELS`, and half as
much again.** Twelve bytes a pixel is the most that was measured, rounded up: 465 MB for the 40.0 megapixels of
the heaviest kind, on a worker that goes on working.

| `MEDIA_MAX_PIXELS` | 12 bytes a pixel | and half as much again | give a worker |
| --- | --- | --- | --- |
| 40,000,000 (the default) | 480 MB | 720 MB | **768 MB** |
| 64,000,000 (the most the setting is read as) | 768 MB | 1,152 MB | 1,152 MB |
| 20,000,000 | 240 MB | 360 MB | 384 MB |

The first row is measured and held by a test: `tests/stack/compose.yml` holds its worker to 768 MB, and
`./test-all.sh` uploads the three heaviest kinds there and checks that each got its sizes, that the worker was not
killed, and that it took no more than was measured here and a tenth. The other rows are the same sum and were not
measured. A worker held to less than a picture takes is killed by it and, since the job is tried again, killed
again when it is back. Where a worker must be smaller, lower `MEDIA_MAX_PIXELS`. With `--concurrency` above 1, it
is this much for each picture being resized at once. Not in the sum: ImageMagick, when it is switched on, which is
another program's memory and another program's temporary files (above).

`MEDIA_MAX_PIXELS` above 64,000,000 is read as that: Spatie's library decodes no larger picture.

A size that fails for a reason that may pass (the store, the database, a worker that ran out of time) is tried three
times and then lies in `failed_jobs`; the file stays in the library, shown as it is. A picture that can't be decoded
(its header is true and its data is not a picture) ends its job with a warning in the log: it is not tried again,
and nothing is kept in `failed_jobs`.

## Several copies, and where the files are

The package keeps nothing in a process and nothing on a copy's disk. Rows are in the database, files where
`MEDIA_DISK` says, and the work of resizing in the queue.

- **Files go to a bucket**: `MEDIA_DISK=s3`, with the framework's `AWS_BUCKET`, `AWS_DEFAULT_REGION`,
  `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, and for a store that isn't Amazon's `AWS_ENDPOINT` and
  `AWS_USE_PATH_STYLE_ENDPOINT=true`. `AWS_URL` is the address a browser reaches the files at, such as a content
  delivery network's. The framework sends no ACL with a file: the bucket's own policy decides who reads it. Let
  anyone read a file by its address, and nobody list the bucket. A bucket goes with a database server: with the
  rows in SQLite the application does not start with `MEDIA_DISK` on one ("SQLite: files on this server's disk").
- **The local disk** (`public`, the default) is for one server and for development. The framework serves it under
  `/storage`, and the library then names each file by its path alone, whatever host a request claimed.
- **The queue is in the database** (`QUEUE_CONNECTION=database`) or in Redis, where the worker finds it. With `sync`
  there is no worker, and every size is made inside the upload's request, after the file is stored and recorded:
  fine for looking at the screens on a laptop, wrong for a site. When that work fails there, the upload is answered
  as what it is, a file that is in the library, and the failure is a warning in the log.
  From Laravel Rust 0.5 on a job may wait in the database twice: the framework sends a statement once more when the
  connection was lost before its answer came, and the queue's insert is one. A size that is made twice and a file that
  is removed twice are as made and as removed as once, and leave no failed job (`tests/queue.rs`).
- **On MySQL and MariaDB the database is `utf8mb4`.** The library's own table names that character set, so a title,
  a text or a file's name with an emoji is kept there in any database. A table that keeps three bytes a character
  (`utf8mb3`: the application's own, or the queue's) refuses such a character: the upload or the save is then
  refused with that reason, and no item, no record and no file of it is kept. Where it is the library's own table
  that refuses, the file was stored by then: its record is deleted again and the request removes the file itself;
  the sizes that were queued for a picture end with nothing made when the worker takes them.
- **Sessions and the cache are shared too**, as the admin asks.
- **Each copy needs a temporary folder it can write** (`/tmp`, or `TMPDIR`), **of a size that is a sum.** The
  framework writes each upload to a temporary file there as it arrives, and Spatie's library writes a second one
  while it adds a file that isn't a picture; a picture is read into memory instead. Both files are removed when
  the upload is done. The admin lets only so many uploads be on their way to a copy at once
  (`ADMIN_UPLOADS_AT_ONCE`, 4 unless set, and two of them one person's), and each is one file of at most
  `MEDIA_MAX_FILE_SIZE` (10 MB unless set). So the folder holds at most

  > places × the largest file × 2 = 4 × 10 MB × 2 = **80 MB**

  which is what was measured: four people's uploads of a 10 MB PDF, all in one copy at once, held 40,960 kB when
  the bodies had arrived and 81,920 kB at the most, with the files in a bucket and on the local disk alike; four
  pictures of that size held 40,560 kB. `tests/stack/compose.yml` gives each copy 96 MB, and `./test-all.sh` sends
  one person's 24 uploads of 10 MB at once there, then keeps twenty connections up for 25 seconds with such an
  upload each and keeps further ones coming, while someone else uploads files of 3 MB: the folders hold no more
  than the sum, the first person is taken (`201`) or turned away (`429`, or the proxy's `502` in its place: "A
  proxy in front") every time, and the other is taken every time, within the tries the admin's page makes. Raise either setting and the folder has to grow with it. An upload that finds no place is told to
  come back (`429`) at once, with its body unread, and the admin's page sends it again by itself, up to six
  times over half a minute.
  An upload is run to its end even when its sender hangs up, and it keeps its place until then, so a file a copy
  still holds is still counted (`tests/waits/waits.py`). Only someone who may upload can have a copy write to the
  folder: a form with a file in it is read only when a header proves where it comes from, and at the address for
  uploads only for someone who may add to the library.
- **The copies are told who stands in front of them.** Behind a load balancer every request comes from its
  address. The application believes what it says about the visitor only when it is told that address
  (the framework's `trust_proxies`; the example site reads it from `TRUSTED_PROXIES`). Without it every visitor is
  the load balancer: one count of wrong passwords for everyone. So it is where the application says which headers it
  believes (`trust_forwarded_headers`) and leaves out `X-Forwarded-For`. Name the load balancer's own address, not a whole
  network: whoever is believed can say they are any visitor. The example site says at start, in one line of its
  log, whom it believes, as it read the setting. It takes addresses and networks that hold, all of them together,
  no more addresses than a proxy's network can: of IPv4 addresses as many as one `/8` holds, of IPv6 addresses as
  many as one `/16`. The rule is on the sum: it doesn't start with `0.0.0.0/0` or `::/0`, with the two halves
  `0.0.0.0/1,128.0.0.0/1`, with the 256 networks `0.0.0.0/8` to `255.0.0.0/8` or the sixty-four from `64.0.0.0/8`
  up, each of which is no wider than a proxy's, with an IPv6 network that holds every IPv4 address written as an
  IPv6 one (`::/16`, `::ffff:0.0.0.0/95`), nor with an entry that is no address and no network, `*` among them, nor
  with an IPv4 address written inside an IPv6 one, single or as a network (`::ffff:127.0.0.1`): nobody would match
  it, since a sender with an IPv4 address is known by that address, and the message names the spelling to write
  (`site/src/app.rs`, `site/tests/proxies.rs`). An address two entries both hold is counted twice. What an
  honest setting loses: `10.0.0.0/8` is taken alone and not beside another IPv4 entry, so the three private
  ranges together are not taken; name the proxy's own address or its own network.
- **The admin's pages are told where pictures come from.** When the library's files are served from another site
  than the application (a bucket, a content delivery network), the package reads from the disk, as the application
  starts, the address of the folder its files lie in, and names it in the admin's content security policy, for
  pictures and for nothing else. A bucket that is addressed by a path is named with its path, and with the folder
  under it when the disk keeps its files in one (`AWS_PREFIX`): `https://storage.example.com/my-bucket/site/`, not
  `https://storage.example.com`, which is every owner's bucket there. A host of the files' own
  (`https://cdn.example.com`) is named as that site.
  Where the address is one a policy can't name (its host is an IPv6 address or has an underscore in it, its path
  has a character that would end a source), or one that no longer fits beside the sites the application named
  itself (one answer names 1,024 bytes of them), the application starts all the same, and the log says so once,
  as a warning with the admin's reason: `Media: the admin's pages can't be told where the library's pictures come
  from`. Until the disk's public address (`AWS_URL`) is one that can be named, the library's pictures don't show
  in the admin's pages (`tests/address.rs`).

What several copies cost, as Spatie's library works:

- An upload holds one database connection while the file is written to the store, since Spatie's library writes
  the file inside the transaction that records it: Spatie's own, with nothing of this package's around it. On
  PostgreSQL, MySQL and MariaDB that is all there is. The admin counts these connections, and leaves the pages theirs:
  about half of what the pool gives to packages' changes goes to files on their way, four of ten connections, and the next
  file waits for its turn in the copy's temporary folder. In a pool of one or two an upload to a slow store keeps the others
  waiting. **SQLite has one writer, and there that
  transaction is it**: every request that writes would wait until the file is written, and with sessions kept in
  the database that is every request of someone signed in. On the local disk a file is written in milliseconds.
  With a store made to take a megabyte a second and a file of nine, pages of the example site that took 0.01 s
  took 7.8 s, and requests that had waited too long were answered with an error (the example site built for
  development, on an M2 Max, 23 December 2026). **So with SQLite the library keeps its files on this server's
  disk and in no bucket**: "SQLite: files on this server's disk" below.
- A deleted file's row is gone at once, and its files when the worker has run their removal: until then the
  address still answers. The removal is the worker's next job once the one it is doing has ended, however many
  sizes wait (`tests/queue.rs`). It is queued when the deletion has committed. If the queue doesn't take it then,
  the request that deleted the file removes its files itself.
- A deleted file's record travels with its removal: the job holds what Spatie's library knew of the file, its title
  and its paths among it, in the queue's table until the files are gone. A removal that fails five times leaves the
  files where they are and stays in `failed_jobs`, with that record, until that table is pruned
  (`queue:prune-failed`).
- One person's many pictures keep the queue of the sizes busy, and other people's sizes wait behind them, as every
  size waits for the removals and for the application's own work ("Installing"). Their pictures are shown at full
  size meanwhile. A second worker for that queue alone shortens the wait: `queue:work --queue=media-sizes`, beside
  the first.
- Spatie's own console commands (`media-library:clear`, `media-library:clean`, `media-library:regenerate`) come
  along, and work on Spatie's table. They know nothing of the library's own rows. So the package listens for the
  event Spatie's library sends when it has deleted a media, and removes the item that owned it, in the transaction
  that deleted the media: `media-library:clear media_item` empties the library, items and files, and so does an
  application's own call of Spatie's library for one media (`tests/queue.rs`). One moment is not covered: a file that
  is being uploaded while the command runs has its record before it has its item, and **cleared between the two it
  becomes an item with no file**, which the library lists and which can be deleted. Run the command when nobody
  uploads. The library's own deletion removes its items itself and runs the queries it ran before.
  A deletion is a long chain of calls, and a program built without optimisation keeps the most of each on a
  thread's stack: `tests/waits/depth.sh` deletes the most files one request may name, two hundred, and runs the
  command over three hundred, against the site as cargo builds it for development, on each database, with the
  stack a thread usually has and again with three quarters of it. An upload, a save, a deletion, and a storage that is added,
  tested and chosen each run on a thread with five eighths of it (`tests/depth.rs`, `tests/storage.rs`).
- **Files that no record names.** Three things leave one in the store: a copy that is killed while Spatie's library
  stores a file, before the record is kept; a removal that the store refuses to the last try (`failed_jobs` names the
  file until that table is pruned); and a worker that is killed once it has written a size and before it has written
  that down. The last is a file of a picture that is there and well: the next try makes the size again, at a path of
  its own, and nothing names the first one. Spatie's `media-library:clean <disk> --exclusive-prefix <folder>` finds
  such files and removes them. Three things to know before it is run:
  - *It needs a folder that holds the library's files and nothing else, and as the library comes there is none.*
    Each file lies in a folder named for its record's key, at the top of the disk or of the bucket's own folder, and
    the command refuses an empty prefix: it would have to be run for one key at a time. Whoever wants to run it gives
    the library's files a folder, with a path generator of Spatie's own, and best before the first upload:

    ```rust
    use spatie_medialibrary::DefaultPathGenerator;

    providers.add(
        otwdesign_media::service_provider::<User>()
            .path_generator(DefaultPathGenerator { prefix: "library".into() }),
    );
    ```

    `media-library:clean public --exclusive-prefix library --force` then goes over all of them. The disk is named as
    Spatie's table names it: `public`, `s3`, or `media-storage-3` for a bucket that was added on the Media Settings
    screen, with its key. A file that was stored before that line stays where it is and is shown from there, and the
    command doesn't look at it.
  - *It doesn't ask how old a file is.* **Run while a file is being uploaded, it removes that file, and the upload is
    answered as done all the same**: the library then has an item with no file. So stop the site and its workers
    first, and run it with `--dry-run`, which lists what would be removed and removes nothing.
  - *It reads every record of the table and asks the store for every file below the folder.* For 100,000 files the
    records alone took between 0.3 and 1.6 seconds and up to 83 MB of memory (a release build on an M2 Max, SQLite
    and the three servers), and a storage service names a thousand files an answer.

  `tests/kept.rs` runs it over a folder with all of these in it, and beside an upload; `tests/waits/stops.py` kills a
  copy and a worker at those two moments. What a killed copy leaves with Spatie's record of it, and the unfinished
  upload of a large file, are no such files: see "What becomes of a file whose upload is not kept". Told to stop, a
  copy finishes what it is doing first, within the stop's own time.

## Where the files are kept

A new installation keeps its files where the environment says (`MEDIA_DISK` and the framework's `AWS_…`), and goes
on doing so until an administrator chooses a place on the **Media Settings** screen. (With the site's database in
SQLite that place is this server's disk, by the environment and on the screen: "SQLite: files on this server's
disk", below.) From then on the screen
decides, in every copy of the application and in every worker at once: what was chosen is in the database, each
request and each job reads it there, and nothing of it is kept in a file or in a process.

The screen is a list of places:

- **As the server is set up**: the disk the environment names.
- **This server's disk**: the framework's `public` disk.
- **Each bucket that was added**, with its folder, the address its files are served from, and how many files it holds.

The list says which place new files go to and since when. Under each row: **Store new files here**, **Test
connection**, and **Remove**. To go back to what the environment says, choose "Store new files here" on the first
row.

- **Remove is for a bucket that holds nothing.** A place that ever took new files may hold files, an upload that read it
  as the place may still be on its way, and the removal of a deleted file may still wait in the queue, with nothing
  else that knows the bucket's keys. Whether a place ever took new files is what its row says, written in the change
  that chose it, and no time undoes it. The one thing that does is `media:move … --remove-old`: once it has moved
  every file away, no record names the place, its folder is empty, and new files went there more than an hour ago,
  its row says that it is free ("Moving the files to another storage"). The action is under every row, since the
  admin draws a list's actions for all its rows alike: for a place that isn't free it answers with this reason and
  removes nothing.
- **This server's disk is chosen on its own screen**, by a box that says what choosing it means: on a site that
  runs as several copies, or in a container whose disk can't be written or is not kept, a file stored there is not
  found by the other copies and is lost with the container. "Store new files here" under its row chooses nothing
  and says where to go. The choice is refused when a small file can't be written to the disk and removed again at
  that moment.
- **The library keeps at most twelve places**, and each bucket and folder once: the table has a column that says
  what a place is (the service's address, the bucket and the folder, in lowercase), and lets no two rows say the
  same, whatever writes them. Two folders that differ only in capitals are one place.
- **Every change of the places goes one after the other.** A change holds every place first, in the order of their
  keys, reads them again behind that hold, and asks again who is asking. Nothing slow is done under the hold: a
  bucket is tested, and this server's disk tried, before it. `tests/waits/places.py` asks it on the three servers:
  the same bucket added by two administrators at the same moment is one place, twenty times; a change whose
  sender lost the right to the screen while it waited is refused, for each change there is; a twelfth place added
  while another is being added is refused.

### SQLite: files on this server's disk

Every database the framework runs on is supported: PostgreSQL, MySQL (the framework asks for 8.0.19), MariaDB (for
10.6: its `upsert` fails on an earlier one) and SQLite. One pairing is not:
**with its rows in SQLite the library keeps no file in a bucket.** A bucket is for a site that runs as several
copies; SQLite is one server's file and lets one writer in at a time; and the library's file is written inside a
database transaction (Spatie's), so every request that writes would wait for each file's way to the bucket, and
fail when the bucket is slow. SQLite with the files on this server's disk works as before. What decides is what
is true, not a name: the database is the driver of the connection the library's rows are written on, whatever the
connection is called, and a bucket is what the disk for new files is by the application's own configuration of it
(a local disk is none; an S3 or a Laravel Cloud disk is one; a disk that reads through to another is what the disk
that takes its writes is), or, where the application has a `DiskProvider` of its own, by the disk that provider
answers with.

- **The application does not start** with SQLite and `MEDIA_DISK` or `MEDIA_CONVERSIONS_DISK` on a bucket: the
  server and a worker stop with the reasons above and what to change (set `MEDIA_DISK` to a disk of this server,
  such as `public`, or run the site on PostgreSQL, MySQL or MariaDB). The commands that put a site right still
  run: `migrate` and its relatives, `key:generate`, `admin:install`, `list`, `help`. The framework starts a
  package before it knows which command it was started for and gives it nothing to ask, so the package reads the
  process's first argument: only one of those commands, to the letter, as the first argument, is let through
  (`site/tests/start.rs` starts the example site each way). An application's own `DiskProvider` is not asked at
  start, since it may answer for a request; each upload asks it.
- **Every upload asks again**, of what is true when it arrives: the same question, by the same function. That is
  what holds for a site that was **moved to SQLite with a bucket chosen on the Media Settings screen**. Such a site
  starts, since nothing of the saved places is read at start. Its uploads are refused, `422` in the upload's own
  JSON: whoever holds `manage_media_settings` is told why and to choose this server's disk, everyone else that the
  library's storage can't be used at the moment and that an administrator has to look. Files that already lie in
  the bucket are still listed, opened, edited and deleted.
- **The Media Settings screen on SQLite** says so in its first row, with the reasons, and at each bucket's row
  ("None: the site's database is SQLite", or, for one that was chosen before, "Chosen, and no file is stored").
  It has no "Add Storage" and no form for a bucket, and the route that takes one answers `404`. "Store new files
  here" under a bucket is refused at its route with the reason; the action is under every row, since the admin
  draws a list's actions for all its rows alike. This server's disk is chosen on its own screen, as everywhere.
  "Test connection" and a saved bucket's own form (its keys, its public address) stay: old files are served from
  it, and deleted from it. Under the first row, which is no storage, it says so.
- A deletion of a file that lies in a bucket, on SQLite, removes the items' rows in its transaction and the files
  afterwards: by the worker, or, with the `sync` queue, once the transaction is kept.

`tests/sqlite.rs` asks all of it on SQLite, in the quick check, and the part about files that lie in a bucket in
the whole script, against the test store.

**Add Storage** adds a bucket: the service (Amazon S3, or another service that speaks S3), the bucket, the region, the
service's address for one that isn't Amazon's, whether the bucket is part of the path, a folder inside the bucket,
the public address (what browsers load the bucket from when it isn't the bucket's own, such as a content delivery
network; the folder is added to it), the access key ID and the secret access key.

- **A bucket is saved only when a test of exactly what is being saved passes.** A small file is written under the
  folder with the keys, read back with them, read once more with no key at the address browsers will load it from,
  and deleted. The form says which step failed, in its own words; nothing the service answered is shown. "Test
  connection" runs the same test for a saved bucket, and so does "Store new files here" before it chooses one.
  The steps end within twelve seconds together, each within five, and the removal of the test's file then has six
  seconds of its own, also after a step was cut: a service that takes the file and answers nothing more, and one
  that answers each request after four and a half seconds, are told "took too long" by the screen, well inside the
  thirty seconds a request has, and the test's file is removed (`tests/storage.rs`, against such services).
- **The files have to be readable by everyone at the address they are served from**: either everyone may read the
  bucket, or its folder, or a public address in front of it serves it to everyone. For a bucket that nobody may read
  without a key there is the tick "Files are private" ("Private buckets", below), and the third step says so.
- **The key needs five rights**, here with Amazon's names and for a bucket called `my-files`, and so does the key of a bucket
  that the environment names: `s3:PutObject`, `s3:GetObject`, `s3:DeleteObject` and `s3:AbortMultipartUpload` for
  `arn:aws:s3:::my-files/*`, and `s3:ListBucket` for `arn:aws:s3:::my-files`. Without the last one uploads work all the same,
  but a service then answers "not allowed" and not "not there" for a file that is missing, and a storage whose files were moved
  away can't be removed: nobody can see that it is empty ("Moving the files to another storage").
- **The keys are kept encrypted with the application's key** (`APP_KEY`), by the framework's own encryption, bound
  to the bucket they were saved for. The secret is never sent to a browser again: the form shows that a key is
  saved, by the last four characters of its ID, and leaving both boxes empty keeps it. The secret is in no line of
  the log, the storage client's own included, at any level. The access key's ID is in none of this package's lines;
  the storage client names it in its own lines at debug level, as it does for a bucket of the environment's.
- **When `APP_KEY` changes, the saved keys can't be read** (unless the old key is in the framework's
  `APP_PREVIOUS_KEYS`). The screen says so and asks for them again. Until then the files of that bucket are still
  listed and served, since an address needs no key. An upload to it is refused. And so is the deletion of a file
  kept in it, on every queue: a deletion asks first, inside its change and before any row goes, whether the keys
  of each file's place can be read, and when they can't nothing is deleted. Gone from the library, the file would
  stay at its address with nothing left that could remove it.
- **Who is told why.** Someone who may not see the Media Settings screen is told that the library's storage can't
  be used at the moment and that an administrator has to look. Why (that the application's key was changed, that an
  address no longer leads to the internet) says something of the server, and is told to whoever holds the screen's
  capability, and to the log, with who was refused.
- **A file whose place is no longer in the table**, as after a row deleted by hand or a dump restored in part, is
  listed with its title and its name and without its file, and says that its storage is no longer there. It takes no
  page from anyone: the grid, the table, the chooser and the file's own screen answer as ever, with every other
  file. It can be deleted from the library; nothing here can reach its file, which stays at its address, and both
  the answer and the log say so. A file is listed so too when its place's row is there and no address can be
  written of it: a public address that is none, or a bucket put in front of the host of a service whoever runs the
  site named, whose address would name a host nobody named. It says then that its storage can't be used at the moment,
  and so does one in a place whose row the program can't read (a row with no date, a text where a yes or no belongs).
  Such a row is said in the list of places and in the log; until it is put right in the database no file is stored
  anywhere, no place is changed and `media:move` moves nothing, since that row may be the one that says where new files go.
  Whoever removes such a row removes the keys of that storage with it. Where `migrate` hasn't run since an upgrade, it is
  none of the rows, and both say that instead: "Upgrading from 0.2".
- **Each file stays where it was stored.** Choosing another place changes where new files go and moves nothing.
  Each item records the place that holds its file, and Spatie's library records the file under a disk named for
  that place (`media-storage-7`), through its own `DiskProvider`: no row of Spatie's is written by hand. Which
  bucket a place is can't be changed on its form: another bucket is another place. Its keys, its public address
  and how it is addressed can.
- **The forms and every change ask for the password again**, as Users and Roles do. The list does not: it is shown
  to an administrator's open session, with each place's service and bucket, its folder, the address its files are
  served from, how many files it holds and since when, and with no key and no part of one. Typing the password
  again does not stop someone who has the password: whoever holds an administrator's password can add a bucket of
  their own and send every new file to it, or put an address of their own in front of a saved one. What is left
  of it is a line in the log for every change of the places, at the level of a warning, which every log keeps: who
  made it, which place, and the address its files are served from now. A second step at sign-in is the
  application's to add, as the admin's README says.
- **A storage service is trusted like the database.** The storage client is the framework's. It reads what a
  service answers, an error and a success alike, whole into memory, bounded by time and by no size, and tries a
  request up to three times (the defaults of Amazon's own library; `AWS_MAX_ATTEMPTS` in the environment of the
  whole process changes the number for every bucket). A package can't put a limit under it. So a storage service
  that an administrator adds can make a copy use memory without bound while it answers: a service is added only if
  it is trusted as the database is, and the container's memory limit is what ends it. The form on which a bucket is
  added says so. What the package does on its side is a bound on time and nothing more: each step of the
  connection test ends with the time of one attempt, five seconds, whatever the client would try next (it was
  three attempts of eight). A service that sends fast fills that time all the same. Measured on the example site
  built for development, against a stand-in on the same machine that answers a write with an error and a body
  without end, held to 1 GB an answer: adding such a bucket took the copy from 53 MB to 2,215 MB in 3.9 s (three
  attempts, which all fit the five seconds), and to 2,143 MB with `AWS_MAX_ATTEMPTS=1` in the environment (one
  attempt); an author's upload of a file of 2 kB to a saved place whose service had turned so took it from 70 MB to
  2,435 MB in 5 s (three writes and three removals, 700 MB an answer). The memory was not given back.
- **Without the framework's `s3` feature** in the application's build, the screen says that buckets are not
  supported, and only the two disks can be chosen.
- **An application with a `DiskProvider` of its own** for Spatie's library hands it to the package
  (`service_provider().disk_provider(..)`): a media library has one, and the package's stands in front, asking the
  application's about every disk that isn't one of the screen's places. With a provider set, Spatie's `response()`
  and `attachment()` answer with an error and say to use `response_async()` and `attachment_async()`.

### Private buckets

A bucket can stay closed: nobody opens a file in it without an address that was signed with its key. Tick **Files are
private** when you add it. For a disk of the environment, name it in `MEDIA_PRIVATE_DISKS`, such as `MEDIA_PRIVATE_DISKS=s3`.

**"Private" means that whoever has a file's address can open it.** It doesn't ask who they are. What it gives you is a bucket
that can't be read or listed from outside, and addresses that nobody can guess. It is no place for files that only some
people may open: see "For a few people, or for a few minutes".

- **A private bucket is tested as one.** The test's file has to open at a signed address, and has to be refused without the
  signature. The bucket's folder must not be listed to everyone either. The form says which of these failed. "Test connection" and "Store new
  files here" ask the same again.
- **Whether a bucket is private can't be changed once new files were stored there**: some of them stand in texts by then. To
  make public files private, add a storage that is private and move them there with `media:move`, texts too ("Moving the files to another
  storage").
- **The public address stays empty.** A signature is made for the service's own address, so nothing can stand in front of
  it, and the form refuses one. A disk of the environment that has an address in front (`AWS_URL`) is signed for the
  bucket's own address all the same, and the admin's content policy names that one.
- **Browsers have to reach the service's own address**, since they load the file from there. A service that only your servers
  can reach can't keep private files. Where your own pages have a content policy, name the service's address in it: a
  browser looks at where it is sent on to as well.
- **The access key ID stands in every signed address**, where anybody can read it. The secret never does. Use a key that opens
  this bucket only and may do nothing else.
- **Nobody tests a disk that you name in `MEDIA_PRIVATE_DISKS`**: that its bucket is closed, and can't be listed, is yours to see to.
  Name it before its first file is stored. Texts that already show files of it hold the bucket's own addresses, and those open
  nothing once the bucket is closed.
- **A name in `MEDIA_PRIVATE_DISKS` that is no bucket of the application's stops the start**, and the message says which: a wrong name, a
  folder of this server, a disk that reads through to others, or a storage of the screen. An application with a `DiskProvider` of its own can
  name that provider's disks too. Those aren't known at the start, so a wrong name isn't noticed there.
- **A file and its smaller sizes are private together, or neither is.** Leave `MEDIA_CONVERSIONS_DISK` out, and the sizes lie
  beside their files, or set it to a bucket that `MEDIA_PRIVATE_DISKS` names as well. With one of the two private and the other
  not, the application doesn't start, and the message names both. A storage of the screen takes files and sizes alike. Where an application has a
  `DiskProvider` of its own, each upload asks it: one that keeps the two apart stores nothing, and the log says why.

**Sizes from before.** A picture that was stored while its sizes went to an open disk keeps them there when its own disk is named
in `MEDIA_PRIVATE_DISKS` later, and whoever has the address of one can open it. Run `media:move` without options after you name
a disk: it says at which storage such sizes lie, and prints the three commands that bring them to their files, write the new
addresses into texts and remove the open ones. The same goes for old files that `media:move` left at an open storage. Until
then no size of such a picture is made: the worker's job fails with the reason, `media-library:regenerate` says it, and
`queue:retry all` makes the sizes once the picture was moved. Nothing takes back what somebody has saved meanwhile.

**A size that was being made while its picture was moved** into a private storage is still written at the open one, and the worker
removes it right after. If the worker is killed in between, that size stays in the open and no record names it. Run
`media-library:clean` for the open storage once the move is done: it finds such files ("Files that no record names").

#### An address on this site

A signed address ends, so none is written into a page or a text. A private file is shown with an address on this site:

```
/media/file-57/5d7ba5bb-30d9-4747-ae32-1c8a0fc2dedb/medium/photo-medium.jpg
```

Whoever opens it is sent on to the bucket, at an address that is signed at that moment. In it are the file's number, its
UUID, the size (`full` is the file itself) and its name, and all four have to be right. Everything else is answered `404`, always with
the same page. `otwdesign_media::attachment` and the admin's `Library::for_visitors` give this address too. Like the address of a file on
this server's disk it is a path: in a feed or a mail, put your site's address in front.

- **It lasts as long as the file is there**, wherever the file is moved to, and it is gone at once when the file is deleted. A signed
  address that somebody was given before that opens the file until the worker has removed it from the bucket.
- **Whoever has a signed address can put this one together.** The folder of a file in the bucket is made of the same number and UUID. So a
  signed address that was handed on opens the file for an hour, and what can be read in it opens the file for good.
- **A signed address lasts an hour, and twelve hours for a film or a sound**: a browser reads a film piece by piece at the
  address it began with. A film that is still open after twelve hours stops, and goes on when its page is loaded again.
- **A browser may keep the way there for half an hour** (`Cache-Control: private, max-age=1800`), and a shared cache may not keep it at all. With keys
  that a server is lent for a while, such as a role's at Amazon, nobody may: their end isn't known, and what they signed ends
  with them.
- **A program that asks for the head alone (`HEAD`) sees `403`**, as `curl -I -L`, link checkers and some previews do: this site
  sends it on with a `302` like everyone else, the bucket refuses it there because the address is signed for `GET`, and the
  file opens all the same.
- **No session is read and no cookie is set.** The address is in none of the framework's route groups, and nothing that
  is signed is written to the log, the database or a cache.
- **Where the keys of a bucket can't be read**, since `APP_KEY` was changed, nothing can be signed. The library shows its files
  without an address and says that their storage can't be used at the moment, the address answers `503`, and the log says why.

**What this takes from your own routes** are the addresses that begin with `/media/file-` and have exactly three more parts. Routes
such as `/media/{*path}`, `/media/{a}/{b}/{c}/{d}` and `/{*path}`, a fallback, and files in `public/media` go on answering for
everything else. An address such as `/media/file-abc/x/y/z`, which is no file of the library, is the library's `404` and no longer
yours. A `GET` route of exactly this form can't stand beside it, whatever its parts are called. The application doesn't start then, and none
of its commands runs, `migrate` included: each ends with `the application's routes are invalid` and, below it, the route that is
meant. Give your route another address.

#### For a few people, or for a few minutes

An invoice, or a film that only members may see, doesn't belong in the library, private bucket or not. Keep it with a model of your own through Spatie's
library, on a disk of its own, and hand it out by a route of yours that asks who is there first. The route signs an address for as
long as you say, or sends the file itself:

```rust
let ends = laravel::now().timestamp().as_second().unsigned_abs() + 5 * 60;
let address = library.get_temporary_url(&media, "", ends).await?;
```

`tests/standing.rs` holds what the address on this site answers, on every database, and `tests/private.rs` the rest against a closed
bucket of the test store. `tests/closed.rs` holds that a private file's sizes are private too.

### The address a bucket is reached at

Whoever may type an address the server connects to can aim the server at whatever it can reach: itself, the network
behind it, the address a cloud hands a machine its credentials at. So:

- A service's address and a public address are **`https`, on the port `https` has, with a host written as a name**
  of at least two parts: no number, no `localhost`, no user, no `?`. A bucket's name is letters, digits and hyphens
  (a dot only where the bucket is part of the path), since it is put in front of the host's name.
- **Every address the name stands for has to be the public internet's**, judged by what is known to be public:
  not this machine, a private or shared network, a link-local address (where clouds answer a machine's own
  questions), a documentation or relay range, or an IPv4 address written as an IPv6 one. `MEDIA_STORAGE_INSIDE`
  adds networks of your own that lie in public space, and the admin's `ADMIN_NETWORKS_INSIDE` names them for every
  package at once.
- It is looked up **when a bucket is tested and saved, before each upload, before a deleted file is removed by the
  request itself, and in each job of a worker** (`tests/storage.rs` moves a saved place's name inside and finds a
  removal refused by the request and by the worker, with nothing sent). The test's read of the public address
  connects to the very addresses that were judged, follows no redirect, waits five seconds at most and reads no
  more than the file is long.
- **A name that leads inside and a name that stands for nothing are told the same**, to the letter: it can't be
  used, since it could not be looked up or does not lead to the internet. Which names the server's resolver knows
  is nobody's to learn from the form. Which of the two it was is in the log, at the level of a warning.
- **What this does not hold.** The framework's storage client looks a name up itself each time it connects, and
  takes no address from the package. A name that leads outside when the package asks and inside a moment later is
  connected to. What stands in the way then is `https`: the client checks the certificate for the name, and
  something inside that has no certificate for it is sent nothing and read from never. The client reads a
  service's answer whole, bounded by time (two minutes an attempt for an upload and a worker's job) and not by
  size: see "A storage service is trusted like the database", above. A file read back for a picture's sizes is
  bounded by the largest file. Keep the capability with people you would give the bucket to.
- **A service inside your own network**, such as a MinIO beside the application, is named by whoever runs the
  application, in the environment: `MEDIA_STORAGE_TRUSTED=http://minio:9000`. An administrator can then use
  exactly that scheme, host and port as a service's address or a public address, and nothing else inside. Such a
  service is used with the bucket as part of the path, and in no other way: a bucket in front of its host's name
  would be `bucket.minio`, a host nobody named, so the form refuses that with the reason, and a row that says so
  is used for nothing (`tests/storage.rs`, against a listener: every request names the host that was named).

### The admin's pages and a bucket added while the application runs

The admin's content security policy lets pictures load from the application and from the sites it was told. The
disk the environment names is told to it once, when the application starts (see above). A bucket an administrator
saved is named by the library's own pages, each for its own answer: whenever someone comes to one of the library's
pages (the grid, the table, the upload screen, a file's own screen), or to another screen's form that shows the
library's files, the admin asks the library where its pictures come from, and the library answers with the address
of every saved bucket as the table has them at that moment. Nothing of it is kept in the process and nothing is
read when the application starts: every copy names what the table says when it is asked, a place saved through one
copy is named by the next document from any other, and an address no place has any more is named by no answer. The
dashboard, another screen's list and the sign-in page name nothing of it, and their headers are as long as they
were with no place at all. Someone who may open such a form and may not see the library is told nothing of the
buckets there: the library is not asked for them (`tests/storage.rs`).

- **What it costs**: one query, the reading of the places, for each coming to such a page from elsewhere, by a
  link inside the admin or as a document, also where no bucket is saved: nobody can say "none" without looking.
  With a bucket saved, a coming inside the open page is answered with a load of the page as a document: three
  queries, the admin's two and that one, with nothing of the page run, and then the document. The places are read
  once for a request, so a document of a page that read them to show a file reads nothing more. A page that asks
  for itself (its search, its paging, its links, the redirect after a save) runs what it ran: nobody is asked
  (`tests/queries.rs`, on every database). What the document takes in place of a visit, in three browsers, is
  measured in the admin's README ("Pictures from another site").
- **A document that was loaded elsewhere** keeps the policy it was loaded with, and a browser refuses the pictures
  of a bucket that policy does not name. So no page of the library is drawn in such a document: whoever comes to
  the library from the dashboard, or from any other page of the admin, is given a whole document of it before
  anything is drawn, and no page is drawn and then loaded again. The answer is the framework's own for "load this
  address": `409`, with the address in `X-Inertia-Location`, which the admin's script follows. What waited to be
  said, such as the word of a deletion made on the file's own screen, is on the document. Where no bucket is saved
  such a coming is drawn inside the open page, and so is one whose address, path and query, is longer than 512
  bytes, since it goes back in a header: that page shows no picture of the bucket until it is loaded again.
- **The library asking for itself is drawn where it stands.** The admin knows it by the browser's word of where a
  request comes from (`Referer`): this site's address, as the application was asked at it, with exactly the page's
  path. So a proxy in front has to hand on the address the browser uses, its scheme too, as
  `tests/stack/nginx.conf` does with `Host` and with forwarded headers from an address the copies believe. Where
  the application isn't told that address (it stands behind a front that speaks `https` to the browser and doesn't
  say so, for one), a search, a page of the list and the redirect after a save are documents as well, and nothing
  else changes: the two-copy test sends the library's own search both ways. A page of the library that was open
  before the first bucket was saved goes on being drawn in its old document while it is searched or paged, and
  shows no picture of that bucket until it is loaded again.
- **A place is saved only when its address fits.** One answer names 1,024 bytes of picture sources at the most,
  the admin's own bound, so that the header fits what stands in front of the application. Before a bucket is saved
  or changed, the library asks the admin whether the address its files are served from fits beside every other
  place's; when it doesn't, the form refuses it and says that the address is too long to be named beside the
  others. Twelve places with an address of a bucket and a folder fit; of eleven with a public address of some 280
  characters and a folder of some 185, the third is refused (`tests/storage.rs`). A public address and a folder that
  each fit their box and are longer than 500 characters together are told that.

## Moving the files to another storage

New files go to a storage from the moment it is chosen, and each file stays where it was stored. `media:move` takes the
old ones along: from this server's disk to a bucket, from one bucket to another, and back. The site goes on meanwhile.

```sh
cargo run -- media:move                                         # the storages, by the names the options take
cargo run -- media:move --from public --to s3                   # copy, compare, and show them from there
cargo run -- media:move --from public --to s3 --texts           # which posts still hold the old addresses
cargo run -- media:move --from public --to s3 --texts --replace # write the new ones in their place
cargo run -- media:move --from public --to s3 --remove-old      # remove the old files
```

First choose the new storage on the **Media Settings** screen, or in `MEDIA_DISK` where the environment decides: `--to` has
to be where new files go. A storage that was added on the screen is called `media-storage-` and its number; without
options the command lists them all, with what lies in each. Where `MEDIA_DISK` changes, start the site and the workers anew
first: a copy that still has the old value goes on storing files at the old place, and the command is then run again.

**What it does with each file.** The file and its smaller sizes are read once from the old storage, written to the new
one at the same path, and read again from there, from the first byte to the last. Their length and their SHA-256 have to
be the same. Only then is the record turned over, in one transaction, and the library shows the file from its new place.
The storage's own word that it took a file is not enough. Files are handed on as they arrive, and no list of all files is
kept.

- **It can be stopped, killed and run again at any moment.** What is left to do is what still names the old storage, and
  nothing else has to be remembered. Every file is shown all the while from where its record says, and is there. A run that
  was killed had a claim on the one file it was at: the next run waits for the end of that claim, three minutes at
  most. The clocks of two computers that run it may differ by half a minute.
- **Two runs at once share the work.** Each leaves the file that the other is at alone.
- **Uploads, saves and deletions go on.** A file that is uploaded to the old storage meanwhile is moved as well, a size that
  is made meanwhile is copied too, and whoever deletes a file that is being moved, or was, removes it from both places. An
  upload that is still on its way when the command ends is moved by the next run, and the command says how many there are.
- **What can't be moved is said, with its number, and stays as it is**: a file that is missing at the old storage or can't
  be read, one that the new storage doesn't take, and one that comes back changed. After three failures of a storage in a
  row the command stops, since the rest would fail as well. A size that is missing at the old place doesn't keep its
  picture there: the command names what makes it again. It ends with `0` when nothing is left to do, with `130` when it was
  told to stop, and with `1` otherwise.
- **A record is moved whole**, with all its files, when any of them lies at `--from`: also where smaller sizes have a disk of
  their own (`MEDIA_CONVERSIONS_DISK`).
- **Only the library's files are moved.** Those that your application's own models keep with Spatie's library stay, and are
  counted. Where Spatie's library has a table of your own for its records, the command moves nothing and says so.
- **Not carried over is what only the old storage knew**, such as who may read a file there. A bucket's files are readable by
  its own rules, as those of an upload are.
- **From a public storage to a private one, and back.** Moving a file to a private bucket makes it private, once its old file is removed. Its old address goes on
  opening the old file until then. Texts are given its address on this site, and that one goes on working wherever the
  file is moved afterwards, so `--texts` finds nothing to change when files leave a private storage. A browser may keep the way to
  the old file for half an hour: wait that long before `--remove-old`. Moved the other way, files can be opened at the new storage by
  whoever has their address there, and the command says so before it begins.
- **A private file isn't taken to an open storage by the way.** Where only its smaller sizes lie at `--from`, and the file itself
  at a private storage, it is left alone when `--to` is an open one, and the command says so and ends with `1`.
- **What lies in the open of private files is said**: by the list without options, and at the end of a move and of `--remove-old`.
  See "Private buckets".
- **Don't run `media-library:clean` meanwhile**: it removes what no record names yet, a copy that was just written among it. On the
  old storage it removes the old files without a look at the new ones.
- Keys that may not list a bucket are answered "not allowed" and not "not there" for a file that is missing. The command
  says that the storage refused it, and moves the others.

**The old files stay until you say `--remove-old`.** Before it removes one, each file of that record is read once more at its new
place and compared with what was copied. A file that isn't whole there keeps its old one. Each file is so read twice in
all at the new storage, which a storage service may charge for. If the old storage turns out to be the new one under another name, nothing is
copied and nothing is removed. Wait for what may still show the old addresses first: a page cache, a content delivery
network, feeds, and pages that are open in a browser. A storage that was added on the Media Settings screen and holds nothing any
more can then be removed there. The command lists its bucket to find that out. Where its key may not do that, the old files are
gone, and the command names the right that is missing (`s3:ListBucket`) and ends with `1`: allow the key that, and run it again.

**Old addresses in posts.** A post holds the address of a picture as it was when it was put in. `--texts` lists the posts, pages and other
texts that hold old addresses, and changes nothing. With `--replace` it writes the new addresses; make a backup of the
database first. `--remove-old` looks through the texts too, and removes nothing while they hold old addresses. Add
`--ignore-texts` to remove them all the same. Twenty thousand posts of 8 KB each were looked through in one to three seconds,
and six thousand addresses in two thousand of them written in eight, with 56 MB of memory (an M2 Max, a build without
optimisation, on each of the three servers).

- An address is changed only when it is exactly the one that a file of the library had at the old storage and that file lies elsewhere now.
  It is found with and without the site's address (`APP_URL`) in front.
- It isn't found under another host: a domain the site had before, or a content delivery network that the storage's address
  doesn't name. Nor is it where a `PathGenerator` of your own leaves the record's number out of the path, or where the text is JSON
  with its slashes written `\/`.
- Which texts are looked through is up to the packages that keep them (`Texts`, in the admin's README). Posts and Pages looks
  through posts, pages, earlier versions, texts that were typed and not saved, and the descriptions of categories. Titles and
  captions of files, your templates, and tables that no package speaks for are not looked through. If no package of the site speaks for any
  text, the command says so.
- A text that somebody saves at the same moment is never written over: the command reads it anew. Somebody who has a post
  open while its text is changed is told on saving that it was changed meanwhile.

**After a kill, and with the `sync` queue.** An upload of a large file that was cut leaves its unfinished parts in the bucket, as every cut
upload does: a rule of the bucket's removes those ("What becomes of a file whose upload is not kept"). A file that is
deleted while the run that copies it is killed is removed at the new place by the worker once the claim is over. With the
`sync` queue nothing runs later, and what that run had written stays there. `media:leftovers` goes by records and doesn't show it. The
application's log does, on the deletion's line "the queue took no later removal of its copies": the number of the file that was
deleted (`media=`), and the storage and the path of each copy (`files=`). `media-library:clean media-storage-3 --exclusive-prefix 57
--dry-run --force`, with that storage and that number, lists what is left, and without `--dry-run` removes it. The number is the first
folder of such a path. Where a path generator of your own makes another folder of it, that one goes there.

**With the database in SQLite** files are moved from a bucket to this server's disk, and not the other way round.

**What it costs.** A page, an upload, a save and the deletion of a file run the statements they ran before there was this command.
That a file still has old files elsewhere stands in its own record, which is read in any case; deleting such a file queues one job more.
Moving a file with its sizes runs 7 statements, and two more for each minute it takes; removing its old files runs 5 (`tests/queries.rs`).
With a release build on an M2 Max, PostgreSQL 17 and MinIO on the same computer, 20,061 small files took 111 s, and 55 s for the
removal of the old ones, and the command never had more than 55 MB of memory: not with that many, and not with one file of 384 MB.
`tests/moving.rs`, `tests/texts.rs`, `tests/storage.rs` and, with real processes that are killed, `tests/waits/moves.sh` hold all of this.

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

// The files of a whole list, by their ids: here the featured images of twenty posts.
let posts = otwdesign_content::published(Kind::Post).limit(20).get().await?;
let ids: Vec<i64> = posts.iter().filter_map(|post| post.featured_media).collect();
let pictures = otwdesign_media::attachments(&ids).await?;
for post in &posts {
    let picture = post.featured_media.and_then(|id| pictures.get(&id));
    // …
}
```

`attachment` runs two queries, for the item and for its media, and so does `attachments`, however many ids it is
given: none for no ids, and one more, once for a request, where one of the files is kept in a storage that was added
on the Media Settings screen. Ask for a page's files with `attachments`, and not for each with `attachment`. An id
that names no file, because it was deleted, is not among the answer, and neither is a file that can't be reached at
the moment: treat both as no picture. The ids are named in one statement, so ask for a page of them and not for
thousands. `tests/queries.rs` holds the numbers.

**Take the ids from your own published records, and never from the request.** Nobody's rights are asked here. A page that
passed on an id from its address would hand out the address of every file, one number after the other.

A package that doesn't want to name this one asks the admin instead, `otwdesign_admin::Library::for_visitors(&ids)`: the
answer and the queries are the same, whichever library the application has, for up to 200 ids.

Everything in it is text to escape where it is printed. `otwdesign_media::Item` is the row itself, a Laravel model
over `media_items`; the file belongs to Spatie's library, under the owner kind `media_item` and the key the item
keeps in `owner`: a number made for the upload, since the file is stored before the item has a key of its own.

## The library in other packages' forms

This package's Media screen is the admin's library, so a form of any package can keep a file of it by its id: a
featured image, a logo, a data sheet. The package that has the form asks the admin and never this one. The admin's
README says how, under "A file of the library, in a form of your own".

- Whoever holds `upload_files` may choose from the library, and is asked the same as on the Media screen. A field that
  takes a picture opens it on its images.
- Showing the file that a form holds costs two queries, the item and its media, and a new choice the same two when it
  is saved. A form that holds none asks nothing.
- A file that was deleted is gone from the form that kept it. One whose storage can't be reached at the moment is
  shown by its name and stays chosen: the storage may come back.
- An id is never given to another file, on any of the four databases.

## Boxes and columns of other packages

A package of its own, or the application, may add a box to the page of a file and columns to the library's table: who
made a picture and under which licence, say. The admin's README says how, under "Adding to another package's screens",
and it needs nothing from this one:

```rust
app.admin().extend("media", Credits);
```

`site/src/credits.rs` in this repository is a whole one, with its table in `site/database/credits`.

- **What is typed into a box** is stored in the change that saves the file's details, or neither is. An upload has no
  form, so a new file has nothing stored for it until somebody saves its page.
- **A file that is deleted** takes it along: on the library's screen, and where something deletes its media through
  Spatie's library, `media-library:clear` included. When it can't be deleted, the file isn't either.
- **The columns** are in the table. The tiles of the grid have none, and nothing is asked for them.

## Settings

| Variable | Default | What it sets |
| --- | --- | --- |
| `MEDIA_MAX_PIXELS` | `40000000` | The most pixels a picture may have. |
| `MEDIA_IMAGEMAGICK` | `false` | Whether the worker has ImageMagick 7, so that a GIF and a WebP get sizes too. |
| `MEDIA_TIMEZONE` | the site's | The time zone the "All dates" filter counts months in, and dates are shown in. Unset, it is the admin's, `ADMIN_TIMEZONE`, which is UTC unless it is set. A file stays in the month it was filed under when it was uploaded. |
| `MEDIA_STORAGE_TRUSTED` | none | Services inside your own network that a bucket may be on, with commas between them: `http://minio:9000`. See "Where the files are kept". |
| `MEDIA_PRIVATE_DISKS` | none | The disks of the application's own settings whose files are private, with commas between them: `s3`. See "Private buckets". A storage of the Media Settings screen says so on its own form. |
| `MEDIA_STORAGE_INSIDE` | none | Networks of your own that lie in public address space, with commas between them: `203.0.113.0/24`. A bucket's address that leads into one is refused. Those in the admin's `ADMIN_NETWORKS_INSIDE` count as well. |

Spatie's own, which this package reads through Spatie's library:

| Variable | Default | What it sets |
| --- | --- | --- |
| `MEDIA_DISK` | `public` | The disk the files are kept on, until an administrator chooses another place on the Media Settings screen. |
| `MEDIA_CONVERSIONS_DISK` | the same | Another disk for the sizes, under the same condition. It has to be private where `MEDIA_DISK` is, and open where that is: see "Private buckets". |
| `MEDIA_MAX_FILE_SIZE` | `10485760` | The largest file taken, in bytes. A picture is held in memory twice over while it is uploaded, and once, decoded, while a size is made of it. |
| `MEDIA_QUEUE` | `media` | The queue the removals of deleted files are put on. The sizes wait on `media-sizes`. |
| `MEDIA_QUEUE_CONNECTION` | the application's | The queue connection. |

How long an upload may be on its way is the admin's to say, and its README does, with what it measured: five
minutes from the first byte to the answer, and the framework's `SERVER_BODY_TIMEOUT` for a body that stops coming.
An application that raises the largest file also raises the limit of whatever stands in front of the application,
at the address for uploads and nowhere else.

### A proxy in front

A proxy that buffers request bodies, as nginx does unless it is told otherwise, writes a body to its own disk
before it hands the request on, at every address, whoever sent it, and before the application has said anything:
it keeps what it lets in. A limit raised for the whole site lets anyone have the proxy store that much with a
request to any address, the sign-in included, and a small limit still lets it store that much for every
connection open to it. So the proxy keeps nothing: it hands every body on as it arrives, and the application
decides what is read. The admin answers a form with a file in it from the request's headers, at every address that
was not made for files. The proxy's own limit is then the application's: what the framework takes of a body that
is no upload (2 MB unless set), and a file's size at the address for uploads and nowhere else:

```nginx
# Everywhere: a body is handed on as it arrives, and nothing of it is written here.
proxy_request_buffering off;
# With these two the line above holds for a body that declares no length as well.
proxy_http_version 1.1;
proxy_set_header Connection "";
# What the application itself takes of a body that is no upload.
client_max_body_size 2m;

location / {
    proxy_pass http://web;
}

# The address for uploads, and no other: the admin's path, one name, and `upload`.
location ~ ^/admin/[^/]+/upload$ {
    client_max_body_size 11m;        # the largest file (MEDIA_MAX_FILE_SIZE) and the form around it
    proxy_pass http://web;
}
```

These are the lines about bodies. The proxy also hands on the address the browser uses, with
`proxy_set_header Host $http_host;`, and who the visitor is, as `tests/stack/nginx.conf` does. Without the first,
nginx asks for the site as `web`, and an application in production answers every such request `400`: the framework
takes the host of `APP_URL` alone.

The block is the one the admin's README teaches, and `./test-all.sh` checks that the two and
`tests/stack/nginx.conf` say the same in these lines. The two-copy test then attacks it: three hundred strangers'
forms with a file of 60 kB each, held back at the sign-in all at once, leave nothing in the proxy's temporary
folder nor in a copy's (the folder's kilobytes are asked of its file system, which counts a file nginx has taken
the name from); a stranger's text of 1.9 MB on its way leaves nothing either; and a signed-in editor's note of
190 kB reaches the application and is kept, where a proxy with a small limit answered it `413`.

**What a refused sender is told, and by whom.** The admin answers an upload it will not read at all, from someone
who isn't signed in or who may not add files, before the upload has arrived, and closes the connection with the
body unread. So does it answer a form with a file sent to any other address. A front that counts such a request
as a failure of the copy that answered it must be told not to: with nginx, `max_fails=0` on the copies. Otherwise
anyone can take every copy out of use by sending uploads, and visitors are answered 502. With it, a visitor's page
is answered 200 all the while such uploads are sent (the two-copy test sends them for twelve seconds).

nginx is still handing such a body on when the copy answers and closes, and now and then it loses that answer
and tells the sender `502` in its place. That is what a stranger, and someone who may not add files, may see where
the copy said `403`, `415` or sent them to sign in: in two runs of the two-copy test between one in nine and one
in seven of their refused uploads (368 of 3,243 in the first, 922 of 6,820 in the second), and 14 and 12 of the
300 forms held back at the sign-in; on a machine busy with other work, 23 and 34 of the 300.

**What a person sees when no place is free, through a proxy.** An upload from someone who may add files that finds no
place among the uploads on their way is answered the same way: `429` at once, the body unread, the connection closed.
Nothing waits for a body that will not be taken, so nothing of it can be made to pile up. Behind nginx the person's
browser is then told `429`, or, when nginx lost that answer, nginx's own `502`. After a `429` the admin's page keeps
the line with its bar and sends the file again by itself, five more times over half a minute, and only then says that
the site had no place. It takes a `502` for the same only while the file is still being sent. A `502` that comes once
the whole file has gone, and a connection that was lost, may stand for a file that was taken: the page sends nothing
again, and the line says to look whether the file is there (the admin's README measured how often that is). The
two-copy test holds what the site does with them: one author's 24 uploads of 10 MB at once, twenty connections kept up
with such an upload each and four senders that keep whole uploads coming for 25 seconds are each answered `201`,
`429`, or a `502` for which nginx's own log has a line, never an error of a copy's; an editor's uploads meanwhile,
sent as the page sends them, are each taken within the page's six tries (all 44 of two runs at the first, since one
person has two of a copy's four places); and both copies go on.

`tests/stack/nginx.conf` and `tests/stack/compose.yml` are a whole example of this, with two copies and a worker,
and `./test-all.sh` runs them and attacks what they say. One thing to know of them: in the moment after a copy has
gone, a request the load balancer still hands to it waits two seconds and goes to another copy, or is answered 504.
Within seconds the load balancer stops naming the copy.

## What a request costs

The admin's own two queries come first on every page: the signed-in user, and everything they hold.

A page of the library costs what it shows. One that is come to from elsewhere, by a link inside the admin or as a
document, costs one query more than one that asks for itself (its search, its paging, its links, the redirect after
a save): the reading of the places an administrator saved, to name where their pictures come from.

| Page | Asking for itself | Come to from elsewhere |
| --- | --- | --- |
| The library as a grid, a page of it, with either filter | 5 | 6 |
| The library as a table | 6 | 7 |
| Either of them with a search | 1 more | 1 more |
| The upload screen | 2 | 3 |
| A file's own screen | 5 | 6 |
| Any of these, by a link inside the admin, once a bucket is saved | the same | 3, and then the document |
| The chooser in the editor | 5, and 6 with a search | the same |
| A picture whose sizes are being made, asked for again by the chooser | 4 | the same |

| Request | Queries |
| --- | --- |
| An upload | 12, and what the queue writes for each size |
| A refused upload | 4 |
| An upload whose sender lost the right while its file was written | 15, and what the queue writes |
| A save | 9, and 4 more when the title changed |
| A save of someone else's file that is refused | 4, none of which holds a row |
| Deleting one file | 12, and 3 more for each further file (5 on MySQL and MariaDB), and what the queue writes for each |
| A deletion of someone else's file that is refused | 4, none of which holds a row |
| The Media Settings screen | 4: the saved places, and how many files each holds |
| A bucket's form there, and the screen of this server's disk | 3, and 2 for the form of a new one |
| A bucket added, changed or removed there | 8 |
| "Store new files here" | 9 for a bucket, 7 for the environment's place, 10 for this server's disk the first time |
| "Test connection" | 3 |
| A file for a form of another package that holds one, or for a page of your own | 2, and as many for a list of them |
| A private file's address on this site | 1, and 2 for a storage of the Media Settings screen. None for an address that can't be one |

The three of a grid page are: the counts behind the two filters and the total, grouped by the database and answered
from one index; the page of items; and their media, from Spatie's table, in one query for the page. The table adds
one for the names of the uploaders. None grows with the number of files, and `tests/queries.rs` holds each to its
number. On MySQL, which can't hand back a row it wrote, an upload is two more. Two of an upload's twelve are the
admin asking who is sending once more when the upload's body has arrived, two are the library asking the same when
the file is written, and one is the saved places, read to learn where the file goes. A deletion reads the ticked
files once with nothing held, to refuse it before it holds a row when one isn't the person's to delete, and then
the keys of Spatie's rows for them, once however many files there are, so that each of those rows is held by its
key: that reading is the twelfth, and a deletion that is refused doesn't run it. On MySQL and MariaDB each
further file is five and not three: there each file's row is removed, and Spatie's row for it held, by a statement
of its own ("What a change holds", above). Where sessions are kept in the database, each look at who is
asking before a change also asks whether the session is still stored, in the same query.
On the servers a change is also told its time: two statements more on PostgreSQL, and four on MySQL and MariaDB, where
what the connection had is asked for first and given back afterwards. They aren't in the table, nor is the commit. With
nobody else there, a release build took 0.3 to 0.5 ms longer for a save, an upload or a deletion with them on PostgreSQL 17,
1.1 to 1.4 ms on MySQL 8.4, and 0.8 to 1 ms on MariaDB 11.4, beside its database on one computer.

**The places an administrator saved are one query, and only where files are used.** A page of the library that
shows a file kept in one of them reads them once, and so does a worker's job on such a file; an upload reads them
once in any case, and so does a deletion of a file kept in one, to ask whether its keys can be read. A coming from
elsewhere to one of the library's pages, or to a form that shows the library's files for someone who may see the
library, reads them once to name where the buckets' pictures come from, and a page that shows a file of a saved
place then reads them no second time. So the document of a page with such a file on it runs the number under
"Come to from elsewhere", and the same page asking for itself runs that number too. A page of the library that asks
for itself and shows only files of the environment's disk reads none, and the Media Settings screen aside no other
page of the admin or of the site reads any, however it is come to (`tests/storage.rs` holds each). A change of the
places holds every place and reads them again behind the hold: that is one query more for each change than before
the hold was one for all.

**What a saved place costs each request that uses it.** A disk the environment names is built once and keeps its
connection; a place of the screen's is built anew by each request and each job that uses it, from the row it read,
since nothing is kept between two. Measured on the example site built for development, on an M2 Max with other work
running beside it (load average about 10), with SQLite and both the environment's disk and the saved place in one
MinIO on the same machine over plain `http`; the median of ten, in each of three runs: an upload took 5.0 to 5.5 ms
on the environment's disk and 6.5 to 7.4 ms in a saved place; a page of forty files 3.5 to 3.8 ms where every file
is on the environment's disk and 3.9 to 4.3 ms where every file is in a saved place. Against a real service each
such request also opens a connection of its own, with a TLS handshake: that was not measured, since the tests use
no real bucket. (It was measured on 24 December 2026, before SQLite stopped taking a bucket: the difference is the
place's, whatever the database, and was not measured again on a server.)

**What a private file costs.** Nothing is signed for a page. It holds the short addresses on this site: a page of forty pictures,
each with its three sizes, was 8 KB shorter than with the same bucket public, and answered 0.15 ms sooner. Each file that is opened is one request
more, which took 0.36 ms, where a page that does nothing took 0.07. A browser that keeps the way there doesn't ask again for half an hour.
Where no storage is private, pages, uploads and deletions run the statements they ran, and took as long and as much memory as before.
A copy that names a disk in `MEDIA_PRIVATE_DISKS` held 4 to 5 MB more until its first upload, since signing needs the storage client,
and the same as any other from then on (64 MB on Linux). (A release
build on an M2 Max with other work running beside it, with PostgreSQL 17 and MinIO on the same computer, 1,500 of each.)

**What it adds to a build.** Measured on an application with the admin alone, built for release from nothing on an
M2 Max with three jobs and other work running beside it: the package and what it brings (Spatie's library, the
decoders and encoders for pictures) added about a minute (244 s to 301 s) and 14 MB to the binary (52 MB to 65 MB).
The framework's `s3` feature, which a bucket needs, added four minutes and 21 MB more.

Spatie's library keeps a file's details as JSON in one column, reads every media of an owner whenever one is added,
and has no list with pages. That is why each item of the library is a row of this package's own table that owns
exactly one media: the lists never read Spatie's column to search or sort, and adding a file reads no other file.

## Under another name

Nothing a browser receives, a database keeps or a store holds names the company: the table is `media_items`, the
capabilities are WordPress's words, the owner kind is `media_item`, and a stored file's name is its own.
The table of the saved places is `media_storage`, and a file kept in one is recorded under `media-storage-` and the
place's number. `tests/white_label.rs` holds it.

## Not in this version

Cropping and rotating, replacing a file, galleries, players for sound and film, and
attaching a file to a post. A file can't be renamed after it is uploaded, and there is no Trash. A private file opens for
whoever has its address: the library asks nobody who they are ("Private buckets"). With the site's
database in SQLite the library's files are not kept in a bucket ("SQLite: files on this server's disk").

## Developing

`./test-all.sh --quick` is the check before a push, a few minutes long and with no Docker: the lock file, format,
lint, the Rust tests on SQLite with the files in a folder, and the crate as it is packed. With its rows in SQLite
the library keeps no file in a bucket, so the tests of a bucket, of the environment's and of the Media Settings
screen's, say so there and do nothing: they are held by the whole script, on the three servers.

The quick check doesn't hold everything: some of it needs a server's locks, a store that fails or a copy that is
stopped. With one of these taken out, the run named beside it fails.

| What is held | By which run |
| --- | --- |
| A change runs to its end when its sender leaves and its copy is told to stop, one whose last bytes come after that too | `tests/waits/stops.sh`, on the four databases |
| Taking an upload back holds Spatie's record, so that no size a worker writes at that moment is left | `tests/waits/waits.sh`, on the three servers; its statement is counted in the quick check |
| A file whose adding failed is removed by the path that was noted, and later when the store doesn't let go of it | `tests/waits/slow.sh`, on the three servers |
| A wait or a statement the server ended is not run again, and is told in words | `tests/waits/waits.sh` and `places.sh`, on the three servers (SQLite's own is in the quick check) |
| One person's third save or deletion is refused at the door | `tests/waits/waits.sh`, on the three servers |
| An upload's place and its turn are kept until its work is done | `tests/waits/waits.sh`, on the three servers |
| A file that is moved is found again whatever ends the run that moves it, and a copy that comes back changed is not taken | `tests/waits/moves.sh`, on the three servers; a storage that alters or cuts a file is also in the Rust tests there |
| A character that Spatie's table can't keep is refused with the reason | the Rust tests on MySQL and MariaDB |

`./test-all.sh` is the check before a release. It also runs the Rust tests on PostgreSQL, MySQL, MariaDB, and on
MySQL 8.0.19 and MariaDB 10.6, the oldest the framework runs on, with the tests of the library in a real bucket, the test of
changes that wait (`tests/waits/waits.sh`: the example site as
a program of its own on each of the three servers, with rows held from a second connection), the test of the
places two administrators change at once (`tests/waits/places.sh`, the same way), the test of a store
that is slow (`tests/waits/slow.sh`: the same site on each of the three servers, with its files in the bucket
behind a proxy that hands a megabyte a second on, and on SQLite with its files in a folder and the database's one
writer held back), the test of copies that are told to stop while a change is on its way
(`tests/waits/stops.sh`, on each of the four databases), the test of files that are moved to another storage by a
command that is killed at each step, doubled, and met by others (`tests/waits/moves.sh`, on each of the three servers, with
the site's folder and the bucket behind the same proxy), the largest deletions with three quarters of a thread's stack
(`tests/waits/depth.sh`), the browser tests of the
library's screens (`e2e/media.spec.ts`, Playwright, against the example site in `site/` on SQLite), and the
two-copy test: the example site built into an image, two web copies behind a load balancer and a queue worker,
with their rows in PostgreSQL and their files in MinIO, asked to behave as one copy with a disk would, and attacked
as a site that copied its files would be. It checks the package and the example site with the oldest Rust that `Cargo.toml`
promises as well (`tests/oldest-rust.sh`), which rustup installs beside the newest: without it the script stops and says
how. If a server ends in the middle of a step, the script says so as its reason, with the server's last words. It needs
Node, a browser for Playwright (`npx playwright install chromium`) and the six servers of `tests/databases.yml`. The image
of MySQL 8.0.19 is for `amd64` alone; on another processor Docker has to translate it:

```sh
./tests/servers.sh up       # PostgreSQL 54961, MySQL 33961 and 33964, MariaDB 33962 and 33963, MinIO 9961, on 127.0.0.1
./test-all.sh
./tests/servers.sh down
```

The script starts and removes only the two-copy stack, by a label with the run's own number, and makes and drops only
its own databases and its own folders of the store's buckets. One run at a time in a checkout: a second is refused
while the first is alive, by a lock in the repository's own `tests/` folder that names the run. Two checkouts share
the servers and are not held apart by it: run one at a time.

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
