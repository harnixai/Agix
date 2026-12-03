//! `pattern` and `patternProperties`: an ECMA-262 regular expression read
//! by the `regex` crate, which matches in linear time. `\d` and `\w` keep
//! their ASCII meaning; lookaround and backreferences, which it has no way
//! to match, are refused.

use regex::{Regex, RegexBuilder};

const SIZE_LIMIT: usize = 1 << 20;

pub(crate) fn compile(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(&translate(pattern)?)
        .size_limit(SIZE_LIMIT)
        .dfa_size_limit(SIZE_LIMIT)
        .build()
        .map_err(|e| e.to_string())
}

fn translate(pattern: &str) -> Result<String, String> {
    let mut out = String::with_capacity(pattern.len());
    let mut in_class = false;
    let mut chars = pattern.chars().peekable();
    let mut class_start = false;
    while let Some(c) = chars.next() {
        let starts_class = c == '[' && !in_class;
        let was_start = std::mem::replace(&mut class_start, false);
        match c {
            '\\' => {
                let Some(e) = chars.next() else {
                    return Err("the pattern ends in `\\`".into());
                };
                match (e, in_class) {
                    ('d', true) => out.push_str("0-9"),
                    ('d', false) => out.push_str("[0-9]"),
                    ('D', _) => out.push_str("[^0-9]"),
                    ('w', true) => out.push_str("A-Za-z0-9_"),
                    ('w', false) => out.push_str("[A-Za-z0-9_]"),
                    ('W', _) => out.push_str("[^A-Za-z0-9_]"),
                    ('1'..='9', _) | ('k', _) => {
                        return Err("backreferences are not supported".into())
                    }
                    ('/', _) => out.push('/'),
                    ('-', _) => out.push_str("\\-"),
                    _ => {
                        out.push('\\');
                        out.push(e);
                    }
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push(c);
                if chars.peek() == Some(&'^') {
                    out.push('^');
                    chars.next();
                }
                if chars.peek() == Some(&']') {
                    out.push_str("\\]");
                    chars.next();
                }
            }
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            '[' => out.push_str("\\["),
            '&' | '~' if in_class => {
                out.push('\\');
                out.push(c);
            }
            '-' if in_class && chars.peek() == Some(&'-') => {
                chars.next();
                out.push_str(if was_start { "\\--" } else { "-\\-" });
            }
            '.' if !in_class => out.push_str("[^\\n\\r\\u{2028}\\u{2029}]"),
            '(' if !in_class && chars.peek() == Some(&'?') => {
                let rest: String = chars.clone().skip(1).take(2).collect();
                if rest.starts_with('=') || rest.starts_with('!') || rest == "<=" || rest == "<!" {
                    return Err("lookaround is not supported".into());
                }
                if !(rest.starts_with(':') || rest.starts_with('<')) {
                    return Err("ECMA-262 has no inline flags or other `(?` groups".into());
                }
                out.push(c);
            }
            _ => out.push(c),
        }
        class_start = starts_class;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_classes_stay_ascii() {
        let digits = compile(r"^\d+$").unwrap();
        assert!(digits.is_match("0123"));
        assert!(!digits.is_match("١٢٣"));
        let word = compile(r"^[\w-]+$").unwrap();
        assert!(word.is_match("a_b-9"));
        assert!(!word.is_match("é"));
    }

    #[test]
    fn what_cannot_be_matched_in_linear_time_is_refused() {
        for p in [
            r"a(?=b)",
            r"a(?!b)",
            r"(?<=a)b",
            r"(?<!a)b",
            r"(a)\1",
            r"(?<n>a)\k<n>",
        ] {
            assert!(compile(p).is_err(), "{p}");
        }
        assert!(compile(r"(?<name>a)b").is_ok());
        assert!(compile(r"^https?:\/\/").unwrap().is_match("https://x"));
    }
}
