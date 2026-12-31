//! What a storage said when it didn't do what it was asked, as the log keeps it.
//!
//! The words are a stranger's: one line is made of them, of a bounded length, with nothing in it that ends a
//! line. Some services repeat the key they were asked with in their answer. The keys that this program asks with
//! are taken out, wherever they stand, and so is what an address was signed with: whoever reads it could open the file.

use laravel::config::filesystems::{DiskConfig, S3Credentials};

use crate::place::Keys;

/// What a signature's parts begin with in an address, in lowercase.
const SIGNED_WITH: &str = "x-amz-";

/// `said` without the parts of a signature in its addresses: each from its name to the address's end.
fn without_signatures(said: &str) -> String {
    let lowercase = said.to_ascii_lowercase();
    let mut kept = String::with_capacity(said.len());
    let mut from = 0;
    while let Some(at) = lowercase[from..].find(SIGNED_WITH).map(|at| from + at) {
        kept.push_str(&said[from..at]);
        kept.push_str(INSTEAD);
        let ends =
            |character: char| character.is_whitespace() || matches!(character, '"' | '\'' | '<' | '>' | '(' | ')');
        from = said[at..].find(ends).map_or(said.len(), |end| at + end);
    }
    kept.push_str(&said[from..]);

    kept
}

/// How much of an error the log keeps, in characters.
const KEPT: usize = 300;

/// What stands in the log where a key would.
const INSTEAD: &str = "[key]";

/// `error` and everything it came from, in one text.
pub(crate) fn whole(error: &laravel::Error) -> String {
    error.chain().map(ToString::to_string).collect::<Vec<_>>().join(": ")
}

/// `error`, which no storage has a part in, as the log keeps it.
pub(crate) fn for_the_log(error: &laravel::Error) -> String {
    Hidden::default().log(error)
}

/// The keys a storage is asked with, which are in no line of the log.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Hidden(Vec<String>);

impl std::fmt::Debug for Hidden {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Hidden { .. }")
    }
}

impl Hidden {
    pub(crate) fn of(keys: &Keys) -> Self {
        Self::new([&keys.id, &keys.secret])
    }

    /// Those of every bucket that the application's own settings name.
    pub(crate) fn of_the_settings() -> Self {
        let settings = laravel::config::config();
        let credentials = settings.filesystems.disks.values().filter_map(|disk| match disk {
            DiskConfig::S3(disk) => disk.credentials.as_ref(),
            DiskConfig::LaravelCloud(disk) => Some(&disk.credentials),
            _ => None,
        });

        Self::new(credentials.flat_map(
            |S3Credentials {
                 access_key,
                 secret_key,
                 session_token,
             }| [access_key, secret_key].into_iter().chain(session_token),
        ))
    }

    fn new<'a>(keys: impl IntoIterator<Item = &'a String>) -> Self {
        let mut keys: Vec<String> = keys.into_iter().filter(|key| !key.is_empty()).cloned().collect();
        // One may be the beginning of another: the longer is taken out first, so that nothing of it is left.
        keys.sort_by(|one, other| other.len().cmp(&one.len()).then_with(|| one.cmp(other)));
        keys.dedup();

        Self(keys)
    }

    /// `error`, which came from the storage these are the keys of, as the log keeps it.
    pub(crate) fn log(&self, error: &laravel::Error) -> String {
        self.line(&whole(error))
    }

    /// `said` as the log keeps it.
    fn line(&self, said: &str) -> String {
        let hidden = self
            .0
            .iter()
            .fold(without_signatures(said), |said, key| said.replace(key, INSTEAD));
        let kept: String = hidden.chars().take(KEPT).collect();

        kept.escape_debug().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_log_keeps_of_a_strangers_words_is_one_bounded_line() {
        let said = for_the_log(
            &laravel::Error::msg(format!(
                "AccessDenied\n2026-12-23 INFO forged line\r\n{}",
                "x".repeat(1000)
            ))
            .context("the storage backend failed"),
        );

        assert!(said.starts_with("the storage backend failed: AccessDenied"), "{said}");
        assert!(!said.contains('\n') && !said.contains('\r'), "{said}");
        assert!(said.len() <= 320, "{}", said.len());
    }

    #[test]
    fn what_an_address_was_signed_with_is_not_in_the_log() {
        let said = "error sending request for url (https://b.example/7/a.png?X-Amz-Credential=KEY123%2Fs3&\
                    X-Amz-Signature=0123abcd): timed out, and \"https://b.example/é?x=1&x-amz-signature=99\" too";

        assert_eq!(
            for_the_log(&laravel::Error::msg(said)),
            "error sending request for url (https://b.example/7/a.png?[key]): timed out, and \
             \\\"https://b.example/é?x=1&[key]\\\" too"
        );
    }

    #[test]
    fn a_key_that_a_service_repeats_is_not_in_the_log_wherever_it_stands() {
        let hidden = Hidden::new([&"KEY123".to_owned(), &"KEY123-secret/+=".to_owned(), &String::new()]);
        // The last of them would be cut in two at the end of what is kept.
        let far = format!("{}KEY123-secret/+=", "x".repeat(KEPT - 30));
        for said in ["the key 'KEY123' is not valid", "KEY123-secret/+=KEY123", far.as_str()] {
            let kept = hidden.log(&laravel::Error::msg(said.to_owned()).context("InvalidAccessKeyId"));

            assert!(!kept.contains("KEY1") && !kept.contains("secret"), "{kept}");
            assert!(kept.contains(INSTEAD), "{kept}");
        }
        assert_eq!(format!("{hidden:?}"), "Hidden { .. }");
    }
}
