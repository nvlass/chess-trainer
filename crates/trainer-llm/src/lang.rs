//! The language of the interface and the coach's answers. Tool output and
//! facts stay English; only the model's prose is written in the language.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    En,
    El,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::El];

    pub fn parse(code: &str) -> Option<Lang> {
        Lang::ALL
            .into_iter()
            .find(|l| l.code().eq_ignore_ascii_case(code.trim()))
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::El => "el",
        }
    }

    /// Appended to every user turn, so switching language mid-conversation
    /// works like switching mode. None for English (the prompts' language).
    pub fn instruction(self) -> Option<&'static str> {
        match self {
            Lang::En => None,
            Lang::El => Some(
                "Language: write your whole answer in Greek (Modern Greek), for a Greek club \
                 player, whatever language the question or the analysis is in. Translate only \
                 the prose: every fact stays exactly as given. The *_text and *_in_words fields \
                 are English: say them in Greek, keeping their moves and numbers. Keep every move and square in \
                 standard SAN with English piece letters (N, B, R, Q, K), e.g. Nf6, Bxf7+, O-O; \
                 never translate or transliterate moves. Greek chess terms: White = τα Λευκά, \
                 Black = τα Μαύρα (\"τα Λευκά απειλούν\"), pawn = πιόνι, knight = ίππος, \
                 bishop = αξιωματικός, rook = πύργος, queen = βασίλισσα, king = βασιλιάς, \
                 takes / captures = παίρνει (\"Rxd7: ο πύργος παίρνει τον ίππο στο d7\"), \
                 check = σαχ, checkmate = ματ, pin = κάρφωμα, fork = διπλή επίθεση, \
                 inaccuracy = ανακρίβεια, mistake = λάθος, blunder = σοβαρό λάθος, \
                 exchange of pieces / trade = ανταλλαγή, giving up the exchange (a rook for a \
                 bishop or knight) = δίνει τη διαφορά, winning it = κερδίζει τη διαφορά, \
                 open file = ανοιχτή στήλη (\"η ανοιχτή στήλη d\"), half-open file = \
                 ημιανοιχτή στήλη, 7th rank = 7η οριζόντια, outpost = φυλάκιο, \
                 bad / good bishop = κακός / καλός αξιωματικός, bishop pair = ζεύγος \
                 αξιωματικών, development = ανάπτυξη, passed pawn = ελεύθερο πιόνι, \
                 candidate passed pawn = υποψήφιο ελεύθερο πιόνι, isolated pawn = \
                 απομονωμένο πιόνι, backward pawn = καθυστερημένο πιόνι, pawn majority = \
                 πλειοψηφία πιονιών, pawn islands = νησίδες πιονιών.",
            ),
        }
    }

    /// The user turn with the language instruction, if any, at the end.
    pub fn apply(self, message: String) -> String {
        match self.instruction() {
            Some(i) => format!("{}\n\n{i}", message.trim_end()),
            None => message,
        }
    }
}

fn is_greek(c: char) -> bool {
    ('\u{0370}'..='\u{03ff}').contains(&c) || ('\u{1f00}'..='\u{1fff}').contains(&c)
}

/// Whether an answer is written in `lang`: for Greek, most letters Greek
/// (SAN and names are Latin) and none from a third script — a small model
/// writing "Greek" slipped Hebrew and Arabic words in.
pub fn written_in(text: &str, lang: Lang) -> bool {
    match lang {
        Lang::En => true,
        Lang::El => {
            let (mut greek, mut latin, mut other) = (0usize, 0usize, 0usize);
            for c in text.chars().filter(|c| c.is_alphabetic()) {
                if is_greek(c) {
                    greek += 1;
                } else if c.is_ascii_alphabetic() {
                    latin += 1;
                } else {
                    other += 1;
                }
            }
            other == 0 && greek > latin
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_english_adds_nothing() {
        for l in Lang::ALL {
            assert_eq!(Lang::parse(l.code()), Some(l));
        }
        assert_eq!(Lang::parse("EL"), Some(Lang::El));
        assert_eq!(Lang::parse("fr"), None);
        assert_eq!(Lang::En.apply("hi\n".into()), "hi\n");
        let m = Lang::El.apply("Question: why?\n".into());
        assert!(m.starts_with("Question: why?\n\nLanguage: write your whole answer in Greek"));
        assert!(m.contains("κάρφωμα") && m.contains("δίνει τη διαφορά"));
    }

    #[test]
    fn greek_answers_are_mostly_greek_letters_and_nothing_else() {
        let el = "Το 15...Nxd7 χάνει: τα Λευκά παίζουν 16.Qb8+ και κάνουν ματ.";
        assert!(written_in(el, Lang::El));
        assert!(!written_in(
            "15...Nxd7 loses to 16.Qb8+ and mate.",
            Lang::El
        ));
        // From a real answer: a Hebrew word inside the Greek.
        assert!(!written_in(
            "Αν τα Μαύρα δεν κάνουν τίποτα, το לבנτό θα ολοκληρωθεί με ματ.",
            Lang::El
        ));
        assert!(written_in("anything", Lang::En));
    }
}
