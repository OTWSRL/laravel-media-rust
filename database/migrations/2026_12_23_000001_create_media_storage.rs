//! Where the library keeps its files, when an administrator chose it on the Media Settings
//! screen: one row for each place. A place is this server's disk or a bucket, and a bucket's
//! row holds its settings and its keys, the keys encrypted with the application's key.
//!
//! One row for each place, and not one row for each setting: a file stays where it was stored,
//! so the settings of every place that still holds a file are kept, not only those of the place
//! new files go to. Each item of the library says which place holds its file.

use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("media_storage", |table| {
            // As the library's first table: the table names its character set, where a
            // database of MySQL or MariaDB would otherwise give it its own.
            table.charset("utf8mb4");
            table.id();
            // `disk`, this server's disk, or `bucket`.
            table.string("kind").length(20);
            // `amazon`, or `other` for another service that speaks S3.
            table.string("service").length(20);
            table.string("bucket").length(100);
            table.string("region").length(64);
            // The service's address, for one that isn't Amazon's.
            table.string("endpoint").length(255);
            // Whether the bucket is named in an address's path and not in its host.
            table.boolean("path_style");
            table.string("folder").length(255);
            // What browsers load the files from, when it isn't the bucket's own address.
            table.string("public_url").length(500);
            // The address the files of this place are served under, as the disk itself writes
            // it: what the admin's pages are told pictures come from.
            table.string("served_from").length(700);
            // The access key and its secret, encrypted with the application's key.
            table.text("keys");
            // Whether new files go here: yes, or empty. The column is unique, and an empty one
            // equals no other, so no two rows can say yes whatever writes them. When none does,
            // the environment decides, as it does on a new installation.
            table.boolean("current").nullable();
            // When new files last began to go here.
            table.timestamp("since").nullable();
            // Whether new files ever went here. A place that was used may hold files, and a
            // deleted file's removal may still be waiting for it: it is not removed. It is set
            // in the change that makes the place take new files, and taken back when its files
            // were moved to another place and nothing was found here any more.
            table.boolean("used").default(false);
            // What the place is, said once: the service's address, the bucket and the folder, in
            // lowercase with a space between them, or `disk`. The column is unique, so no two
            // rows are the same place whatever writes them, and whichever of two people adds a
            // place second is refused by the table itself.
            table.string("what").length(520);
            table.timestamps();
            table.unique(["current"]);
            table.unique(["what"]);
        })
        .await?;
    tx.schema()
        .alter("media_items", |table| {
            // The place that holds the item's file. Empty for a file stored where the
            // environment said.
            table.big_integer("storage").nullable();
            // How many files each place holds is counted from this index alone.
            table.index(["storage"]);
        })
        .await
}
