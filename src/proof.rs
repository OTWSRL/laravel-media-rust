//! The test of a bucket's settings: a small file is written under the bucket's folder with the
//! keys, read back with them, read once more with no key at the address browsers will load it
//! from, and deleted. A bucket's settings are saved only when this passes with exactly the
//! values being saved.
//!
//! Where files are private the step without a key is another one: the file opens at an address
//! that was signed for it, and nobody opens it without the signature or lists its folder.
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
use laravel::http::client::StreamedResponse;
use laravel::time::ToSpan;

use crate::actor::{self, NotNow};
use crate::place::{self, Bucket, Keys};
use crate::reach::{self, Refused, Rules};
use crate::said::{Hidden, for_the_log};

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
    /// The files are to be private, and the file could not be opened at a signed address.
    SignedRead,
    /// The files are to be private, and everyone can open them at their plain address.
    OpenToAll,
    /// The files are to be private, and everyone can list them.
    ListedToAll,
    /// The files are to be private, and the service neither opened the file nor refused it.
    NotSaid,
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
                                 to everyone. For a bucket that nobody may read without a key, tick \"Files are \
                                 private\"."
                .to_owned(),
            Self::SignedRead => "The connection test failed at its third step: the test file was written, and could \
                                 not be opened with an address that was signed for it. Check the region, and that \
                                 the bucket is reached the way the service wants it: as part of the path, or in \
                                 front of the service's name."
                .to_owned(),
            Self::OpenToAll => "The connection test failed: everyone can open the bucket's files without a signed \
                                address, so they would not be private. Close the bucket, or its folder, to everyone \
                                but the keys, or untick \"Files are private\"."
                .to_owned(),
            Self::ListedToAll => "The connection test failed: everyone can list the bucket's folder, so they could \
                                  find each file's address and it would not be private. Take the permission to list \
                                  the bucket away from everyone, or untick \"Files are private\"."
                .to_owned(),
            Self::NotSaid => "The connection test failed: it could not be found out whether the bucket is closed. \
                              Asked for a file without a key, the service neither gave nor refused it. Try again, \
                              and check the address and the region."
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

/// What `address`'s own service answers when `url`, which is one of its addresses, is opened as a browser would: with
/// no key, from an address that was looked up and judged as it is connected to, and following no redirect.
async fn opened(address: &reach::Address, url: &str) -> Result<StreamedResponse, String> {
    let request = address
        .client()
        .get(url)
        .timeout(ATTEMPT_SECONDS.seconds())
        .total_timeout(ATTEMPT_SECONDS.seconds());

    request.stream().await.map_err(|error| for_the_log(&error.into()))
}

/// Reads the test file at `url` ([`opened`]), and no more of an answer than the file is long.
async fn read_publicly(address: &reach::Address, url: &str) -> Result<Vec<u8>, String> {
    let answer = opened(address, url).await?;
    if answer.status().as_u16() != 200 {
        return Err(format!("status {}", answer.status().as_u16()));
    }
    let mut read = Vec::new();
    let mut chunks = answer.chunks();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| for_the_log(&error.into()))?;
        if read.len() + chunk.len() > MOST_READ {
            return Err("the answer is longer than the file".to_owned());
        }
        read.extend_from_slice(&chunk);
    }

    Ok(read)
}

/// Whether the answer `status` refuses what was asked for, where it says so at all. A service's own no does: a fault of
/// its own, a way to somewhere else, or that it was asked too often or too slowly says nothing of who may read the
/// bucket.
fn refuses(status: u16) -> Option<bool> {
    match status {
        408 | 429 => None,
        200..=299 => Some(false),
        400..=499 => Some(true),
        _ => None,
    }
}

/// Whether the service refuses what `url` asks for ([`refuses`]).
async fn is_refused(address: &reach::Address, url: &str) -> Result<bool, Failed> {
    let said = match opened(address, url).await {
        Ok(answer) => {
            let status = answer.status().as_u16();
            if let Some(refused) = refuses(status) {
                return Ok(refused);
            }

            format!("status {status}")
        }
        Err(why) => why,
    };
    tracing::warn!(step = "closed", reason = %said, "Media: a storage's connection test failed");

    Err(Failed::NotSaid)
}

/// What the test found: the address the bucket's files are served under, as its disk writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Proven {
    pub(crate) served_from: String,
}

/// A bucket's disk, built of its settings, and the address its files would be served from.
pub(crate) struct Served {
    disk: laravel::storage::Disk,
    /// The keys it is asked with.
    hidden: Hidden,
    public: reach::Address,
}

impl Served {
    /// The address, as a place keeps it and as a page names it: with a slash at its end.
    pub(crate) fn from(&self) -> String {
        self.public.written() + "/"
    }

    /// Writes into the log what the service said at this step.
    fn fails(&self, step: &'static str, error: &laravel::Error) {
        tracing::warn!(step, reason = %self.hidden.log(error), "Media: a storage's connection test failed");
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
        tracing::warn!(
            reason = %Hidden::of(keys).log(&error),
            "Media: a storage's settings could not be made into a disk"
        );
        Failed::Service(Refused::Unreadable)
    })?;
    let served_from = if bucket.private {
        place::signed_from(&disk).await
    } else {
        place::served_from(&disk).await
    };
    let served_from = served_from.map_err(|_| Failed::PublicAddress(Refused::Unreadable))?;
    // The two boxes each have a length of their own, and together they may be longer than an
    // address is taken: said as what it is, and not as an address that can't be read.
    if served_from.len() > reach::LONGEST {
        return Err(Failed::TooLongTogether);
    }
    let public = reach::read(&served_from, rules).map_err(Failed::PublicAddress)?;

    Ok(Served {
        disk,
        hidden: Hidden::of(keys),
        public,
    })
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
    bucket: &Bucket,
    file: &str,
    may_be_there: &std::sync::atomic::AtomicBool,
) -> Result<(), Failed> {
    let disk = &served.disk;
    let written = laravel::str::random(64);
    may_be_there.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Err(error) = step(disk.put(file, written.clone())).await? {
        may_be_there.store(false, std::sync::atomic::Ordering::SeqCst);
        served.fails("write", &error);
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
            served.fails("read", &error);
            return Err(Failed::Read);
        }
    }
    let url = format!("{}/{file}", served.public.written());
    if bucket.private {
        return opens_with_a_signature_alone(served, bucket, (file, &url), &written).await;
    }
    match read_publicly(&served.public, &url).await {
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

/// The step without a key where files are private: `file`, in which `written` stands, opens at a signed address. At its
/// plain one, `url`, nobody opens it, and nobody lists the folder it lies in: a file's address on the site is put
/// together of what its place in the bucket is called.
async fn opens_with_a_signature_alone(
    served: &Served,
    bucket: &Bucket,
    (file, url): (&str, &str),
    written: &str,
) -> Result<(), Failed> {
    let signed = served.disk.temporary_url(file, 1.minutes()).await.map_err(|error| {
        served.fails("sign", &error);
        Failed::SignedRead
    })?;
    match read_publicly(&served.public, &signed).await {
        Ok(read) if read == written.as_bytes() => {}
        Ok(_) => {
            tracing::warn!(
                step = "signed read",
                "Media: a storage's signed address served another file than was written"
            );
            return Err(Failed::SignedRead);
        }
        Err(why) => {
            tracing::warn!(step = "signed read", reason = %why, "Media: a storage's connection test failed");
            return Err(Failed::SignedRead);
        }
    }
    if !is_refused(&served.public, url).await? {
        return Err(Failed::OpenToAll);
    }
    let folder = served.public.written();
    let top = folder
        .strip_suffix(&bucket.folder)
        .unwrap_or(&folder)
        .trim_end_matches('/');
    let listing = format!("{top}/?list-type=2&max-keys=1&prefix={}", bucket.folder);
    if !is_refused(&served.public, &listing).await? {
        return Err(Failed::ListedToAll);
    }

    Ok(())
}

async fn steps(bucket: &Bucket, keys: &Keys, rules: &Rules) -> Result<Proven, Failed> {
    let served = serves(bucket, keys, rules).await?;
    let file = format!("connection-test-{}.txt", laravel::str::random(32).to_lowercase());
    let may_be_there = std::sync::atomic::AtomicBool::new(false);
    let found = tokio::time::timeout(STEPS, async {
        let service = bucket.connects_to(rules).map_err(Failed::Service)?;
        service.leads_outside().await.map_err(Failed::Service)?;
        served.public.leads_outside().await.map_err(Failed::PublicAddress)?;

        written_and_read(&served, bucket, &file, &may_be_there).await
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
            served.fails("delete", &error);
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

    #[test]
    fn a_bucket_is_closed_only_where_the_service_says_no() {
        for no in [400, 401, 403, 404] {
            assert_eq!(refuses(no), Some(true), "{no}");
        }
        for given in [200, 206] {
            assert_eq!(refuses(given), Some(false), "{given}");
        }
        for nothing in [301, 302, 307, 408, 429, 500, 503] {
            assert_eq!(refuses(nothing), None, "{nothing}");
        }
    }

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
            private: false,
        };
        let keys = Keys::of("", "", &bucket);

        let nothing = actor::to_the_end(std::future::ready(Ok(Err::<Proven, _>(Failed::NoBuckets))), |why| {
            Ok(Err(Failed::NotBegun(why)))
        });
        assert_eq!(size_of_val(&test(bucket, keys)), size_of_val(&nothing));
    }

    #[test]
    fn every_failure_is_said_in_words_of_its_own() {
        let all = [
            Failed::NoBuckets,
            Failed::Service(Refused::NotOutside),
            Failed::PublicAddress(Refused::NotHttps),
            Failed::TooLongTogether,
            Failed::Write,
            Failed::Read,
            Failed::PublicRead,
            Failed::SignedRead,
            Failed::OpenToAll,
            Failed::ListedToAll,
            Failed::NotSaid,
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
