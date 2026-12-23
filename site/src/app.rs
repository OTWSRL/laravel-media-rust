use std::net::IpAddr;
use std::str::FromStr;

use ipnet::IpNet;
use laravel::container::Container;
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::{Application, model};
use otwdesign_admin::RegistersAdmin;
use otwdesign_admin::capability::{AUTHOR, CONTRIBUTOR, EDITOR};

use crate::models::Account;
use crate::notes::{self, Notes};

laravel::db::migrations!(fn migrations = "database/migrations");

/// The setting that names whose word about a visitor is believed: the addresses of what stands
/// in front of the application, separated by commas.
const TRUSTED_PROXIES: &str = "TRUSTED_PROXIES";

/// The addresses and networks `named` lists, or why they are not taken.
///
/// Whoever is believed can say they are any visitor: the count of wrong passwords, the address
/// in a log line and whether a cookie is `Secure` then follow what a stranger wrote. So a value
/// that is everyone is refused: `*`, and a network of every address, whatever address it is
/// written from (`0.0.0.0/0`, `::/0`, `10.1.2.3/0`), alone or in a list. Each entry is read as
/// the framework reads it, by the same reader, and one it would not take is refused too.
fn believed(named: &str) -> Result<Vec<String>, String> {
    let mut listed = Vec::new();
    for entry in named.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
        let everyone = match IpNet::from_str(entry) {
            Ok(network) => network.prefix_len() == 0,
            Err(_) if IpAddr::from_str(entry).is_ok() => false,
            Err(_) if entry == "*" => true,
            Err(_) => {
                return Err(format!(
                    "{TRUSTED_PROXIES} is `{named}`, and `{entry}` is neither an address nor a network. Name the \
                     address of what stands in front of the application, such as `10.0.0.5`, or leave it unset."
                ));
            }
        };
        if everyone {
            return Err(format!(
                "{TRUSTED_PROXIES} is `{named}`, and `{entry}` is everyone: whoever is believed about who a visitor \
                 is can say they are any visitor. Name the one address of what stands in front of the application, \
                 such as `10.0.0.5`, or leave it unset where nothing does."
            ));
        }
        listed.push(entry.to_owned());
    }

    Ok(listed)
}

fn named_in_the_environment() -> String {
    std::env::var(TRUSTED_PROXIES).unwrap_or_default()
}

/// Says at start whose word about a visitor is believed, and stops the application when the
/// setting names everyone or can't be read.
struct SaysWhoIsBelieved;

impl ServiceProvider for SaysWhoIsBelieved {
    async fn boot(&self, _: &Container) -> laravel::Result<()> {
        let listed = believed(&named_in_the_environment()).map_err(laravel::Error::msg)?;
        if listed.is_empty() {
            tracing::info!("The site believes nobody about who a visitor is: {TRUSTED_PROXIES} is not set");
        } else {
            tracing::info!(
                believed = %listed.join(", "),
                "The site believes these addresses about who a visitor is ({TRUSTED_PROXIES})"
            );
        }

        Ok(())
    }
}

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_auth(|auth, _| {
            auth.session::<model::Users<Account>>();
        })
        .with_providers(|providers| {
            providers.add(otwdesign_admin::service_provider::<Account>());
            providers.add(otwdesign_media::service_provider::<Account>());
            providers.add(SaysWhoIsBelieved);
        })
        .with_services(|app| {
            let admin = app.admin();
            // A contributor writes notes and may not upload, as in WordPress a contributor
            // writes posts: their editor has no "Add Media".
            admin
                .capability("write_notes", "Write notes")
                .roles([EDITOR, AUTHOR, CONTRIBUTOR]);
            admin.resource(Notes).icon("post").order(5);
            // This application is a member of the package's workspace, so the lock file is one up.
            admin.packages(otwdesign_admin::packages!("../Cargo.lock"));
        })
        .with_routing(|routing, _| {
            // The site's own pages run in no middleware group: no session is started for a
            // visitor. The admin brings its own routes and its own stack.
            routing.routes(|route| {
                route.get("/", async || "The site's own home page.");
                route.get("/notes/{id}", notes::show);
            });
            routing.health("/up");
        })
        .with_middleware(|middleware, _| {
            // The load balancer, by its address: the one sender whose word about the visitor is
            // believed. Unset, nobody's is. A value that is not taken stops the application
            // when it starts (`SaysWhoIsBelieved`), and nobody is believed until then.
            let listed = believed(&named_in_the_environment()).unwrap_or_default();
            if !listed.is_empty() {
                middleware.trust_proxies(listed);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::believed;

    #[test]
    fn a_setting_that_is_everyone_is_refused_however_it_is_written() {
        for everyone in [
            "*",
            "0.0.0.0/0",
            "::/0",
            "10.1.2.3/0",
            "2001:db8::1/0",
            " * ",
            "172.31.96.10, 0.0.0.0/0",
            "0.0.0.0/0,172.31.96.10",
            "172.31.96.10,*",
            "172.31.96.10 , ::/0 ,",
        ] {
            let refused = believed(everyone).expect_err(everyone);
            assert!(refused.contains("is everyone"), "{everyone}: {refused}");
        }
    }

    #[test]
    fn what_the_framework_would_not_read_is_refused() {
        for unread in [
            "proxy.internal",
            "172.31.96.10/33",
            "172.31.96",
            "**",
            "0.0.0.0/",
            "172.31.96.10;*",
        ] {
            let refused = believed(unread).expect_err(unread);
            assert!(
                refused.contains("neither an address nor a network"),
                "{unread}: {refused}"
            );
        }
    }

    #[test]
    fn addresses_and_networks_are_taken_as_they_are_listed() {
        assert_eq!(believed(""), Ok(vec![]));
        assert_eq!(believed(" , "), Ok(vec![]));
        assert_eq!(believed("172.31.96.10"), Ok(vec!["172.31.96.10".to_owned()]));
        assert_eq!(
            believed(" 172.31.96.10 ,10.0.0.0/8, 2001:db8::/32,::1"),
            Ok(vec![
                "172.31.96.10".to_owned(),
                "10.0.0.0/8".to_owned(),
                "2001:db8::/32".to_owned(),
                "::1".to_owned()
            ])
        );
    }
}
