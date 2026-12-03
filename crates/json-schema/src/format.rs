//! The formats the subset checks when asked to: `date-time`, `date`,
//! `time` (RFC 3339), `email`, `uri`, `uuid`, `ipv4`, `ipv6`. Any other
//! `format` stays an annotation.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    DateTime,
    Date,
    Time,
    Email,
    Uri,
    Uuid,
    Ipv4,
    Ipv6,
}

impl Format {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "date-time" => Self::DateTime,
            "date" => Self::Date,
            "time" => Self::Time,
            "email" => Self::Email,
            "uri" => Self::Uri,
            "uuid" => Self::Uuid,
            "ipv4" => Self::Ipv4,
            "ipv6" => Self::Ipv6,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::DateTime => "date-time",
            Self::Date => "date",
            Self::Time => "time",
            Self::Email => "email",
            Self::Uri => "uri",
            Self::Uuid => "uuid",
            Self::Ipv4 => "ipv4",
            Self::Ipv6 => "ipv6",
        }
    }

    pub(crate) fn accepts(self, s: &str) -> bool {
        match self {
            Self::DateTime => date_time(s),
            Self::Date => date(s),
            Self::Time => time(s),
            Self::Email => email(s),
            Self::Uri => uri(s),
            Self::Uuid => uuid(s),
            Self::Ipv4 => s.parse::<std::net::Ipv4Addr>().is_ok(),
            Self::Ipv6 => s.parse::<std::net::Ipv6Addr>().is_ok(),
        }
    }
}

fn digits(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

fn date(s: &str) -> bool {
    if !s.is_ascii() {
        return false;
    }
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let (Some(y), Some(m), Some(d)) = (digits(&s[..4]), digits(&s[5..7]), digits(&s[8..])) else {
        return false;
    };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

fn two(s: &str, max: u32) -> bool {
    s.len() == 2 && digits(s).is_some_and(|n| n <= max)
}

fn time(s: &str) -> bool {
    if !s.is_ascii() {
        return false;
    }
    let b = s.as_bytes();
    if b.len() < 9 || b[2] != b':' || b[5] != b':' {
        return false;
    }
    if !(two(&s[..2], 23) && two(&s[3..5], 59) && two(&s[6..8], 60)) {
        return false;
    }
    let mut rest = &s[8..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let end = fraction
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(fraction.len());
        if end == 0 {
            return false;
        }
        rest = &fraction[end..];
    }
    match rest.as_bytes().first() {
        Some(b'Z' | b'z') => rest.len() == 1,
        Some(b'+' | b'-') => {
            rest.len() == 6
                && rest.as_bytes()[3] == b':'
                && two(&rest[1..3], 23)
                && two(&rest[4..], 59)
        }
        _ => false,
    }
}

fn date_time(s: &str) -> bool {
    s.len() > 11
        && s.is_ascii()
        && matches!(s.as_bytes()[10], b'T' | b't')
        && date(&s[..10])
        && time(&s[11..])
}

fn hostname(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn email(s: &str) -> bool {
    let Some((local, domain)) = s.rsplit_once('@') else {
        return false;
    };
    let local_ok = !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .chars()
            .all(|c| c.is_alphanumeric() || "!#$%&'*+/=?^_`{|}~.-".contains(c));
    let domain_ok = match domain.strip_prefix('[').and_then(|d| d.strip_suffix(']')) {
        Some(literal) => match literal.strip_prefix("IPv6:") {
            Some(v6) => v6.parse::<std::net::Ipv6Addr>().is_ok(),
            None => literal.parse::<std::net::Ipv4Addr>().is_ok(),
        },
        None => hostname(domain),
    };
    local_ok && domain_ok
}

fn uri(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    let scheme_ok = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
    let mut bytes = rest.bytes();
    let mut rest_ok = true;
    while let Some(b) = bytes.next() {
        let fine = match b {
            b'%' => {
                let hex = |b: Option<u8>| b.is_some_and(|b| b.is_ascii_hexdigit());
                hex(bytes.next()) && hex(bytes.next())
            }
            b if b.is_ascii_alphanumeric() => true,
            b if b >= 0x80 => false,
            b => b"-._~:/?#[]@!$&'()*+,;=".contains(&b),
        };
        rest_ok &= fine;
    }
    scheme_ok && rest_ok
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_format_takes_its_own_and_refuses_the_rest() {
        let cases: [(Format, &[&str], &[&str]); 8] = [
            (
                Format::DateTime,
                &["2026-12-02T10:20:30Z", "2026-12-02t10:20:30.5+08:00"],
                &[
                    "2026-12-02 10:20:30Z",
                    "2026-12-02T10:20:30",
                    "2026-13-02T10:20:30Z",
                ],
            ),
            (
                Format::Date,
                &["2024-02-29"],
                &["2023-02-29", "2026-1-02", "2026-12-32"],
            ),
            (
                Format::Time,
                &["23:59:60Z", "08:00:00-05:30"],
                &["24:00:00Z", "08:00:00", "8:00:00Z"],
            ),
            (
                Format::Email,
                &["a.b+c@example.com", "x@[127.0.0.1]"],
                &["@example.com", "a@", "a..b@example.com", "a b@example.com"],
            ),
            (
                Format::Uri,
                &["https://example.com/a?b=c#d", "urn:isbn:0451450523"],
                &[
                    "//example.com",
                    "example.com/a",
                    "https://exa mple.com",
                    "https://x/%zz",
                ],
            ),
            (
                Format::Uuid,
                &["123e4567-e89b-12d3-a456-426614174000"],
                &["123e4567e89b12d3a456426614174000"],
            ),
            (
                Format::Ipv4,
                &["192.168.0.1"],
                &["256.0.0.1", "1.2.3", "01.2.3.4"],
            ),
            (
                Format::Ipv6,
                &["::1", "2001:db8::8a2e:370:7334"],
                &["2001:db8::g", "1.2.3.4"],
            ),
        ];
        for (format, good, bad) in cases {
            for s in good {
                assert!(format.accepts(s), "{} should take {s}", format.name());
            }
            for s in bad {
                assert!(!format.accepts(s), "{} should refuse {s}", format.name());
            }
        }
    }
}
