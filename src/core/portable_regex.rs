//! Whether a pattern of the source language also compiles as ECMA-262.
//!
//! JSON Schema validators compile `pattern` with the `u` flag, which allows no
//! needless escape and no stray brace. Python, Go and Java allow both, and have groups,
//! flags and classes of their own. This accepts a subset that surely compiles. It
//! does not say that both engines match the same text.

/// The one-letter escapes that stand for one character or a set of them.
const ESCAPED: &str = r"dDwWsSfnrtv^$\.*+?()[]{}|/";

/// General categories, as in `\p{Lu}`.
const CATEGORIES: [&str; 37] = [
    "L", "LC", "Lu", "Ll", "Lt", "Lm", "Lo", "M", "Mn", "Mc", "Me", "N", "Nd", "Nl", "No", "P",
    "Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po", "S", "Sm", "Sc", "Sk", "So", "Z", "Zs", "Zl", "Zp",
    "C", "Cc", "Cf", "Co", "Cn",
];

/// Whether `pattern` surely compiles as ECMA-262 with the `u` flag.
#[must_use]
pub fn is_portable_pattern(pattern: &str) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    Reader { chars, at: 0 }.pattern().is_some()
}

struct Reader {
    chars: Vec<char>,
    at: usize,
}

/// One member of a class: a character, or `None` for a set such as `\w`.
type Member = Option<char>;

impl Reader {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek(0)?;
        self.at += 1;
        Some(c)
    }

    fn take(&mut self, text: &str) -> bool {
        let found = text
            .chars()
            .enumerate()
            .all(|(index, c)| self.peek(index) == Some(c));
        if found {
            self.at += text.chars().count();
        }
        found
    }

    /// `None` when something is not known to compile.
    fn pattern(&mut self) -> Option<()> {
        // For each open group, whether it can be repeated.
        let mut groups: Vec<bool> = Vec::new();
        // Whether a quantifier may come next.
        let mut atom = false;
        while let Some(c) = self.next() {
            atom = match c {
                '\\' if matches!(self.peek(0), Some('b' | 'B')) => {
                    self.at += 1;
                    false
                }
                '\\' => {
                    self.escape()?;
                    true
                }
                '[' => {
                    self.class()?;
                    true
                }
                '(' => {
                    let plain = self.take("?:") || self.peek(0) != Some('?');
                    let around = ["?=", "?!", "?<=", "?<!"];
                    if !plain && !around.iter().any(|kind| self.take(kind)) {
                        return None;
                    }
                    groups.push(plain);
                    false
                }
                ')' => groups.pop()?,
                '^' | '$' | '|' => false,
                '*' | '+' | '?' | '{' => {
                    if !atom || (c == '{' && !self.counts()) {
                        return None;
                    }
                    self.take("?");
                    false
                }
                ']' | '}' => return None,
                _ => true,
            };
        }
        groups.is_empty().then_some(())
    }

    /// The rest of `{2}`, `{2,}` or `{2,4}`.
    fn counts(&mut self) -> bool {
        let Some(least) = self.number() else {
            return false;
        };
        if !self.take(",") || self.peek(0) == Some('}') {
            return self.take("}");
        }
        self.number().is_some_and(|most| least <= most) && self.take("}")
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.at;
        while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        let digits: String = self.chars[start..self.at].iter().collect();
        digits.parse().ok()
    }

    /// What follows a backslash, inside a class or not.
    fn escape(&mut self) -> Option<Member> {
        let c = self.next()?;
        match c {
            '0' if !self.peek(0).is_some_and(|c| c.is_ascii_digit()) => Some(Some('\0')),
            'x' => self.hex(2),
            'u' => self.hex(4),
            'p' | 'P' => {
                let known = self.take("{")
                    && CATEGORIES
                        .iter()
                        .any(|name| self.take(&format!("{name}}}")));
                known.then_some(None)
            }
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => Some(None),
            'f' => Some(Some('\u{c}')),
            'n' => Some(Some('\n')),
            'r' => Some(Some('\r')),
            't' => Some(Some('\t')),
            'v' => Some(Some('\u{b}')),
            _ if ESCAPED.contains(c) => Some(Some(c)),
            _ => None,
        }
    }

    /// Exactly `digits` hexadecimal digits. Half of a surrogate pair is refused.
    fn hex(&mut self, digits: usize) -> Option<Member> {
        let mut value = 0;
        for _ in 0..digits {
            value = value * 16 + self.next()?.to_digit(16)?;
        }
        char::from_u32(value).map(Some)
    }

    /// The rest of a class. An empty one, and an open bracket in one, mean something
    /// else in other languages.
    fn class(&mut self) -> Option<()> {
        self.take("^");
        if self.peek(0) == Some(']') {
            return None;
        }
        while !self.take("]") {
            let first = self.member()?;
            if self.peek(0) == Some('-') && self.peek(1) != Some(']') {
                self.at += 1;
                let last = self.member()?;
                if first? > last? {
                    return None;
                }
            }
        }
        Some(())
    }

    fn member(&mut self) -> Option<Member> {
        match self.next()? {
            '[' => None,
            '\\' if self.take("-") => Some(Some('-')),
            '\\' if self.take("b") => Some(Some('\u{8}')),
            '\\' => self.escape(),
            c => Some(Some(c)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_portable_pattern;

    #[test]
    fn patterns_that_compile_everywhere_are_kept() {
        for pattern in [
            "",
            "^[a-z]+$",
            r"^\(?\d{3}\)?-\d{4}$",
            "[(?]",
            r"^[\w.-]+@(?:[\w-]+\.)+[a-z]{2,4}$",
            r"[a\-z\]\b]",
            "[a-z-9]",
            "[-a]",
            "[^-]",
            r"^(?=a)(?!b)(?<=c)(?<!d)x*?y{2}z{2,}?$",
            r"\bfoo\B|bar",
            r"\x41\u0041[\x41-\x5a]\0",
            r"^\p{L}\P{Lu}$",
            "(a|b)+",
            "é",
        ] {
            assert!(is_portable_pattern(pattern), "{pattern}");
        }
    }

    #[test]
    fn patterns_that_may_not_compile_are_refused() {
        for pattern in [
            r"^\d{3}\-\d{4}$",
            r"[\w-\.]",
            r"[a-\d]",
            "[z-a]",
            r"^\pL+$",
            r"^\p{Greek}$",
            r"\x{41}",
            r"\x4",
            r"\u12",
            r"\ud800",
            "[[:alpha:]]",
            "[]a]",
            "[^]a]",
            "[a",
            "a++",
            "a**",
            "a{2}{3}",
            "{a}",
            "a{",
            "a{,2}",
            "a{3,2}",
            "a{99999999999}",
            "a}",
            "a]",
            r"\1",
            r"\01",
            r"\k<a>",
            r"\cA",
            r"^a\Z",
            r"\A",
            r"\_",
            "(?P<a>x)",
            "(?<a>x)",
            "(?i)a",
            "(?>a)",
            "(?=a)*",
            "(a",
            "a)",
            "*a",
            "^*",
            r"\b+",
            "(*a)",
            "|+",
            "a\\",
        ] {
            assert!(!is_portable_pattern(pattern), "{pattern}");
        }
    }
}
