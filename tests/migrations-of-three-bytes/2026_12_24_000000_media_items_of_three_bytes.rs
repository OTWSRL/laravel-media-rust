//! The library's table as an application's own schema, or an earlier database, may have it:
//! with a character set that keeps three bytes a character. For `tests/characters.rs`, on MySQL
//! and MariaDB only.

use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("ALTER TABLE media_items CONVERT TO CHARACTER SET utf8mb3")
        .unprepared()
        .await?;

    Ok(())
}
