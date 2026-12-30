//! Every role at every door: what `admin:install` gives each of WordPress's five roles, and
//! what each may then do at the list, the chooser, the upload screen, the upload, a file's own
//! screen, its save, and deleting one file or several.

mod common;

use common::files;
use common::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use otwdesign_admin::AdminUser;
use otwdesign_media::capability::{DELETE_OTHERS_MEDIA, EDIT_OTHERS_MEDIA, UPLOAD_FILES};

const ROLES: [&str; 5] = ["administrator", "editor", "author", "contributor", "subscriber"];

fn name_of(role: &str) -> &'static str {
    match role {
        "administrator" => "Ada",
        "editor" => "Eve",
        "author" => "Art",
        "contributor" => "Cy",
        _ => "Sue",
    }
}

/// Whether the role is in the library at all, as WordPress has it.
fn uploads(role: &str) -> bool {
    matches!(role, "administrator" | "editor" | "author")
}

/// Whether the role may edit and delete a file someone else uploaded.
fn others(role: &str) -> bool {
    matches!(role, "administrator" | "editor")
}

#[laravel::test(app = create)]
async fn the_installer_gives_each_role_what_wordpress_gives_it(_app: Application) -> laravel::Result<()> {
    people().await?;

    for role in ROLES {
        let held = held_by_role(role).await?;
        let holds = |capability: &str| held.iter().any(|name| name == capability);
        assert_eq!(holds(UPLOAD_FILES), uploads(role), "{role}: {UPLOAD_FILES}");
        assert_eq!(holds(EDIT_OTHERS_MEDIA), others(role), "{role}: {EDIT_OTHERS_MEDIA}");
        assert_eq!(
            holds(DELETE_OTHERS_MEDIA),
            others(role),
            "{role}: {DELETE_OTHERS_MEDIA}"
        );
    }

    Ok(())
}

async fn sessions(app: &Application) -> Vec<(&'static str, TestResponse)> {
    let mut sessions = Vec::new();
    for role in ROLES {
        sessions.push((role, enter(app, name_of(role)).await));
    }

    sessions
}

#[laravel::test(app = create)]
async fn the_library_is_for_whoever_may_upload_and_for_nobody_else(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    let sessions = sessions(&app).await;
    let (_, eves) = &sessions[1];
    let theirs = uploaded(&app, eves, "eves.jpg", &files::jpeg(40, 40)).await;

    for (role, session) in &sessions {
        let lets_in = uploads(role);
        let expect = |answer: &TestResponse, door: &str| {
            let status = answer.status().as_u16();
            if lets_in {
                assert!(status < 400, "{role} at {door}: {status}");
            } else {
                assert_eq!(status, 403, "{role} at {door}");
            }
        };
        expect(&visit(&app, session, "/admin/media").await, "the grid");
        expect(&visit(&app, session, "/admin/media?mode=list").await, "the table");
        expect(
            &visit(&app, session, "/admin/media?s=eves&filter[kind]=image").await,
            "a search",
        );
        expect(&visit(&app, session, "/admin/media/new").await, "the upload screen");
        expect(
            &app.get("/admin/media/pick").with_cookies_from(session).await,
            "the chooser",
        );
        // The menu shows the library to those who are let into it.
        let menu = page(&app, session, "/admin").await["admin"]["menu"].clone();
        let listed = menu.as_array().unwrap().iter().any(|item| item["path"] == "media");
        assert_eq!(listed, lets_in, "{role}'s menu");

        let before = rows("media_items").await;
        let sent = upload(&app, session, &format!("{role}.jpg"), &files::jpeg(40, 40)).await;
        if lets_in {
            assert_eq!(sent.status().as_u16(), 201, "{role}: {}", sent.text());
            assert_eq!(rows("media_items").await, before + 1);
        } else {
            assert_eq!(sent.status().as_u16(), 403, "{role}'s upload");
            assert_eq!(rows("media_items").await, before, "{role}'s upload was kept");
        }
        // Nobody outside the library learns whether a file is there: a file that is and one
        // that isn't are refused alike.
        if !lets_in {
            for id in [theirs, 999_999] {
                assert_eq!(
                    visit(&app, session, &format!("/admin/media/{id}/edit"))
                        .await
                        .status()
                        .as_u16(),
                    403,
                    "{role} at a file's screen"
                );
                assert_eq!(
                    save(&app, session, id, &[("title", "Mine now")])
                        .await
                        .status()
                        .as_u16(),
                    403
                );
                assert_eq!(bulk(&app, session, "delete", &[id]).await.status().as_u16(), 403);
            }
        }
    }
    // A guest is sent to sign in, and nothing is read or kept.
    let before = rows("media_items").await;
    for path in [
        "/admin/media",
        "/admin/media/new",
        "/admin/media/pick",
        &format!("/admin/media/{theirs}/edit"),
    ] {
        let answer = app.get(path).header("accept", "application/json").await;
        assert_eq!(answer.status().as_u16(), 401, "a guest at {path}");
    }
    let sent = app
        .post("/admin/media/upload")
        .header("accept", "application/json")
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(files::jpeg(40, 40), "guest.jpg"),
        )
        .await;
    assert_eq!(sent.status().as_u16(), 401);
    assert_eq!(rows("media_items").await, before);
    assert_eq!(item(theirs).await.expect("the file").title, "eves");

    Ok(())
}

/// Editing other people's files and deleting them are two capabilities. A row has a link where its file may be edited and a
/// box where it may be deleted, in the grid, in the table and in the dialog that chooses a file.
#[laravel::test(app = create)]
async fn a_file_has_a_box_for_whoever_may_delete_it_and_a_link_for_whoever_may_edit_it(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Abe", "author").await?;
    let abes = enter(&app, "Abe").await;
    let theirs = uploaded(&app, &abes, "abes.jpg", &files::jpeg(40, 40)).await;

    for (name, others, opens, ticks) in [
        ("Nan", vec![], false, false),
        ("Ed", vec!["edit_others_media"], true, false),
        ("Del", vec!["delete_others_media"], false, true),
        ("Bo", vec!["edit_others_media", "delete_others_media"], true, true),
    ] {
        role_with(
            &name.to_lowercase(),
            &[&["access_admin", "upload_files"], &others[..]].concat(),
        )
        .await?;
        account_as(name, &name.to_lowercase()).await?;
        let session = enter(&app, name).await;
        let own = format!("own-of-{name}");
        uploaded(&app, &session, &format!("{own}.jpg"), &files::jpeg(40, 40)).await;

        let pick = app.get("/admin/media/pick").with_cookies_from(&session).await.json();
        for list in [
            page(&app, &session, "/admin/media").await,
            page(&app, &session, "/admin/media?mode=list").await,
            pick,
        ] {
            assert_eq!(!locked(&list).contains(&"abes".to_owned()), opens, "{name}: a link");
            assert_eq!(!unticked(&list).contains(&"abes".to_owned()), ticks, "{name}: a box");
            assert!(
                !locked(&list).contains(&own) && !unticked(&list).contains(&own),
                "{name}: their own"
            );
        }

        // The addresses behind both say the same.
        let opened = visit(&app, &session, &format!("/admin/media/{theirs}/edit")).await;
        assert_eq!(opened.status().as_u16(), if opens { 200 } else { 403 }, "{name}");
        if !ticks {
            bulk(&app, &session, "delete", &[theirs]).await.assert_forbidden();
        }
        assert!(item(theirs).await.is_some(), "{name}");
    }

    Ok(())
}

#[laravel::test(app = create)]
async fn a_file_is_edited_and_deleted_by_whoever_uploaded_it_and_by_an_editor(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    account_as("Abe", "author").await?;
    let sessions = sessions(&app).await;
    let abes = enter(&app, "Abe").await;

    for (role, session) in sessions.iter().filter(|(role, _)| uploads(role)) {
        // A file another author uploaded, and one of their own.
        let abes_file = uploaded(&app, &abes, &format!("abes-for-{role}.jpg"), &files::jpeg(40, 40)).await;
        let own = uploaded(&app, session, &format!("own-of-{role}.jpg"), &files::jpeg(40, 40)).await;
        let may = others(role);

        // Everyone in the library sees every file, and opens only what is theirs to edit.
        let list = page(&app, session, "/admin/media?mode=list").await;
        let shown = titles(&list);
        assert!(
            shown.contains(&format!("abes-for-{role}")) && shown.contains(&format!("own-of-{role}")),
            "{role}"
        );
        assert_eq!(locked(&list).contains(&format!("abes-for-{role}")), !may, "{role}");
        assert!(!locked(&list).contains(&format!("own-of-{role}")), "{role}");
        assert_eq!(unticked(&list), locked(&list), "{role}");

        // Their own file: its screen, its save, its deletion.
        visit(&app, session, &format!("/admin/media/{own}/edit"))
            .await
            .assert_ok();
        save(&app, session, own, &[("title", "Renamed")])
            .await
            .assert_redirect();
        assert_eq!(item(own).await.expect("their file").title, "Renamed", "{role}");
        bulk(&app, session, "delete", &[own]).await.assert_redirect();
        assert!(item(own).await.is_none(), "{role}'s own file is still there");

        // Someone else's.
        let screen = visit(&app, session, &format!("/admin/media/{abes_file}/edit")).await;
        let saved = save(&app, session, abes_file, &[("title", "Taken over")]).await;
        if may {
            screen.assert_ok();
            saved.assert_redirect();
            assert_eq!(item(abes_file).await.expect("the file").title, "Taken over", "{role}");
        } else {
            assert_eq!(screen.status().as_u16(), 403, "{role} at someone else's file");
            assert_eq!(saved.status().as_u16(), 403, "{role} saving someone else's file");
            assert_eq!(
                item(abes_file).await.expect("the file").title,
                format!("abes-for-{role}")
            );
        }
        // Deleting several at once: one file that isn't theirs refuses the whole action, and
        // their own file, ticked beside it, stays.
        let second = uploaded(&app, session, &format!("second-of-{role}.jpg"), &files::jpeg(40, 40)).await;
        let deleted = bulk(&app, session, "delete", &[second, abes_file]).await;
        if may {
            deleted.assert_redirect();
            assert!(
                item(abes_file).await.is_none() && item(second).await.is_none(),
                "{role}"
            );
            assert!(media_of(abes_file).await.is_none());
        } else {
            assert_eq!(deleted.status().as_u16(), 403, "{role} deleting someone else's file");
            assert!(item(abes_file).await.is_some(), "{role} deleted someone else's file");
            assert!(
                item(second).await.is_some(),
                "a refused action deleted {role}'s own file"
            );
            assert!(media_of(abes_file).await.is_some() && media_of(second).await.is_some());
        }
    }

    Ok(())
}

#[laravel::test(app = create)]
async fn each_of_the_two_rights_over_others_files_opens_its_own_door_and_no_other(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    people().await?;
    role_with("corrector", &["access_admin", UPLOAD_FILES, EDIT_OTHERS_MEDIA]).await?;
    role_with("cleaner", &["access_admin", UPLOAD_FILES, DELETE_OTHERS_MEDIA]).await?;
    // The two rights without the right to be in the library open nothing.
    role_with("outsider", &["access_admin", EDIT_OTHERS_MEDIA, DELETE_OTHERS_MEDIA]).await?;
    account_as("Cora", "corrector").await?;
    account_as("Cleo", "cleaner").await?;
    account_as("Otto", "outsider").await?;
    let arts = enter(&app, "Art").await;
    let file = uploaded(&app, &arts, "arts.jpg", &files::jpeg(40, 40)).await;

    let coras = enter(&app, "Cora").await;
    save(&app, &coras, file, &[("title", "Corrected")])
        .await
        .assert_redirect();
    assert_eq!(bulk(&app, &coras, "delete", &[file]).await.status().as_u16(), 403);
    assert_eq!(item(file).await.expect("the file").title, "Corrected");

    let ottos = enter(&app, "Otto").await;
    assert_eq!(visit(&app, &ottos, "/admin/media").await.status().as_u16(), 403);
    assert_eq!(
        save(&app, &ottos, file, &[("title", "Otto's")]).await.status().as_u16(),
        403
    );
    assert_eq!(bulk(&app, &ottos, "delete", &[file]).await.status().as_u16(), 403);
    assert_eq!(
        upload(&app, &ottos, "ottos.jpg", &files::jpeg(40, 40))
            .await
            .status()
            .as_u16(),
        403
    );
    assert_eq!(item(file).await.expect("the file").title, "Corrected");

    // Asked of the library itself, past the admin's look at who may be in it: still nothing.
    let past = app
        .put(format!("/admin/direct/{file}"))
        .with_cookies_from(&ottos)
        .form(form(&[("title", "Otto's")]))
        .await;
    assert_eq!(past.status().as_u16(), 403);
    let past = app
        .post("/admin/direct/bulk")
        .with_cookies_from(&ottos)
        .form([
            ("action".to_owned(), "delete".to_owned()),
            ("ids[]".to_owned(), file.to_string()),
        ])
        .await;
    assert_eq!(past.status().as_u16(), 403);
    assert_eq!(item(file).await.expect("the file").title, "Corrected");

    let cleos = enter(&app, "Cleo").await;
    assert_eq!(
        save(&app, &cleos, file, &[("title", "Cleo's")]).await.status().as_u16(),
        403
    );
    assert_eq!(item(file).await.expect("the file").title, "Corrected");
    bulk(&app, &cleos, "delete", &[file]).await.assert_redirect();
    assert!(item(file).await.is_none());

    Ok(())
}

#[laravel::test(app = create)]
async fn the_uploader_is_whoever_is_signed_in_and_only_what_the_form_shows_is_saved(
    app: Application,
) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    let people = people().await?;
    let arts = enter(&app, "Art").await;

    // Nothing an upload sends names its uploader, its type or its size.
    let sent = app
        .post("/admin/media/upload")
        .with_cookies_from(&arts)
        .form([
            ("uploader_id", people.administrator.id.to_string()),
            ("mime_type", "text/html".to_owned()),
            ("kind", "video".to_owned()),
            ("file_name", "evil.html".to_owned()),
        ])
        .attach(
            "file",
            laravel::http::client::Attachment::from_data(files::jpeg(40, 40), "mine.jpg"),
        )
        .await;
    assert_eq!(sent.status().as_u16(), 201, "{}", sent.text());
    let id: i64 = sent.json()["row"]["id"].as_str().unwrap().parse().unwrap();
    let kept = item(id).await.expect("the file");
    assert_eq!(kept.uploader_id, people.author.id);
    assert_eq!(
        (kept.mime_type.as_str(), kept.kind.as_str(), kept.file_name.as_str()),
        ("image/jpeg", "image", "mine.jpg")
    );

    // A save changes the four things the form lets be changed, whatever else it is sent.
    save(
        &app,
        &arts,
        id,
        &[
            ("title", "Mine"),
            ("alt", "A square"),
            ("uploader_id", "1"),
            ("uploaded_by", "Ada"),
            ("file_name", "evil.html"),
            ("file_type", "text/html"),
            ("file_url", "https://evil.example/x.js"),
            ("file", "999"),
            ("kind", "video"),
            ("mime_type", "text/html"),
            ("size", "1"),
            ("width", "1"),
        ],
    )
    .await
    .assert_redirect();
    let saved = item(id).await.expect("the file");
    assert_eq!((saved.title.as_str(), saved.alt.as_str()), ("Mine", "A square"));
    assert_eq!(
        (
            saved.uploader_id,
            saved.file_name,
            saved.mime_type,
            saved.kind,
            saved.size,
            saved.width
        ),
        (
            kept.uploader_id,
            kept.file_name,
            kept.mime_type,
            kept.kind,
            kept.size,
            kept.width
        )
    );
    let media = media_of(id).await.expect("the media");
    assert_eq!(media.file_name, "mine.jpg");

    // A file that isn't a picture has no alternative text, whatever is sent for one.
    let paper = uploaded(&app, &arts, "paper.pdf", &files::pdf()).await;
    let fields = page(&app, &arts, &format!("/admin/media/{paper}/edit")).await["fields"].clone();
    assert!(!fields.as_array().unwrap().iter().any(|field| field["key"] == "alt"));
    save(&app, &arts, paper, &[("title", "Paper"), ("alt", "Sneaked in")])
        .await
        .assert_redirect();
    assert_eq!(item(paper).await.expect("the paper").alt, "");

    // The library's own rules, asked with nothing in front of them: past the admin's look at
    // the record, at the action and at the form's fields.
    let direct = async |session: &TestResponse, id: i64, pairs: &[(&str, &str)]| {
        app.put(format!("/admin/direct/{id}"))
            .with_cookies_from(session)
            .form(form(pairs))
            .await
    };
    let eves = enter(&app, "Eve").await;
    let abes = {
        account_as("Abe", "author").await?;
        enter(&app, "Abe").await
    };
    // Another author's save of this file is refused by the library itself.
    assert_eq!(direct(&abes, id, &[("title", "Abe's")]).await.status().as_u16(), 403);
    assert_eq!(item(id).await.expect("the file").title, "Mine");
    // An editor's is taken; and a file that isn't a picture is given no alternative text even
    // when the save reaches the library with one.
    assert_eq!(
        direct(&eves, paper, &[("title", "Paper"), ("alt", "Past the form")])
            .await
            .text(),
        "saved"
    );
    assert_eq!(item(paper).await.expect("the paper").alt, "");
    assert_eq!(direct(&eves, 999_999, &[("title", "x")]).await.text(), "gone");
    // An action that isn't the library's one is run for nobody, an editor included, and
    // another author's deletion is refused by the library itself.
    let ticked = |action: &str, id: i64| {
        [
            ("action".to_owned(), action.to_owned()),
            ("ids[]".to_owned(), id.to_string()),
        ]
    };
    for action in ["trash", "", "DELETE", "delete_all"] {
        let answer = app
            .post("/admin/direct/bulk")
            .with_cookies_from(&eves)
            .form(ticked(action, id))
            .await;
        assert_eq!(answer.status().as_u16(), 403, "{action:?}");
    }
    let theirs = app
        .post("/admin/direct/bulk")
        .with_cookies_from(&abes)
        .form(ticked("delete", id))
        .await;
    assert_eq!(theirs.status().as_u16(), 403);
    assert!(item(id).await.is_some() && media_of(id).await.is_some());

    // An id that is no key names nothing, at every door.
    for id in ["0", "07", "-1", "1e3", "abc", "1 or 1=1", "99999999999999999999"] {
        let path = format!("/admin/media/{id}/edit").replace(' ', "%20");
        assert_eq!(visit(&app, &arts, &path).await.status().as_u16(), 404, "{id}");
    }
    let before = rows("media_items").await;
    let odd = app
        .post("/admin/media/bulk")
        .with_cookies_from(&arts)
        .form([
            ("action", "delete"),
            ("ids[]", "abc"),
            ("ids[]", "1 or 1=1"),
            ("ids[]", "-1"),
        ])
        .await;
    odd.assert_redirect();
    assert_eq!(rows("media_items").await, before);
    // And an action the library doesn't have is run for nobody.
    assert_eq!(bulk(&app, &arts, "trash", &[id]).await.status().as_u16(), 403);
    assert!(item(id).await.is_some());

    Ok(())
}

/// What the README says of a deleted user: their files stay in the library, shown without a
/// name, for whoever may edit and delete other people's files; and where the users table gives
/// the deleted user's key to the next new user, that user is taken for the uploader.
#[laravel::test(app = create)]
async fn a_deleted_users_files_stay_and_are_theirs_who_is_given_the_key(app: Application) -> laravel::Result<()> {
    let _disk = laravel::storage::fake("public")?;
    account_as("Eve", "editor").await?;
    let art = account_as("Art", "author").await?;
    let arts = enter(&app, "Art").await;
    let id = uploaded(&app, &arts, "left.pdf", &files::pdf()).await;
    let key = art.id;
    art.admin_delete().await?;

    // The file stays, with the key it had, and is shown without a name.
    let eves = enter(&app, "Eve").await;
    let list = page(&app, &eves, "/admin/media?mode=list").await;
    assert_eq!(titles(&list), ["left"]);
    assert_eq!(list["rows"][0]["cells"]["author"], "—");
    assert_eq!(item(id).await.expect("the item").uploader_id, key);
    assert!(media_of(id).await.is_some());

    // The next new user is another author to it, where the users table gives no key out twice:
    // the four databases' tables, made as the framework makes them, don't.
    let abe = account_as("Abe", "author").await?;
    assert_ne!(abe.id, key);
    let abes = enter(&app, "Abe").await;
    assert_eq!(
        save(&app, &abes, id, &[("title", "Abe's")]).await.status().as_u16(),
        403
    );
    assert_eq!(item(id).await.expect("the item").title, "left");
    // A new user who is given the deleted user's key is taken for the uploader: the library
    // knows an uploader by the key and by nothing else.
    let heir = account_with_key(key, "Ann", "author").await?;
    assert_eq!(heir.id, key);
    let anns = enter(&app, "Ann").await;
    let listed = page(&app, &anns, "/admin/media?mode=list").await;
    assert_eq!(listed["rows"][0]["cells"]["author"], "Ann");
    save(&app, &anns, id, &[("title", "Ann's now")]).await.assert_redirect();
    assert_eq!(item(id).await.expect("the item").title, "Ann's now");

    // Whoever may edit and delete other people's files does both with this one.
    save(&app, &eves, id, &[("title", "Kept by Eve")])
        .await
        .assert_redirect();
    assert_eq!(item(id).await.expect("the item").title, "Kept by Eve");
    bulk(&app, &eves, "delete", &[id]).await.assert_redirect();
    assert!(item(id).await.is_none());

    Ok(())
}
