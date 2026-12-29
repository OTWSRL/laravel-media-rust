use std::net::IpAddr;
use std::str::FromStr;

use ipnet::IpNet;
use laravel::container::Container;
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::{Application, model};
use otwdesign_admin::RegistersAdmin;
use otwdesign_admin::capability::{AUTHOR, CONTRIBUTOR, EDITOR};

use crate::credits::CreditsServiceProvider;
use crate::models::Account;
use crate::notes::{self, Notes};

laravel::db::migrations!(fn migrations = "database/migrations");

/// The setting that names whose word about a visitor is believed: the addresses of what stands
/// in front of the application, separated by commas.
const TRUSTED_PROXIES: &str = "TRUSTED_PROXIES";

/// How many addresses the networks named may hold together: of IPv4 as many as one `/8` holds,
/// and of IPv6 as many as one `/16`. The largest network set aside for a site's own machines is
/// a `/8` (`10.0.0.0/8`), and no proxy's network is wider.
const MOST_OF_IPV4: u128 = 1 << 24;
const MOST_OF_IPV6: u128 = 1 << 112;

/// How many IPv4 addresses and how many IPv6 addresses one entry holds.
///
/// An IPv6 network wide enough to hold every IPv4 address written as an IPv6 one (`::/16`,
/// `::ffff:0.0.0.0/95`) is counted as all of them, besides its own.
fn holds(network: IpNet) -> (u128, u128) {
    match network {
        IpNet::V4(network) => (1 << (32 - u32::from(network.prefix_len())), 0),
        IpNet::V6(network) => {
            let every_ipv4_written_as_ipv6 = std::net::Ipv6Addr::from(0xffff_0000_0000_u128);
            let of_ipv4 = if network.contains(&every_ipv4_written_as_ipv6) {
                1 << 32
            } else {
                0
            };
            let of_ipv6 = 1_u128.checked_shl(128 - u32::from(network.prefix_len()));

            (of_ipv4, of_ipv6.unwrap_or(u128::MAX))
        }
    }
}

/// The IPv4 address, or the network of them, that `network` writes inside an IPv6 one, in the
/// spelling of its own: `127.0.0.1` for `::ffff:127.0.0.1` and for the older `::127.0.0.1`,
/// `10.0.0.0/8` for `::ffff:10.0.0.0/104`.
///
/// The framework compares a sender by the address it came from, and a sender with an IPv4
/// address is never one of these: the entry would be taken, said at start to be believed, and
/// believed by nothing. `::` and `::1` are addresses of IPv6's own.
fn an_ipv4_inside(network: IpNet) -> Option<String> {
    let IpNet::V6(network) = network else {
        return None;
    };
    let prefix = network.prefix_len().checked_sub(96)?;
    let address = network.addr();
    let written_the_older_way = address.to_bits() >> 32 == 0 && address.to_bits() > 0xffff;
    let inside = address
        .to_ipv4_mapped()
        .or_else(|| address.to_ipv4().filter(|_| written_the_older_way))?;

    Some(if prefix == 32 {
        inside.to_string()
    } else {
        format!("{inside}/{prefix}")
    })
}

/// The addresses and networks `named` lists, or why they are not taken.
///
/// Whoever is believed can say they are any visitor: the count of wrong passwords, the address
/// in a log line and whether a cookie is `Secure` then follow what a stranger wrote. What is
/// taken is what a proxy can be: addresses and networks that hold, all of them together, no
/// more addresses than [`MOST_OF_IPV4`] and [`MOST_OF_IPV6`]. The rule is on the sum and not on
/// each entry: 256 networks that are each a `/8` are everyone, as the two halves of the
/// internet are, and as one `/0` is. An address two entries both hold is counted twice, which
/// errs on the side of refusing. Nothing here knows the ways of writing "everyone", and every
/// entry that is neither an address nor a network is refused, `*` among them, and so is an IPv4
/// address written inside an IPv6 one, which the framework takes and never matches. Each entry
/// is read as the framework reads it, by the same reader.
fn believed(named: &str) -> Result<Vec<String>, String> {
    // The setting as a message says it back: whole when it is short, and its beginning when not.
    let said: String = if named.chars().count() > 200 {
        format!("{}…", named.chars().take(200).collect::<String>())
    } else {
        named.to_owned()
    };
    let mut listed = Vec::new();
    let (mut of_ipv4, mut of_ipv6) = (0_u128, 0_u128);
    for entry in named.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
        let network = match (IpNet::from_str(entry), IpAddr::from_str(entry)) {
            (Ok(network), _) => network,
            // An address is the narrowest network there is.
            (Err(_), Ok(address)) => IpNet::from(address),
            (Err(_), Err(_)) => {
                return Err(format!(
                    "{TRUSTED_PROXIES} is `{said}`, and `{entry}` is neither an address nor a network. Name the \
                     address of what stands in front of the application, such as `10.0.0.5`, or leave it unset."
                ));
            }
        };
        if let Some(ipv4) = an_ipv4_inside(network) {
            return Err(format!(
                "{TRUSTED_PROXIES} is `{said}`, and `{entry}` is an IPv4 address written inside an IPv6 one: it would \
                 be believed by nobody, since what comes from an IPv4 address is known by that address. Write \
                 `{ipv4}` instead."
            ));
        }
        let (ipv4, ipv6) = holds(network);
        of_ipv4 = of_ipv4.saturating_add(ipv4);
        of_ipv6 = of_ipv6.saturating_add(ipv6);
        listed.push(entry.to_owned());
    }
    if of_ipv4 > MOST_OF_IPV4 || of_ipv6 > MOST_OF_IPV6 {
        return Err(format!(
            "{TRUSTED_PROXIES} is `{said}`, and the networks it names hold more addresses together than any proxy's \
             network does: of IPv4 addresses as many as one `/8` holds are taken in all, of IPv6 addresses as many as \
             one `/16` holds, and an address that two entries hold is counted twice. Whoever is believed about who a \
             visitor is can say they are any visitor. Name the one address of what stands in front of the \
             application, such as `10.0.0.5`, or leave it unset where nothing does."
        ));
    }

    Ok(listed)
}

fn named_in_the_environment() -> String {
    std::env::var(TRUSTED_PROXIES).unwrap_or_default()
}

/// Says at start whose word about a visitor is believed, as the setting was read, and stops the
/// application when the setting names more addresses than a proxy's network holds or can't be read.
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
            // Another package, with a box on the page of a file and a column in the library's table.
            providers.add(CreditsServiceProvider);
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

    /// Every /8 there is, in one value: 256 networks, each as narrow as the widest that was
    /// taken, and all of IPv4 together.
    fn every_eighth(from: u32, to: u32) -> String {
        (from..to)
            .map(|first| format!("{first}.0.0.0/8"))
            .collect::<Vec<_>>()
            .join(",")
    }

    #[test]
    fn networks_that_hold_more_together_than_a_proxys_are_refused_however_they_are_written() {
        let (all, a_quarter) = (every_eighth(0, 256), every_eighth(64, 128));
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
            // IPv6 networks that hold every IPv4 address written as an IPv6 one.
            "::ffff:0.0.0.0/95",
            "::/16",
            "::/80",
            "172.31.96.10, 0.0.0.0/0",
            "0.0.0.0/0,172.31.96.10",
            "172.31.96.10 , ::/0 ,",
            // Networks that are each no wider than a proxy's, and too many together: every /8
            // there is, the sixty-four from 64.0.0.0/8 up, two of them, and one with an address.
            all.as_str(),
            a_quarter.as_str(),
            "10.0.0.0/8,11.0.0.0/8",
            "10.0.0.0/8,172.31.96.10",
            "10.0.0.0/8,172.16.0.0/12,192.168.0.0/16",
            "10.0.0.0/9,10.128.0.0/9,192.168.0.0/16",
            // The same of IPv6: two /16, and 65,536 times a /32 would be one more.
            "2001::/16,2002::/16",
            "2001:db8::/16,2001:db8::1",
            // An address two entries hold is counted twice.
            "10.0.0.0/8,10.0.0.0/8",
        ] {
            let refused = believed(wide).expect_err(wide);
            assert!(
                refused.contains("hold more addresses together than any proxy's network does")
                    && refused.contains("as many as one `/8` holds")
                    && refused.contains("as many as one `/16` holds"),
                "{wide}: {refused}"
            );
            // A long setting is said back by its beginning.
            assert!(refused.len() < 900, "{wide}: {} characters", refused.len());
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
    fn an_ipv4_address_written_inside_an_ipv6_one_is_refused_and_its_own_spelling_is_named() {
        for (written, ipv4) in [
            ("::ffff:127.0.0.1", "127.0.0.1"),
            ("::ffff:7f00:1", "127.0.0.1"),
            ("0:0:0:0:0:FFFF:127.0.0.1", "127.0.0.1"),
            ("::ffff:127.0.0.1/128", "127.0.0.1"),
            ("::ffff:10.0.0.0/104", "10.0.0.0/8"),
            ("::ffff:172.31.96.0/120", "172.31.96.0/24"),
            ("::ffff:0.0.0.0/96", "0.0.0.0/0"),
            // The older way, which no sender has either.
            ("::127.0.0.1", "127.0.0.1"),
            ("::10.0.0.0/104", "10.0.0.0/8"),
            // Beside an entry that is taken, in front of it and after it.
            ("172.31.96.10, ::ffff:172.31.96.11", "172.31.96.11"),
            ("::ffff:172.31.96.11,172.31.96.10", "172.31.96.11"),
        ] {
            let refused = believed(written).expect_err(written);
            assert!(
                refused.contains("an IPv4 address written inside an IPv6 one")
                    && refused.contains(&format!("Write `{ipv4}` instead.")),
                "{written}: {refused}"
            );
            // What it says to write is taken, unless it is everyone.
            assert_eq!(believed(ipv4).is_ok(), !ipv4.ends_with("/0"), "{ipv4}");
        }
    }

    #[test]
    fn addresses_and_networks_that_hold_no_more_than_a_proxys_are_taken_as_they_are_listed() {
        assert_eq!(believed(""), Ok(vec![]));
        assert_eq!(believed(" , "), Ok(vec![]));
        assert_eq!(believed("172.31.96.10"), Ok(vec!["172.31.96.10".to_owned()]));
        // A list as a site with a few proxies writes it.
        assert_eq!(
            believed(" 172.31.96.10 ,172.31.96.11, 10.20.0.0/16, 2001:db8::/32,::1"),
            Ok(vec![
                "172.31.96.10".to_owned(),
                "172.31.96.11".to_owned(),
                "10.20.0.0/16".to_owned(),
                "2001:db8::/32".to_owned(),
                "::1".to_owned()
            ])
        );
        for taken in [
            "127.0.0.1",
            "127.0.0.0/8",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "172.16.0.0/12,192.168.0.0/16",
            // Exactly as many as one /8 holds, in two halves of it.
            "10.0.0.0/9,10.128.0.0/9",
            "::1",
            "::1/128",
            "2001:db8::/16",
            "2001:db8::/17,2001:8db8::/17",
            "fd00:1234::/32",
            "10.1.2.3/32",
            "10.0.0.0/8,2001:db8::/16",
        ] {
            let listed: Vec<String> = taken.split(',').map(str::to_owned).collect();
            assert_eq!(believed(taken), Ok(listed), "{taken}");
        }
    }
}
