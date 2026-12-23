//! A file's name: what the browser sent, and what the library stores it under.
//!
//! The name a file is stored under is made here and is never the name that was sent: lowercase
//! letters, digits, `-` and `_`, then one dot and an ending from the list of types the library
//! takes. It holds no second dot, no space and no character that means something in an address,
//! so nothing downstream can read a second ending, a folder or a query into it.

use crate::kinds::{self, Type};

/// The longest stem a stored name has, in characters.
const MAX_STEM: usize = 100;

/// The longest title made of a name, in characters. A title column holds 255.
const MAX_TITLE: usize = 200;

/// Endings that name something a server or a browser runs. A name that carries one of these
/// before its last ending (`shell.php.jpg`) is refused: someone meant it to be read as that.
/// The stored name would hold no second dot either way; this is what tells the person why.
const RUN: [&str; 44] = [
    "php", "php3", "php4", "php5", "php6", "php7", "php8", "phtml", "phtm", "pht", "phps", "phar", "shtml", "shtm",
    "stm", "htaccess", "htpasswd", "cgi", "pl", "asp", "aspx", "jsp", "jspx", "py", "sh", "exe", "bat", "cmd", "com",
    "html", "htm", "xhtml", "svg", "svgz", "xml", "xsl", "js", "mjs", "css", "swf", "jar", "hta", "dll", "msi",
];

/// Why a name can't be taken, in words for the person who chose the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unnamed {
    /// Nothing that is a name: empty, `.`, `..`, or with a folder in it.
    NoName,
    /// No ending, or one the library doesn't take.
    NotTaken,
    /// Two endings.
    TwoEndings,
}

/// A name the library takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Named {
    /// The name the file is stored under.
    pub(crate) stored: String,
    /// The title the record starts with: the sent name without its ending, as it was typed.
    pub(crate) title: String,
    /// The type the ending stands for.
    pub(crate) kind: &'static Type,
}

/// Characters that a title can't hold: those that end a line, and those that change the order
/// text is read in, with which a name can be made to read as another.
fn unprintable(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}'..='\u{200F}' | '\u{FEFF}'
        )
}

/// The name a file is stored under and the title it starts with, or why it has none.
pub(crate) fn of(sent: &str) -> Result<Named, Unnamed> {
    let sent = sent.trim();
    // A folder in a name is no part of a name. The framework hands on what follows the last
    // slash; whatever else calls this may not have.
    if sent.is_empty() || sent == "." || sent == ".." || sent.contains(['/', '\\', '\0']) {
        return Err(Unnamed::NoName);
    }
    let Some((stem, ending)) = sent.rsplit_once('.') else {
        return Err(Unnamed::NotTaken);
    };
    let ending = ending.to_ascii_lowercase();
    let Some(kind) = kinds::of_ending(&ending) else {
        return Err(Unnamed::NotTaken);
    };
    // `shell.php.jpg`, `page.html.png`, `photo.jpg.png`: a name that has an ending before its
    // ending. `report.v2.pdf` has none: `v2` is the ending of nothing.
    let mut parts = stem.split('.');
    let first = parts.next().unwrap_or_default();
    if parts.any(|part| {
        let part = part.trim().to_ascii_lowercase();
        RUN.contains(&part.as_str()) || kinds::is_an_ending(&part)
    }) {
        return Err(Unnamed::TwoEndings);
    }
    // A name that is an ending and nothing before it, such as `.jpg`.
    if first.trim().is_empty() && !stem.contains(|c: char| c.is_alphanumeric()) {
        return Err(Unnamed::NoName);
    }

    let mut stored = String::with_capacity(stem.len().min(MAX_STEM));
    for c in stem.chars() {
        if stored.len() >= MAX_STEM {
            break;
        }
        match c {
            'a'..='z' | '0'..='9' | '_' => stored.push(c),
            'A'..='Z' => stored.push(c.to_ascii_lowercase()),
            // Everything else, a dot and a space included, is one hyphen, however many stand together.
            _ if !stored.ends_with('-') => stored.push('-'),
            _ => {}
        }
    }
    let stored = stored.trim_matches(['-', '_']);
    let stored = if stored.is_empty() { "file" } else { stored };
    let title: String = stem.chars().filter(|c| !unprintable(*c)).take(MAX_TITLE).collect();
    let title = title.trim();

    Ok(Named {
        stored: format!("{stored}.{ending}"),
        title: if title.is_empty() {
            stored.to_owned()
        } else {
            title.to_owned()
        },
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(sent: &str) -> String {
        of(sent).unwrap_or_else(|why| panic!("{sent:?}: {why:?}")).stored
    }

    #[test]
    fn a_name_is_stored_in_plain_letters_with_one_ending() {
        for (sent, kept) in [
            ("photo.jpg", "photo.jpg"),
            ("Photo.JPG", "photo.jpg"),
            ("My Holiday Photo.jpeg", "my-holiday-photo.jpeg"),
            ("  spaced  out .png", "spaced-out.png"),
            ("report.v2.pdf", "report-v2.pdf"),
            ("a.b.c.d.gif", "a-b-c-d.gif"),
            ("under_score-and-hyphen.webp", "under_score-and-hyphen.webp"),
            ("résumé.pdf", "r-sum.pdf"),
            ("写真.jpg", "file.jpg"),
            ("---.png", "file.png"),
            ("a?b#c%d&e=f.png", "a-b-c-d-e-f.png"),
            ("semi;colon:and\"quotes'.mp3", "semi-colon-and-quotes.mp3"),
            ("<script>alert(1)<.png", "script-alert-1.png"),
            ("%2e%2e%2fetc.png", "2e-2e-2fetc.png"),
            ("tab\there.png", "tab-here.png"),
            ("right\u{202e}gnp.jpg", "right-gnp.jpg"),
            ("CON.png", "con.png"),
            ("..hidden.png", "hidden.png"),
        ] {
            assert_eq!(stored(sent), kept, "{sent:?}");
        }
        // However long the name, the stored one is bounded.
        let long = format!("{}.png", "a".repeat(5_000));
        assert_eq!(stored(&long).len(), MAX_STEM + 4);
        let wide = format!("{}.png", "é".repeat(5_000));
        assert_eq!(stored(&wide), "file.png");
        // Nothing but these characters is ever stored, whatever was sent.
        for sent in [
            "a b.png",
            "A\u{0}B.png",
            "ä/ö.png",
            "x\\y.png",
            "..png",
            "q.PNG",
            "weird\u{feff}name.jpg",
        ] {
            if let Ok(named) = of(sent) {
                let (stem, ending) = named.stored.rsplit_once('.').unwrap();
                assert!(
                    !stem.is_empty()
                        && stem
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'),
                    "{sent:?} is stored as {}",
                    named.stored
                );
                assert!(kinds::of_ending(ending).is_some());
            }
        }
    }

    #[test]
    fn the_title_is_the_name_as_it_was_typed_without_its_ending() {
        for (sent, title) in [
            ("My Holiday Photo.jpeg", "My Holiday Photo"),
            ("résumé.pdf", "résumé"),
            ("写真.jpg", "写真"),
            ("report.v2.pdf", "report.v2"),
            ("right\u{202e}gnp.jpg", "rightgnp"),
            ("line\nbreak.png", "linebreak"),
            ("\u{200b}.png", "file"),
        ] {
            assert_eq!(of(sent).unwrap().title, title, "{sent:?}");
        }
        let long = format!("{}.png", "é".repeat(5_000));
        assert_eq!(of(&long).unwrap().title.chars().count(), MAX_TITLE);
    }

    #[test]
    fn a_name_without_an_ending_the_library_takes_is_refused() {
        for sent in [
            "photo",
            "photo.",
            "photo.exe",
            "page.html",
            "drawing.svg",
            "data.xml",
            "run.php",
            "archive.zip",
            "notes.txt",
            "photo.jpg.",
            "photo.jpg\u{0}",
            "photo.jpg\u{200b}",
            "photo.jp g",
            "photo.ｊｐｇ",
            "photo.jpg:stream",
            "photo.jpg%00",
        ] {
            let refused = of(sent);
            assert!(
                matches!(refused, Err(Unnamed::NotTaken | Unnamed::NoName)),
                "{sent:?}: {refused:?}"
            );
        }
    }

    #[test]
    fn spaces_round_a_name_are_no_part_of_it() {
        for sent in ["photo.jpg ", " photo.jpg", "photo.jpg\u{a0}", "\tphoto.jpg\n"] {
            assert_eq!(stored(sent), "photo.jpg", "{sent:?}");
        }
    }

    #[test]
    fn a_name_with_two_endings_is_refused() {
        for sent in [
            "shell.php.jpg",
            "shell.PHP.jpg",
            "page.html.png",
            "drawing.svg.png",
            "photo.jpg.png",
            "photo.png.jpg",
            "a.b.phtml.c.gif",
            "run.sh.pdf",
            "x. php .jpg",
            "movie.mp4.jpg",
            ".htaccess.png",
        ] {
            assert_eq!(of(sent), Err(Unnamed::TwoEndings), "{sent:?}");
        }
        // A dot alone makes no ending.
        for sent in ["report.v2.pdf", "1.2.3.png", "final.final.jpg", "mr.smith.jpg"] {
            assert!(of(sent).is_ok(), "{sent:?}");
        }
    }

    #[test]
    fn what_is_not_a_name_is_refused() {
        for sent in [
            "",
            " ",
            ".",
            "..",
            "a/b.png",
            "../b.png",
            "a\\b.png",
            "/etc/passwd.png",
            "a\u{0}.png",
            ".png",
            " .png",
        ] {
            assert_eq!(of(sent), Err(Unnamed::NoName), "{sent:?}");
        }
    }
}
