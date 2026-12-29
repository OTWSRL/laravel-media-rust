/// Who made a file of the library, and what may be done with it.
pub async fn migrate(tx: &mut laravel::db::Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("credits", |table| {
            table.foreign_id("file_id").primary();
            table.string("made_by");
            table.string("licence").length(20);
        })
        .await
}
