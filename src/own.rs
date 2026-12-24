//! What this package sets of Spatie's media library for itself, and how an application that set
//! one of the same things is told.
//!
//! A media library has one path generator, one provider of disks and one job for its sizes, and
//! this package's take those places: the first two stand in front of the application's own,
//! which is handed to the package. Set inside `.library(..)`, which is where Spatie's own
//! documents set them, the application's would be taken out without a word: every file of every
//! model would go to other folders, or to other disks. So such an application does not start.
//!
//! Spatie's library has no call that says what it holds. So a stand-in of this package's is put
//! in each of the three places before the application sets the library up. Each carries a mark
//! that is shared with nothing else: afterwards a mark that nobody else holds belonged to a
//! stand-in that was taken out.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use spatie_medialibrary::{
    Conversion, DefaultPathGenerator, DiskProvider, Error, Media, MediaLibrary, ModelRef, PathGenerator, ResolvedDisk,
};

use crate::jobs::MakeSize;
use crate::sizes;

/// One of the places: the call that sets it, the mark its stand-in carries, and what to do instead.
struct Own {
    call: &'static str,
    mark: Arc<()>,
    instead: &'static str,
}

impl Own {
    fn new(call: &'static str, instead: &'static str) -> Self {
        Self {
            call,
            mark: Arc::new(()),
            instead,
        }
    }

    /// Whether somebody holds the stand-in still.
    fn is_held(&self) -> bool {
        Arc::strong_count(&self.mark) > 1
    }
}

/// Spatie's own paths and the framework's own disks, for as long as the application sets the
/// library up.
struct StandsIn {
    paths: DefaultPathGenerator,
    _mark: Arc<()>,
}

impl StandsIn {
    fn for_the(own: &Own) -> Self {
        Self {
            paths: DefaultPathGenerator::default(),
            _mark: Arc::clone(&own.mark),
        }
    }
}

impl PathGenerator for StandsIn {
    fn directory(&self, media: &Media) -> String {
        self.paths.directory(media)
    }
}

impl DiskProvider for StandsIn {
    fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<ResolvedDisk, Error>> {
        Box::pin(async move { Ok(ResolvedDisk::new(laravel::storage::disk(name)?)) })
    }
}

/// Has the application set `library` up with `configure`, and then this package with `ours`,
/// which sets each of the three places and the library's own collections.
///
/// # Errors
///
/// Fails when `configure` set one of the places, or one of the library's own collections, and
/// names each with what to do instead. Fails too when `configure` kept a copy of the library:
/// the copy holds the stand-ins, so that nothing can be said of what the library itself holds,
/// and a copy made there has none of what this package adds.
pub(crate) fn set_up(
    library: &mut MediaLibrary,
    configure: &dyn Fn(&mut MediaLibrary),
    ours: impl FnOnce(&mut MediaLibrary),
) -> laravel::Result<()> {
    let places = [
        Own::new(
            "path_generator",
            "Hand the generator over with `otwdesign_media::service_provider().path_generator(..)`.",
        ),
        Own::new(
            "disk_provider",
            "Hand the provider over with `otwdesign_media::service_provider().disk_provider(..)`.",
        ),
        Own::new(
            "conversion_job",
            "Leave the call out: with this package every model's sizes are made by its own job, `media.size`.",
        ),
    ];
    let [paths, disks, job] = &places;
    library.path_generator(StandsIn::for_the(paths));
    library.disk_provider(StandsIn::for_the(disks));
    let mark = Arc::clone(&job.mark);
    library.conversion_job(move |media_id, conversion: Conversion| {
        let _held = &mark;

        MakeSize { media_id, conversion }
    });

    configure(library);

    let mut set: Vec<String> = places
        .iter()
        .filter(|place| !place.is_held())
        .map(|place| format!("`library.{}(..)`: {}", place.call, place.instead))
        .collect();
    let owner = ModelRef::new(sizes::OWNER, 0_i64);
    set.extend(
        library
            .registered_collections(&owner)
            .into_iter()
            .filter(|collection| sizes::is_a_collection_of_the_librarys(&collection.name))
            .map(|collection| {
                format!(
                    "`library.register_collection(\"{}\", ..)` for the collection `{}`: Leave the call out: the \
                     collection is the library's own.",
                    sizes::OWNER,
                    collection.name
                )
            }),
    );
    if !set.is_empty() {
        return Err(laravel::Error::msg(format!(
            "The application set, inside `otwdesign_media::service_provider().library(..)`, what this package sets \
             there itself, and what it set would be replaced: files would go to other folders or other disks than it \
             meant. {}",
            set.join(" ")
        )));
    }

    ours(library);
    // The library let go of every stand-in just now. One that is held still is held by a copy.
    if places.iter().any(Own::is_held) {
        return Err(laravel::Error::msg(
            "The application kept a copy of Spatie's media library inside \
             `otwdesign_media::service_provider().library(..)`. The copy has none of what this package adds to the \
             library: it would store files in other places and find none of the saved storages. Take the library from \
             the container instead, once the application has started: `laravel::resolve::<MediaLibrary>()`.",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, OnceLock};

    use spatie_medialibrary::Collection;

    use super::*;

    struct Tenants;

    impl PathGenerator for Tenants {
        fn directory(&self, media: &Media) -> String {
            format!("tenant-7/{}", media.id)
        }
    }

    impl DiskProvider for Tenants {
        fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<ResolvedDisk, Error>> {
            Box::pin(async move { Err(Error::Invalid(name.to_owned())) })
        }
    }

    /// What this package puts in the three places, as the provider does.
    fn ours(library: &mut MediaLibrary) {
        sizes::register(library);
        library.path_generator(DefaultPathGenerator::default());
        library.disk_provider(Tenants);
    }

    fn told(configure: impl Fn(&mut MediaLibrary)) -> Result<(), String> {
        set_up(&mut MediaLibrary::new(), &configure, ours).map_err(|error| error.to_string())
    }

    #[test]
    fn what_an_application_may_set_is_kept_and_nothing_is_said() {
        assert_eq!(told(|_| {}), Ok(()));
        assert_eq!(
            told(|library| {
                library
                    .register_collection("Article", Collection::new("file"))
                    .register_conversion("Article", Conversion::new("card"))
                    .file_namer(spatie_medialibrary::DefaultFileNamer);
                library.config.version_urls = true;
                // A copy that is let go of again keeps nothing.
                let copy = library.clone();
                assert!(copy.config.version_urls);
            }),
            Ok(())
        );
    }

    #[test]
    fn each_place_that_would_be_replaced_is_named_with_what_to_do_instead() {
        let paths = told(|library| {
            library.path_generator(Tenants);
        })
        .expect_err("a generator set inside was taken");
        assert!(
            paths.contains("`library.path_generator(..)`") && paths.contains("service_provider().path_generator(..)"),
            "{paths}"
        );
        assert!(
            !paths.contains("disk_provider") && !paths.contains("conversion_job"),
            "{paths}"
        );

        let disks = told(|library| {
            library.disk_provider(Tenants);
        })
        .expect_err("a provider set inside was taken");
        assert!(
            disks.contains("`library.disk_provider(..)`") && disks.contains("service_provider().disk_provider(..)"),
            "{disks}"
        );

        let job = told(|library| {
            library.conversion_job(|media_id, conversion| MakeSize { media_id, conversion });
        })
        .expect_err("a job set inside was taken");
        assert!(
            job.contains("`library.conversion_job(..)`") && job.contains("Leave the call out"),
            "{job}"
        );

        let collection = told(|library| {
            library.register_collection(sizes::OWNER, Collection::new("large"));
        })
        .expect_err("a collection of the library's own was taken");
        assert!(collection.contains("for the collection `large`"), "{collection}");

        // All of them at once, each named; and another library in this one's place sets them all.
        let all = told(|library| {
            library.path_generator(Tenants).disk_provider(Tenants);
        })
        .expect_err("two set inside were taken");
        assert!(
            all.contains("`library.path_generator(..)`") && all.contains("`library.disk_provider(..)`"),
            "{all}"
        );
        let another = told(|library| *library = MediaLibrary::new()).expect_err("another library was taken");
        assert!(
            another.contains("path_generator") && another.contains("conversion_job"),
            "{another}"
        );
    }

    #[test]
    fn a_copy_that_is_kept_does_not_hide_what_was_set() {
        // The copy holds the stand-in that the library itself no longer does.
        static KEPT: OnceLock<Mutex<Vec<MediaLibrary>>> = OnceLock::new();
        let keep = |library: &MediaLibrary| {
            KEPT.get_or_init(Mutex::default).lock().unwrap().push(library.clone());
        };
        for sets in [true, false] {
            let kept = told(|library| {
                keep(library);
                if sets {
                    library.path_generator(Tenants);
                }
            })
            .expect_err("a kept copy hid what the library holds");
            assert!(
                kept.contains("kept a copy") && kept.contains("laravel::resolve"),
                "{kept}"
            );
        }
    }
}
