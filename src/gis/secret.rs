#[derive(Clone)]
pub struct Secret {
    pub value: String,
    spellings: Vec<Vec<u8>>,
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("…")
    }
}

const TELLING: usize = 4;

impl Secret {
    pub fn new(value: &str) -> Secret {
        let value = value.trim();
        let after_scheme = value.split_once(' ').map(|(_, token)| token.trim()).filter(|token| token.len() >= TELLING);
        let spellings = std::iter::once(value).chain(after_scheme).filter(|s| !s.is_empty()).map(|s| s.as_bytes().to_vec()).collect();
        Secret { value: value.to_owned(), spellings }
    }

    pub fn is_in(&self, text: &str) -> bool {
        (0..text.len()).any(|at| self.at(&text.as_bytes()[at..]).is_some())
    }

    pub fn hidden_in(&self, text: &str) -> String {
        let bytes = text.as_bytes();
        let (mut out, mut kept, mut at) = (String::with_capacity(text.len()), 0, 0);
        while at < bytes.len() {
            match self.at(&bytes[at..]).filter(|&length| text.is_char_boundary(at) && text.is_char_boundary(at + length)) {
                Some(length) => {
                    out.push_str(&text[kept..at]);
                    out.push('…');
                    at += length;
                    kept = at;
                }
                None => at += 1,
            }
        }
        out.push_str(&text[kept..]);
        out
    }

    fn at(&self, text: &[u8]) -> Option<usize> {
        self.spellings.iter().find_map(|secret| spelled(text, secret))
    }
}

fn spelled(text: &[u8], secret: &[u8]) -> Option<usize> {
    if !text.first().is_some_and(|b| b"%\\&+".contains(b) || b.eq_ignore_ascii_case(&secret[0])) {
        return None;
    }
    let mut at = 0;
    let mut told = 0;
    while told < secret.len() {
        let (length, bytes) = readings(&text[at..]).into_iter().find(|(_, bytes)| {
            let wanted = &secret[told..];
            wanted.len() >= bytes.len() && wanted[..bytes.len()].eq_ignore_ascii_case(bytes)
        })?;
        at += length;
        told += bytes.len();
    }
    Some(at)
}

type Reading = (usize, Vec<u8>);

fn readings(text: &[u8]) -> Vec<Reading> {
    let Some(&first) = text.first() else { return Vec::new() };
    let mut found = match first {
        b'%' => percent(text),
        b'\\' => escape(text).into_iter().collect(),
        b'&' => entity(text).into_iter().collect(),
        b'+' => vec![(1, vec![b' '])],
        _ => Vec::new(),
    };
    found.push((1, vec![first]));
    found
}

fn hex(digits: &[u8]) -> Option<u32> {
    u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

fn percent(text: &[u8]) -> Vec<Reading> {
    let mut found = Vec::new();
    let mut at = 1;
    while let Some(code) = text.get(at..at + 2).and_then(hex) {
        found.push((at + 2, vec![code as u8]));
        if code != u32::from(b'%') {
            break;
        }
        at += 2;
    }
    found.reverse();
    found
}

fn letter(code: u32) -> Option<Vec<u8>> {
    char::from_u32(code).map(|c| c.to_string().into_bytes())
}

fn escape(text: &[u8]) -> Option<Reading> {
    match text.get(1)? {
        b'u' => Some((6, letter(hex(text.get(2..6)?)?)?)),
        c @ (b'/' | b'"' | b'\\') => Some((2, vec![*c])),
        _ => None,
    }
}

fn entity(text: &[u8]) -> Option<Reading> {
    let end = text.iter().take(10).position(|b| *b == b';')?;
    let name = std::str::from_utf8(&text[1..end]).ok()?.to_ascii_lowercase();
    let bytes = match name.as_str() {
        "amp" => vec![b'&'],
        "lt" => vec![b'<'],
        "gt" => vec![b'>'],
        "quot" => vec![b'"'],
        "apos" => vec![b'\''],
        name => match name.strip_prefix('#')?.strip_prefix('x') {
            Some(code) => letter(hex(code.as_bytes())?)?,
            None => letter(name[1..].parse().ok()?)?,
        },
    };
    Some((end + 1, bytes))
}

#[cfg(test)]
mod tests {
    use super::Secret;

    #[test]
    fn every_spelling_of_a_key_is_hidden() {
        let secret = Secret::new("a/B+c =é&");
        for text in ["a/B+c =é&", "a%2FB%2Bc%20%3D%C3%A9%26", "a%2fb%2bc%20%3d%c3%a9%26", "a%252FB%252Bc%2520%253D%25C3%25A9%2526", "a\\/B+c =\\u00e9\\u0026", "a/B&#43;c =&#xE9;&amp;", "a%2FB%2Bc+%3D%C3%A9%26"] {
            assert_eq!(secret.hidden_in(&format!("van {text}.")), "van ….", "{text}");
        }
        assert_eq!(secret.hidden_in("a%2FB%2Bd é"), "a%2FB%2Bd é");
        assert_eq!(Secret::new("a%41").hidden_in("a%41 a%2541 a%252541"), "… … …");
        assert_eq!(Secret::new("Bearer tok3n").hidden_in("invalid tok3n"), "invalid …");
    }
}
