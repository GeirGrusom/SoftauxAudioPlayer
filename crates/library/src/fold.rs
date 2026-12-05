//! Folding text for comparing and for searching.
//!
//! There are two folds, for two questions.
//!
//! [`fold`] answers whether two names are the same name. It takes away what
//! is not part of a name: the difference between capitals and small
//! letters, how a letter with a mark happens to be stored, and space that
//! means nothing. Every letter stays the letter it is: "Bjork" is not
//! "Björk", and "Royksopp" is not "Røyksopp". Names are grouped by it.
//!
//! [`plain`] answers what somebody would type who is looking for a name and
//! does not have its letters on their keyboard, or does not remember them.
//! It goes on from `fold` and takes the marks off the letters, and writes
//! the letters that are one of a kind with plain ones: "royksopp" for both
//! Röyksopp and Røyksopp. Names are searched by it, and put in order by it.
//!
//! Neither knows a language. "The" at the start of a name stays where it
//! is, and no script is turned into another.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Lower case, with every run of space made one space and none at the
/// ends.
fn tidy(
    characters: impl Iterator<Item = char>,
    mut write: impl FnMut(char, &mut String),
) -> String {
    let mut folded = String::new();
    let mut space_before = true;
    for character in characters {
        if character.is_whitespace() {
            if !space_before {
                folded.push(' ');
            }
            space_before = true;
            continue;
        }
        space_before = false;
        for lower in character.to_lowercase() {
            write(lower, &mut folded);
        }
    }
    if folded.ends_with(' ') {
        folded.pop();
    }
    folded
}

/// A name as it is compared with another for being the same name: in
/// lower case, each letter stored in one way, space tidied.
pub fn fold(text: &str) -> String {
    // Put together, a letter and its mark are one character however they
    // were stored. Lower case can take them apart again, so they are put
    // together once more after it.
    tidy(text.nfkc(), |lower, folded| folded.push(lower))
        .nfc()
        .collect()
}

/// A name as somebody types it who is looking for it: as [`fold`] has it,
/// and with no marks on its letters and only plain letters.
pub fn plain(text: &str) -> String {
    // Taken apart, a letter with a mark is the letter and then the mark,
    // which is left out.
    tidy(
        text.nfkd()
            .filter(|character| !is_combining_mark(*character)),
        |lower, folded| match plain_letters(lower) {
            Some(plain) => folded.push_str(plain),
            None => folded.push(lower),
        },
    )
}

/// The plain letters for a letter that is one of a kind and not a letter
/// with a mark on it, so that taking it apart leaves it as it is.
fn plain_letters(letter: char) -> Option<&'static str> {
    Some(match letter {
        'ø' => "o",
        'æ' => "ae",
        'œ' => "oe",
        'ß' => "ss",
        'đ' | 'ð' => "d",
        'ł' => "l",
        'þ' => "th",
        'ı' => "i",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-85/AC1
    #[test]
    fn capitals_fold_to_small_letters() {
        assert_eq!(fold("The Beatles"), "the beatles");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn letters_with_marks_fold_to_themselves_in_lower_case() {
        assert_eq!(fold("BJÖRK Guðmundsdóttir"), "björk guðmundsdóttir");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn letters_that_are_one_of_a_kind_fold_to_themselves() {
        assert_eq!(fold("Røyksopp"), "røyksopp");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn runs_of_space_fold_to_one_space() {
        assert_eq!(fold("Sigur  Rós"), "sigur rós");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn space_at_the_ends_is_left_out() {
        assert_eq!(fold("  Low\t"), "low");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn letter_stored_as_a_letter_and_a_mark_folds_like_the_letter_stored_as_one() {
        assert_eq!(fold("Bjo\u{308}rk"), fold("Björk"));
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn name_with_a_mark_does_not_fold_to_the_name_without() {
        assert_ne!(fold("Björk"), fold("Bjork"));
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn text_of_nothing_but_space_folds_to_nothing() {
        assert_eq!(fold(" \u{a0} "), "");
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn marks_are_taken_off_the_letters_of_a_name_made_plain() {
        assert_eq!(plain("Björk Guðmundsdóttir"), "bjork gudmundsdottir");
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn letters_that_are_one_of_a_kind_are_made_plain_letters() {
        assert_eq!(plain("Røyksopp, Æon, Straße"), "royksopp, aeon, strasse");
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn two_spellings_of_a_name_are_the_same_made_plain() {
        assert_eq!(plain("Röyksopp"), plain("Røyksopp"));
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn capital_with_a_mark_is_made_its_small_letter_without() {
        assert_eq!(plain("Édith  Piaf "), "edith piaf");
    }

    // nornheim: SOFT-86/AC3
    #[test]
    fn letters_of_a_script_without_capitals_or_marks_stay_as_they_are() {
        assert_eq!(plain("坂本龍一"), "坂本龍一");
    }
}
