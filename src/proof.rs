//! The test of a bucket's settings: a small file is written under the bucket's folder with the
//! keys, read back with them, read once more with no key at the address browsers will load it
//! from, and deleted. A bucket's settings are saved only when this passes with exactly the
//! values being saved.
//!
//! What it says of a failure is the step that failed and what usually causes it, in words of
//! its own. Nothing the service answered is shown to anyone, and no key is in anything it says.
//!
//! Its time is counted against the time a request has: the steps end within [`STEPS`] together,
//! each within the time of one attempt, and the removal of the test's file then has [`REMOVAL`]
//! of its own, also after a step was cut. How often the storage client tries a request inside
//! that time is not this module's to say: the client is the framework's, built with the
//! defaults of Amazon's own library (three attempts, or what `AWS_MAX_ATTEMPTS` says in the
//! environment of the whole process), and a disk takes no number of attempts. And how much of
//! an answer the client reads is bounded by that time alone, never by a size: see the README's
//! "A storage service is trusted like the database".

use std::time::Duration;

use futures_util::StreamExt;
use laravel::http::client;
use laravel::time::ToSpan;

use crate::actor::{self, NotNow};
use crate::place::{self, Bucket, Keys};
use crate::reach::{self, Refused, Rules};

/// How long the test's steps may take together, the looking up of names included. With the
/// removal's own time after it, the test is over well inside the thirty seconds the framework
/// gives a request, and the person reads this module's words and not a bare refusal.
const STEPS: Duration = Duration::from_secs(12);

/// How long one attempt at a request of the test may take, in seconds, and so how long one
/// step may: a step ends when an attempt's time is over, whatever the client would try next.
const ATTEMPT_SECONDS: i64 = 5;
const ATTEMPT: Duration = Duration::from_secs(ATTEMPT_SECONDS.unsigned_abs());

/// How long the removal of the test's file may take: time of its own, after the steps.
const REMOVAL: Duration = Duration::from_secs(6);

/// How much of an answer is read, at most, in bytes. The file that was written is 64.
const MOST_READ: usize = 1024;

/// Where the test failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failed {
    /// The application was built without the means to use a bucket.
    NoBuckets,
    /// The service's address is not one the server may connect to.
    Service(Refused),
    /// The public address is not one the server may connect to, or the admin's pages may load
    /// pictures from.
    PublicAddress(Refused),
    /// The address the files would be served from, folder included, is too long.
    TooLongTogether,
    /// The file could not be written.
    Write,
    /// The file could not be read back with the keys, or was not what was written.
    Read,
    /// The file could not be read with no key at its public address.
    PublicRead,
    /// The file could not be deleted.
    Delete,
    /// It took too long.
    TooLong,
    /// It was not begun: see [`actor::to_the_end`](crate::actor::to_the_end).
    NotBegun(NotNow),
}

impl Failed {
    /// What a person is told.
    pub(crate) fn said(self) -> String {
        match self {
            Self::NoBuckets => "This application was built without support for buckets, so files can be kept on this \
                                server's disk only. Whoever builds the application can turn it on: the framework's \
                                `s3` feature."
                .to_owned(),
            Self::Service(why) => format!(
                "The connection test did not start. The service's address: {}",
                why.said()
            ),
            Self::PublicAddress(why) => {
                format!("The connection test did not start. The public address: {}", why.said())
            }
            Self::TooLongTogether => format!(
                "The connection test did not start. The address the files would be served from is too long: the \
                 public address (or, without one, the bucket's own address) and the folder may be {} characters \
                 together. Shorten one of them.",
                reach::LONGEST
            ),
            Self::Write => "The connection test failed at its first step: a test file could not be written to the \
                            bucket. Check the bucket's name, the region, the address, and that the keys are right and \
                            may write to the folder."
                .to_owned(),
            Self::Read => "The connection test failed at its second step: the test file was written, and could not \
                           be read back with the keys. Check that the keys may read what they write."
                .to_owned(),
            Self::PublicRead => "The connection test failed at its third step: the test file was written, and could \
                                 not be read without a key at the address it would be served from. The library's \
                                 files have to be readable by everyone at that address: either everyone may read \
                                 the bucket, or its folder, or a public address in front of the bucket serves it \
                                 to everyone. A bucket that nobody may read without a key can't be used in this \
                                 version."
                .to_owned(),
            Self::Delete => "The connection test failed at its last step: the test file was written and read, and \
                             could not be deleted. Check that the keys may delete files in the folder."
                .to_owned(),
            Self::TooLong => "The connection test took too long and was stopped. Check the address, and that the \
                              service answers."
                .to_owned(),
            Self::NotBegun(why) => why.said("The connection test did not start", "the storages are"),
        }
    }
}

/// What went wrong, as the log keeps it: one line, of a bounded length, with nothing in it
/// that ends a line. The service's own words are in it, and are a stranger's.
fn for_the_log(error: &dyn std::fmt::Display) -> String {
    let said: String = error.to_string().chars().take(300).collect();

    said.escape_debug().to_string()
}

/// Reads the test file at `address` as a browser would: with no key, from an address that was
/// looked up and judged a moment ago and no other, following no redirect, and reading no more
/// than the file is long.
async fn read_publicly(address: &reach::Address, file: &str, rules: &Rules) -> Result<Vec<u8>, String> {
    let addresses = reach::addresses(address, rules)
        .await
        .map_err(|why| format!("{why:?}"))?;
    let host = address.host.clone();
    let request = client::get(format!("{}/{file}", address.written()))
        .timeout(ATTEMPT_SECONDS.seconds())
        .total_timeout(ATTEMPT_SECONDS.seconds())
        .configure_transport(move |transport| {
            let transport = transport.redirect(client::reqwest::redirect::Policy::none()).no_proxy();
            // The connection goes to the addresses that were judged. A service whoever runs
            // the application named as their own was not looked up, and is found by its name.
            if addresses.is_empty() {
                transport
            } else {
                transport.resolve_to_addrs(&host, &addresses)
            }
        });
    let answer = request.stream().await.map_err(|error| for_the_log(&error))?;
    if answer.status().as_u16() != 200 {
        return Err(format!("status {}", answer.status().as_u16()));
    }
    let mut read = Vec::new();
    let mut chunks = answer.chunks();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| for_the_log(&error))?;
        if read.len() + chunk.len() > MOST_READ {
            return Err("the answer is longer than the file".to_owned());
        }
        read.extend_from_slice(&chunk);
    }

    Ok(read)
}

/// What the test found: the address the bucket's files are served under, as its disk writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Proven {
    pub(crate) served_from: String,
}

/// A bucket's disk, built of its settings, and the address its files would be served from.
pub(crate) struct Served {
    disk: laravel::storage::Disk,
    public: reach::Address,
}

impl Served {
    /// The address, as a place keeps it and as a page names it: with a slash at its end.
    pub(crate) fn from(&self) -> String {
        self.public.written() + "/"
    }
}

/// Where the files of `bucket` would be served from: the typed public address, or the bucket's
/// own, each as the disk itself writes it, with the folder, and judged as an address the server
/// may connect to. Nothing is connected to and no name is looked up.
pub(crate) async fn serves(bucket: &Bucket, keys: &Keys, rules: &Rules) -> Result<Served, Failed> {
    if !place::takes_buckets() {
        return Err(Failed::NoBuckets);
    }
    bucket.connects_to(rules).map_err(Failed::Service)?;
    let disk = place::disk_of(bucket, Some(keys), ATTEMPT_SECONDS).map_err(|error| {
        tracing::warn!(reason = %for_the_log(&error), "Media: a storage's settings could not be made into a disk");
        Failed::Service(Refused::Unreadable)
    })?;
    let served_from = place::served_from(&disk)
        .await
        .map_err(|_| Failed::PublicAddress(Refused::Unreadable))?;
    // The two boxes each have a length of their own, and together they may be longer than an
    // address is taken: said as what it is, and not as an address that can't be read.
    if served_from.len() > reach::LONGEST {
        return Err(Failed::TooLongTogether);
    }
    let public = reach::read(&served_from, rules).map_err(Failed::PublicAddress)?;

    Ok(Served { disk, public })
}

/// One step: `request`, held to the time of one attempt. A step that is cut took too long.
async fn step<T, E>(request: impl Future<Output = Result<T, E>>) -> Result<Result<T, E>, Failed> {
    tokio::time::timeout(ATTEMPT, request)
        .await
        .map_err(|_| Failed::TooLong)
}

/// The three steps that write and read the test's file. `may_be_there` is set while the file
/// may be in the bucket: from the moment its write is sent, and no longer once the service has
/// answered that it did not take the file. A write that was cut says nothing either way.
async fn written_and_read(
    served: &Served,
    file: &str,
    rules: &Rules,
    may_be_there: &std::sync::atomic::AtomicBool,
) -> Result<(), Failed> {
    let disk = &served.disk;
    let written = laravel::str::random(64);
    may_be_there.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Err(error) = step(disk.put(file, written.clone())).await? {
        may_be_there.store(false, std::sync::atomic::Ordering::SeqCst);
        tracing::warn!(step = "write", reason = %for_the_log(&error), "Media: a storage's connection test failed");
        return Err(Failed::Write);
    }
    match step(disk.get_with_limit(file, MOST_READ as u64)).await? {
        Ok(read) if read.as_ref() == written.as_bytes() => {}
        Ok(_) => {
            tracing::warn!(
                step = "read",
                "Media: a storage's connection test read back another file than it wrote"
            );
            return Err(Failed::Read);
        }
        Err(error) => {
            tracing::warn!(step = "read", reason = %for_the_log(&error), "Media: a storage's connection test failed");
            return Err(Failed::Read);
        }
    }
    match read_publicly(&served.public, file, rules).await {
        Ok(read) if read == written.as_bytes() => Ok(()),
        Ok(_) => {
            tracing::warn!(
                step = "public read",
                "Media: a storage's public address served another file than was written"
            );
            Err(Failed::PublicRead)
        }
        Err(why) => {
            tracing::warn!(step = "public read", reason = %why, "Media: a storage's connection test failed");
            Err(Failed::PublicRead)
        }
    }
}

async fn steps(bucket: &Bucket, keys: &Keys, rules: &Rules) -> Result<Proven, Failed> {
    let served = serves(bucket, keys, rules).await?;
    let file = format!("connection-test-{}.txt", laravel::str::random(32).to_lowercase());
    let may_be_there = std::sync::atomic::AtomicBool::new(false);
    let found = tokio::time::timeout(STEPS, async {
        let service = bucket.connects_to(rules).map_err(Failed::Service)?;
        reach::addresses(&service, rules).await.map_err(Failed::Service)?;
        reach::addresses(&served.public, rules)
            .await
            .map_err(Failed::PublicAddress)?;

        written_and_read(&served, &file, rules, &may_be_there).await
    })
    .await
    .unwrap_or(Err(Failed::TooLong));
    if !may_be_there.load(std::sync::atomic::Ordering::SeqCst) {
        return found.map(|()| Proven {
            served_from: served.from(),
        });
    }
    // The file was written, or its write was cut and nobody knows: it is removed whatever the
    // steps found, also when one of them was cut, in time of its own.
    match tokio::time::timeout(REMOVAL, served.disk.delete(&file)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(step = "delete", reason = %for_the_log(&error), "Media: a storage's connection test failed");
            return Err(found.err().unwrap_or(Failed::Delete));
        }
        Err(_) => {
            tracing::warn!(
                step = "delete",
                file = %file,
                "Media: a storage's connection test could not remove its test file in time: the file may be left in \
                 the bucket's folder"
            );
            return Err(found.err().unwrap_or(Failed::TooLong));
        }
    }
    found?;

    Ok(Proven {
        served_from: served.from(),
    })
}

/// Tests `bucket` with `keys`: see the module's own words. It runs to its end whatever becomes
/// of the request that asked, and of the copy when that is told to stop, so that the file it
/// wrote is removed.
pub(crate) fn test(bucket: Bucket, keys: Keys) -> impl Future<Output = laravel::Result<Result<Proven, Failed>>> + Send {
    let test = async move {
        let rules = Rules::of_application();

        Ok(steps(&bucket, &keys, &rules).await)
    };

    actor::to_the_end(test, |why| Ok(Err(Failed::NotBegun(why))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As of any change that runs to its end: `whoever_waits_for_a_change_to_end_holds_no_more_than_a_pointer_to_it`.
    #[test]
    fn whoever_waits_for_a_storages_test_holds_no_more_than_a_pointer_to_it() {
        let bucket = Bucket {
            service: "aws".to_owned(),
            bucket: "files".to_owned(),
            region: "eu-central-1".to_owned(),
            endpoint: String::new(),
            path_style: false,
            folder: String::new(),
            public_url: String::new(),
        };
        let keys = Keys::of("", "", &bucket);

        let nothing = actor::to_the_end(std::future::ready(Ok(Err::<Proven, _>(Failed::NoBuckets))), |why| {
            Ok(Err(Failed::NotBegun(why)))
        });
        assert_eq!(size_of_val(&test(bucket, keys)), size_of_val(&nothing));
    }

    #[test]
    fn what_the_log_keeps_of_a_strangers_words_is_one_bounded_line() {
        let said = for_the_log(&format!(
            "AccessDenied\n2026-12-23 INFO forged line\r\n{}",
            "x".repeat(1000)
        ));

        assert!(!said.contains('\n') && !said.contains('\r'), "{said}");
        assert!(said.len() <= 320, "{}", said.len());
    }

    #[test]
    fn every_failure_is_said_in_words_of_its_own() {
        let all = [
            Failed::NoBuckets,
            Failed::Service(Refused::Inside),
            Failed::PublicAddress(Refused::NotHttps),
            Failed::TooLongTogether,
            Failed::Write,
            Failed::Read,
            Failed::PublicRead,
            Failed::Delete,
            Failed::TooLong,
            Failed::NotBegun(NotNow::Stopping),
        ];
        let said: std::collections::BTreeSet<String> = all.iter().map(|failed| failed.said()).collect();

        assert_eq!(said.len(), all.len());
    }

    #[test]
    fn the_whole_test_and_its_removal_fit_the_time_a_request_has_with_room() {
        // The framework ends a request after thirty seconds.
        assert!(STEPS + REMOVAL <= Duration::from_secs(20));
        assert!(ATTEMPT < STEPS);
    }
}
