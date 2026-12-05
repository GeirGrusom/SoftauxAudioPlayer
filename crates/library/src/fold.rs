//! Folding text for comparing and searching: the one place that says when
//! two names are the same name.
//!
//! "Björk" and "bjork" fold to the same text, and so do "Sigur  Rós" and
//! "sigur ros". Names are grouped, ordered and searched by their folded
//! form and shown as they are written.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Text as it is compared: in lower case, without accents and other marks,
/// with every run of space made one space and none at its ends.
///
/// It knows no language. "The" at the start of a name stays where it is,
/// and no script is turned into another.
pub fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    let mut space_before = true;
    // Taken apart, a letter with an accent is the letter and then the
    // accent, which is left out.
    for character in text
        .nfkd()
        .filter(|character| !is_combining_mark(*character))
    {
        if character.is_whitespace() {
            if !space_before {
                folded.push(' ');
            }
            space_before = true;
            continue;
        }
        space_before = false;
        for lower in character.to_lowercase() {
            match plain(lower) {
                Some(plain) => folded.push_str(plain),
                None => folded.push(lower),
            }
        }
    }
    if folded.ends_with(' ') {
        folded.pop();
    }
    folded
}

/// The plain letters for a letter that is one of a kind and not a letter
/// with a mark on it, so that taking it apart leaves it as it is. Somebody
/// typing "royksopp" is looking for Röyksopp and for Røyksopp alike.
fn plain(letter: char) -> Option<&'static str> {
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
    fn accents_are_taken_off_the_letters_they_are_on() {
        assert_eq!(fold("Björk Guðmundsdóttir"), "bjork gudmundsdottir");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn runs_of_space_fold_to_one_space() {
        assert_eq!(fold("Sigur  Rós"), "sigur ros");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn space_at_the_ends_is_left_out() {
        assert_eq!(fold("  Low\t"), "low");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn letter_written_as_a_letter_and_a_mark_folds_like_the_letter_written_as_one() {
        assert_eq!(fold("Bjo\u{308}rk"), fold("Björk"));
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn letters_that_are_one_of_a_kind_fold_to_plain_letters() {
        assert_eq!(fold("Røyksopp, Æon, Straße"), "royksopp, aeon, strasse");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn capital_with_an_accent_folds_like_its_small_letter_without() {
        assert_eq!(fold("Édith Piaf"), "edith piaf");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn letters_of_a_script_without_capitals_fold_to_themselves() {
        assert_eq!(fold("坂本龍一"), "坂本龍一");
    }

    // nornheim: SOFT-85/AC1
    #[test]
    fn text_of_nothing_but_space_folds_to_nothing() {
        assert_eq!(fold(" \u{a0} "), "");
    }
}
