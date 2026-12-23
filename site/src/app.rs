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

/// The widest network of IPv4 addresses that is taken, and of IPv6 addresses: by the length of
/// its prefix. The largest network set aside for a site's own machines is a `/8` (`10.0.0.0/8`),
/// and no proxy's network is wider. One address of IPv6 in sixty-five thousand is a `/16`.
const WIDEST_OF_IPV4: u8 = 8;
const WIDEST_OF_IPV6: u8 = 16;

/// The addresses and networks `named` lists, or why they are not taken.
///
/// Whoever is believed can say they are any visitor: the count of wrong passwords, the address
/// in a log line and whether a cookie is `Secure` then follow what a stranger wrote. What is
/// taken is what a proxy can be: an address, or a network no wider than [`WIDEST_OF_IPV4`] and
/// [`WIDEST_OF_IPV6`]. Nothing here knows the ways of writing "everyone": every network wider
/// than that is refused, the two halves of the internet as the whole of it, and so is every
/// entry that is neither an address nor a network, `*` among them. Each entry is read as the
/// framework reads it, by the same reader.
fn believed(named: &str) -> Result<Vec<String>, String> {
    let mut listed = Vec::new();
    for entry in named.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
        // How wide the entry is, and the widest that is taken of its kind. An address is as
        // narrow as a network gets.
        let (prefix, widest) = match IpNet::from_str(entry) {
            Ok(IpNet::V4(network)) => (network.prefix_len(), WIDEST_OF_IPV4),
            // A network of IPv4 addresses written as IPv6 ones (`::ffff:0.0.0.0/96` is every
            // one of them) is as wide as the IPv4 network it stands for.
            Ok(IpNet::V6(network)) if network.addr().to_ipv4_mapped().is_some() && network.prefix_len() >= 96 => {
                (network.prefix_len() - 96, WIDEST_OF_IPV4)
            }
            Ok(IpNet::V6(network)) => (network.prefix_len(), WIDEST_OF_IPV6),
            Err(_) if IpAddr::from_str(entry).is_ok() => (u8::MAX, 0),
            Err(_) => {
                return Err(format!(
                    "{TRUSTED_PROXIES} is `{named}`, and `{entry}` is neither an address nor a network. Name the \
                     address of what stands in front of the application, such as `10.0.0.5`, or leave it unset."
                ));
            }
        };
        if prefix < widest {
            return Err(format!(
                "{TRUSTED_PROXIES} is `{named}`, and `{entry}` is a wider network than any proxy's: of IPv4 addresses \
                 a network is taken up to `/{WIDEST_OF_IPV4}`, of IPv6 addresses up to `/{WIDEST_OF_IPV6}`. Whoever \
                 is believed about who a visitor is can say they are any visitor. Name the one address of what \
                 stands in front of the application, such as `10.0.0.5`, or leave it unset where nothing does."
            ));
        }
        listed.push(entry.to_owned());
    }

    Ok(listed)
}

fn named_in_the_environment() -> String {
    std::env::var(TRUSTED_PROXIES).unwrap_or_default()
}

/// Says at start whose word about a visitor is believed, as the setting was read, and stops the
/// application when the setting names a wider network than a proxy's or can't be read.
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
    fn a_network_wider_than_a_proxys_is_refused_however_it_is_written() {
        for wide in [
            "0.0.0.0/0",
            "::/0",
            "10.1.2.3/0",
            "2001:db8::1/0",
            "0.0.0.0/00",
            // The two halves of the internet, together and alone.
            "0.0.0.0/1,128.0.0.0/1",
            "0.0.0.0/1, 128.0.0.0/1",
            "0.0.0.0/1",
            "128.0.0.0/1",
            "::/1,8000::/1",
            "8000::/1",
            // Four quarters, and so on down to the first network that is wider than a proxy's.
            "0.0.0.0/2,64.0.0.0/2,128.0.0.0/2,192.0.0.0/2",
            "10.0.0.0/7",
            "2000::/3",
            "fc00::/7",
            "2001::/15",
            // Every IPv4 address, written as IPv6 ones.
            "::ffff:0.0.0.0/96",
            "::ffff:0.0.0.0/97",
            "::ffff:10.0.0.0/103",
            "172.31.96.10, 0.0.0.0/0",
            "0.0.0.0/0,172.31.96.10",
            "172.31.96.10 , ::/0 ,",
        ] {
            let refused = believed(wide).expect_err(wide);
            assert!(
                refused.contains("is a wider network than any proxy's"),
                "{wide}: {refused}"
            );
        }
    }

    #[test]
    fn what_the_framework_would_not_read_is_refused() {
        for unread in [
            "*",
            " * ",
            "172.31.96.10,*",
            "\"*\"",
            "'0.0.0.0/0'",
            "000.000.000.000/0",
            "0/0",
            "proxy.internal",
            "172.31.96.10/33",
            "172.31.96",
            "**",
            "0.0.0.0/",
            "172.31.96.10;*",
            "everyone",
            "any",
        ] {
            let refused = believed(unread).expect_err(unread);
            assert!(
                refused.contains("neither an address nor a network"),
                "{unread}: {refused}"
            );
        }
    }

    #[test]
    fn addresses_and_networks_no_wider_than_a_proxys_are_taken_as_they_are_listed() {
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
        for taken in [
            "127.0.0.1",
            "127.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.0/104",
            "2001:db8::/16",
            "fd00:1234::/32",
            "10.1.2.3/32",
        ] {
            assert_eq!(believed(taken), Ok(vec![taken.to_owned()]), "{taken}");
        }
    }
}
