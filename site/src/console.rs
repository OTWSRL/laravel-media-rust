use laravel::console::{Console, command};
use laravel::model::create;
use otwdesign_admin::capability::{ADMINISTRATOR, AUTHOR, CONTRIBUTOR, EDITOR, SUBSCRIBER};
use spatie_permission::HasRoles;

use crate::models::Account;

/// Create the test accounts, one for each role, with the password in E2E_PASSWORD.
#[command("e2e:seed")]
async fn seed(console: &mut Console) -> laravel::Result<()> {
    let password = std::env::var("E2E_PASSWORD")
        .ok()
        .filter(|password| !password.is_empty())
        .ok_or_else(|| laravel::Error::msg("Set E2E_PASSWORD to the password the test accounts should have"))?;

    otwdesign_admin::install().await?;
    for (name, email, role) in [
        ("Ada Admin", "admin@example.test", ADMINISTRATOR),
        ("Eve Editor", "editor@example.test", EDITOR),
        ("Art Author", "author@example.test", AUTHOR),
        ("Abe Author", "author2@example.test", AUTHOR),
        ("Cy Contributor", "contributor@example.test", CONTRIBUTOR),
        ("Sue Subscriber", "subscriber@example.test", SUBSCRIBER),
    ] {
        if Account::query()
            .filter(Account::email.eq(email))
            .first()
            .await?
            .is_some()
        {
            continue;
        }
        let account = create!(Account {
            name: name,
            email: email,
            password: password.as_str(),
            staff: role == ADMINISTRATOR
        })
        .await?;
        account.assign_role(role).await?;
        console.line(format!("Created {email}"));
    }

    Ok(())
}
