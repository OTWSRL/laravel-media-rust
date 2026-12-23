//! The test of a bucket's settings: a small file is written under the bucket's folder with the
//! keys, read back with them, read once more with no key at the address browsers will load it
//! from, and deleted. A bucket's settings are saved only when this passes with exactly the
//! values being saved.
//!
//! What it says of a failure is the step that failed and what usually causes it, in words of
//! its own. Nothing the service answered is shown to anyone, and no key is in anything it says.

use std::time::Duration;

use futures_util::StreamExt;
use laravel::http::client;
use laravel::time::ToSpan;

use crate::place::{self, Bucket, Keys};
use crate::reach::{self, Refused, Rules};

/// How long the whole test may take.
const WHOLE: Duration = Duration::from_secs(40);

/// How long one attempt at a request of the test may take, in seconds.
const ATTEMPT_SECONDS: i64 = 8;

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
            Self::Write => "The connection test failed at its first step: a test file could not be written to the \
                            bucket. Check the bucket's name, the region, the address, and that the keys are right and \
                            may write to the folder."
                .to_owned(),
            Self::Read => "The connection test failed at its second step: the test file was written, and could not \
                           be read back with the keys. Check that the keys may read what they write."
                .to_owned(),
            Self::PublicRead => "The connection test failed at its third step: the test file was written, and a \
                                 browser could not load it from the public address. Check that the bucket lets \
                                 everyone read its files, and that the public address is the bucket's, folder \
                                 included."
                .to_owned(),
            Self::Delete => "The connection test failed at its last step: the test file was written and read, and \
                             could not be deleted. Check that the keys may delete files in the folder."
                .to_owned(),
            Self::TooLong => "The connection test took too long and was stopped. Check the address, and that the \
                              service answers."
                .to_owned(),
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

async fn steps(bucket: &Bucket, keys: &Keys, rules: &Rules) -> Result<Proven, Failed> {
    if !place::takes_buckets() {
        return Err(Failed::NoBuckets);
    }
    let service = bucket.connects_to(rules).map_err(Failed::Service)?;
    reach::addresses(&service, rules).await.map_err(Failed::Service)?;
    let disk = place::disk_of(bucket, Some(keys), ATTEMPT_SECONDS).map_err(|error| {
        tracing::warn!(reason = %for_the_log(&error), "Media: a storage's settings could not be made into a disk");
        Failed::Service(Refused::Unreadable)
    })?;
    // Where browsers will load the files from: the typed address, or the bucket's own, each
    // as the disk itself writes it, and judged as an address the server may connect to.
    let served_from = place::served_from(&disk)
        .await
        .map_err(|_| Failed::PublicAddress(Refused::Unreadable))?;
    let public = reach::read(&served_from, rules).map_err(Failed::PublicAddress)?;
    reach::addresses(&public, rules).await.map_err(Failed::PublicAddress)?;

    let file = format!("connection-test-{}.txt", laravel::str::random(32).to_lowercase());
    let written = laravel::str::random(64);
    if let Err(error) = disk.put(&file, written.clone()).await {
        tracing::warn!(step = "write", reason = %for_the_log(&error), "Media: a storage's connection test failed");
        return Err(Failed::Write);
    }
    // From here the file is there, and is removed whatever the next steps find.
    let found = async {
        match disk.get_with_limit(&file, MOST_READ as u64).await {
            Ok(read) if read.as_ref() == written.as_bytes() => {}
            Ok(_) => {
                tracing::warn!(step = "read", "Media: a storage's connection test read back another file than it wrote");
                return Err(Failed::Read);
            }
            Err(error) => {
                tracing::warn!(step = "read", reason = %for_the_log(&error), "Media: a storage's connection test failed");
                return Err(Failed::Read);
            }
        }
        match read_publicly(&public, &file, rules).await {
            Ok(read) if read == written.as_bytes() => Ok(()),
            Ok(_) => {
                tracing::warn!(step = "public read", "Media: a storage's public address served another file than was written");
                Err(Failed::PublicRead)
            }
            Err(why) => {
                tracing::warn!(step = "public read", reason = %why, "Media: a storage's connection test failed");
                Err(Failed::PublicRead)
            }
        }
    }
    .await;
    if let Err(error) = disk.delete(&file).await {
        tracing::warn!(step = "delete", reason = %for_the_log(&error), "Media: a storage's connection test failed");
        return Err(found.err().unwrap_or(Failed::Delete));
    }
    found?;

    Ok(Proven {
        served_from: public.written() + "/",
    })
}

/// Tests `bucket` with `keys`: see the module's own words. It runs to its end whatever becomes
/// of the request that asked, so that the file it wrote is removed.
pub(crate) async fn test(bucket: Bucket, keys: Keys) -> laravel::Result<Result<Proven, Failed>> {
    let tested = laravel::task::spawn(async move {
        let rules = Rules::of_application();

        tokio::time::timeout(WHOLE, steps(&bucket, &keys, &rules))
            .await
            .unwrap_or(Err(Failed::TooLong))
    })
    .await;

    tested.map_err(|stopped| laravel::Error::msg(format!("a storage's connection test stopped: {stopped}")))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Failed::Write,
            Failed::Read,
            Failed::PublicRead,
            Failed::Delete,
            Failed::TooLong,
        ];
        let said: std::collections::BTreeSet<String> = all.iter().map(|failed| failed.said()).collect();

        assert_eq!(said.len(), all.len());
    }
}
