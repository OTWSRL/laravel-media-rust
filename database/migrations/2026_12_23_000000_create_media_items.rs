//! One row for each file of the library, as WordPress keeps one `attachment` post for each. The
//! library's screens search, sort and filter this table and nothing else. The file itself, and
//! its smaller sizes, belong to Spatie's media library, in its own `media` table: each row here
//! owns exactly one row there, under the key it keeps in `owner`.

use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("media_items", |table| {
            // A title, a caption or a file's name may hold any character, an emoji among them.
            // On MySQL and MariaDB a table takes its database's character set unless it names
            // one, and a database that is `utf8mb3` refuses such a character. Other databases
            // have no such setting, and the schema builder says nothing to them.
            table.charset("utf8mb4");
            table.id();
            // The key the item's media is kept under in Spatie's table, as its owner there. It is
            // made for the upload, before the item's own key exists: a file is stored first, and
            // its item written once the file is there. An item is found by it when its media is
            // deleted by something else, and no two items may say the same.
            table.big_integer("owner");
            table.string("title");
            // The text that stands in for a picture where it can't be seen.
            table.string("alt");
            table.text("caption");
            table.text("description");
            // The file's name as it is stored: lowercase letters, digits, `-` and `_`, one dot
            // and an ending from the list of types the library takes.
            table.string("file_name").length(191);
            table.string("mime_type").length(100);
            // What the "All media items" filter goes by: image, audio, video, document, spreadsheet.
            table.string("kind").length(20);
            table.big_integer("size");
            // A picture's width and height in pixels, as a browser draws it.
            table.integer("width").nullable();
            table.integer("height").nullable();
            // The application's user who uploaded it. No foreign key: the users' table is the
            // application's, and this package doesn't know its name when the table is made.
            table.big_integer("uploader_id");
            // The year and month it was uploaded in, as 202612: what "All dates" goes by.
            table.integer("month");
            table.timestamps();

            // The counts behind the two filters are read from this index alone.
            table.index(["month", "kind"]);
            // The list sorted by title reads a page from this one, and not the whole table. The
            // list by date needs none: keys grow with time.
            table.index(["title"]);
            table.index(["uploader_id"]);
            table.unique(["owner"]);
        })
        .await
}
