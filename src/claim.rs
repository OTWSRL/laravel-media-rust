//! A run's claim on one record: how `media:move` keeps two of itself, and a deletion, from working on the same
//! file at once, without holding anything of the database while a file is on its way.
//!
//! A long film takes an hour to copy, and no lock of a database's may last that long. So a run writes into the
//! record itself that it is at it, and until when. It says so again while it goes on, and a run that is gone
//! says nothing any more: its claim runs out by itself, and nobody has to clean up after it. Whoever finds a
//! claim that isn't over leaves the record alone.
//!
//! The claim goes by the clocks of the machines the runs are on, which have to agree within half a minute.

use std::time::Duration;

use laravel::console::Shutdown;
use spatie_medialibrary::Media;

use crate::elsewhere::{Claim, Elsewhere};
use crate::records;
use crate::said::for_the_log;

/// How long a claim lasts, in seconds: as long as the file that a killed run was at is waited for.
const LASTS: i64 = 180;

/// How often a run says that it is still at a file.
const RENEWED_EVERY: Duration = Duration::from_secs(60);

/// How long before the end of its claim a run that couldn't renew it lets go of the file, in seconds: time in
/// which a request that is on its way to a storage ends.
const LETS_GO_BEFORE: i64 = 30;

/// How long a run waits after a renewal that failed, before it tries again.
const TRIES_AGAIN: Duration = Duration::from_secs(5);

/// How often somebody else may change a record between its reading and its writing before the run gives up.
const OVERTAKEN: usize = 5;

/// What a run has just done with a record: the moments between which others may come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// The record is claimed, and says where the copies will lie. None is written yet.
    Claimed,
    /// The files are at the new place, and were compared. The record names the old one.
    Copied,
    /// The record names the new place.
    TurnedOver,
    /// The files at the new place were read once more. No old one is removed yet.
    Checked,
    /// The old files are gone. The record still names them as old.
    Removed,
}

/// What a test has others do there: it is given the step, once each time one is reached.
#[cfg(test)]
pub(crate) type Meanwhile = std::sync::Arc<dyn Fn(Step) -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;

/// One run of the command.
pub(crate) struct Run {
    /// The name it made for itself.
    by: String,
    lasts: i64,
    renewed_every: Duration,
    lets_go_before: i64,
    /// Says when the run was told to stop.
    stop: Option<Shutdown>,
    #[cfg(test)]
    meanwhile: Option<Meanwhile>,
}

impl std::fmt::Debug for Run {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Run")
            .field("by", &self.by)
            .finish_non_exhaustive()
    }
}

/// What became of a claim.
#[derive(Debug)]
pub(crate) enum Taken {
    /// The record is this run's for now. This is what it says, the claim included.
    Claimed(Box<Media>),
    /// It is another run's until then.
    Held(i64),
    /// The run doesn't want it any more: it isn't what it was.
    NotWanted,
    /// What it says of its files at other places can't be read.
    Unreadable,
    /// It was deleted.
    Gone,
}

/// Why a run stopped working on a record it had claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lost {
    /// The record was deleted.
    Gone,
    /// The claim is another run's by now, or couldn't be renewed in time.
    Claim,
    /// The run was told to stop.
    Stopped,
}

pub(crate) fn now() -> i64 {
    laravel::now().timestamp().as_second()
}

impl Run {
    pub(crate) fn new(stop: Option<Shutdown>) -> Self {
        Self {
            by: laravel::str::uuid().to_string(),
            lasts: LASTS,
            renewed_every: RENEWED_EVERY,
            lets_go_before: LETS_GO_BEFORE,
            stop,
            #[cfg(test)]
            meanwhile: None,
        }
    }

    /// Says that `step` is done. Nothing comes of it outside the tests.
    #[cfg_attr(not(test), allow(clippy::unused_async, clippy::unused_self))]
    pub(crate) async fn has_reached(&self, step: Step) {
        #[cfg(test)]
        if let Some(meanwhile) = &self.meanwhile {
            meanwhile(step).await;
        }
        #[cfg(not(test))]
        let _ = step;
    }

    /// The same run, with what others do at each of its steps.
    #[cfg(test)]
    pub(crate) fn meeting(self, meanwhile: Meanwhile) -> Self {
        Self {
            meanwhile: Some(meanwhile),
            ..self
        }
    }

    /// One whose claims last `lasts` seconds and are renewed `renewed_every`: a test doesn't wait for minutes.
    #[cfg(test)]
    pub(crate) fn with_claims_of(lasts: i64, renewed_every: Duration, lets_go_before: i64) -> Self {
        Self {
            lasts,
            renewed_every,
            lets_go_before,
            ..Self::new(None)
        }
    }

    pub(crate) fn is_told_to_stop(&self) -> bool {
        self.stop.as_ref().is_some_and(Shutdown::is_requested)
    }

    pub(crate) async fn is_stopped(&self) {
        match &self.stop {
            Some(stop) => stop.wait().await,
            None => std::future::pending().await,
        }
    }

    /// Claims the record `id` of the file `uuid`, and writes with it what `wants` has it say. `wants` is asked
    /// of the record as it stands, again each time somebody changed it first, and says whether it is still one
    /// to work on. A claim of this run's own is renewed.
    pub(crate) async fn claims(
        &self,
        id: i64,
        uuid: &str,
        wants: impl Fn(&Media, &mut Elsewhere) -> bool,
    ) -> laravel::Result<Taken> {
        for _ in 0..OVERTAKEN {
            let Some(mut media) = records::find(id, uuid).await? else {
                return Ok(Taken::Gone);
            };
            let Ok(mut said) = Elsewhere::of(&media) else {
                return Ok(Taken::Unreadable);
            };
            let now = now();
            if let Some(until) = said.held_from(&self.by, now) {
                return Ok(Taken::Held(until));
            }
            if !wants(&media, &mut said) {
                return Ok(Taken::NotWanted);
            }
            said.claim = Some(Claim {
                by: self.by.clone(),
                until: now + self.lasts,
            });
            said.said_by(&mut media)?;
            if records::write(&mut media).await? {
                return Ok(Taken::Claimed(Box::new(media)));
            }
        }

        Err(changed_too_often(id))
    }

    /// Whether `said` has this run's claim.
    pub(crate) fn has(&self, said: &Elsewhere) -> bool {
        said.claim.as_ref().is_some_and(|claim| claim.by == self.by)
    }

    /// Lets go of the record, with what `leaves` has it say from then on. The record as it is by then, or `None`
    /// when it is gone. A record that isn't this run's any more is left as it is.
    pub(crate) async fn lets_go(
        &self,
        id: i64,
        uuid: &str,
        leaves: impl Fn(&mut Elsewhere),
    ) -> laravel::Result<Option<Media>> {
        for _ in 0..OVERTAKEN {
            let Some(mut media) = records::find(id, uuid).await? else {
                return Ok(None);
            };
            let Ok(mut said) = Elsewhere::of(&media) else {
                return Ok(Some(media));
            };
            if !self.has(&said) {
                return Ok(Some(media));
            }
            said.claim = None;
            leaves(&mut said);
            said.said_by(&mut media)?;
            if records::write(&mut media).await? {
                return Ok(Some(media));
            }
        }

        Err(changed_too_often(id))
    }

    /// Does `work` on the record `claimed` for as long as it is this run's: says every now and then that it is
    /// still at it, and gives the work up where that isn't so any more.
    pub(crate) async fn while_it_is_ours<T>(&self, claimed: &Media, work: impl Future<Output = T>) -> Result<T, Lost> {
        let mut work = std::pin::pin!(work);
        let mut until = now() + self.lasts;
        let mut wait = self.renewed_every;
        loop {
            tokio::select! {
                biased;
                () = self.is_stopped() => return Err(Lost::Stopped),
                done = &mut work => return Ok(done),
                () = tokio::time::sleep(wait) => {}
            }
            // The work goes on while the claim is renewed, and a renewal that was begun ends.
            let mut renewal = std::pin::pin!(self.renews(claimed, until));
            let (renewed, done) = tokio::select! {
                renewed = &mut renewal => (renewed, None),
                done = &mut work => (renewal.await, Some(done)),
            };
            if let Some(done) = done {
                // Whether it is still this run's is asked by whatever writes the end of the work down.
                return Ok(done);
            }
            match renewed {
                Ok(renewed) => (until, wait) = (renewed?, self.renewed_every),
                Err(error) => {
                    tracing::warn!(
                        media = %claimed.id,
                        reason = %for_the_log(&error),
                        "Media: a claim on a file that is being moved could not be renewed"
                    );
                    wait = TRIES_AGAIN;
                }
            }
            if now() + self.lets_go_before >= until {
                return Err(Lost::Claim);
            }
        }
    }

    /// Says that this run is still at the record: until when it counts on it from now on.
    async fn renews(&self, claimed: &Media, until: i64) -> laravel::Result<Result<i64, Lost>> {
        let left = u64::try_from(until - self.lets_go_before - now()).unwrap_or(0);
        let renewal = async {
            let uuid = claimed.uuid.to_string();
            // Without the claim the record isn't this run's to write to, also where nobody else has it.
            let taken = self.claims(claimed.id, &uuid, |_, said| self.has(said)).await?;

            Ok(match taken {
                Taken::Claimed(_) => Ok(now() + self.lasts),
                Taken::Gone => Err(Lost::Gone),
                Taken::Held(_) | Taken::NotWanted | Taken::Unreadable => Err(Lost::Claim),
            })
        };

        tokio::time::timeout(Duration::from_secs(left), renewal)
            .await
            .unwrap_or(Ok(Err(Lost::Claim)))
    }
}

fn changed_too_often(id: i64) -> laravel::Error {
    laravel::Error::msg(format!(
        "the record {id} was changed by somebody else each time it was to be written"
    ))
}
