//! The media library for the WordPress-style admin panel for Laravel Rust: WordPress's Media
//! screens, uploads, and the "Add Media" button of the editor.
//!
//! Add the provider after the admin's own in `src/app.rs`, naming the application's user type:
//!
//! ```ignore
//! .with_providers(|providers| {
//!     providers.add(otwdesign_admin::service_provider::<User>());
//!     providers.add(otwdesign_media::service_provider::<User>());
//! })
//! ```
//!
//! Files are stored, and pictures resized, by Spatie's media library
//! (`spatie-laravel-medialibrary`), whose provider comes along. This package adds the list of
//! what was uploaded, the rules for what may be, and the screens.

mod actor;
mod belongings;
pub mod capability;
mod claim;
mod closed;
mod config;
mod copying;
mod elsewhere;
mod gone;
#[cfg(test)]
mod hosted;
mod intake;
mod item;
mod jobs;
mod kinds;
mod leftovers;
mod mover;
mod moving;
mod name;
mod own;
mod picture;
mod place;
mod proof;
mod reach;
mod records;
mod removing;
mod said;
mod screen;
mod settings;
mod shown;
mod sizes;
mod standing;
mod start;
mod texts;
mod when;
mod written;

// The tests' helpers know this crate by its name, also where they are part of it.
#[cfg(test)]
extern crate self as otwdesign_media;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::{Providers, ServiceProvider};
use laravel::http::IntoResponse;
use otwdesign_admin::{Admin, AdminUser, Attachment, RegistersAdmin};
use spatie_medialibrary::{DefaultPathGenerator, DiskProvider, MediaLibrary, PathGenerator};

pub use config::MediaConfig;
pub use item::{Item, TABLE};
pub use jobs::{MakeSize, SIZES_QUEUE};
pub use kinds::Kind;
pub use screen::Library;
pub use sizes::OWNER;

laravel::db::migrations!(fn migrations = "database/migrations");

/// What an application adds to Spatie's media library before this package adds its own.
type Configure = Arc<dyn Fn(&mut MediaLibrary) + Send + Sync>;

/// The package's service provider, for an application whose users are `U`.
pub struct MediaServiceProvider<U> {
    configure: Option<Configure>,
    disks: place::Theirs,
    paths: Option<Arc<dyn PathGenerator>>,
    user: PhantomData<fn() -> U>,
}

impl<U> fmt::Debug for MediaServiceProvider<U> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MediaServiceProvider")
            .field("configures", &self.configure.is_some())
            .finish()
    }
}

/// The package's service provider, for an application whose users are `U`: the same type the
/// admin's provider is given.
#[must_use]
pub fn service_provider<U: AdminUser>() -> MediaServiceProvider<U> {
    MediaServiceProvider {
        configure: None,
        disks: place::Theirs::default(),
        paths: None,
        user: PhantomData,
    }
}

impl<U> MediaServiceProvider<U> {
    /// Sets up Spatie's media library for the application's own models: their collections and
    /// their conversions. A provider of disks and a path generator are handed over with
    /// [`disk_provider`](Self::disk_provider) and [`path_generator`](Self::path_generator).
    ///
    /// An application has one media library, and this package builds it: from Spatie's
    /// settings, then with what is given here, then with the library's own collections and
    /// sizes. So an application that uses Spatie's media library for more than this package
    /// registers its own here, and doesn't put a `MediaLibrary` of its own into the container,
    /// which would take this one's place.
    ///
    /// Three things of Spatie's library are this package's to set: the path generator, the
    /// provider of disks, and the job that makes a size (`library.conversion_job(..)`). An
    /// application that sets one of them here does not start, and is told which, and what to do
    /// instead; nor does one that keeps a copy of the library made here, which has none of what
    /// this package adds.
    ///
    /// ```ignore
    /// providers.add(otwdesign_media::service_provider::<User>().library(|library| {
    ///     library.register_conversion("Article", Conversion::new("card").fit(Fit::Crop, 600, 400));
    /// }));
    /// ```
    #[must_use]
    pub fn library(mut self, configure: impl Fn(&mut MediaLibrary) + Send + Sync + 'static) -> Self {
        self.configure = Some(Arc::new(configure));
        self
    }

    /// Hands over the application's own `DiskProvider` for Spatie's media library, when it
    /// has one, such as one that gives each tenant a disk.
    ///
    /// A media library has one provider of disks, and this package sets its own: it is how a
    /// file is stored in, and found again in, the place an administrator chose on the Media
    /// Settings screen. The provider given here is asked about every disk that is not one of
    /// those places, as it would be without this package. One set with
    /// `library.disk_provider(..)` inside [`library`](Self::library) would be replaced, so the
    /// application does not start with it and is told to hand it over here.
    #[must_use]
    pub fn disk_provider(mut self, provider: impl DiskProvider + 'static) -> Self {
        self.disks = place::Theirs(Some(Arc::new(provider)));
        self
    }

    /// Hands over the application's own `PathGenerator` for Spatie's media library, when it
    /// has one: where in a disk each file lies.
    ///
    /// A media library has one path generator, and this package sets its own around it: the
    /// one given here, or Spatie's own, decides every path as it would without this package,
    /// and the package notes the path an upload's file is written to, so that the file can be
    /// removed when the upload fails after it was written. One set with
    /// `library.path_generator(..)` inside [`library`](Self::library) would be replaced, so the
    /// application does not start with it and is told to hand it over here.
    #[must_use]
    pub fn path_generator(mut self, generator: impl PathGenerator + 'static) -> Self {
        self.paths = Some(Arc::new(generator));
        self
    }
}

/// Puts the application's one media library into the container. It is a provider of its own,
/// added after Spatie's, because Spatie's provider puts one there too, built from the settings
/// alone, and the later of two takes the place.
struct BuildsTheLibrary(Option<Configure>, place::Theirs, Option<Arc<dyn PathGenerator>>);

impl ServiceProvider for BuildsTheLibrary {
    fn register(&self, app: &mut Registrar) {
        let (configure, theirs, paths) = (self.0.clone(), self.1.clone(), self.2.clone());
        let for_the_library = theirs.clone();
        app.singleton(move |app| {
            let (configure, theirs, paths) = (configure.clone(), for_the_library.clone(), paths.clone());
            async move {
                let mut library = MediaLibrary::from_config(app.config());
                let configure = configure.unwrap_or_else(|| Arc::new(|_: &mut MediaLibrary| {}));
                own::set_up(&mut library, configure.as_ref(), |library| {
                    sizes::register(library);
                    // Where in a disk a file lies: the application's own answer, or Spatie's. The
                    // path an upload's file is written to is noted on the way: see `written`.
                    let paths = paths.unwrap_or_else(|| Arc::new(DefaultPathGenerator::default()));
                    library.path_generator(written::NotesThePath(paths));
                    // Where a file is stored and found again: the place an administrator chose, a
                    // disk the environment names, or one the application's own provider answers for.
                    let disks = place::Disks {
                        disk: library.config.disk.clone(),
                        sizes_disk: library.config.conversions_disk.clone(),
                        theirs,
                    };
                    library.disk_provider(disks);
                })?;

                Ok(library)
            }
        });
        // The same answer for what removes a file outside Spatie's own library.
        app.singleton(move |_| {
            let theirs = theirs.clone();
            async move { Ok(theirs) }
        });
    }
}

impl<U: AdminUser> ServiceProvider for MediaServiceProvider<U> {
    /// Spatie's provider comes along, and runs once even when the application adds it too. The
    /// admin's provider does not come along: the application adds it itself, with the
    /// middleware it wants on the admin.
    fn providers(&self, providers: &mut Providers) {
        providers.add(spatie_medialibrary::service_provider());
        providers.add(BuildsTheLibrary(
            self.configure.clone(),
            self.disks.clone(),
            self.paths.clone(),
        ));
    }

    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        // The largest file is Spatie's setting, as Spatie's own provider read it.
        let largest = app.config().section::<spatie_medialibrary::Config>().max_file_size;
        // In no group of the application's routes: whoever opens a file is asked nothing, and no session is read or begun.
        app.routing().routes(|route| {
            route.get(standing::ROUTE, standing::answers);
        });
        let admin = app.admin();
        capability::register(admin);
        admin.resource(Library::<U>::new(largest)).icon("media").order(10);
        admin.library(screen::SLUG);
        // Who gets the files of a user who is deleted.
        admin.belongings(belongings::Uploaded);
        admin.resource(settings::Storage::<U>::new()).under(screen::SLUG);
        // How many changes each person has on their way in this copy: see `actor::OnTheirWay`.
        app.singleton(|_| async { Ok(actor::OnTheirWay::default()) });
        app.migrations().add(migrations());
        // An upload that ended with nothing stored, for a reason that is the site's, or of which nobody
        // knows, is told so in the upload's own answer and not with the error page.
        app.errors()
            .status::<screen::NotStored>(503)
            .render(|ended: &screen::NotStored, _, status| {
                let said = serde_json::json!({ "row": null, "error": ended.said() });

                Some((status, laravel::http::Json(said)).into_response())
            });
        app.commands().add::<leftovers::Leftovers>();
        app.commands().add::<mover::MoveFiles>();
        // An item goes with its media, whoever deletes the media: see `gone`.
        app.events().listen_at_dispatch(gone::the_item_goes_too);
        // No size of a private file goes to a disk that everybody may read: see `closed`.
        app.events().listen_at_dispatch(closed::no_size_in_the_open);
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let settings = app.config().section::<MediaConfig>();
        if !settings.timezone.is_empty() && when::Zone::named(&settings.timezone).is_none() {
            return Err(laravel::Error::msg(format!(
                "MEDIA_TIMEZONE is `{}`, which is no time zone's name. Name one from the time zone database, such \
                 as `Europe/Rome`, or leave it unset for the site's, which ADMIN_TIMEZONE names.",
                settings.timezone
            )));
        }
        // What the operator allows and forbids of a bucket's address: read here, so that an
        // entry that can't be read stops the application and is never read as "nothing".
        reach::Rules::read(&settings.storage_trusted, &settings.storage_inside).map_err(laravel::Error::msg)?;
        start::refuses_sqlite_with_a_bucket().await?;
        start::refuses_private_disks_that_sign_nothing(&settings.private_disks).await?;
        let library = app.resolve::<MediaLibrary>().await?;
        if !sizes::registered(&library) {
            return Err(laravel::Error::msg(
                "The application put a media library of its own into the container, in the place of the one the \
                 Media package builds: pictures would be kept in no smaller size. Set Spatie's media library up \
                 through `otwdesign_media::service_provider().library(..)` instead.",
            ));
        }
        start::refuses_sizes_apart_from_private_files(&library.config, &settings.private_disks).await?;
        // The admin's pages show the library's pictures. When those are served from another
        // site (a bucket, a content delivery network), the admin is told which, with the path
        // the files lie under: a bucket addressed by a path shares its host with others'.
        let mut disks = vec![library.config.disk.clone()];
        disks.extend(library.config.conversions_disk.clone());
        // Older files may lie in any of the private ones.
        let named = |disk: &&String| app.config().filesystems.disks.contains_key(*disk);
        disks.extend(settings.private_disks.iter().filter(named).cloned());
        let admin = app.resolve::<Admin>().await?;
        let mut told = BTreeSet::new();
        for disk in disks {
            let Some(folder) = shown::served_from(&disk).await? else {
                continue;
            };
            if !told.insert(folder.clone()) {
                continue;
            }
            // An address the admin's policy can't name doesn't stop the application: the
            // pictures don't show in the admin's pages, and the log says why, once.
            if let Err(why) = admin.pictures_from(&folder) {
                tracing::warn!(
                    disk = %disk,
                    reason = %said_without_a_password(&folder, &why),
                    "Media: the admin's pages can't be told where the library's pictures come from. They will not \
                     show there until the disk's public address is one a content security policy can name. The \
                     application starts all the same."
                );
            }
        }

        // The buckets an administrator saved on the Media Settings screen are not named here,
        // and nothing of them is read when the application starts: the library's own pages name
        // them, each for its own answer (`Library::picture_sources`).

        Ok(())
    }
}

/// Why the admin couldn't name an address, as the log says it. The admin's own words repeat
/// the address, and an address can be written with a user and a password in it: such a one is
/// not written into the log, and the reason is said without it.
fn said_without_a_password<'a>(address: &str, why: &'a str) -> &'a str {
    if address.contains('@') {
        "the address names a user, and is not written here"
    } else {
        why
    }
}

/// The file an item of the library stands for, as a page shows it: its address, its type, its
/// title and alternative text, and for a picture its width, its height and the smaller sizes
/// that are made of it. `None` when there is no such item, and for an item whose file lies in a
/// storage that is no longer among the library's.
///
/// It is how an application's own pages read the library: a post's featured image, a download
/// link. Everything in it is text to escape where it is printed. A page that shows several
/// files reads them with [`attachments`].
///
/// # Errors
///
/// Fails when the database or the disk's settings can't be read.
pub async fn attachment(id: i64) -> laravel::Result<Option<Attachment>> {
    Ok(attachments(&[id]).await?.remove(&id))
}

/// The files several items stand for, each by its item's key: the featured images of a list of
/// posts, say. An item that [`attachment`] would answer `None` for is not among them.
///
/// It reads the items in one query and their media in another, however many there are, and
/// nothing at all for no ids. A file kept in a storage that was added on the Media Settings
/// screen needs the storages read as well: one more, once for a request. The ids are named in
/// one statement: ask for a page of them, not for thousands.
///
/// # Errors
///
/// Fails when the database or the disk's settings can't be read.
pub async fn attachments(ids: &[i64]) -> laravel::Result<BTreeMap<i64, Attachment>> {
    screen::attachments(ids).await
}
