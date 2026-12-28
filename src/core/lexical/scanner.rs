use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use super::lexemes::{
    Block, State, Tag, block_token, char_literal, exception_len, has_marker, hole_length,
    long_next, opens_raw, opens_sigil, opens_string, str_next, tail, verbatim_body, verbatim_close,
};
use super::literals::{
    Literals, closes_section, closing_name, ends_code, heredoc_tag, not_blank, opens_section,
};
use super::rules::{Family, QuoteMode, Rules, Triple, rules_of};

/// Where a word occurs in the file: line numbers and byte columns in order.
pub(super) type Positions = Vec<(usize, usize)>;

/// One file under its family's rules. What lies ahead of a character is looked
/// up in an index of the whole file, built once per word.
pub(super) struct Scanner<'a> {
    rules: Rules,
    lines: &'a [&'a str],
    /// The whole text, for a family with [`Rules::literals`].
    literals: RefCell<Literals<'a>>,
    /// Where each line starts in it.
    starts: Vec<usize>,
    words: RefCell<HashMap<String, Positions>>,
    /// The last line that closes a heredoc of each name, not indented and
    /// indented.
    closing_lines: OnceCell<[HashMap<&'a str, usize>; 2]>,
}

/// A character of the file: its line, its byte column, and the line's text.
#[derive(Clone, Copy)]
pub(super) struct Place<'a> {
    line: usize,
    at: usize,
    text: &'a str,
}

impl<'a> Place<'a> {
    /// The text from the character to the end of its line.
    fn here(self) -> &'a str {
        &self.text[self.at..]
    }
}

impl<'a> Scanner<'a> {
    /// `text` is `lines` joined, if the family's literals are read from it.
    fn new(rules: Rules, lines: &'a [&'a str], text: &'a str) -> Self {
        Self {
            rules,
            lines,
            literals: RefCell::new(Literals::new(text)),
            starts: lines
                .iter()
                .scan(0, |next, line| {
                    let start = *next;
                    *next += line.len() + 1;
                    Some(start)
                })
                .collect(),
            words: RefCell::default(),
            closing_lines: OnceCell::new(),
        }
    }

    /// How often `word` occurs from byte `at` of `line` on.
    fn ahead(&self, word: &str, line: usize, at: usize) -> usize {
        let mut words = self.words.borrow_mut();
        if !words.contains_key(word) {
            let step = word.chars().next().map_or(1, char::len_utf8);
            let mut positions = Vec::new();
            for (number, text) in self.lines.iter().enumerate() {
                let mut from = 0;
                // Occurrences may overlap.
                while let Some(found) = text[from..].find(word) {
                    positions.push((number, from + found));
                    from += found + step;
                }
            }
            words.insert(word.to_owned(), positions);
        }
        let positions = &words[word];
        positions.len() - positions.partition_point(|place| *place < (line, at))
    }

    /// Whether a line after `line` closes the heredoc.
    fn heredoc_closes(&self, tag: &Tag, line: usize) -> bool {
        let heredocs = self.rules.heredocs;
        let last = self.closing_lines.get_or_init(|| {
            [false, true].map(|indented| {
                self.lines
                    .iter()
                    .enumerate()
                    .map(|(number, text)| (closing_name(heredocs, indented, text), number))
                    .collect()
            })
        });
        last[usize::from(tag.indented)]
            .get(tag.name.as_str())
            .is_some_and(|last| *last > line)
    }

    /// The state that awaits the heredocs with these tags after `line`. A tag
    /// that no later line closes opens none: `1 <<BITS` is a shift.
    fn awaits(&self, mut tags: Vec<Tag>, line: usize) -> State {
        let open = tags.iter().position(|tag| self.heredoc_closes(tag, line));
        match open {
            Some(first) => State::Heredoc(tags.split_off(first)),
            None => State::Code,
        }
    }

    /// The block comment or raw text that opens here, and the length of its
    /// opener. It opens only when its closer is ahead.
    fn opens_block(&self, place: Place) -> Option<(Block, usize)> {
        let (rules, text) = (&self.rules, place.here());
        let terminated =
            |closer: &str, len: usize| self.ahead(closer, place.line, place.at + len) > 0;
        if let Some((closer, len)) = opens_raw(rules.raw, text)
            && terminated(&closer, len)
        {
            return Some((Block::Raw(closer), len));
        }
        let glued = rules.loose_blocks && place.text[..place.at].ends_with(not_blank);
        if glued || exception_len(rules, text).is_some() {
            return None;
        }
        rules
            .blocks
            .iter()
            .find(|rule| {
                text.starts_with(rule.opener)
                    && (rule.to_end || terminated(rule.closer, rule.opener.len()))
            })
            .map(|rule| (Block::Rule(*rule), rule.opener.len()))
    }

    fn opens_triple(&self, place: Place) -> bool {
        let (rules, text) = (&self.rules, place.here());
        rules.triple != Triple::None
            && [("\"\"\"", true), ("'''", rules.single == QuoteMode::String)]
                .into_iter()
                .any(|(quotes, quoted)| {
                    quoted
                        && text.starts_with(quotes)
                        && self.ahead(quotes, place.line, place.at + 3) > 0
                })
    }

    /// The literal of Blood that starts here. An `r"..."`, `b"..."` or `"..."` is
    /// kept when it ends on this line.
    fn opens_literal(&self, place: Place, c: char) -> Option<(State, bool)> {
        if !self.rules.literals || !matches!(c, '"' | 'r' | 'b') {
            return None;
        }
        let mut literals = self.literals.borrow_mut();
        let at = self.starts[place.line] + place.at;
        let (end, blank) = literals.at(at)?;
        let rest = &literals.text[at + 1..end];
        let left = rest.chars().count();
        Some(if blank || rest.contains('\n') {
            (State::Long(left), false)
        } else {
            (str_next(left), true)
        })
    }

    /// A string that may go on after this line. It opens only when its closing
    /// quote is ahead.
    fn opens_text(&self, place: Place, c: char, rest: &str) -> Option<State> {
        let rules = &self.rules;
        let (quote, escapes, skip) = match opens_sigil(rules, c, rest) {
            Some((closer, len)) => (closer, true, len),
            None => {
                let (quote, escapes) = rules.spans.iter().find(|(quote, _)| *quote == c)?;
                (*quote, *escapes, 0)
            }
        };
        let from = place.at + c.len_utf8() + skip;
        (self.ahead(quote.encode_utf8(&mut [0; 4]), place.line, from) > 0).then_some(State::Text {
            quote,
            escapes,
            skip,
        })
    }

    /// A character of code: the next state, and whether the character is kept.
    fn step_code(&self, place: Place, c: char) -> (State, bool) {
        let (rules, text) = (&self.rules, place.here());
        let rest = &text[c.len_utf8()..];
        if let Some((open, len)) = self.opens_block(place) {
            let (depth, skip) = (0, len - 1);
            return (State::Block { open, depth, skip }, false);
        }
        if has_marker(rules, text) || rules.line_strings.iter().any(|m| text.starts_with(m)) {
            return (State::Line, false);
        }
        if let Some((len, body)) = verbatim_body(rules, text) {
            return if let Some(left) = verbatim_close(body) {
                (str_next(len - 1 + left), true)
            } else if self.ahead("\"", place.line, place.at + len) > 0 {
                let (quote, escapes, skip) = ('"', false, len - 1);
                let state = State::Text {
                    quote,
                    escapes,
                    skip,
                };
                (state, false)
            } else {
                (State::Code, true)
            };
        }
        if let Some(found) = self.opens_literal(place, c) {
            return found;
        }
        if self.opens_triple(place) {
            return (State::Triple { quote: c, skip: 2 }, false);
        }
        let literal = char_literal(rules, c, rest).or_else(|| opens_string(rules, c, rest));
        if let Some(left) = literal {
            return (str_next(left), true);
        }
        match self.opens_text(place, c, rest) {
            Some(state) => (state, false),
            None => (State::Code, true),
        }
    }

    /// A character of a block comment. An opener inside it nests only while
    /// enough closers are left to close every level.
    fn step_block(&self, place: Place, open: Block, depth: usize) -> State {
        let text = place.here();
        let (depth, skip) = if let Some(skip) = block_token(&self.rules, text) {
            (depth, skip)
        } else if text.starts_with(open.closer()) {
            let skip = open.closer().len() - 1;
            match depth.checked_sub(1) {
                None => return tail(skip),
                Some(depth) => (depth, skip),
            }
        } else {
            match &open {
                Block::Rule(rule)
                    if rule.nested
                        && text.starts_with(rule.opener)
                        && self.ahead(rule.closer, place.line, place.at + rule.opener.len())
                            > depth + 1 =>
                {
                    (depth + 1, rule.opener.len() - 1)
                }
                _ => (depth, 0),
            }
        };
        State::Block { open, depth, skip }
    }

    /// Characters to skip after `c` in triple-quoted text, or `None` when the
    /// closing quotes start here. The last three quotes of a run close it.
    fn step_triple(&self, quote: char, c: char, text: &str) -> Option<usize> {
        if let Some(len) = hole_length(&self.rules, quote, text) {
            return Some(len - 1);
        }
        if self.rules.triple == Triple::Escaped && c == '\\' {
            return Some(1);
        }
        let run = text.chars().take(4).take_while(|c| *c == quote).count();
        (run != 3).then_some(0)
    }

    /// The same for a string that spans lines. A doubled quote is text: that
    /// is how SQL and verbatim strings write one, and elsewhere it is not
    /// valid code.
    fn step_text(&self, quote: char, escapes: bool, c: char, text: &str) -> Option<usize> {
        if let Some(len) = hole_length(&self.rules, quote, text) {
            return Some(len - 1);
        }
        if escapes && c == '\\' {
            return Some(1);
        }
        if c != quote {
            return Some(0);
        }
        (matches!(quote, '"' | '\'') && text[1..].starts_with(quote)).then_some(1)
    }

    /// One character: the next state, and whether the character is kept
    /// (`true`) or blanked.
    fn step(&self, state: State, place: Place, c: char) -> (State, bool) {
        let next = match state {
            State::Code => return self.step_code(place, c),
            State::Str(left) => return (str_next(left.saturating_sub(1)), true),
            State::Closing(skip) => tail(skip.saturating_sub(1)),
            State::Long(left) => long_next(left.saturating_sub(1)),
            State::Block { open, depth, skip } => match skip.checked_sub(1) {
                Some(skip) => State::Block { open, depth, skip },
                None => self.step_block(place, open, depth),
            },
            State::Triple { quote, skip } => match skip.checked_sub(1) {
                Some(skip) => State::Triple { quote, skip },
                None => match self.step_triple(quote, c, place.here()) {
                    Some(skip) => State::Triple { quote, skip },
                    None => tail(2),
                },
            },
            State::Text {
                quote,
                escapes,
                skip,
            } => {
                let skip = match skip.checked_sub(1) {
                    Some(skip) => Some(skip),
                    None => self.step_text(quote, escapes, c, place.here()),
                };
                match skip {
                    Some(skip) => State::Text {
                        quote,
                        escapes,
                        skip,
                    },
                    None => State::Code,
                }
            }
            State::Line | State::Section | State::Ended | State::Heredoc(_) => state,
        };
        (next, false)
    }

    /// The state after a line that is blank as a whole; the state itself for a
    /// line that is read character by character.
    fn whole_line(&self, state: State, number: usize, line: &str) -> Result<State, State> {
        let sections = self.rules.sections;
        match state {
            State::Section if closes_section(sections, line) => Ok(State::Code),
            State::Ended | State::Section => Ok(state),
            State::Heredoc(mut tags) => {
                let closes = tags.first().is_none_or(|tag| {
                    closing_name(self.rules.heredocs, tag.indented, line) == tag.name
                });
                if closes {
                    tags = tags.split_off(1.min(tags.len()));
                    return Ok(self.awaits(tags, number));
                }
                Ok(State::Heredoc(tags))
            }
            State::Code if opens_section(sections, line) => Ok(State::Section),
            State::Code if ends_code(sections, line) => Ok(State::Ended),
            _ => Err(state),
        }
    }

    /// The state entering the next line, given the tags of the heredocs that
    /// start there. Kept strings and line comments end with their line.
    fn carry(&self, state: State, tags: Vec<Tag>, number: usize) -> State {
        let skip = 0;
        match state {
            State::Block { open, depth, .. } => State::Block { open, depth, skip },
            State::Triple { quote, .. } => State::Triple { quote, skip },
            State::Text { quote, escapes, .. } => State::Text {
                quote,
                escapes,
                skip,
            },
            State::Section | State::Ended | State::Heredoc(_) => state,
            // The end of the line is one of its characters.
            State::Long(left) if left > 1 => State::Long(left - 1),
            State::Code | State::Long(_) | State::Str(_) | State::Line | State::Closing(_) => {
                self.awaits(tags, number)
            }
        }
    }

    /// The state at the top of the file.
    fn start_state(&self) -> State {
        match self.rules.template {
            Some(rule) if self.ahead(rule.closer, 0, 0) > 0 => State::Block {
                open: Block::Rule(rule),
                depth: 0,
                skip: 0,
            },
            _ => State::Code,
        }
    }

    fn scan_line(&self, state: State, number: usize, text: &'a str) -> (String, State) {
        let mut state = match self.whole_line(state, number, text) {
            Ok(next) => return (" ".repeat(text.chars().count()), next),
            Err(state) => state,
        };
        let mut out = String::with_capacity(text.len());
        let mut tags = Vec::new();
        // Blanks the rest of the line without changing how it is read.
        let mut cut = false;
        for (at, c) in text.char_indices() {
            let place = Place {
                line: number,
                at,
                text,
            };
            match state {
                State::Code => tags.extend(heredoc_tag(self.rules.heredocs, place.here())),
                State::Str(_) => cut |= has_marker(&self.rules, place.here()),
                _ => {}
            }
            let (next, keep) = self.step(state, place, c);
            state = next;
            out.push(if keep && !cut { c } else { ' ' });
        }
        (out, self.carry(state, tags, number))
    }
}

/// Blank the comments, triple-quoted text and strings that span lines of
/// `lines`, the lines of a whole file in order. Returns one line per input
/// line, with every kept character in its original column.
#[must_use]
pub fn scan_text(family: Family, lines: &[&str]) -> Vec<String> {
    let rules = rules_of(family);
    let text = if rules.literals {
        lines.join("\n")
    } else {
        String::new()
    };
    let scanner = Scanner::new(rules, lines, &text);
    let mut state = scanner.start_state();
    let mut scanned = Vec::with_capacity(lines.len());
    for (number, line) in lines.iter().enumerate() {
        let (out, next) = scanner.scan_line(state, number, line);
        scanned.push(out);
        state = next;
    }
    scanned
}
