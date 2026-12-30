//! The files somebody uploaded, for the page that asks once more before they are deleted: how many there are, and who gets them.

use laravel::db::{self, Driver};
use otwdesign_admin::{Belongings, Given, IntegerKey, Person, Piece};

use crate::item::Item;

/// The files of the library.
pub(crate) struct Uploaded;

/// The number `id` is the spelling of. No item has another uploader.
fn key(id: &str) -> laravel::Result<i64> {
    <i64 as IntegerKey>::spelled(id).ok_or_else(|| laravel::Error::msg(format!("`{id}` is no user's key here")))
}

impl Belongings for Uploaded {
    fn id(&self) -> &'static str {
        "media"
    }

    /// Every file the library lists. One that is still on its way isn't among them: it has no item until it is stored, and then
    /// only when whoever sent it is still there.
    async fn of(&self, users: &[String]) -> laravel::Result<Vec<String>> {
        let users: Vec<i64> = users.iter().filter_map(|user| key(user).ok()).collect();

        Ok(
            match Item::query().filter(Item::uploader_id.is_in(users)).count().await? {
                0 => Vec::new(),
                1 => vec!["1 file".to_owned()],
                many => vec![format!("{many} files")],
            },
        )
    }

    /// The next of them by their keys. When a file was changed stays as it was, and what Spatie's library keeps of it names nobody.
    async fn give(&self, from: &str, to: &Person, piece: &Piece) -> laravel::Result<Given> {
        let (from, to) = (key(from)?, key(to.id())?);
        let behind = piece.behind().map(key).transpose()?;
        let mut theirs = Item::query().filter(Item::uploader_id.eq(from));
        if let Some(behind) = behind {
            theirs = theirs.filter(Item::id.gt(behind));
        }
        let ids: Vec<i64> = theirs
            .order_by(Item::id.asc())
            .limit(piece.at_most() as u64)
            .pluck(Item::id)
            .await?;
        if ids.is_empty() {
            return Ok(Given::all(0));
        }
        let place = ids.clone();
        // MySQL and MariaDB hold every row a statement looks at, and would look at the whole table for most of it.
        let given = if matches!(db::default_connection()?.driver(), Driver::MySql | Driver::MariaDb) {
            db::query!(
                "update media_items force index (primary) set uploader_id = {to} \
                 where id in ({...ids}) and uploader_id = {from}"
            )
        } else {
            db::query!("update media_items set uploader_id = {to} where id in ({...ids}) and uploader_id = {from}")
        }
        .update()
        .await?;

        Ok(piece.given(given, &place))
    }
}
