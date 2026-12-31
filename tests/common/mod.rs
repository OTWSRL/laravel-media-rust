//! A host application for the tests: its own users table, the admin, and this package.
#![allow(dead_code)]

pub mod files;
pub mod letters;
pub mod log;
pub mod queries;
pub mod store;
pub mod two_storages;

use futures_util::StreamExt;
use laravel::auth::{Authenticatable, RememberToken};
use laravel::db::{Builder, Condition, Order};
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::http::client::Attachment;
use laravel::model::{self, create, model, update};
use laravel::prelude::{Params, Request};
use laravel::testing::prelude::*;
use laravel::testing::{TestRequest, TestResponse};
use otwdesign_admin::{AdminUser, NewUser, RegistersAdmin, Resource, UserChanges, UserColumn, Values};
use otwdesign_media::{Item, Library};
use serde_json::Value;
use spatie_medialibrary::{Media, MediaLibrary, ModelRef};
use spatie_permission::{HasRoles, PermissionRegistrar};

laravel::db::migrations!(fn migrations = "tests/migrations");

pub const PASSWORD: &str = "correct-horse-battery";

#[model(table = "accounts")]
#[derive(Authenticatable)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    /// The application's own mark, which neither the admin nor this package reads.
    pub staff: bool,
}

impl AdminUser for Account {
    fn admin_name(&self) -> String {
        self.name.clone()
    }

    fn admin_email(&self) -> String {
        self.email.clone()
    }

    async fn admin_create(new: NewUser) -> laravel::Result<Self> {
        create!(Account {
            name: new.name,
            email: new.email,
            password: new.password,
            staff: false,
        })
        .await
    }

    async fn admin_update(mut self, changes: UserChanges) -> laravel::Result<()> {
        update!(self {
            name: changes.name,
            email: changes.email
        })
        .await?;
        if let Some(password) = changes.password {
            update!(self { password: password }).await?;
        }

        Ok(())
    }

    async fn admin_delete(self) -> laravel::Result<()> {
        self.delete().await
    }

    fn admin_users() -> Builder<Self> {
        Self::query()
    }

    fn admin_search(search: &str) -> Option<Condition> {
        Some(Self::name.contains(search) | Self::email.contains(search))
    }

    fn admin_order(column: UserColumn, descending: bool) -> Option<Order> {
        Some(match (column, descending) {
            (UserColumn::Name, false) => Self::name.asc(),
            (UserColumn::Name, true) => Self::name.desc(),
            (UserColumn::Email, false) => Self::email.asc(),
            (UserColumn::Email, true) => Self::email.desc(),
        })
    }
}

/// An account with the role `role`, or with none when `role` is empty. The roles and the
/// capabilities are installed first, as `admin:install` does it.
pub async fn account_as(name: &str, role: &str) -> laravel::Result<Account> {
    otwdesign_admin::install().await?;
    let account = create!(Account {
        name: name,
        email: format!("{}@example.test", name.to_lowercase()),
        password: PASSWORD,
        staff: false,
    })
    .await?;
    if !role.is_empty() {
        account.assign_role(role).await?;
    }

    Ok(account)
}

/// An account that is given the key `key`, as a users table that gives a deleted user's key
/// out again would give it.
pub async fn account_with_key(key: i64, name: &str, role: &str) -> laravel::Result<Account> {
    let account = create!(Account {
        id: key,
        name: name,
        email: format!("{}@example.test", name.to_lowercase()),
        password: PASSWORD,
        staff: false,
    })
    .await?;
    account.assign_role(role).await?;

    Ok(account)
}

/// One account of each of WordPress's roles, named for its role.
pub struct People {
    pub administrator: Account,
    pub editor: Account,
    pub author: Account,
    pub contributor: Account,
    pub subscriber: Account,
}

pub async fn people() -> laravel::Result<People> {
    Ok(People {
        administrator: account_as("Ada", "administrator").await?,
        editor: account_as("Eve", "editor").await?,
        author: account_as("Art", "author").await?,
        contributor: account_as("Cy", "contributor").await?,
        subscriber: account_as("Sue", "subscriber").await?,
    })
}

/// A role named `name` that holds `capabilities`, made through Spatie as an application would.
pub async fn role_with(name: &str, capabilities: &[&str]) -> laravel::Result<()> {
    otwdesign_admin::install().await?;
    let registrar = laravel::resolve::<PermissionRegistrar>().await?;
    let role = registrar.find_or_create_role(name, "web", None).await?;
    registrar
        .role(&role)
        .await?
        .give_permissions_to(capabilities.iter().copied())
        .await
}

/// The names of the permissions the role `name` holds.
pub async fn held_by_role(name: &str) -> laravel::Result<Vec<String>> {
    let registrar = laravel::resolve::<PermissionRegistrar>().await?;
    let role = registrar.find_role(name, "web", None).await?;
    let held = registrar.role(&role).await?.permissions().await?;

    Ok(held.iter().map(|permission| permission.name.clone()).collect())
}

/// The database the tests run on: SQLite in memory, or the server that
/// `MEDIA_TEST_DATABASE_URL` names, such as `mysql://root@127.0.0.1:33961/media_tests`. On a
/// server, the framework gives each running test a copy of that database of its own.
pub fn database() -> (String, String) {
    match std::env::var("MEDIA_TEST_DATABASE_URL") {
        Ok(url) if !url.is_empty() => {
            let connection = match url.split("://").next().unwrap_or_default() {
                "postgresql" => "postgres",
                scheme => scheme,
            };
            (connection.to_owned(), url)
        }
        _ => ("sqlite".to_owned(), "sqlite::memory:".to_owned()),
    }
}

/// Which database the tests run on: `sqlite`, `postgres`, `mysql` or `mariadb`.
pub fn driver() -> String {
    database().0
}

/// Whether the tests run on SQLite, where the library keeps no file in a bucket: the
/// application does not start with one named in the environment, and the Media Settings screen
/// adds none. A test of a bucket says so there and does nothing; `tests/sqlite.rs` holds what
/// the library does there in its place.
pub fn no_bucket_here() -> bool {
    let sqlite = driver() == "sqlite";
    if sqlite {
        eprintln!("No bucket on SQLite: this test runs on PostgreSQL, MySQL and MariaDB.");
    }

    sqlite
}

/// What a form sends, as the handler reads it.
#[laravel::input]
pub struct Sent {
    values: Option<std::collections::BTreeMap<String, Option<String>>>,
    action: Option<String>,
    ids: Option<Vec<String>>,
}

impl Sent {
    /// The form's fields, as the admin hands them to a screen.
    pub fn into_values(self) -> Values {
        self.values
            .unwrap_or_default()
            .into_iter()
            .map(|(key, value)| (key, value.unwrap_or_default()))
            .collect()
    }
}

/// `PUT {admin}/direct/{id}`: hands what was sent straight to the library's `update`, past
/// everything the admin checks of a form first, the look at the record included. It is how
/// the tests ask the library's own rules, with nothing in front of them.
async fn direct_update(Params(id): Params<String>, request: Request) -> laravel::Result<String> {
    let values = request.parse::<Sent>()?.into_values();

    Ok(match Library::<Account>::new(0).update(&request, &id, &values).await? {
        Some(Ok(())) => "saved".to_owned(),
        Some(Err(invalid)) => format!("refused {invalid:?}"),
        None => "gone".to_owned(),
    })
}

/// `POST {admin}/direct/bulk`: the same for the library's `bulk`, past the admin's own look at
/// the action and at who may run it.
async fn direct_bulk(request: Request) -> laravel::Result<String> {
    let sent = request.parse::<Sent>()?;
    let notice = Library::<Account>::new(0)
        .bulk(
            &request,
            &sent.action.unwrap_or_default(),
            &sent.ids.unwrap_or_default(),
        )
        .await?;

    Ok(format!("{notice:?}"))
}

/// What the direct upload below is sent: one file.
#[derive(serde::Deserialize, laravel::validation::Validate)]
#[validate(anyone)]
pub struct SentFile {
    file: Option<laravel::http::UploadedFile>,
}

/// `POST {admin}/direct/file`: hands a file straight to the library's `upload`, past the
/// admin's own look at who may add to the library. It is a page made for files, as the admin
/// asks of any address that takes one, and what its door asks is only that the sender may
/// enter the admin: whether they may add to the library is then the library's own to say.
async fn direct_upload(request: Request) -> laravel::Result<String> {
    let Ok(SentFile { file: Some(file) }) = request.validate::<SentFile>().await else {
        return Ok("no file".to_owned());
    };

    Ok(
        match Library::<Account>::new(1024 * 1024).upload(&request, &file).await? {
            Ok(_) => "taken".to_owned(),
            Err(invalid) => format!("refused {invalid:?}"),
        },
    )
}

/// A host with a database, its users, the admin and this package. Queued work is run where it
/// is queued, so a test finds a picture's sizes made as soon as it is uploaded.
pub fn bare() -> ApplicationBuilder {
    host(otwdesign_media::service_provider::<Account>())
}

/// The same host, with the package's provider as the test set it up.
pub fn host(media: otwdesign_media::MediaServiceProvider<Account>) -> ApplicationBuilder {
    host_on(&database().1, media).refresh_database()
}

/// The same host on a database of its own of the server's, `name`, which nothing puts back afterwards. A test elsewhere has
/// one connection, so what two changes do to each other at the database is seen here and nowhere else.
pub async fn on_a_database_of_its_own(name: &str) -> laravel::Result<Application> {
    set_up_on_a_database_of_its_own(name, |host| host).await
}

/// The same, with what a test adds to the host.
pub async fn set_up_on_a_database_of_its_own(
    name: &str,
    add: impl FnOnce(ApplicationBuilder) -> ApplicationBuilder,
) -> laravel::Result<Application> {
    let (connection, url) = database();
    let there = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", &connection)
        .with_env("DATABASE_URL", &url)
        .create();
    let made = there.scope(async || {
        // What a test before left running there ends first: PostgreSQL drops no database that somebody is in.
        let ends = format!("select pg_terminate_backend(pid) from pg_stat_activity where datname = '{name}'");
        for sql in [
            if connection == "postgres" {
                ends
            } else {
                String::from("do 0")
            },
            format!("drop database if exists {name}"),
            format!("create database {name}"),
        ] {
            laravel::db::default_connection()?
                .query(laravel::db::AssertSqlSafe(sql))
                .unprepared()
                .await?;
        }

        Ok::<_, laravel::Error>(())
    });
    made.await?;
    let (server, _) = url.rsplit_once('/').expect("the address names a database");
    let app = add(host_on(
        &format!("{server}/{name}"),
        otwdesign_media::service_provider::<Account>(),
    ))
    .create();
    app.scope(async || {
        app.command("migrate --force").await.assert_exit_code(0);
    })
    .await;

    Ok(app)
}

/// The same host on the database at `url`, as it is: nothing makes its tables or puts it back.
pub fn host_on(url: &str, media: otwdesign_media::MediaServiceProvider<Account>) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", database().0)
        .with_env("DATABASE_URL", url)
        .with_env("QUEUE_CONNECTION", "sync")
        .with_migrations(migrations())
        .with_auth(|auth, _| {
            auth.session::<model::Users<Account>>();
        })
        .with_providers(move |providers| {
            providers.add(otwdesign_admin::service_provider::<Account>());
            providers.add(media);
        })
        .with_services(|app| {
            app.admin().routes(|route| {
                route.put("/direct/{id}", direct_update);
                route.post("/direct/bulk", direct_bulk);
                otwdesign_admin::takes_files(
                    route.post("/direct/file", direct_upload),
                    1,
                    otwdesign_admin::capability::ACCESS_ADMIN,
                );
            });
        })
}

pub fn create() -> Application {
    bare().create()
}

/// The same host, with a worker's queue in the database: what is queued waits there.
pub fn queued() -> Application {
    bare().with_env("QUEUE_CONNECTION", "database").create()
}

/// The stack a thread has in the tests of how much of it a change takes: well under the two megabytes of a server's.
pub const LITTLE_STACK: usize = 1280 * 1024;

/// Runs `test` with one thread for the tasks it spawns, which has `stack` bytes of stack.
pub fn on_threads_with(stack: usize, test: impl Future<Output = laravel::Result<()>>) -> laravel::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_stack_size(stack)
        .enable_all()
        .build()?
        .block_on(test)
}

/// The answer to `request` as a task of its own, as a server has one for it: on the thread's stack is the request and nothing
/// of the test.
pub async fn on_its_own(request: TestRequest) -> TestResponse {
    laravel::task::spawn(async move { request.await })
        .await
        .expect("the request is through")
}

/// Signs in at the admin and returns the response whose cookies carry the session.
pub async fn enter(app: &Application, name: &str) -> TestResponse {
    let entered = app
        .post("/admin/login")
        .form([
            ("email", format!("{}@example.test", name.to_lowercase())),
            ("password", PASSWORD.to_owned()),
        ])
        .await;
    entered.assert_redirect();

    entered
}

/// The asset version an Inertia client of the admin sends, read from a first visit.
pub async fn admin_version(app: &Application) -> String {
    let first = app.get("/admin/login").await;
    first.assert_ok();
    let html = first.text();
    let start = html.find("\"version\":\"").expect("the page object carries a version") + 11;
    let end = html[start..].find('"').unwrap() + start;

    html[start..end].replace("\\/", "/")
}

/// The site's own address, as the tests' requests are asked under it.
pub const SITE: &str = "http://localhost";

/// A page of the admin come to from elsewhere, as the admin's own script asks for it inside the
/// open page, whatever its status. The admin asks the library where its pictures come from before
/// it draws such a page of the library's, and answers with a load of it as a document (`409`)
/// when an administrator saved a bucket: see `visit_itself` for the page asking for itself.
pub async fn visit(app: &Application, session: &TestResponse, path: &str) -> TestResponse {
    visit_from(app, session, path, None).await
}

/// The same page asking for itself again: by its own search, its paging and its links, and by the
/// redirect that follows a save on it. A browser says so by the page's own address as the
/// request's one `Referer`. It is drawn inside the open page, and nobody is asked anything.
pub async fn visit_itself(app: &Application, session: &TestResponse, path: &str) -> TestResponse {
    let page = path.split('?').next().unwrap_or(path);

    visit_from(app, session, path, Some(page)).await
}

/// The same, come to from the page at `from`, or with no word of where it comes from.
pub async fn visit_from(app: &Application, session: &TestResponse, path: &str, from: Option<&str>) -> TestResponse {
    let version = admin_version(app).await;
    let mut request = app
        .get(path)
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .with_cookies_from(session);
    if let Some(from) = from {
        request = request.header("referer", format!("{SITE}{from}"));
    }

    request.await
}

/// A page as a browser loads it anew: a whole document, with the policy it comes with.
pub async fn document(app: &Application, session: &TestResponse, path: &str) -> TestResponse {
    app.get(path).with_cookies_from(session).await
}

/// An admin page's props, as the page gets them when it asks for itself: what a list shows after
/// its search, and what a form or a notice says after a change.
pub async fn page(app: &Application, session: &TestResponse, path: &str) -> Value {
    let response = visit_itself(app, session, path).await;
    response.assert_ok();

    response.json()["props"].clone()
}

/// Uploads one file to the library, as the upload screen does.
pub async fn upload(app: &Application, session: &TestResponse, name: &str, bytes: &[u8]) -> TestResponse {
    app.post("/admin/media/upload")
        .with_cookies_from(session)
        .attach("file", Attachment::from_data(bytes.to_vec(), name))
        .await
}

/// Uploads a file that is taken, and answers with the key of the item it became.
pub async fn uploaded(app: &Application, session: &TestResponse, name: &str, bytes: &[u8]) -> i64 {
    let taken = upload(app, session, name, bytes).await;
    assert_eq!(taken.status().as_u16(), 201, "{name}: {}", taken.text());

    taken.json()["row"]["id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("{name}: no row in {}", taken.text()))
}

/// What a refused upload was told.
pub fn refusal(refused: &TestResponse) -> String {
    assert_eq!(refused.status().as_u16(), 422, "{}", refused.text());

    refused.json()["error"].as_str().unwrap_or_default().to_owned()
}

/// A form's fields as the admin's page sends them: `title` goes as `values[title]`.
pub fn form(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (format!("values[{key}]"), (*value).to_owned()))
        .collect()
}

/// Saves an item through its edit screen, without saying what the form showed.
pub async fn save(app: &Application, session: &TestResponse, id: i64, pairs: &[(&str, &str)]) -> TestResponse {
    app.put(format!("/admin/media/{id}/edit"))
        .with_cookies_from(session)
        .form(form(pairs))
        .await
}

/// Runs the bulk action `action` on the items `ids`.
pub async fn bulk(app: &Application, session: &TestResponse, action: &str, ids: &[i64]) -> TestResponse {
    let mut sent = vec![("action".to_owned(), action.to_owned())];
    sent.extend(ids.iter().map(|id| ("ids[]".to_owned(), id.to_string())));

    app.post("/admin/media/bulk")
        .with_cookies_from(session)
        .form(sent)
        .await
}

/// What the last action said, read from the page it sent the person to.
pub async fn notice(app: &Application, after: &TestResponse, path: &str) -> Value {
    page(app, after, path).await["admin"]["notice"].clone()
}

/// Every file on the disk the library keeps its files on, by its path.
pub async fn stored_files() -> Vec<String> {
    let disk = laravel::storage::disk("public").expect("the public disk");
    let mut found: Vec<String> = disk
        .all_files("")
        .map(|file| file.expect("a file's path"))
        .collect()
        .await;
    found.sort();

    found
}

/// What the stored file at `path` holds.
pub async fn stored_bytes(path: &str) -> Vec<u8> {
    let disk = laravel::storage::disk("public").expect("the public disk");

    disk.get(path).await.expect("a stored file").to_vec()
}

/// The worker as the README says to start one: the removals of deleted files first, then the
/// application's own work, then the sizes of pictures. `tests/queue.rs` holds the README, the
/// example stack and the package's own text to this order.
pub const WORKER: &str = "queue:work --queue=media,default,media-sizes";

/// How many rows a table holds.
pub async fn rows(table: &'static str) -> u64 {
    laravel::db::table(table).count().await.expect("a count")
}

/// A bucket as another copy of the application saved it on the Media Settings screen: a row this
/// process never wrote, whose files are served from `served_from`. New files go to it when
/// `current` says so.
pub async fn planted(bucket: &str, folder: &str, served_from: &str, current: Option<bool>) -> laravel::Result<i64> {
    let now = laravel::now().timestamp();
    laravel::db::table("media_storage")
        .insert(laravel::db::values! {
            kind: "bucket",
            service: "other",
            bucket: bucket,
            region: "us-east-1",
            endpoint: "https://storage.example.com",
            path_style: true,
            folder: folder,
            public_url: "",
            served_from: served_from,
            keys: "written by another copy",
            current: current,
            what: format!("https://storage.example.com {bucket} {folder}"),
            created_at: now,
            updated_at: now,
        })
        .await?;
    let id: Option<i64> = laravel::db::table("media_storage")
        .filter(laravel::db::col("bucket").eq(bucket))
        .filter(laravel::db::col("folder").eq(folder))
        .value("id")
        .await?;

    Ok(id.expect("the planted place"))
}

/// The item `id` as the table has it now, or `None` when it is gone.
pub async fn item(id: i64) -> Option<Item> {
    Item::find(id).await.expect("an item")
}

/// The media Spatie's library holds for the item `id`.
pub async fn media_of(id: i64) -> Option<Media> {
    let library = laravel::resolve::<MediaLibrary>().await.expect("the media library");
    // An item's media is owned under the key the item keeps for it.
    let owner = Item::find(id).await.expect("an item")?.owner;
    let stored = library
        .get_media(&ModelRef::new(otwdesign_media::OWNER, owner), "*")
        .await
        .expect("the item's media");

    stored.into_iter().next()
}

/// Has the media of the item `id` say that its file is kept on `disk`, as something else could
/// write it.
pub async fn kept_on(id: i64, disk: &str) -> laravel::Result<()> {
    kept_apart(id, disk, disk).await
}

/// The same, with the smaller sizes on `sizes_disk`.
pub async fn kept_apart(id: i64, disk: &str, sizes_disk: &str) -> laravel::Result<()> {
    let mut media = media_of(id).await.expect("the item's media");
    media.disk = disk.to_owned();
    media.conversions_disk = sizes_disk.to_owned();
    laravel::db::table("media")
        .filter(laravel::db::col("id").eq(media.id))
        .update(laravel::db::values! { data: media })
        .await?;

    Ok(())
}

/// That nothing of an upload was kept anywhere: no item, no media, no file, no queued work.
pub async fn assert_nothing_stored() {
    assert_eq!(rows("media_items").await, 0, "an item was stored");
    assert_eq!(rows("media").await, 0, "a media row was stored");
    assert_eq!(stored_files().await, Vec::<String>::new(), "a file was stored");
    assert_eq!(rows("jobs").await, 0, "work was queued");
}

/// The titles of a list page's rows, in the order shown.
pub fn titles(props: &Value) -> Vec<String> {
    props["rows"]
        .as_array()
        .expect("a list has rows")
        .iter()
        .map(|row| row["cells"]["title"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// The titles of the rows shown without a way into their edit screen.
pub fn locked(props: &Value) -> Vec<String> {
    those(props, |row| row["locked"] == true || row["closed"] == true)
}

/// The titles of the rows that have no box to tick.
pub fn unticked(props: &Value) -> Vec<String> {
    those(props, |row| {
        row["locked"] == true || row["without"] == serde_json::json!(["delete"])
    })
}

fn those(props: &Value, are: impl Fn(&Value) -> bool) -> Vec<String> {
    props["rows"]
        .as_array()
        .expect("a list has rows")
        .iter()
        .filter(|row| are(row))
        .map(|row| row["cells"]["title"].as_str().unwrap_or_default().to_owned())
        .collect()
}
