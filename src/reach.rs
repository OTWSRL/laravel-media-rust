//! The addresses an administrator types on the Media Settings screen, which this server then
//! connects to: a bucket's service, and the address browsers load its files from.
//!
//! Whoever may type one can aim the server at whatever the server can reach: its own machine,
//! the network behind it, the address a cloud hands a machine its credentials at. So an address
//! is taken only when it is `https`, names a host by a name, on the port `https` has, and when
//! every address that name stands for is one of the public internet's. Which addresses those
//! are is said by what is known to be public, never by a list of what isn't.
//!
//! Whoever runs the application may name exceptions in the environment, which no administrator
//! can: `MEDIA_STORAGE_TRUSTED` lists the services inside their own network that a bucket may
//! be on, and `MEDIA_STORAGE_INSIDE` lists networks of their own that lie in public space.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use ipnet::IpNet;

use crate::config::MediaConfig;

/// The longest address taken, in bytes: one that is typed, and one that is put together of a
/// public address and a folder.
pub(crate) const LONGEST: usize = 500;

/// How long a name's addresses are waited for.
const LOOKUP: Duration = Duration::from_secs(3);

/// How many of a name's addresses are looked at. A name with more is refused.
const MOST_ADDRESSES: usize = 32;

/// Why an address is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// It can't be read as an address of the kind asked for.
    Unreadable,
    /// It doesn't begin with `https://`.
    NotHttps,
    /// It names a user, or carries a `?` or a `#`.
    MoreThanAnAddress,
    /// Its host is a number and not a name, or a name of one word.
    NotAName,
    /// It names a port.
    Port,
    /// A service's address has a path after its host.
    Path,
    /// Its path holds something other than letters, digits, `.`, `_`, `~` and `-`.
    PathCharacters,
    /// Its name stands for no address, or none was told in time.
    NoAddress,
    /// Its name stands for an address of this machine or of a network that isn't the public
    /// internet.
    Inside,
    /// The service is one whoever runs the application named as their own, and the bucket is to
    /// be put in front of its host's name: that would be another host than the one they named.
    BucketInFront,
}

impl Refused {
    /// What a person is told. It names the rule and never the address a name stood for:
    /// which names lead where inside is nobody's to learn from this screen. So a name that
    /// leads inside and a name that stands for nothing are told the same, to the letter, and
    /// which of the two it was is in the log ([`addresses`]).
    pub(crate) const fn said(self) -> &'static str {
        match self {
            Self::Unreadable => {
                "It can't be read as an address. Write it like https://storage.example.com, with nothing but letters, \
                 digits, dots and hyphens in its name."
            }
            Self::NotHttps => "It has to begin with https://.",
            Self::MoreThanAnAddress => "It may not name a user, or have a ? or a # in it.",
            Self::NotAName => {
                "It has to name its host by a name such as storage.example.com, not by a number or by one word."
            }
            Self::Port => "It may not name a port: the service is reached on the port https has.",
            Self::Path => "It is the service's address alone: nothing may follow the host's name.",
            Self::PathCharacters => {
                "After the host's name it may hold letters, digits, dots, hyphens, underscores and ~ between single \
                 slashes, and nothing else."
            }
            Self::NoAddress | Self::Inside => {
                "It can't be used: its name could not be looked up, or it does not lead to the internet. Check the \
                 spelling. A service inside the site's own network is used only when whoever runs the site has \
                 allowed it in the site's settings (MEDIA_STORAGE_TRUSTED)."
            }
            Self::BucketInFront => {
                "This service is one whoever runs the site named as their own, and it is reached at exactly the \
                 address they named: tick \"The bucket is part of the path\"."
            }
        }
    }
}

/// What whoever runs the application allows and forbids beyond the rules.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    /// Services that may be used though they are not `https` or not on the public internet,
    /// each as a scheme, a host and a port: `http://minio:9000`.
    trusted: Vec<String>,
    /// Networks that are not the public internet though their addresses are in public space.
    inside: Vec<IpNet>,
}

impl Rules {
    /// The rules as the two settings say them, or which entry can't be read.
    pub(crate) fn read(trusted: &str, inside: &str) -> Result<Self, String> {
        let mut rules = Self::default();
        for entry in trusted.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
            let read = url::Url::parse(entry).ok().filter(|read| {
                matches!(read.scheme(), "http" | "https")
                    && matches!(read.host(), Some(url::Host::Domain(_) | url::Host::Ipv4(_)))
                    && read.username().is_empty()
                    && read.password().is_none()
                    && matches!(read.path(), "" | "/")
                    && read.query().is_none()
                    && read.fragment().is_none()
            });
            let Some(read) = read else {
                return Err(format!(
                    "MEDIA_STORAGE_TRUSTED names `{entry}`, which is not a service's address. Name each as a scheme, \
                     a host and a port, such as `http://minio:9000`, with commas between them."
                ));
            };
            rules.trusted.push(read.origin().ascii_serialization());
        }
        for entry in inside.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
            let network = IpNet::from_str(entry)
                .or_else(|_| IpAddr::from_str(entry).map(IpNet::from))
                .map_err(|_| {
                    format!(
                        "MEDIA_STORAGE_INSIDE names `{entry}`, which is neither an address nor a network. Name each \
                         like `203.0.113.0/24`, with commas between them."
                    )
                })?;
            rules.inside.push(network);
        }

        Ok(rules)
    }

    /// The rules of the running application. They were read once already, when it started: an
    /// entry that can't be read stops it there.
    pub(crate) fn of_application() -> Self {
        let config = laravel::config::config();
        let settings = config.section::<MediaConfig>();

        Self::read(&settings.storage_trusted, &settings.storage_inside).unwrap_or_default()
    }

    fn trusts(&self, origin: &str) -> bool {
        self.trusted.iter().any(|trusted| trusted == origin)
    }
}

/// An address as it was read: once, by the `url` crate, as a browser and the storage client
/// read one. What is used afterwards is put together from these parts, never from what was typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Address {
    /// The scheme, the host and the port, when it isn't the scheme's own: `https://cdn.example.com`.
    pub(crate) origin: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    /// What follows the host, without a slash at its end: empty, or `/files/site`.
    pub(crate) path: String,
    /// Whether whoever runs the application named this service as one of their own.
    pub(crate) trusted: bool,
}

impl Address {
    /// The address written out again from its parts.
    pub(crate) fn written(&self) -> String {
        format!("{}{}", self.origin, self.path)
    }
}

/// Whether `label` is one part of a host's name: letters, digits and hyphens, with a letter or
/// a digit at each end.
fn is_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether `step` is one step of a path that needs no escaping anywhere it is written.
fn is_step(step: &str) -> bool {
    !step.is_empty()
        && step != "."
        && step != ".."
        && step
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-'))
}

/// Reads `typed` as an address the server may connect to, or says why it is not one.
pub(crate) fn read(typed: &str, rules: &Rules) -> Result<Address, Refused> {
    if typed.len() > LONGEST
        || typed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '%'))
        // The reader follows `.` and `..`, and what it read would not be what was typed.
        || typed.split('/').any(|step| step == "." || step == "..")
    {
        return Err(Refused::Unreadable);
    }
    // The two slashes are asked for as typed: the reader takes `https:host` and `https:///host` too.
    let begins = |scheme: &str| typed.starts_with(scheme) && !typed[scheme.len()..].starts_with('/');
    let secure = begins("https://");
    if !secure && !begins("http://") {
        return Err(Refused::NotHttps);
    }
    let Ok(read) = url::Url::parse(typed) else {
        return Err(Refused::Unreadable);
    };
    if !read.username().is_empty() || read.password().is_some() || read.query().is_some() || read.fragment().is_some() {
        return Err(Refused::MoreThanAnAddress);
    }
    let origin = read.origin().ascii_serialization();
    let trusted = rules.trusts(&origin);
    let host = match read.host() {
        Some(url::Host::Domain(name)) => name.to_owned(),
        // A host written as a number is taken only where whoever runs the application named it.
        Some(url::Host::Ipv4(address)) if trusted => address.to_string(),
        Some(_) => return Err(Refused::NotAName),
        None => return Err(Refused::Unreadable),
    };
    if !trusted {
        if !secure {
            return Err(Refused::NotHttps);
        }
        if read.port().is_some() {
            return Err(Refused::Port);
        }
        // A name of the public internet: at least two parts, and the last is no number.
        let labels: Vec<&str> = host.split('.').collect();
        let named = host.len() <= 253
            && labels.len() >= 2
            && labels.iter().all(|label| is_label(label))
            && labels
                .last()
                .is_some_and(|last| last.bytes().any(|byte| byte.is_ascii_lowercase()));
        if !named {
            return Err(Refused::NotAName);
        }
    }
    let path = read.path().trim_end_matches('/');
    if !path.is_empty() && !path[1..].split('/').all(is_step) {
        return Err(Refused::PathCharacters);
    }

    Ok(Address {
        origin,
        host,
        port: read.port_or_known_default().ok_or(Refused::Unreadable)?,
        path: path.to_owned(),
        trusted,
    })
}

/// Reads `typed` as the address of a service: a host and nothing after it.
pub(crate) fn service(typed: &str, rules: &Rules) -> Result<Address, Refused> {
    let address = read(typed, rules)?;
    if !address.path.is_empty() {
        return Err(Refused::Path);
    }

    Ok(address)
}

/// Whether `address` is one of the public internet's, by what is known to be public.
///
/// For IPv4 that is every address but the ranges set aside for something else: this network,
/// private networks, shared address space, loopback, link-local (where clouds hand a machine
/// its credentials), the protocol and documentation ranges, the relay of 6to4, benchmarking,
/// multicast and what is reserved. For IPv6 it is the one range given out for the internet,
/// `2000::/3`, without what was set aside inside it: so an IPv4 address written as an IPv6 one,
/// a unique local address, and a translated one are not public whatever they hold.
fn is_public(address: IpAddr, inside: &[IpNet]) -> bool {
    let public = match address {
        IpAddr::V4(address) => public_v4(address),
        IpAddr::V6(address) => public_v6(address),
    };

    public && !inside.iter().any(|network| network.contains(&address))
}

fn public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, d] = address.octets();
    let set_aside = a == 0
        || a == 10
        || (a == 100 && (64..128).contains(&b))
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (18..20).contains(&b))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
        // An address in public space that a cloud answers a machine's own questions at.
        || (a, b, c, d) == (168, 63, 129, 16);

    !set_aside
}

fn public_v6(address: Ipv6Addr) -> bool {
    let [first, second, ..] = address.segments();
    let given_out = first & 0xe000 == 0x2000;
    let set_aside = (first == 0x2001 && second < 0x0200)
        || (first == 0x2001 && second == 0x0db8)
        || first == 0x2002
        || (first == 0x3fff && second < 0x1000);

    given_out && !set_aside
}

/// The addresses `address` stands for at this moment, when every one of them is the public
/// internet's. A service whoever runs the application named as their own is not asked: it
/// answers with no addresses, and the connection looks its name up itself.
///
/// The answer is for the moment it was given. A name can stand for another address a moment
/// later, so whatever connects by its own look at the name is not held by this one: see the
/// README's "Where the files are kept".
pub(crate) async fn addresses(address: &Address, rules: &Rules) -> Result<Vec<SocketAddr>, Refused> {
    if address.trusted {
        return Ok(Vec::new());
    }
    let looked_up = tokio::time::timeout(LOOKUP, tokio::net::lookup_host((address.host.as_str(), address.port))).await;
    let judged = match looked_up {
        Ok(Ok(found)) => judged(found.take(MOST_ADDRESSES + 1).collect(), rules),
        _ => Err(Refused::NoAddress),
    };
    // Which of the two it was is for whoever runs the site, and for nobody at the screen. The
    // host is one the rules took: letters, digits, hyphens and dots.
    match judged {
        Err(Refused::Inside) => tracing::warn!(
            host = %address.host,
            "Media: a storage's address was refused: its name leads to this server's own machine or network"
        ),
        Err(Refused::NoAddress) => tracing::warn!(
            host = %address.host,
            "Media: a storage's address was refused: its name could not be looked up, or stands for too many addresses"
        ),
        _ => {}
    }

    judged
}

/// What a name's addresses say of it: every one of them has to be public. A name that stands
/// for one public address and one inside is refused, since nobody chooses which is connected to.
fn judged(found: Vec<SocketAddr>, rules: &Rules) -> Result<Vec<SocketAddr>, Refused> {
    if found.is_empty() || found.len() > MOST_ADDRESSES {
        return Err(Refused::NoAddress);
    }
    if found.iter().any(|found| !is_public(found.ip(), &rules.inside)) {
        return Err(Refused::Inside);
    }

    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Rules {
        Rules::default()
    }

    fn with_minio() -> Rules {
        Rules::read("http://127.0.0.1:9971, http://minio:9000,https://s3.corp.example", "").unwrap()
    }

    #[test]
    fn an_address_of_the_internet_is_read_into_its_parts() {
        for (typed, origin, path) in [
            ("https://storage.example.com", "https://storage.example.com", ""),
            ("https://storage.example.com/", "https://storage.example.com", ""),
            (
                "https://cdn.example.com/files/site/",
                "https://cdn.example.com",
                "/files/site",
            ),
            (
                "https://a-b.c-d.example/x_y/~z/1.0",
                "https://a-b.c-d.example",
                "/x_y/~z/1.0",
            ),
            (
                "https://s3.eu-west-1.amazonaws.com/bucket",
                "https://s3.eu-west-1.amazonaws.com",
                "/bucket",
            ),
        ] {
            let read = read(typed, &none()).unwrap_or_else(|why| panic!("{typed}: {why:?}"));
            assert_eq!((read.origin.as_str(), read.path.as_str()), (origin, path), "{typed}");
            assert_eq!(read.port, 443, "{typed}");
            assert!(!read.trusted, "{typed}");
            assert_eq!(read.written(), format!("{origin}{path}"), "{typed}");
        }
    }

    #[test]
    fn what_is_not_a_plain_https_address_of_a_named_host_is_refused() {
        for (typed, why) in [
            ("http://storage.example.com", Refused::NotHttps),
            ("ftp://storage.example.com", Refused::NotHttps),
            ("storage.example.com", Refused::NotHttps),
            ("//storage.example.com", Refused::NotHttps),
            ("https:storage.example.com", Refused::NotHttps),
            ("https:///storage.example.com", Refused::NotHttps),
            ("HTTPS://storage.example.com", Refused::NotHttps),
            ("javascript://storage.example.com/%0aalert(1)", Refused::Unreadable),
            ("https://", Refused::Unreadable),
            ("https://storage.example.com/a b", Refused::Unreadable),
            ("https://storage.example.com/a\tb", Refused::Unreadable),
            ("https://storage.example.com\n.evil.example", Refused::Unreadable),
            ("https://storage.example.com\\@evil.example", Refused::Unreadable),
            ("https://storage.example.com/%2e%2e/x", Refused::Unreadable),
            ("https://storage.example.com/a/../b", Refused::Unreadable),
            ("https://storage.example.com/./b", Refused::Unreadable),
            ("https://storage.example.com/..", Refused::Unreadable),
            ("https://user@storage.example.com", Refused::MoreThanAnAddress),
            ("https://user:word@storage.example.com", Refused::MoreThanAnAddress),
            ("https://storage.example.com?x=1", Refused::MoreThanAnAddress),
            ("https://storage.example.com/#x", Refused::MoreThanAnAddress),
            ("https://storage.example.com:8443", Refused::Port),
            ("https://storage.example.com:22/", Refused::Port),
            // Every way to write a host by a number, as the reader reads them.
            ("https://127.0.0.1", Refused::NotAName),
            ("https://169.254.169.254/latest", Refused::NotAName),
            ("https://10.0.0.5", Refused::NotAName),
            ("https://8.8.8.8", Refused::NotAName),
            ("https://2130706433", Refused::NotAName),
            ("https://0x7f000001", Refused::NotAName),
            ("https://0177.0.0.1", Refused::NotAName),
            ("https://127.1", Refused::NotAName),
            ("https://[::1]", Refused::NotAName),
            ("https://[::ffff:169.254.169.254]", Refused::NotAName),
            ("https://[fd00:ec2::254]", Refused::NotAName),
            // A name of one word is a name of the network the server is in.
            ("https://localhost", Refused::NotAName),
            ("https://metadata", Refused::NotAName),
            ("https://minio/", Refused::NotAName),
            ("https://storage.example.com.", Refused::NotAName),
            ("https://my_bucket.example.com", Refused::NotAName),
            ("https://-a.example.com", Refused::NotAName),
            ("https://a..example.com", Refused::NotAName),
            ("https://example.123", Refused::Unreadable),
            ("https://storage.example.com/a//b", Refused::PathCharacters),
            ("https://storage.example.com/a;b", Refused::PathCharacters),
            ("https://storage.example.com/a'b", Refused::PathCharacters),
            ("https://storage.example.com/a*", Refused::PathCharacters),
        ] {
            assert_eq!(read(typed, &none()), Err(why), "{typed}");
        }
        let long = format!("https://storage.example.com/{}", "a".repeat(LONGEST));
        assert_eq!(read(&long, &none()), Err(Refused::Unreadable));
    }

    #[test]
    fn a_name_in_another_script_is_read_as_its_ascii_form() {
        let read = read("https://bücher.example", &none()).unwrap();

        assert_eq!(read.host, "xn--bcher-kva.example");
        assert_eq!(read.origin, "https://xn--bcher-kva.example");
    }

    #[test]
    fn a_service_is_a_host_and_nothing_after_it() {
        assert!(service("https://storage.example.com/", &none()).is_ok());
        assert_eq!(
            service("https://storage.example.com/bucket", &none()),
            Err(Refused::Path)
        );
    }

    #[test]
    fn a_service_the_environment_names_is_taken_as_it_is_and_only_it() {
        let rules = with_minio();
        for typed in [
            "http://127.0.0.1:9971",
            "http://minio:9000/",
            "https://s3.corp.example",
            "http://127.0.0.1:9971/media-tests/t1",
        ] {
            let read = read(typed, &rules).unwrap_or_else(|why| panic!("{typed}: {why:?}"));
            assert!(read.trusted, "{typed}");
        }
        // Another port, another scheme or another host is another service.
        for (typed, why) in [
            ("http://127.0.0.1:9972", Refused::NotAName),
            ("http://127.0.0.1", Refused::NotAName),
            ("https://127.0.0.1:9971", Refused::NotAName),
            ("http://minio:9001", Refused::NotHttps),
            ("http://minio.example.com:9000", Refused::NotHttps),
            ("http://s3.corp.example", Refused::NotHttps),
            ("http://127.0.0.1:9971@evil.example", Refused::MoreThanAnAddress),
        ] {
            assert_eq!(read(typed, &rules), Err(why), "{typed}");
        }
    }

    #[test]
    fn the_environments_lists_are_read_or_say_which_entry_is_wrong() {
        assert!(Rules::read("", "").is_ok());
        assert!(Rules::read(" http://minio:9000 ,", "10.9.0.0/16, 203.0.113.7,2001:db8::/32").is_ok());
        for trusted in [
            "minio:9000",
            "http://minio:9000/path",
            "ftp://minio",
            "http://user@minio",
            "http://[::1]:9000",
            "*",
        ] {
            let why = Rules::read(trusted, "").unwrap_err();
            assert!(why.contains("MEDIA_STORAGE_TRUSTED"), "{trusted}: {why}");
        }
        for inside in ["10.0.0.0/33", "everything", "10.0.0.0-10.0.0.9"] {
            let why = Rules::read("", inside).unwrap_err();
            assert!(why.contains("MEDIA_STORAGE_INSIDE"), "{inside}: {why}");
        }
    }

    #[test]
    fn only_addresses_of_the_public_internet_are_public() {
        let public = [
            "1.1.1.1",
            "8.8.8.8",
            "52.95.110.1",
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.1",
            "198.17.255.255",
            "198.20.0.0",
            "223.255.255.255",
            "2606:4700:4700::1111",
            "2a00:1450:4001:81b::200e",
            "2001:4860:4860::8888",
        ];
        for address in public {
            assert!(is_public(address.parse().unwrap(), &[]), "{address}");
        }
        let inside = [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "10.255.255.255",
            "100.64.0.1",
            "100.100.100.200",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "169.254.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.192",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.0.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.1",
            "255.255.255.255",
            "168.63.129.16",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "::8.8.8.8",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "2001:2::1",
            "2001:10::1",
            "2001:20::1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "2002:a9fe:a9fe::1",
            "3fff:0:1::1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "4000::1",
            "1000::1",
            "e000::1",
        ];
        for address in inside {
            assert!(!is_public(address.parse().unwrap(), &[]), "{address}");
        }
    }

    #[test]
    fn a_name_is_judged_by_every_address_it_stands_for() {
        let at = |addresses: &[&str]| -> Vec<SocketAddr> {
            addresses
                .iter()
                .map(|address| SocketAddr::new(address.parse().unwrap(), 443))
                .collect()
        };

        assert_eq!(
            judged(at(&["52.95.110.1", "2606:4700:4700::1111"]), &none()).map(|found| found.len()),
            Ok(2)
        );
        assert_eq!(judged(Vec::new(), &none()), Err(Refused::NoAddress));
        for inward in [
            &["127.0.0.1"][..],
            &["169.254.169.254"],
            &["10.0.0.5"],
            &["::1"],
            &["fd00:ec2::254"],
            &["::ffff:169.254.169.254"],
            // One public address beside one inside is no public name.
            &["52.95.110.1", "10.0.0.5"],
            &["10.0.0.5", "52.95.110.1"],
            &["2606:4700:4700::1111", "::1"],
        ] {
            assert_eq!(judged(at(inward), &none()), Err(Refused::Inside), "{inward:?}");
        }
        let many: Vec<SocketAddr> = (0..=MOST_ADDRESSES)
            .map(|last| SocketAddr::new(IpAddr::V4(Ipv4Addr::new(52, 95, 110, last as u8)), 443))
            .collect();
        assert_eq!(judged(many, &none()), Err(Refused::NoAddress));
    }

    #[tokio::test]
    async fn a_name_that_leads_to_this_machine_is_refused_when_it_is_looked_up() {
        // `localhost` itself is refused before it is looked up, as a name of one word. Here
        // the look itself is asked, of a name written as the rules write one.
        let address = Address {
            origin: "https://localhost".to_owned(),
            host: "localhost".to_owned(),
            port: 443,
            path: String::new(),
            trusted: false,
        };

        assert_eq!(addresses(&address, &none()).await, Err(Refused::Inside));
        // A service of the operator's own is not looked up at all.
        let trusted = Address {
            trusted: true,
            ..address
        };
        assert_eq!(addresses(&trusted, &none()).await, Ok(Vec::new()));
    }

    #[test]
    fn a_network_the_environment_names_is_inside_though_it_is_in_public_space() {
        let rules = Rules::read("", "52.95.0.0/16, 2a00:1450::/32, 9.9.9.9").unwrap();

        for address in ["52.95.110.1", "2a00:1450:4001:81b::200e", "9.9.9.9"] {
            assert!(is_public(address.parse().unwrap(), &[]), "{address}");
            assert!(!is_public(address.parse().unwrap(), &rules.inside), "{address}");
        }
        assert!(is_public("9.9.9.10".parse().unwrap(), &rules.inside));
    }
}
