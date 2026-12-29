//! Узбекская латиница. Пакет uz пишет буквами проекта новой орфографии (ş ç ö ğ);
//! здесь она переводится в действующую (sh ch oʻ gʻ) и обратно для подсказок.

const PAIRS: [(char, &str); 4] = [('ş', "sh"), ('ç', "ch"), ('ö', "oʻ"), ('ğ', "gʻ")];

pub fn is_latin(code: &str) -> bool {
    let c = code.to_lowercase();
    c.starts_with("uz-lat")
}

/// Слово модели -> действующая орфография.
pub fn to_official(word: &str) -> String {
    // "ŞAHAR" -> "SHAHAR", но "Şahar" -> "Shahar"
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    let caps = letters.len() > 1 && letters.iter().all(|c| c.is_uppercase());
    let mut out = String::with_capacity(word.len() + 4);
    for c in word.chars() {
        let low = c.to_lowercase().next().unwrap_or(c);
        match PAIRS.iter().find(|(m, _)| *m == low) {
            None => out.push(c),
            Some((_, s)) if caps => out.push_str(&s.to_uppercase()),
            Some((_, s)) if c.is_uppercase() => {
                let mut it = s.chars();
                out.extend(it.next().into_iter().flat_map(char::to_uppercase));
                out.push_str(it.as_str());
            }
            Some((_, s)) => out.push_str(s),
        }
    }
    out
}

/// Подсказка в обычном письме -> буквы модели.
pub fn to_model(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < c.len() {
        let low = c[i].to_lowercase().next().unwrap_or(c[i]);
        let next = c.get(i + 1).map(|n| n.to_lowercase().next().unwrap_or(*n));
        let m = match (low, next) {
            ('s', Some('h')) => 'ş',
            ('c', Some('h')) => 'ç',
            ('o', Some('ʻ' | '‘' | '’' | 'ʼ' | '\'' | '`')) => 'ö',
            ('g', Some('ʻ' | '‘' | '’' | 'ʼ' | '\'' | '`')) => 'ğ',
            _ => {
                out.push(c[i]);
                i += 1;
                continue;
            }
        };
        if c[i].is_uppercase() { out.extend(m.to_uppercase()) } else { out.push(m) }
        i += 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official() {
        assert_eq!(to_official("köproq"), "koʻproq");
        assert_eq!(to_official("Şahar,"), "Shahar,");
        assert_eq!(to_official("ŞAHAR"), "SHAHAR");
        assert_eq!(to_official("Özbekiston"), "Oʻzbekiston");
        assert_eq!(to_official("taʼlim сервер"), "taʼlim сервер");
    }

    #[test]
    fn model() {
        for s in ["O'zbekiston", "Oʻzbekiston", "O‘zbekiston"] {
            assert_eq!(to_model(s), "Özbekiston");
        }
        assert_eq!(to_model("Chilonzor tog'"), "Çilonzor toğ");
        assert_eq!(to_official(&to_model("Shahrisabz")), "Shahrisabz");
    }

    #[test]
    fn codes() {
        assert!(is_latin("uz-Latn") && is_latin("uz-Latin-Russian"));
        assert!(!is_latin("uz-Cyrl") && !is_latin("ru"));
    }
}
