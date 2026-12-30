//! How much of a thread's stack the library's changes take, the admin's layers in front of them included. A thread that
//! serves has two megabytes, and one that runs out of them ends the whole program and not the request alone. A program that
//! is built without optimisation, as whoever writes a package builds it, keeps on the stack what a released one doesn't. So
//! here each of them runs on a thread with much less than the two megabytes.
//!
//! It sees that a change has grown as a whole, by whatever it is. That whoever waits for a change holds a pointer to it, and not
//! the change, is asked for itself in `src/actor.rs` and `src/proof.rs`. What a site's own server adds in front of them, and the
//! largest deletion there is, `tests/waits/depth.sh` asks of the site; what needs a bucket, `tests/storage.rs`.

mod common;

use common::files::png;
use common::*;
use laravel::http::client::Attachment;
use laravel::testing::prelude::*;

#[test]
fn an_upload_a_save_a_choice_and_a_deletion_leave_room_on_a_threads_stack() -> laravel::Result<()> {
    on_threads_with(LITTLE_STACK, async {
        let app = create();
        app.scope(async || {
            let _disk = laravel::storage::fake("public")?;
            account_as("Ada", "administrator").await?;
            let session = enter(&app, "Ada").await;

            let upload = app.post("/admin/media/upload").with_cookies_from(&session);
            let picture = Attachment::from_data(png(60, 60), "room.png");
            let taken = on_its_own(upload.attach("file", picture)).await;
            taken.assert_created();
            let id = taken.json()["row"]["id"].as_str().expect("the file's key").to_owned();

            let save = app.put(format!("/admin/media/{id}/edit")).with_cookies_from(&session);
            on_its_own(save.form(form(&[("caption", "A room")])))
                .await
                .assert_redirect();

            let choice = app.put("/admin/media-settings/disk/edit").with_cookies_from(&session);
            on_its_own(choice.form(form(&[("confirm", "1")])))
                .await
                .assert_redirect();
            assert_eq!(rows("media_storage").await, 1);

            let deletion = app.post("/admin/media/bulk").with_cookies_from(&session);
            on_its_own(deletion.form([("action", "delete"), ("ids[]", &id)]))
                .await
                .assert_redirect();
            assert_eq!(rows("media_items").await, 0);

            Ok(())
        })
        .await
    })
}
