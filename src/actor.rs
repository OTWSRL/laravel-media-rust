//! Who is asking, and what they hold.

use std::collections::BTreeMap;

use laravel::db::{self, Transaction};
use laravel::prelude::Request;
use otwdesign_admin::{Access, AdminUser};

use crate::capability::{DELETE_OTHERS_MEDIA, EDIT_OTHERS_MEDIA, UPLOAD_FILES};

/// The signed-in person: their key, and what Spatie says they may do.
#[derive(Debug, Clone)]
pub(crate) struct Actor {
    pub(crate) id: i64,
    access: Access,
}

/// What a person may do in the library, as it stood when it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rights {
    /// The person's own key: a file is theirs when they uploaded it.
    pub(crate) me: i64,
    /// See the library and add to it, and edit and delete their own files.
    pub(crate) uploads: bool,
    /// Edit files someone else uploaded.
    pub(crate) edits_others: bool,
    /// Delete files someone else uploaded.
    pub(crate) deletes_others: bool,
}

impl Rights {
    /// Whether the person may edit a file that `uploader` uploaded.
    pub(crate) const fn may_edit(&self, uploader: i64) -> bool {
        self.uploads && (uploader == self.me || self.edits_others)
    }

    /// Whether the person may delete a file that `uploader` uploaded.
    pub(crate) const fn may_delete(&self, uploader: i64) -> bool {
        self.uploads && (uploader == self.me || self.deletes_others)
    }
}

/// The key `id` stands for in the application's user model.
fn key<U: AdminUser>(id: i64) -> Option<U::Key> {
    serde_json::from_value(serde_json::Value::from(id)).ok()
}

/// The key of the user an [`Access`] is for. An item keeps its uploader's key as a number, as
/// Spatie's own tables keep a user's.
fn id_of(access: &Access) -> laravel::Result<i64> {
    access.user_id().parse().map_err(|_| {
        laravel::Error::msg(format!(
            "the library needs users with an integer key, and the signed-in user's is `{}`",
            access.user_id()
        ))
    })
}

impl Actor {
    /// The person this request was let in as. Their grants are the ones the admin read when
    /// the request arrived.
    pub(crate) fn of(request: &Request) -> laravel::Result<Self> {
        let Some(access) = Access::of(request) else {
            laravel::abort!(403);
        };

        Ok(Self {
            id: id_of(&access)?,
            access,
        })
    }

    /// What the person may do in the library.
    pub(crate) async fn rights(&self) -> laravel::Result<Rights> {
        Ok(Rights {
            me: self.id,
            uploads: self.access.can(UPLOAD_FILES).await?,
            edits_others: self.access.can(EDIT_OTHERS_MEDIA).await?,
            deletes_others: self.access.can(DELETE_OTHERS_MEDIA).await?,
        })
    }
}

/// An account's stored password hash, kept to be compared with the one stored later.
#[derive(Clone, PartialEq, Eq)]
struct StoredHash(Option<String>);

impl StoredHash {
    /// Whether `hash` is the one that was kept.
    fn is(&self, hash: Option<&str>) -> bool {
        self.0.as_deref() == hash
    }
}

impl std::fmt::Debug for StoredHash {
    /// No part of the hash, and not whether there is one: a log line or an error that prints
    /// what holds it can't carry it.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("StoredHash(..)")
    }
}

/// The account a request was let in as: who it is, what it held then, and the password it had.
#[derive(Debug, Clone)]
pub(crate) struct Entered {
    pub(crate) actor: Actor,
    /// For the comparison in [`now`].
    password: StoredHash,
}

/// The account behind this request, as it was when the request arrived.
pub(crate) async fn entered<U: AdminUser>(request: &Request) -> laravel::Result<Entered> {
    let user: Option<U> = request.user().await?;
    let Some(user) = user else {
        laravel::abort!(403);
    };

    Ok(Entered {
        actor: Actor::of(request)?,
        password: StoredHash(user.auth_password().map(|hash| hash.as_str().to_owned())),
    })
}

/// The person as they are now, read again: themselves, and what they hold.
///
/// A request carries what was true when it arrived. A change asks again inside its transaction,
/// once it holds the rows it changes: while it waited for them, the person may have lost a
/// role, or the account may have been taken back from whoever held its session by a new
/// password. Such a change is refused.
pub(crate) async fn now<U: AdminUser>(entered: &Entered) -> laravel::Result<Rights> {
    let user = match key::<U>(entered.actor.id) {
        Some(key) => U::admin_users().filter(U::META.key.eq(key)).first().await?,
        None => None,
    };
    let Some(user) = user else {
        laravel::abort!(403);
    };
    if !entered.password.is(user.auth_password().map(|hash| hash.as_str())) {
        laravel::abort!(403);
    }
    let actor = Actor {
        id: entered.actor.id,
        access: Access::for_user(&user).await?,
    };

    actor.rights().await
}

/// The names the admin shows for the users `ids`, in one query however many there are. A user
/// who is gone, or who isn't the admin's to show, has no name here.
pub(crate) async fn names<U: AdminUser>(ids: &[i64]) -> laravel::Result<BTreeMap<i64, String>> {
    let keys: Vec<U::Key> = ids.iter().filter_map(|id| key::<U>(*id)).collect();
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let users: Vec<U> = U::admin_users().filter(U::META.key.is_in(keys)).get().await?;

    Ok(users
        .into_iter()
        .filter_map(|user| Some((user.auth_id().to_string().parse().ok()?, user.admin_name())))
        .collect())
}

/// How many times a change is tried before the database's refusal to go on is the answer.
const ATTEMPTS: u32 = 3;

/// Runs a change in a transaction of its own, and runs it again from the start when the
/// database ends it to break a deadlock. Tried again, it reads everything that decides it
/// again: the items, and who is asking.
pub(crate) async fn change<T, F>(change: F) -> laravel::Result<T>
where
    F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T> + Clone,
{
    db::transaction_with_attempts(ATTEMPTS, change).await
}

/// Runs a change to its end, whatever becomes of the request that asked for it.
///
/// The framework stops a handler at its next wait once its client has gone. A change runs as a
/// task of its own, with the line it leaves in the log, and the handler waits for the task: a
/// client that hangs up takes the wait away and nothing else. So an upload that was read whole
/// is stored and recorded, or neither.
pub(crate) async fn to_the_end<T, F>(change: F) -> laravel::Result<T>
where
    F: Future<Output = laravel::Result<T>> + Send + 'static,
    T: Send + 'static,
{
    match laravel::task::spawn(change).await {
        Ok(done) => done,
        Err(stopped) => Err(laravel::Error::msg(format!(
            "a change to the library stopped before its end: {stopped}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_password_hash_prints_no_part_of_itself() {
        let made_up = "made-up-for-this-test-0123456789";
        for kept in [StoredHash(Some(made_up.to_owned())), StoredHash(None)] {
            assert_eq!(format!("{kept:?}"), "StoredHash(..)");
            assert_eq!(format!("{kept:#?}"), "StoredHash(..)");
        }
        // It still tells one hash from another, and a hash from none.
        let kept = StoredHash(Some(made_up.to_owned()));
        assert!(kept.is(Some(made_up)));
        assert!(!kept.is(Some("another")));
        assert!(!kept.is(None));
        assert!(StoredHash(None).is(None));
    }
}
