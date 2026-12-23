//! Who is asking, and what they hold.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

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

/// The person as they are now, read again by the admin's own function: what they may do in
/// the library at this moment, or a `403` when they are no longer who the request was let in as.
///
/// A request carries what was true when it arrived. A change asks again inside its
/// transaction, as late as it can: a save and a deletion once they hold the rows they change,
/// an upload once its file is written. While it waited or wrote, the person may have lost a
/// role or the right to enter the admin, signed out, or had the account taken back from
/// whoever held its session by a new password. Such a change is refused. What is asked, and
/// where a session that was ended can't be noticed, is the admin's to say: [`Access::now`].
///
/// It is a look, and it holds nothing: the person's own row is read and not locked, so no
/// other request of theirs waits for a change of theirs. What it can see depends on the
/// database: PostgreSQL and SQLite answer each question as things stand when it is asked;
/// on MySQL and MariaDB a transaction answers as things stood at its first reading, so what
/// became of the person after that is seen by their next request, not by this change.
pub(crate) async fn now<U: AdminUser>(arrived: &Actor) -> laravel::Result<Rights> {
    let actor = Actor {
        id: arrived.id,
        access: arrived.access.now::<U>().await?,
    };

    actor.rights().await
}

/// Whether the person holds `capability` at this moment, read again as [`now`] reads: a `403`
/// when they are no longer who the request was let in as.
pub(crate) async fn holds_now<U: AdminUser>(arrived: &Actor, capability: &str) -> laravel::Result<bool> {
    arrived.access.now::<U>().await?.can(capability).await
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

impl Actor {
    /// Whether the person held `capability` when the request arrived: asked of what the admin
    /// read then, with no query more.
    pub(crate) async fn held(&self, capability: &str) -> laravel::Result<bool> {
        self.access.can(capability).await
    }
}

/// How many changes of one person may be on their way in one copy of the application at once.
const CHANGES_AT_ONCE: usize = 2;

/// What a person is told whose change finds two of their own still on their way.
pub(crate) const ANOTHER_CHANGE: &str = "Nothing was changed: two other changes of yours are still on their way. Wait \
                                         for them to end, and send this one again.";

/// How many changes each person has on their way in this copy of the application, by the
/// person's key. A person is in it only while a change of theirs is on its way.
///
/// It is kept in the running application, one for each, because what it protects is the
/// application's own: the copy's connections to the database. A change that waits for a row
/// another change holds waits with one of them, so one person's changes that wait for each other
/// (a deletion of many files, and saves of those files beside it) would take them all, and
/// everyone else's request would wait for a connection. Counted at the door, before anything is
/// asked of the database, a third change of the same person is refused at once and holds
/// nothing. Who can fill a person's two: that person alone, and for themselves alone. Uploads
/// are not counted here: the admin counts them, with places of their own.
#[derive(Debug, Default)]
pub(crate) struct OnTheirWay(Arc<Mutex<BTreeMap<i64, usize>>>);

impl OnTheirWay {
    /// A turn for a change of `person`, or `None` when two of theirs are on their way.
    fn turn(&self, person: i64) -> Option<Turn> {
        let mut on_their_way = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = on_their_way.entry(person).or_insert(0);
        if *count >= CHANGES_AT_ONCE {
            return None;
        }
        *count += 1;

        Some(Turn {
            among: Arc::clone(&self.0),
            person,
        })
    }
}

/// One change of one person on its way: taken at the door ([`turn`]), and given back when it
/// is dropped, however the change ends: done, refused, failed, or cut because its request was.
/// A change that runs on as a task of its own ([`to_the_end`]) takes it along.
#[derive(Debug)]
pub(crate) struct Turn {
    among: Arc<Mutex<BTreeMap<i64, usize>>>,
    person: i64,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut on_their_way = self.among.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = on_their_way.get_mut(&self.person) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                on_their_way.remove(&self.person);
            }
        }
    }
}

/// A turn for a change of the person `arrived`, or `None` when two of theirs are on their way.
/// It asks the database nothing.
pub(crate) async fn turn(arrived: &Actor) -> laravel::Result<Option<Turn>> {
    Ok(laravel::resolve::<OnTheirWay>().await?.turn(arrived.id))
}

/// Whether what went wrong is the table refusing a row because one of its unique columns
/// already says the same: two changes at once that nothing else held apart.
pub(crate) fn said_twice(error: &laravel::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<db::DatabaseError>(),
            Some(db::DatabaseError::Database(refused)) if matches!(refused.kind, db::ErrorKind::UniqueViolation)
        )
    })
}

/// How many times a change is tried before the database's refusal to go on is the answer.
const ATTEMPTS: u32 = 5;

/// Whether the database ended a change so that it may be run again: to break a deadlock, for a
/// serialization failure, or for a lock it could not get. They are the answers the framework's
/// own transactions run again for, by the same numbers.
///
/// The framework knows them when they are the error itself. A statement that Spatie's library
/// sent comes back inside Spatie's own error, so the causes are looked through here. A change
/// that has committed is never run again, whatever went wrong after it: it would be made twice.
fn may_be_run_again(error: &laravel::Error) -> bool {
    const AGAIN: [u16; 3] = [1020, 1205, 1213];

    if error.downcast_ref::<db::AfterCommitError>().is_some() {
        return false;
    }
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<db::DatabaseError>(),
            Some(db::DatabaseError::Database(ended))
                if matches!(
                    ended.kind,
                    db::ErrorKind::Deadlock | db::ErrorKind::SerializationFailure | db::ErrorKind::Busy | db::ErrorKind::Locked
                ) || ended.mysql_errno.is_some_and(|number| AGAIN.contains(&number))
        )
    })
}

/// Runs a change in a transaction of its own, and runs it again from the start when the
/// database ends it to break a deadlock. Tried again, it reads everything that decides it
/// again: the items, and who is asking.
///
/// A change holds the rows of the files it changes and Spatie's rows for them, in that order,
/// and nothing else. Two changes of the same files therefore wait for each other and don't
/// deadlock, and `tests/waits/waits.py` runs one person's changes against each other on the
/// three servers without one. What remains is what the library doesn't decide: another
/// program of the application that holds those rows in another order, and the places between
/// rows that MySQL and MariaDB hold beside the rows themselves. The same test makes such a
/// deadlock with a second connection, and the change is run again.
///
/// What the change does is kept on the heap, and the transaction is handed a pointer to it. A
/// change is a long chain of calls, the framework wraps a transaction in several layers that
/// each hold what they wrap, and a program built without optimisation puts every layer's copy
/// on the stack: so wrapped, a deletion took three quarters of a thread's stack there.
pub(crate) async fn change<T, F>(change: F) -> laravel::Result<T>
where
    F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T> + Clone,
{
    for attempt in 1..ATTEMPTS {
        let once = change.clone();
        match db::transaction(async |transaction| Box::pin(once(transaction)).await).await {
            Err(error) if may_be_run_again(&error) => {
                tracing::debug!(attempt, reason = %error, "Media: a change was ended by the database and is run again");
            }
            answer => return answer,
        }
    }

    db::transaction(async |transaction| Box::pin(change(transaction)).await).await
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
    fn one_person_has_two_changes_on_their_way_and_gets_each_back_however_it_ends() {
        let changes = OnTheirWay::default();
        let first = changes.turn(7).expect("a first");
        let second = changes.turn(7).expect("a second");
        assert!(changes.turn(7).is_none(), "a third change was let in");
        // Someone else is not counted with them.
        let theirs = changes.turn(8).expect("another person's first");
        assert!(changes.turn(7).is_none());
        // Given back when it is dropped, and the person is then in the count no more.
        drop(first);
        let third = changes.turn(7).expect("a place was given back");
        assert!(changes.turn(7).is_none());
        drop((second, third, theirs));
        assert!(changes.0.lock().unwrap().is_empty(), "someone is still counted");
    }

    /// What ends a change for good. That a deadlock is run again, one met inside Spatie's
    /// library too, is asked of the three servers (`tests/waits/waits.py`): the framework lets
    /// nothing else make a server's own error.
    #[test]
    fn a_change_is_not_run_again_for_what_is_its_answer() {
        for answer in [
            laravel::Error::from(spatie_medialibrary::Error::Invalid("a file".into())),
            laravel::Error::from(spatie_medialibrary::Error::NotFound(7)),
            laravel::Error::from(std::io::Error::other("the store didn't answer")),
            laravel::Error::from(db::DatabaseError::PoolTimedOut),
            laravel::Error::msg("anything"),
        ] {
            assert!(!may_be_run_again(&answer), "{answer}");
        }
    }
}
