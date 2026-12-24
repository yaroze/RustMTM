//! Text order as people expect it in a list: "file2" before "file10",
//! "Édge" next to "edge", capitals mixed in with small letters.

use std::cmp::Ordering;
use std::iter::Peekable;

/// Compares `a` and `b` ignoring case and Latin accents, with runs of digits
/// compared by their value. Strings that are equal this way fall back to a
/// plain comparison, so the order stays total and repeatable.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (folded(a).peekable(), folded(b).peekable());
    loop {
        let order = match (x.peek().copied(), y.peek().copied()) {
            (None, None) => break,
            (None, _) => Ordering::Less,
            (_, None) => Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (n, m) = (digits(&mut x), digits(&mut y));
                n.len().cmp(&m.len()).then_with(|| n.cmp(&m))
            }
            (Some(c), Some(d)) => {
                x.next();
                y.next();
                c.cmp(&d)
            }
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

/// The number at the front, without leading zeros.
fn digits(chars: &mut Peekable<impl Iterator<Item = char>>) -> String {
    let mut out = String::new();
    while let Some(c) = chars.next_if(char::is_ascii_digit) {
        if c != '0' || !out.is_empty() {
            out.push(c);
        }
    }
    out
}

fn folded(s: &str) -> impl Iterator<Item = char> {
    s.chars().flat_map(char::to_lowercase).filter_map(|c| {
        Some(match c {
            // Combining accents, as in decomposed file names.
            '\u{300}'..='\u{36f}' => return None,
            'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'ď' | 'đ' => 'd',
            'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
            'ğ' => 'g',
            'ì'..='ï' | 'ī' | 'į' | 'ı' => 'i',
            'ł' | 'ľ' => 'l',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ř' => 'r',
            'ś' | 'ş' | 'š' | 'ș' => 's',
            'ţ' | 'ť' | 'ț' => 't',
            'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            c => c,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_as_people_expect() {
        let mut v = ["file10", "Zed", "file2", "edge", "Édge2", "file02"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["edge", "Édge2", "file02", "file2", "file10", "Zed"]);
        assert_eq!(natural("a", "a"), Ordering::Equal);
        assert_ne!(natural("a", "A"), Ordering::Equal);
    }
}
