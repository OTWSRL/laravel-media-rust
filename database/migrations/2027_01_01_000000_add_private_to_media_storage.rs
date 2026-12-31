//! Whether a bucket's files are private: then nobody opens one at the bucket's own address, and pages show each with
//! an address on this site that leads to a signed one. A bucket that was added before this column is what it was,
//! one whose files everybody may read.

use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("media_storage", |table| {
            // With a default, since a copy of the site that runs the version before writes rows without it.
            table.boolean("private").default(false);
        })
        .await
}
