//! A small application that hosts the admin and the media library: users, a session guard, a
//! list of notes written in the admin's editor, and a page of its own that shows one.

mod app;
mod console;
pub mod models;
pub mod notes;

pub use app::configure;
