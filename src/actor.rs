//! Who is asking, and what they hold.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use laravel::db::{self, Transaction};
use laravel::prelude::Request;
use otwdesign_admin::{Access, AdminUser, Made, NotKnown, made_within};
use tokio::sync::oneshot;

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
/// other request of theirs waits for a change of theirs. What it can see depends on where it
/// stands in its transaction: PostgreSQL and SQLite answer each question as things stand when
/// it is asked; on MySQL and MariaDB a transaction answers as things stood at its first
/// reading. An upload's look is its transaction's first reading, and that transaction begins
/// once the file is written: so it sees, on every database, what became of the person while
/// the file was on its way. A save's and a deletion's first reading comes once their rows are
/// held: what became of the person while they waited for a row is seen, and what becomes of
/// them between that reading and the commit is seen by their next request.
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
/// nothing. Who can fill a person's two: that person alone, and for themselves alone. What
/// everyone's changes hold together, uploads included, the admin counts ([`change_in_turn`]).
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
/// A change that runs on as work of its own ([`to_the_end`]) takes it along.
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

/// What the database said when it ended a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// It ended the change to break a deadlock, or for a serialization failure: nothing was
    /// waited for, and the change may be run again from the start.
    ToBeRunAgain,
    /// It waited for a row for as long as it waits, and gave up: MySQL's and MariaDB's 1205
    /// (`innodb_lock_wait_timeout`), PostgreSQL's 55P03 (`lock_timeout`), SQLite's busy and
    /// locked. Run again, the change would wait as long again, with a connection each time.
    AfterItsWait,
    /// It ran a statement for as long as it lets one run, and ended it: PostgreSQL's 57014
    /// (`statement_timeout`), MariaDB's 1969 (`max_statement_time`), and MySQL's 3024
    /// (`max_execution_time`, which ends a reading that waits to hold a row). The statement may
    /// have waited for a row someone else holds, or the database was slow: it doesn't say
    /// which. Run again, it would take as long again.
    OutOfTime,
}

/// What the database said when it ended a change, when it said one of the things above.
///
/// Read from the database's own error by its numbers: MySQL's and MariaDB's 1213 and
/// PostgreSQL's 40P01 for a deadlock, 40001 and MariaDB's 1020 for a serialization failure;
/// 1205, 55P03 and SQLite's two for a wait that ended; 57014, 1969 and 3024 for a statement that
/// took too long. The framework knows some of them when they are the error itself. A statement
/// that Spatie's library sent comes back inside Spatie's own error, so the causes are looked
/// through here. A change that has committed is never run again, whatever went wrong after it:
/// it would be made twice.
fn ended(error: &laravel::Error) -> Option<Ended> {
    if error.downcast_ref::<db::AfterCommitError>().is_some() {
        return None;
    }
    error.chain().find_map(|cause| {
        let Some(db::DatabaseError::Database(said)) = cause.downcast_ref::<db::DatabaseError>() else {
            return None;
        };

        match (said.kind, said.mysql_errno, said.code.as_deref()) {
            (db::ErrorKind::Deadlock | db::ErrorKind::SerializationFailure, _, _) | (_, Some(1020), _) => {
                Some(Ended::ToBeRunAgain)
            }
            (db::ErrorKind::Busy | db::ErrorKind::Locked, _, _) | (_, Some(1205), _) | (_, _, Some("55P03")) => {
                Some(Ended::AfterItsWait)
            }
            (_, Some(1969 | 3024), _) | (_, _, Some("57014")) => Some(Ended::OutOfTime),
            _ => None,
        }
    })
}

/// Why a change ended with nothing changed, at no fault of what was sent: the same change, sent
/// again a moment later, may go through. The person is told so in the form their address
/// answers a refusal, and is never shown the error page for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotNow {
    /// The database waited for a row someone else holds for as long as it waits, or ended the
    /// change to break a deadlock at every one of its tries.
    BeingChanged,
    /// The database did not finish it in the time it gives a statement, or the change had no more time.
    OutOfTime,
    /// The database did not say whether it keeps the change: it may have been made.
    Unknown,
    /// The copy is stopping, and the change could not be begun: see [`to_the_end`].
    Stopping,
}

impl NotNow {
    /// What a person is told: `nothing`, such as "Nothing was saved", then why, then to try
    /// again. `being_changed` is said of what someone else holds, such as "this file is".
    pub(crate) fn said(self, nothing: &str, being_changed: &str) -> String {
        match self {
            Self::BeingChanged => {
                format!("{nothing}: {being_changed} being changed by someone else just now. Try again in a moment.")
            }
            Self::OutOfTime => format!("{nothing}: the database did not finish it in time. Try again in a moment."),
            Self::Unknown => {
                "The database did not say whether this was done. Look how it stands before you send it again."
                    .to_owned()
            }
            Self::Stopping => {
                format!("{nothing}: the site was being stopped or restarted just then. Try again in a moment.")
            }
        }
    }
}

/// Whether a change ended with nothing changed because the database would not go on with it at
/// this moment, and why.
pub(crate) fn not_now(error: &laravel::Error) -> Option<NotNow> {
    if error.is::<NotKnown>() {
        return Some(NotNow::Unknown);
    }
    // At its own limit, or at the end of what its request had ([`change_in_turn`]).
    if error.status().as_u16() == 504 {
        return Some(NotNow::OutOfTime);
    }

    ended(error).map(|ended| match ended {
        Ended::ToBeRunAgain | Ended::AfterItsWait => NotNow::BeingChanged,
        Ended::OutOfTime => NotNow::OutOfTime,
    })
}

/// Runs a change in a transaction of its own, and runs it again from the start when the
/// database ends it to break a deadlock or for a serialization failure. Tried again, it reads
/// everything that decides it again: the items, and who is asking.
///
/// A wait for a row that the database itself ended is not run again, nor is a statement that
/// ran out of the time the database gives one. The database waited as long as whoever runs it
/// lets it wait, and a second try would take as long again with one of the copy's connections:
/// the change ends with that answer at once ([`not_now`]).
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
            Err(error) if ended(&error) == Some(Ended::ToBeRunAgain) => {
                tracing::debug!(attempt, reason = %error, "Media: a change was ended by the database and is run again");
            }
            answer => return answer,
        }
    }

    db::transaction(async |transaction| Box::pin(change(transaction)).await).await
}

/// How long a change may take, in seconds, the wait for the rows that others hold included.
pub(crate) const TAKES: u16 = 8;

/// The same for a change of what a person sent, `asked_by` them: it goes in turn with all that
/// packages change for people, which the admin counts for everyone together, and it has `seconds`,
/// which the database's server is told as well. So whatever holds the rows it needs, and for
/// however long, the pages keep connections of their own, and what waited is over by itself.
///
/// `None` is an upload's: its place among the uploads is leave for a connection already, and a
/// turn beside it would be a second one.
///
/// A change that is made is no error, whatever fails after its commit: the admin reports that.
pub(crate) async fn change_in_turn<T, F>(asked_by: Option<&Actor>, seconds: u16, change: F) -> laravel::Result<Made<T>>
where
    F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T> + Clone,
{
    let mut attempt = 1;
    loop {
        let once = change.clone();
        let once = async |transaction: &mut Transaction<'_>| Box::pin(once(transaction)).await;
        let made = match asked_by {
            Some(actor) => actor.access.made_within(seconds, once).await,
            None => made_within(seconds, once).await,
        };
        match made {
            Err(error) if attempt < ATTEMPTS && ended(&error) == Some(Ended::ToBeRunAgain) => {
                tracing::debug!(attempt, reason = %error, "Media: a change was ended by the database and is run again");
                attempt += 1;
            }
            answer => return answer,
        }
    }
}

/// A change that is to be run once, by whoever takes it out.
type Waiting<T> = Arc<Mutex<Option<BoxFuture<'static, laravel::Result<T>>>>>;

fn taken<T>(waiting: &Waiting<T>) -> Option<BoxFuture<'static, laravel::Result<T>>> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// What the framework is given to run, which takes the change out and runs it, and where the
/// change's answer arrives. Given up before it ran, it leaves the change where it was.
fn handed_over<T: Send + 'static>(
    waiting: &Waiting<T>,
) -> (
    BoxFuture<'static, laravel::Result<()>>,
    oneshot::Receiver<laravel::Result<T>>,
) {
    let (answers, answer) = oneshot::channel();
    let waiting = Arc::clone(waiting);
    let run = async move {
        if let Some(change) = taken(&waiting) {
            // Nobody listens when the sender has gone: the change is made all the same.
            let _ = answers.send(change.await);
        }

        Ok(())
    };

    (Box::pin(run), answer)
}

/// Runs a change to its end, whatever becomes of the request that asked for it, and of the copy
/// it runs in when that is told to stop.
///
/// The framework stops a handler at its next wait once its client has gone. A change runs as
/// work of its own, with the line it leaves in the log, and the handler waits for its answer: a
/// client that hangs up takes the wait away and nothing else. So an upload that was read whole
/// is stored and recorded, or neither.
///
/// The framework's graceful stop waits for the requests on their way and for its background
/// work, and for no task of anyone's own: so a change is background work. From the moment a stop
/// begins the framework takes no more of that, while a request that is on its way runs on: an
/// upload whose last bytes arrive then is still to be stored. What the framework takes until its
/// deadline is work that follows a commit. So the change is then the work of a transaction that
/// does nothing else: a begin and a commit, and only while the copy is stopping.
///
/// `not_begun` is what the request is answered when that transaction can't be had, as when the
/// database is away: nothing of the change was begun, and nothing of it will be. At the stop's
/// deadline (`SERVER_SHUTDOWN_TIMEOUT`, twenty seconds unless set) a change is cut where it is,
/// as a kill cuts it.
pub(crate) async fn to_the_end<T, F>(
    change: F,
    not_begun: impl FnOnce(NotNow) -> laravel::Result<T>,
) -> laravel::Result<T>
where
    F: Future<Output = laravel::Result<T>> + Send + 'static,
    T: Send + 'static,
{
    let waiting: Waiting<T> = Arc::new(Mutex::new(Some(Box::pin(change))));
    let (run, answer) = handed_over(&waiting);
    let (answer, why) = match laravel::task::background(run) {
        Ok(()) => (answer.await.ok(), None),
        Err(_) => {
            let (run, mut answer) = handed_over(&waiting);
            let followed = db::transaction(async move |_| db::after_commit(move || run).await).await;

            (answer.try_recv().ok(), followed.err())
        }
    };
    if let Some(answer) = answer {
        return answer;
    }
    let why = why.map_or_else(|| "it was cut".to_owned(), |why| why.to_string());
    // Still where it was put: nobody ran any of it, and taken out now nobody will.
    if taken(&waiting).is_some() {
        tracing::warn!(reason = %why, "Media: a change was not begun, since the copy is stopping, and nothing was changed");

        return not_begun(NotNow::Stopping);
    }

    Err(laravel::Error::msg(format!(
        "a change to the library stopped before its end: {why}"
    )))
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

    /// What ends a change for good, with the error it ended with. That a deadlock is run again,
    /// one met inside Spatie's library too, and that a wait the server ended is not, is asked of
    /// the three servers (`tests/waits/waits.py`): the framework lets nothing else make a
    /// server's own error.
    #[test]
    fn a_change_is_not_run_again_for_what_is_its_answer() {
        for answer in [
            laravel::Error::from(spatie_medialibrary::Error::Invalid("a file".into())),
            laravel::Error::from(spatie_medialibrary::Error::NotFound(7)),
            laravel::Error::from(std::io::Error::other("the store didn't answer")),
            laravel::Error::from(db::DatabaseError::PoolTimedOut),
            laravel::Error::msg("anything"),
        ] {
            assert_eq!(ended(&answer), None, "{answer}");
            assert_eq!(not_now(&answer), None, "{answer}");
        }
    }

    /// A change that may have been made isn't told as one that wasn't, though both are a `504`.
    #[test]
    fn a_change_that_may_have_been_made_is_told_as_that() {
        let not_known = laravel::Error::new(504, NotKnown);
        assert_eq!(not_now(&not_known), Some(NotNow::Unknown));
        let too_long = laravel::Error::new(504, std::io::Error::other("not through in time"));
        assert_eq!(not_now(&too_long), Some(NotNow::OutOfTime));
        assert_eq!(ended(&too_long), None, "it isn't begun again");

        let nothing = "Nothing was saved";
        assert!(!NotNow::Unknown.said(nothing, "this file is").contains(nothing));
        assert!(NotNow::OutOfTime.said(nothing, "this file is").contains(nothing));
    }
}
