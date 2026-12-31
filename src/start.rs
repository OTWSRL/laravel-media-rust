//! What the package refuses to start with.
//!
//! The library keeps no file in a bucket while its rows are in SQLite. Spatie's media library
//! writes a file inside a database transaction of its own, SQLite lets one writer in at a time,
//! and so every request that writes would wait for each file's way to the bucket, and fail when
//! the bucket is slow. An application whose environment names that pairing does not start, and
//! is told why and what to change.
//!
//! The framework starts every provider before it knows which console command it was started
//! for, and a provider that fails stops them all: the server, a worker, and `migrate` alike. It
//! gives a provider nothing to ask which one it is. So the process's own first argument is read
//! here: when it is, to the letter, one of the commands that whoever runs the site needs to put
//! it right, the application is let through, since none of them stores a file. Everything else
//! is refused: the server and a worker, a command with an option in front of it, and whatever
//! else is not one of those commands. The framework takes a first argument that begins with
//! no dash for the command, so what is let through here is a command it runs. That reading
//! still stands in for the framework's, so it is not the only door: an upload asks the same
//! question itself, of what is true when it arrives.

use std::ffi::OsString;

use laravel::config::filesystems::DiskConfig;

use crate::closed;
use crate::place::{self, NewFiles};

/// The console commands that run whatever the environment says of the library's storage: what
/// sets a new site up, and what says how to. None of them stores a file.
const PUT_RIGHT: [&str; 11] = [
    "admin:install",
    "help",
    "key:generate",
    "list",
    "migrate",
    "migrate:fresh",
    "migrate:install",
    "migrate:refresh",
    "migrate:reset",
    "migrate:rollback",
    "migrate:status",
];

/// Whether the process was started for one of the commands in [`PUT_RIGHT`], or only to print
/// its help or its version, by `arguments`: everything after the program's own name. It was
/// when the first of them is such a command, or one of those four flags, to the letter.
pub(crate) fn only_puts_right(arguments: &[OsString]) -> bool {
    arguments
        .first()
        .and_then(|first| first.to_str())
        .is_some_and(|first| PUT_RIGHT.contains(&first) || matches!(first, "-h" | "--help" | "-V" | "--version"))
}

/// Stops the application when its rows are in SQLite and the environment sends the library's
/// new files to a bucket, unless it was started only to be put right.
///
/// Nothing is read from the database for it, and the places saved on the Media Settings screen
/// are not looked at: a site that was moved to SQLite with a bucket chosen there starts, so
/// that an administrator can choose this server's disk, and its uploads are refused until then.
///
/// An application's own provider of disks is not asked here: it may answer for a request, and
/// asking it would build disks before the application has started. Each upload asks it.
pub(crate) async fn refuses_sqlite_with_a_bucket() -> laravel::Result<()> {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    if only_puts_right(&arguments) || !place::rows_are_in_sqlite() || place::has_its_own_disks().await? {
        return Ok(());
    }
    if place::sqlite_with_a_bucket(NewFiles::AsTheEnvironmentSays).await? {
        return Err(laravel::Error::msg(format!(
            "MEDIA_DISK or MEDIA_CONVERSIONS_DISK names a bucket for the library's files. {} Set MEDIA_DISK to a disk \
             of this server, such as `public`, and leave MEDIA_CONVERSIONS_DISK unset. `migrate`, `key:generate` and \
             `admin:install` run as it is; the server and a worker do not start.",
            place::NO_BUCKET_ON_SQLITE
        )));
    }

    Ok(())
}

/// Stops the application when `MEDIA_PRIVATE_DISKS` names a disk whose files can't be opened with a signed address.
/// Whoever wrote the name counts on its files being closed, and pages would show addresses that open nothing.
///
/// # Errors
///
/// Says which name it is, and why.
pub(crate) async fn refuses_private_disks_that_sign_nothing(names: &[String]) -> laravel::Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    // A provider of the application's own answers for names that its settings don't have.
    let more_disks = place::has_its_own_disks().await?;
    let disks = &laravel::config::config().filesystems.disks;
    for name in names {
        let why = match disks.get(name) {
            Some(DiskConfig::S3(_) | DiskConfig::LaravelCloud(_)) => continue,
            None if place::place_of(name).is_some() => {
                "a storage of the Media Settings screen. Whether its files are private is said there"
            }
            None if more_disks => continue,
            None => "no disk of the application's",
            Some(DiskConfig::Local(_)) => "a folder of this server. Only a bucket's files can be private",
            Some(_) => {
                "no bucket itself. Name the buckets it reads from and writes to, and set MEDIA_DISK to one of them"
            }
        };

        return Err(laravel::Error::msg(format!(
            "MEDIA_PRIVATE_DISKS names `{}`, which is {why}. Correct the name, or take it out of the list.",
            name.escape_debug()
        )));
    }

    Ok(())
}

/// Stops the application when the disk the environment names for the library's files is private and the one for their
/// smaller sizes isn't, or the other way round. `library` is what Spatie's library was set up with, by the environment and
/// by the application.
///
/// An application's own provider of disks answers with names of its own, and is not asked here. Each upload asks it.
///
/// # Errors
///
/// Says which disks they are, and the two ways out.
pub(crate) async fn refuses_sizes_apart_from_private_files(
    library: &spatie_medialibrary::Config,
    private: &[String],
) -> laravel::Result<()> {
    let why = closed::refuses_halves(&library.disk, library.conversions_disk.as_deref(), private);
    match why {
        Some(why) if !place::has_its_own_disks().await? => Err(laravel::Error::msg(why)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started_with(arguments: &[&str]) -> bool {
        only_puts_right(&arguments.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn only_the_commands_that_put_a_site_right_are_let_through() {
        for arguments in [
            vec!["migrate"],
            vec!["migrate", "--force"],
            vec!["migrate:fresh", "--force"],
            vec!["migrate:status"],
            vec!["key:generate"],
            vec!["admin:install"],
            vec!["list"],
            vec!["help", "serve"],
            vec!["--help"],
            vec!["-V"],
        ] {
            assert!(started_with(&arguments), "{arguments:?}");
        }
        for arguments in [
            vec![],
            vec!["serve"],
            vec!["serve", "--host", "0.0.0.0"],
            // The framework starts the server for these.
            vec!["--host", "0.0.0.0"],
            vec!["--port=8000"],
            vec!["queue:work"],
            vec!["queue:work", "--queue=media,default,media-sizes"],
            vec!["schedule:run"],
            vec!["route:list"],
            vec!["media-library:clear", "media_item"],
            vec!["media-library:regenerate"],
            vec!["tinker"],
            // An option in front of a command, and one of those commands as a later argument.
            vec!["--quiet", "migrate"],
            vec!["-q", "migrate"],
            vec!["--host", "migrate"],
            vec!["serve", "--help"],
            vec!["serve", "key:generate"],
            // What is no command of the list by a letter, a case or a space.
            vec!["Migrate"],
            vec!["migrate "],
            vec!["migrate:"],
            vec!["migratefresh"],
            vec!["serve", "migrate"],
            // A test binary's own arguments.
            vec!["--test-threads", "1"],
            vec!["a_test_by_its_name"],
        ] {
            assert!(!started_with(&arguments), "{arguments:?}");
        }
    }
}
