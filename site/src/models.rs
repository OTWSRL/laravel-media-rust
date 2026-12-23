use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::time::Timestamp;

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
    /// The application's own mark, which neither the admin nor the library reads.
    pub staff: bool,
}

// The one line an application writes to tell the admin about its users.
otwdesign_admin::admin_user!(Account, new { staff: false });

/// A note: a title and a formatted text.
#[model(table = "notes")]
pub struct Note {
    pub id: i64,
    pub title: String,
    /// HTML, as the admin handed it on: written by someone trusted with any, or filtered.
    pub body: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
