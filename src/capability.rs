//! The capabilities this package brings, and the roles that start with each.
//!
//! `upload_files` is WordPress's own. WordPress then asks its capabilities for posts when
//! someone edits or deletes a file that someone else uploaded; this package can't lean on a
//! package for posts being installed, so it brings two of its own for that, named as
//! WordPress names such things.
//!
//! Each is a Spatie permission that `admin:install` creates. After that, the Roles screen and
//! Spatie decide who holds what, and every check here asks them.

use otwdesign_admin::Admin;
use otwdesign_admin::capability::{AUTHOR, EDITOR};

/// See the library, add files to it, and edit and delete the files one uploaded oneself. An
/// author, an editor and an administrator start with it; a contributor and a subscriber don't.
pub const UPLOAD_FILES: &str = "upload_files";

/// Edit the title, the alternative text, the caption and the description of files someone else
/// uploaded. An editor and an administrator start with it.
pub const EDIT_OTHERS_MEDIA: &str = "edit_others_media";

/// Delete files someone else uploaded. An editor and an administrator start with it.
pub const DELETE_OTHERS_MEDIA: &str = "delete_others_media";

/// See and change where the library keeps its files, on the Media Settings screen: the bucket,
/// its keys, and where new files go. Only an administrator starts with it.
pub const MANAGE_MEDIA_SETTINGS: &str = "manage_media_settings";

/// Registers the four capabilities with the admin. The Administrator role gets every one, as
/// it gets every capability registered with the admin.
pub(crate) fn register(admin: &mut Admin) {
    admin.capability(UPLOAD_FILES, "Upload files").roles([EDITOR, AUTHOR]);
    admin
        .capability(EDIT_OTHERS_MEDIA, "Edit others' media")
        .roles([EDITOR]);
    admin
        .capability(DELETE_OTHERS_MEDIA, "Delete others' media")
        .roles([EDITOR]);
    admin.capability(MANAGE_MEDIA_SETTINGS, "Manage media settings");
}
