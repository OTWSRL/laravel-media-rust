//! Spatie's table as an application's own schema may have it: its details in a column that keeps
//! three bytes a character. As Spatie's migration makes it the column is JSON, which keeps every
//! character in any database. For `tests/characters.rs`, on MySQL and MariaDB only.

use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("ALTER TABLE media MODIFY data LONGTEXT CHARACTER SET utf8mb3 NOT NULL")
        .unprepared()
        .await?;

    Ok(())
}
