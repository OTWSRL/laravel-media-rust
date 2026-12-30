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
//!
//! These are the admin's rules for every address that somebody types ([`otwdesign_admin::outside`]). What is
//! added here is what a storage's address may look like.

use laravel::http::client::Client;
use otwdesign_admin::outside::{self, Outside, Own};

use crate::config::MediaConfig;

/// The longest address taken, in bytes: one that is typed, and one that is put together of a
/// public address and a folder.
pub(crate) const LONGEST: usize = 500;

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
    /// Its name stands for no address, or for one of this machine or of a network that isn't the public
    /// internet.
    NotOutside,
    /// The service is one whoever runs the application named as their own, and the bucket is to
    /// be put in front of its host's name: that would be another host than the one they named.
    BucketInFront,
}

impl Refused {
    /// What a person is told. It names the rule and never the address a name stood for:
    /// which names lead where inside is nobody's to learn from this screen. So a name that
    /// leads inside and a name that stands for nothing are told the same, to the letter, and
    /// which of the two it was is in the log.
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
            Self::NotOutside => {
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

impl From<outside::Refused> for Refused {
    fn from(why: outside::Refused) -> Self {
        match why {
            outside::Refused::NotHttps => Self::NotHttps,
            outside::Refused::NotAName => Self::NotAName,
            outside::Refused::Port => Self::Port,
            outside::Refused::NotOutside(_) => Self::NotOutside,
            _ => Self::Unreadable,
        }
    }
}

/// What whoever runs the application allows and forbids beyond the rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rules(Outside);

impl Rules {
    /// The rules as the two settings say them, or which entry can't be read: the services that may be used
    /// though they are not `https` or not on the public internet, each as a scheme, a host and a
    /// port, and the networks that are not the public internet though their addresses are in public space.
    pub(crate) fn read(trusted: &str, inside: &str) -> Result<Self, String> {
        let own = Own::origins("MEDIA_STORAGE_TRUSTED", trusted)?.networks("MEDIA_STORAGE_INSIDE", inside)?;

        Ok(Self(Outside::https().or(own)))
    }

    /// The rules of the running application. They were read once already, when it started: an
    /// entry that can't be read stops it there.
    pub(crate) fn of_application() -> Self {
        let config = laravel::config::config();
        let settings = config.section::<MediaConfig>();

        Self::read(&settings.storage_trusted, &settings.storage_inside).unwrap_or(Self(Outside::https()))
    }
}

/// An address as it was read: once, by the `url` crate, as a browser and the storage client
/// read one. What is used afterwards is put together from these parts, never from what was typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Address(outside::Address);

impl Address {
    /// The scheme, the host and the port, when it isn't the scheme's own: `https://cdn.example.com`.
    pub(crate) fn origin(&self) -> String {
        self.0.origin()
    }

    pub(crate) fn host(&self) -> &str {
        self.0.host()
    }

    /// Whether whoever runs the application named this service as one of their own.
    pub(crate) const fn is_trusted(&self) -> bool {
        self.0.is_own()
    }

    /// What follows the host, without a slash at its end: empty, or `/files/site`.
    fn path(&self) -> &str {
        self.0.path().trim_end_matches('/')
    }

    /// The address written out again from its parts.
    pub(crate) fn written(&self) -> String {
        format!("{}{}", self.origin(), self.path())
    }

    /// The client to ask it with, which connects to nothing but addresses it judged and follows no redirect.
    pub(crate) fn client(&self) -> Client {
        self.0.client()
    }

    /// Whether every address its name stands for at this moment is the public internet's. A service whoever
    /// runs the application named as their own is not asked: the connection looks its name up itself.
    ///
    /// The answer is for the moment it was given. A name can stand for another address a moment
    /// later, so whatever connects by its own look at the name is not held by this one: see the
    /// README's "Where the files are kept".
    pub(crate) async fn leads_outside(&self) -> Result<(), Refused> {
        if !self.is_trusted() {
            self.0.addresses().await?;
        }

        Ok(())
    }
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
    let address = Address(rules.0.read(typed)?);
    let path = address.path();
    if !path.is_empty() && !path[1..].split('/').all(is_step) {
        return Err(Refused::PathCharacters);
    }

    Ok(address)
}

/// Reads `typed` as the address of a service: a host and nothing after it.
pub(crate) fn service(typed: &str, rules: &Rules) -> Result<Address, Refused> {
    let address = read(typed, rules)?;
    if !address.path().is_empty() {
        return Err(Refused::Path);
    }

    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Rules {
        Rules::read("", "").unwrap()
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
            assert_eq!((read.origin().as_str(), read.path()), (origin, path), "{typed}");
            assert_eq!(read.0.port(), 443, "{typed}");
            assert!(!read.is_trusted(), "{typed}");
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

        assert_eq!(read.host(), "xn--bcher-kva.example");
        assert_eq!(read.origin(), "https://xn--bcher-kva.example");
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
            assert!(read.is_trusted(), "{typed}");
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
            assert!(outside::is_public(address.parse().unwrap()), "{address}");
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
            assert!(!outside::is_public(address.parse().unwrap()), "{address}");
        }
    }

    #[laravel::test]
    async fn a_name_that_leads_to_this_machine_is_refused_when_it_is_looked_up() -> laravel::Result<()> {
        laravel::Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .create()
            .scope(async || {
                // Every name under `localhost` is this machine's, or one that a system doesn't know.
                let address = read("https://files.localhost", &none()).unwrap();
                assert_eq!(address.leads_outside().await, Err(Refused::NotOutside));
                // A service of the operator's own is not looked up at all.
                let trusted = Rules::read("https://no-such-name.invalid", "").unwrap();
                let address = read("https://no-such-name.invalid", &trusted).unwrap();
                assert_eq!(address.leads_outside().await, Ok(()));

                Ok(())
            })
            .await
    }

    #[test]
    fn a_network_the_environment_names_counts_beside_the_rules() {
        let inside = "52.95.0.0/16, 2a00:1450::/32, 9.9.9.9";

        assert_ne!(Rules::read("", inside), Rules::read("", ""));
    }
}
