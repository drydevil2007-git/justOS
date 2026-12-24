//! Keyboard layouts: USB HID usage codes to characters.
//!
//! Drivers report physical keys as HID usages, so every keyboard (PS/2, USB)
//! shares these tables.

/// (usage, normal, shift, altgr)
type Entry = (u8, char, char, char);

const N: char = '\0';

/// Keys that are the same on every layout.
const COMMON: &[Entry] = &[(0x2C, ' ', ' ', ' '), (0x54, '/', '/', N), (0x55, '*', '*', N), (0x56, '-', '-', N), (0x57, '+', '+', N)];

const US: &[Entry] = &[
    (0x1E, '1', '!', N),
    (0x1F, '2', '@', N),
    (0x20, '3', '#', N),
    (0x21, '4', '$', N),
    (0x22, '5', '%', N),
    (0x23, '6', '^', N),
    (0x24, '7', '&', N),
    (0x25, '8', '*', N),
    (0x26, '9', '(', N),
    (0x27, '0', ')', N),
    (0x2D, '-', '_', N),
    (0x2E, '=', '+', N),
    (0x2F, '[', '{', N),
    (0x30, ']', '}', N),
    (0x31, '\\', '|', N),
    (0x32, '\\', '|', N),
    (0x33, ';', ':', N),
    (0x34, '\'', '"', N),
    (0x35, '`', '~', N),
    (0x36, ',', '<', N),
    (0x37, '.', '>', N),
    (0x38, '/', '?', N),
    (0x64, '\\', '|', N),
];

const IT: &[Entry] = &[
    (0x1E, '1', '!', N),
    (0x1F, '2', '"', N),
    (0x20, '3', '£', N),
    (0x21, '4', '$', N),
    (0x22, '5', '%', '€'),
    (0x23, '6', '&', N),
    (0x24, '7', '/', '{'),
    (0x25, '8', '(', '['),
    (0x26, '9', ')', ']'),
    (0x27, '0', '=', '}'),
    (0x2D, '\'', '?', '`'),
    (0x2E, 'ì', '^', '~'),
    (0x2F, 'è', 'é', '['),
    (0x30, '+', '*', ']'),
    (0x31, 'ù', '§', N),
    (0x32, 'ù', '§', N),
    (0x33, 'ò', 'ç', '@'),
    (0x34, 'à', '°', '#'),
    (0x35, '\\', '|', N),
    (0x36, ',', ';', N),
    (0x37, '.', ':', N),
    (0x38, '-', '_', N),
    (0x64, '<', '>', N),
];

/// German (QWERTZ): Y and Z are swapped in `translate`.
const DE: &[Entry] = &[
    (0x1E, '1', '!', N),
    (0x1F, '2', '"', '²'),
    (0x20, '3', '§', '³'),
    (0x21, '4', '$', N),
    (0x22, '5', '%', N),
    (0x23, '6', '&', N),
    (0x24, '7', '/', '{'),
    (0x25, '8', '(', '['),
    (0x26, '9', ')', ']'),
    (0x27, '0', '=', '}'),
    (0x2D, 'ß', '?', '\\'),
    (0x2E, '´', '`', N),
    (0x2F, 'ü', 'Ü', N),
    (0x30, '+', '*', '~'),
    (0x31, '#', '\'', N),
    (0x32, '#', '\'', N),
    (0x33, 'ö', 'Ö', N),
    (0x34, 'ä', 'Ä', N),
    (0x35, '^', '°', N),
    (0x36, ',', ';', N),
    (0x37, '.', ':', N),
    (0x38, '-', '_', N),
    (0x64, '<', '>', '|'),
];

/// Persian (ISIRI 9147), for the keys that are not letters: Persian digits
/// on the number row, and the punctuation of the standard layout. The
/// letters are in `FA_LETTERS`, in the order of the HID usages 0x04..=0x1D.
const FA: &[Entry] = &[
    (0x1E, '۱', '!', N),
    (0x1F, '۲', '\u{066C}', '@'),
    (0x20, '۳', '\u{066B}', '#'),
    (0x21, '۴', '\u{FDFC}', '$'),
    (0x22, '۵', '\u{066A}', '%'),
    (0x23, '۶', '×', '^'),
    (0x24, '۷', '،', '&'),
    (0x25, '۸', '*', '\u{2022}'),
    (0x26, '۹', ')', N),
    (0x27, '۰', '(', N),
    (0x2D, '-', '\u{0640}', '_'),
    (0x2E, '=', '+', '\u{2212}'),
    (0x2F, 'ج', '}', N),
    (0x30, 'چ', '{', N),
    (0x31, '\\', '|', '\u{2010}'),
    (0x32, '\\', '|', '\u{2010}'),
    (0x33, 'ک', ':', ';'),
    (0x34, 'گ', '؛', '"'),
    (0x35, '\u{200D}', '÷', '~'),
    (0x36, 'و', '>', ','),
    (0x37, '.', '<', '\''),
    (0x38, '/', '؟', '?'),
    (0x64, '\\', '|', '\u{2010}'),
];

/// The Persian letters on the letter keys (normal, shift, altgr), in the
/// order of the HID usages 0x04..=0x1D (the A..Z positions). Shift gives
/// the vowel marks and the Arabic variants of ISIRI 9147; AltGr gives the
/// zero-width non-joiner on B, which Persian writing needs constantly.
const FA_LETTERS: [(char, char, char); 26] = [
    ('ش', 'ؤ', N),                 // A
    ('ذ', '\u{200C}', '\u{200D}'), // B: ZWNJ, ZWJ
    ('ز', 'ژ', N),                 // C
    ('ی', 'ي', 'ى'),               // D
    ('ث', '\u{064D}', '€'),        // E
    ('ب', 'إ', N),                 // F
    ('ل', 'أ', '\u{06C0}'),        // G
    ('ا', 'آ', '\u{0671}'),        // H
    ('ه', '\u{0651}', N),          // I
    ('ت', 'ة', N),                 // J
    ('ن', '»', '\u{FD3E}'),        // K
    ('م', '«', '\u{FD3F}'),        // L
    ('پ', 'ء', '…'),               // M
    ('د', '\u{0654}', '\u{0655}'), // N
    ('خ', ']', N),                 // O
    ('ح', '[', N),                 // P
    ('ض', '\u{0652}', '°'),        // Q
    ('ق', '\u{064B}', N),          // R
    ('س', 'ئ', N),                 // S
    ('ف', '\u{064F}', N),          // T
    ('ع', '\u{064E}', N),          // U
    ('ر', '\u{0670}', '\u{0656}'), // V
    ('ص', '\u{064C}', N),          // W
    ('ط', '\u{0653}', N),          // X
    ('غ', '\u{0650}', N),          // Y
    ('ظ', 'ك', N),                 // Z
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    Us,
    It,
    De,
    Fa,
}

impl Layout {
    pub fn from_name(name: &str) -> Option<Layout> {
        match name {
            "us" | "en" => Some(Layout::Us),
            "it" => Some(Layout::It),
            "de" => Some(Layout::De),
            "fa" | "pes" | "ir" => Some(Layout::Fa),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Layout::Us => "us",
            Layout::It => "it",
            Layout::De => "de",
            Layout::Fa => "fa",
        }
    }

    pub const ALL: [Layout; 4] = [Layout::Us, Layout::It, Layout::De, Layout::Fa];

    /// The next layout in the Alt+Shift cycle (see `input::key`).
    pub fn next(self) -> Layout {
        let at = Layout::ALL.iter().position(|l| *l == self).unwrap_or(0);
        Layout::ALL[(at + 1) % Layout::ALL.len()]
    }
}

/// The character a key produces, if any.
pub fn translate(layout: Layout, usage: u8, shift: bool, altgr: bool, caps: bool) -> Option<char> {
    if (0x04..=0x1D).contains(&usage) {
        if layout == Layout::Fa {
            // Persian has no letter case: Caps Lock does not change the
            // letters, Shift gives the vowel marks of the standard.
            let (normal, shifted, alt) = FA_LETTERS[(usage - 0x04) as usize];
            let c = if altgr {
                alt
            } else if shift {
                shifted
            } else {
                normal
            };
            return (c != N).then_some(c);
        }
        let mut base = (b'a' + usage - 0x04) as char;
        if layout == Layout::De {
            base = match base {
                'y' => 'z',
                'z' => 'y',
                c => c,
            };
        }
        if altgr {
            return match (layout, base) {
                (Layout::It | Layout::De, 'e') => Some('€'),
                (Layout::De, 'q') => Some('@'),
                (Layout::De, 'm') => Some('µ'),
                _ => None,
            };
        }
        return Some(if shift ^ caps { base.to_ascii_uppercase() } else { base });
    }
    if (0x59..=0x62).contains(&usage) {
        // Keypad digits (always as digits: there is no Num Lock state).
        return Some(if usage == 0x62 { '0' } else { (b'1' + usage - 0x59) as char });
    }
    if usage == 0x63 {
        return Some('.');
    }
    let table = match layout {
        Layout::Us => US,
        Layout::It => IT,
        Layout::De => DE,
        Layout::Fa => FA,
    };
    let &(_, normal, shifted, alt) = table.iter().chain(COMMON).find(|e| e.0 == usage)?;
    let c = if altgr {
        alt
    } else if shift {
        shifted
    } else {
        normal
    };
    (c != N).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persian_letters_follow_isiri_9147() {
        // The Q, A and Z rows of the standard layout.
        assert_eq!(translate(Layout::Fa, 0x14, false, false, false), Some('ض')); // Q
        assert_eq!(translate(Layout::Fa, 0x04, false, false, false), Some('ش')); // A
        assert_eq!(translate(Layout::Fa, 0x1D, false, false, false), Some('ظ')); // Z
        assert_eq!(translate(Layout::Fa, 0x07, false, false, false), Some('ی')); // D: Farsi yeh
        assert_eq!(translate(Layout::Fa, 0x33, false, false, false), Some('ک'));
        // ;: keheh
    }

    #[test]
    fn persian_shift_and_altgr() {
        // Shift+C is jeh, Shift+B is the zero-width non-joiner.
        assert_eq!(translate(Layout::Fa, 0x06, true, false, false), Some('ژ'));
        assert_eq!(translate(Layout::Fa, 0x05, true, false, false), Some('\u{200C}'));
        // Caps Lock does not change Persian letters.
        assert_eq!(translate(Layout::Fa, 0x04, false, false, true), Some('ش'));
        // AltGr on the number row gives the ASCII symbols.
        assert_eq!(translate(Layout::Fa, 0x1F, false, true, false), Some('@'));
    }

    #[test]
    fn layout_cycle_visits_every_layout() {
        assert_eq!(Layout::Us.next(), Layout::It);
        assert_eq!(Layout::Fa.next(), Layout::Us);
        let mut seen = Layout::Us;
        for _ in 0..Layout::ALL.len() {
            seen = seen.next();
        }
        assert_eq!(seen, Layout::Us);
    }

    #[test]
    fn persian_digits_and_punctuation() {
        assert_eq!(translate(Layout::Fa, 0x1E, false, false, false), Some('۱'));
        assert_eq!(translate(Layout::Fa, 0x27, false, false, false), Some('۰'));
        assert_eq!(translate(Layout::Fa, 0x38, true, false, false), Some('؟'));
        assert_eq!(Layout::from_name("fa"), Some(Layout::Fa));
        assert_eq!(Layout::Fa.name(), "fa");
    }
}
