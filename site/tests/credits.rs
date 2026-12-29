//! A package that extends the library's screens: the example of `src/credits.rs`, from its box on the page of a file
//! to its column in the library's table.

use app::models::Account;
use laravel::db;
use laravel::http::client::Attachment;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use spatie_permission::HasRoles;

const PASSWORD: &str = "correct-horse-battery";

/// A PDF of no pages.
const PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\n\
      trailer\n<< /Root 1 0 R >>\n%%EOF\n";

/// The site on SQLite in memory, or on the server `MEDIA_TEST_DATABASE_URL` names, as the package's own tests take it.
fn create() -> Application {
    let (connection, url) = match std::env::var("MEDIA_TEST_DATABASE_URL") {
        Ok(url) if !url.is_empty() => {
            let connection = match url.split("://").next().unwrap_or_default() {
                "postgresql" => "postgres",
                scheme => scheme,
            };
            (connection.to_owned(), url)
        }
        _ => ("sqlite".to_owned(), "sqlite::memory:".to_owned()),
    };

    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", &connection)
        .with_env("DATABASE_URL", &url)
        .with_env("QUEUE_CONNECTION", "sync")
        .refresh_database()
        .create()
}

/// An admin page's props, asked for by the page itself.
async fn page(app: &Application, session: &TestResponse, path: &str) -> Value {
    let first = app.get("/admin/login").await.text();
    let start = first.find("\"version\":\"").expect("the page object carries a version") + 11;
    let version = first[start..].split('"').next().unwrap_or_default().replace("\\/", "/");
    let page = app
        .get(path)
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .header(
            "referer",
            format!("http://localhost{}", path.split('?').next().unwrap_or(path)),
        )
        .with_cookies_from(session)
        .await;
    page.assert_ok();

    page.json()["props"].clone()
}

async fn made_by(id: &str) -> laravel::Result<Option<String>> {
    db::table("credits")
        .filter(db::col("file_id").eq(id.parse::<i64>()?))
        .value("made_by")
        .await
}

#[laravel::test(app = create)]
async fn who_made_a_file_is_typed_beside_it_and_read_in_the_table(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    app.command("admin:install").await.assert_exit_code(0);
    let ada = create!(Account {
        name: "Ada",
        email: "ada@example.test",
        password: PASSWORD,
        remember_token: None,
        staff: true,
    })
    .await?;
    ada.assign_role("administrator").await?;
    let ada = app
        .post("/admin/login")
        .form([("email", "ada@example.test"), ("password", PASSWORD)])
        .await;
    let mut ids = Vec::new();
    for name in ["tea.pdf", "milk.pdf"] {
        let taken = app
            .post("/admin/media/upload")
            .with_cookies_from(&ada)
            .attach("file", Attachment::from_data(PDF.to_vec(), name))
            .await;
        assert_eq!(taken.status().as_u16(), 201, "{}", taken.text());
        ids.push(taken.json()["row"]["id"].as_str().expect("its key").to_owned());
    }
    let edit = format!("/admin/media/{}/edit", ids[0]);
    let send = async |name: &str, licence: &str| {
        let drawn = page(&app, &ada, &edit).await;
        let mut values = drawn["values"].clone();
        values["box-credits"] = json!(json!({ "made_by": name, "licence": licence }).to_string());
        let answer = app
            .put(&edit)
            .json(json!({ "values": values, "seen": drawn["seen"] }))
            .header("accept", "text/html")
            .header("x-inertia", "true")
            .with_cookies_from(&ada)
            .await;

        page(&app, &answer, &edit).await
    };

    let drawn = page(&app, &ada, &edit).await;
    let credit = drawn["fields"]
        .as_array()
        .expect("the page has fields")
        .iter()
        .find(|field| field["type"] == "box")
        .expect("the box is there")
        .clone();
    assert_eq!(
        (&credit["label"], &credit["place"], &credit["group"]),
        (&json!("Credit"), &json!("side"), &json!("Credit"))
    );

    let refused = send("", "cc-by").await;
    assert_eq!(
        refused["errors"],
        json!({ "box-credits-made_by": "This licence asks for the name of whoever made it." })
    );
    let refused = send("Ann", "stolen").await;
    assert_eq!(
        refused["errors"].as_object().map(|all| all.keys().collect::<Vec<_>>()),
        Some(vec![&"box-credits-licence".to_owned()])
    );
    assert_eq!(made_by(&ids[0]).await?, None);
    let kept = send("Ann", "cc-by").await;
    assert_eq!(kept["admin"]["notice"]["kind"], "success", "{}", kept["errors"]);
    assert_eq!(made_by(&ids[0]).await?.as_deref(), Some("Ann"));

    // In the table, and not among the tiles, which have no columns.
    let table = page(&app, &ada, "/admin/media?mode=list").await;
    let cells: Vec<&Value> = table["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| &row["cells"]["credits-made_by"])
        .collect();
    assert_eq!(cells, ["", "Ann"]);
    assert!(!page(&app, &ada, "/admin/media").await.to_string().contains("credits"));

    let gone = app
        .post("/admin/media/bulk")
        .json(json!({ "action": "delete", "ids": ids }))
        .header("accept", "text/html")
        .with_cookies_from(&ada)
        .await;
    gone.assert_redirect();
    assert_eq!(made_by(&ids[0]).await?, None);

    Ok(())
}
