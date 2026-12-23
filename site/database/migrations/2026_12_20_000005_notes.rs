/// The example's own records: a note is a title and a formatted text, written in the admin's
/// editor, with pictures of the library in it.
pub async fn migrate(tx: &mut laravel::db::Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("notes", |table| {
            table.id();
            table.string("title");
            table.medium_text("body");
            table.timestamps();
        })
        .await
}
