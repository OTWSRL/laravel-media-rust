//! A small application that hosts the admin and the media library: users, a session guard, a list of notes written in
//! the admin's editor, a page of its own that shows one, and a box of another package's on the page of a file.

mod app;
mod console;
mod credits;
pub mod models;
pub mod notes;

pub use app::configure;
