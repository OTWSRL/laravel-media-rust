//! A package that keeps letters, and knows nothing of this one: what a site's posts are to the library.

use std::sync::{Arc, Mutex};

use otwdesign_admin::{Piece, Text, Texts};

/// The letters, in memory. Clones are the same ones.
#[derive(Clone, Default)]
pub struct Letters {
    letters: Arc<Mutex<Vec<String>>>,
    does: Arc<Mutex<Does>>,
}

/// What it does in the place of what it should.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Does {
    #[default]
    AsItShould,
    /// Somebody saves the letter each time it is about to be written, so many times.
    IsSavedMeanwhile(usize),
    WritesNothing,
    ReadsNothing,
}

impl Letters {
    pub fn are(&self, letters: &[&str]) {
        *self.letters.lock().unwrap() = letters.iter().map(ToString::to_string).collect();
    }

    pub fn now(&self) -> Vec<String> {
        self.letters.lock().unwrap().clone()
    }

    pub fn does(&self, does: Does) {
        *self.does.lock().unwrap() = does;
    }
}

impl Texts for Letters {
    fn id(&self) -> &'static str {
        "letters"
    }

    async fn holding(&self, words: &str, piece: &Piece) -> laravel::Result<Vec<Text>> {
        if *self.does.lock().unwrap() == Does::ReadsNothing {
            return Err(laravel::Error::msg("the letters are away"));
        }
        let behind: usize = piece.behind().map_or(Ok(0), str::parse)?;
        let letters = self.letters.lock().unwrap();

        Ok((behind..letters.len())
            .filter(|at| letters[*at].contains(words))
            .take(piece.at_most())
            .map(|at| Text::new(at + 1, format!("Letter {}", at + 1), letters[at].clone()))
            .collect())
    }

    async fn rewrite(&self, text: &Text, new: &str) -> laravel::Result<bool> {
        let at = text.key().parse::<usize>()? - 1;
        let mut letters = self.letters.lock().unwrap();
        let mut does = self.does.lock().unwrap();
        match *does {
            Does::WritesNothing => return Err(laravel::Error::msg("the ink is out")),
            Does::IsSavedMeanwhile(times) if times > 0 => {
                *does = Does::IsSavedMeanwhile(times - 1);
                letters[at].push('!');
            }
            _ => {}
        }
        if letters[at] != text.text() {
            return Ok(false);
        }
        new.clone_into(&mut letters[at]);

        Ok(true)
    }
}
