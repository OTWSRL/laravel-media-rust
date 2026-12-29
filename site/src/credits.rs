//! Who made a picture and under which licence: a package of its own, that adds a box to the page of a file and a
//! column to the library's table.
//!
//! It is the example of an [`Extension`]. The media package knows nothing of it, and it keeps what it adds in a table
//! of its own.

use std::collections::BTreeMap;

use laravel::container::Registrar;
use laravel::db;
use laravel::foundation::ServiceProvider;
use laravel::prelude::*;
use otwdesign_admin::{Cells, Column, Extension, Field, Invalid, Person, RegistersAdmin, Values};

laravel::db::migrations!(fn migrations = "database/credits");

const CREDITS: &str = "credits";

/// Each licence, and what it is called.
const LICENCES: [(&str, &str); 3] = [
    ("all", "All rights reserved"),
    ("cc-by", "Creative Commons, with the name"),
    ("cc0", "Free to use"),
];

/// Registers the package, beside the media package's own provider.
pub struct CreditsServiceProvider;

impl ServiceProvider for CreditsServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.admin().extend("media", Credits);
    }
}

#[derive(db::FromRow)]
struct Credit {
    file_id: i64,
    made_by: String,
    licence: String,
}

async fn credits(ids: &[String]) -> laravel::Result<Vec<Credit>> {
    db::table(CREDITS)
        .filter(db::col("file_id").is_in(keys(ids)))
        .get()
        .await
}

/// The admin hands an id over as its address has it. A file's is a number.
fn keys(ids: &[String]) -> Vec<i64> {
    ids.iter().filter_map(|id| id.parse().ok()).collect()
}

struct Credits;

impl Extension for Credits {
    fn id(&self) -> &str {
        "credits"
    }

    fn title(&self) -> Option<&str> {
        Some("Credit")
    }

    fn at_side(&self) -> bool {
        true
    }

    async fn fields(&self, _: &Request, _: Option<&str>) -> laravel::Result<Vec<Field>> {
        Ok(vec![
            Field::text("made_by", "Made by").max(200),
            Field::select("licence", "Licence", LICENCES),
        ])
    }

    async fn load(&self, id: &str) -> laravel::Result<Values> {
        let Some(credit) = credits(&[id.to_owned()]).await?.pop() else {
            return Ok(Values::new());
        };

        Ok(Values::from([
            ("made_by".to_owned(), credit.made_by),
            ("licence".to_owned(), credit.licence),
        ]))
    }

    async fn save(&self, id: &str, values: &Values, _: &Person) -> laravel::Result<Result<(), Invalid>> {
        let (made_by, licence) = (&values["made_by"], &values["licence"]);
        if made_by.is_empty() && licence == "cc-by" {
            return Ok(Err(Invalid::field(
                "made_by",
                "This licence asks for the name of whoever made it.",
            )));
        }
        let file_id: i64 = id.parse()?;
        db::table(CREDITS)
            .upsert(
                db::values! { file_id: file_id, made_by: made_by.clone(), licence: licence.clone() },
                ["file_id"],
                ["made_by", "licence"],
            )
            .await?;

        Ok(Ok(()))
    }

    fn columns(&self) -> Vec<Column> {
        vec![Column::new("made_by", "Made by")]
    }

    async fn cells(&self, _: &Request, ids: &[String]) -> laravel::Result<Cells> {
        let cell = |credit: Credit| {
            let made_by = BTreeMap::from([("made_by".to_owned(), credit.made_by)]);

            (credit.file_id.to_string(), made_by)
        };

        Ok(credits(ids).await?.into_iter().map(cell).collect())
    }

    async fn gone(&self, ids: &[String]) -> laravel::Result<()> {
        db::table(CREDITS)
            .filter(db::col("file_id").is_in(keys(ids)))
            .delete()
            .await?;

        Ok(())
    }
}
