/// What the extension of the tests keeps for a file.
pub async fn migrate(tx: &mut laravel::db::Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("kept_words", |table| {
            table.foreign_id("file_id").primary();
            table.string("words");
        })
        .await
}
