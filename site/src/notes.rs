//! Notes: the example's own screen, with a formatted text to put the library's pictures into,
//! and the page of the site that shows a note.

use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::view::Html;
use otwdesign_admin::{Action, Column, Field, Invalid, ListQuery, Listing, Resource, Row, Values};

use crate::models::Note;

pub struct Notes;

impl Resource for Notes {
    fn slug(&self) -> &str {
        "notes"
    }

    fn label(&self) -> &str {
        "Notes"
    }

    fn noun(&self) -> (&str, &str) {
        ("note", "notes")
    }

    fn capability(&self, _: Action<'_>) -> &str {
        "write_notes"
    }

    fn columns(&self) -> Vec<Column> {
        vec![Column::new("title", "Title")]
    }

    fn creatable(&self) -> bool {
        true
    }

    fn editable(&self) -> bool {
        true
    }

    async fn fields(&self, _: &Request, _: Option<&str>) -> laravel::Result<Vec<Field>> {
        Ok(vec![
            Field::text("title", "Title").required().title(),
            Field::rich_text("body", "Body"),
        ])
    }

    async fn list(&self, _: &Request, query: &ListQuery) -> laravel::Result<Listing> {
        let page = Note::query()
            .order_by(Note::id.desc())
            .paginate(query.per_page)
            .page(query.page)
            .await?;
        let total = page.total();
        let rows = page
            .into_items()
            .into_iter()
            .map(|note| Row::new(note.id).cell("title", note.title))
            .collect();

        Ok(Listing { rows, total })
    }

    async fn find(&self, _: &Request, id: &str) -> laravel::Result<Option<Values>> {
        let Some(note) = note(id).await? else {
            return Ok(None);
        };

        Ok(Some(Values::from([
            ("title".to_owned(), note.title),
            ("body".to_owned(), note.body),
        ])))
    }

    async fn create(&self, _: &Request, values: &Values) -> laravel::Result<Result<String, Invalid>> {
        let note = create!(Note {
            title: values["title"].clone(),
            body: values["body"].clone(),
        })
        .await?;

        Ok(Ok(note.id.to_string()))
    }

    async fn update(&self, _: &Request, id: &str, values: &Values) -> laravel::Result<Option<Result<(), Invalid>>> {
        let Some(mut note) = note(id).await? else {
            return Ok(None);
        };
        update!(note {
            title: values["title"].clone(),
            body: values["body"].clone(),
        })
        .await?;

        Ok(Some(Ok(())))
    }
}

async fn note(id: &str) -> laravel::Result<Option<Note>> {
    match id.parse::<i64>() {
        Ok(id) => Note::find(id).await,
        Err(_) => Ok(None),
    }
}

/// `value` as text in a page.
fn text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `GET /notes/{id}`: one note, as a visitor sees it. The body is printed as it is stored:
/// the admin stored the HTML of someone trusted with any, and filtered everyone else's.
pub async fn show(Params(id): Params<String>) -> laravel::Result<Html> {
    let Some(note) = note(&id).await? else {
        laravel::abort!(404);
    };

    Ok(Html::raw(format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>img{{max-width:100%;height:auto}}.alignleft{{float:left;margin:0 1em 1em 0}}\
         .alignright{{float:right;margin:0 0 1em 1em}}.aligncenter{{display:block;margin:0 auto}}</style>\
         </head><body><h1>{title}</h1>{body}</body></html>",
        title = text(&note.title),
        body = note.body
    )))
}
