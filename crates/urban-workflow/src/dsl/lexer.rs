//! Analyse lexicale. Suit `grammar/WorkflowLexer.g4` : la correspondance la
//! plus longue l'emporte, les mots réservés sont sensibles à la casse.

use super::ast::Position;
use super::error::SyntaxError;

macro_rules! tokens {
    ($($name:ident = $text:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Kind { $($name,)* Text, Number, Ident, Eof }

        impl Kind {
            /// Écriture dans les messages d'erreur.
            pub(crate) fn display(self) -> &'static str {
                match self {
                    $(Self::$name => concat!("'", $text, "'"),)*
                    Self::Text => "CHAR_STRING",
                    Self::Number => "NUMBER",
                    Self::Ident => "REGULAR_ID",
                    Self::Eof => "<EOF>",
                }
            }

            fn keyword(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$name),)* _ => None }
            }
        }
    };
}

tokens! {
    Action = "ACTION", After = "AFTER", And = "AND", Artifact = "ARTIFACT", As = "AS",
    Before = "BEFORE", Const = "CONST", Concurency = "CONCURENCY",
    Description = "DESCRIPTION", Day = "DAY", Define = "DEFINE", Decimal = "DECIMAL",
    Event = "EVENT", Execute = "EXECUTE", Enter = "ENTER", Exit = "EXIT", Expire = "EXPIRE",
    False = "FALSE", Fragment = "FRAGMENT", Hour = "HOUR", In = "IN", Include = "INCLUDE",
    Initialize = "INITIALIZE", Integer = "INTEGER", Is = "IS", Matching = "MATCHING",
    Minute = "MINUTE", Name = "NAME", Not = "NOT", Null = "NULL", On = "ON", Or = "OR",
    Parameter = "PARAMETER", Rule = "RULE", Recursive = "RECURSIVE", Switch = "SWITCH",
    State = "STATE", Store = "STORE", TextType = "TEXT", Time = "TIME", True = "TRUE",
    Unique = "UNIQUE", Using = "USING", Version = "VERSION", Waiting = "WAITING",
    With = "WITH", When = "WHEN", Workflow = "WORKFLOW",
    LeftParen = "(", RightParen = ")", Semicolon = ";", Colon = ":", Comma = ",", Dot = ".",
    At = "@", LeftBracket = "[", RightBracket = "]", Equal = "=", NotEqual = "!=",
    LessEqual = "<=", GreaterEqual = ">=", Less = "<", Greater = ">", Plus = "+",
    Minus = "-", Star = "*", Slash = "/",
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
    /// Début dans la source, en octets.
    pub offset: usize,
    /// Début dans la source, en caractères.
    pub index: usize,
    pub position: Position,
}

pub(crate) struct Lexed<'a> {
    pub tokens: Vec<Token<'a>>,
    pub errors: Vec<SyntaxError>,
}

/// Découpe la source ; la liste se termine toujours par `Eof`.
pub(crate) fn lex<'a>(source: &'a str, filename: &str) -> Lexed<'a> {
    let mut lexed = Lexed {
        tokens: Vec::new(),
        errors: Vec::new(),
    };
    let (mut offset, mut index, mut position) = (0, 0, Position { line: 1, column: 0 });
    loop {
        let rest = &source[offset..];
        let (length, kind) = match scan(rest) {
            Scan::End => {
                lexed.tokens.push(Token {
                    kind: Kind::Eof,
                    text: "<EOF>",
                    offset,
                    index,
                    position,
                });
                return lexed;
            }
            Scan::Token(length, kind) => (length, Some(kind)),
            Scan::Hidden(length) => (length, None),
            Scan::Unknown(length) => {
                lexed.errors.push(SyntaxError {
                    message: format!("token recognition error at: '{}'", &rest[..length]),
                    filename: filename.into(),
                    line: position.line,
                    column: position.column,
                    index,
                    text: String::new(),
                });
                (length, None)
            }
        };
        let text = &rest[..length];
        if let Some(kind) = kind {
            lexed.tokens.push(Token {
                kind,
                text,
                offset,
                index,
                position,
            });
        }
        for c in text.chars() {
            index += 1;
            if c == '\n' {
                position.line += 1;
                position.column = 0;
            } else {
                position.column += 1;
            }
        }
        offset += length;
    }
}

enum Scan {
    Token(usize, Kind),
    Hidden(usize),
    Unknown(usize),
    End,
}

fn scan(rest: &str) -> Scan {
    let Some(first) = rest.chars().next() else {
        return Scan::End;
    };
    let run = |accept: fn(char) -> bool| rest.find(|c| !accept(c)).unwrap_or(rest.len());
    match first {
        ' ' | '\t' | '\r' | '\n' => Scan::Hidden(run(|c| " \t\r\n".contains(c))),
        '0'..='9' => Scan::Token(run(|c| c.is_ascii_digit()), Kind::Number),
        'a'..='z' | 'A'..='Z' => {
            let length = run(|c| c.is_ascii_alphanumeric() || "$_#".contains(c));
            let kind = Kind::keyword(&rest[..length]).unwrap_or(Kind::Ident);
            Scan::Token(length, kind)
        }
        '\'' => match string_length(rest) {
            Ok(length) => Scan::Token(length, Kind::Text),
            Err(length) => Scan::Unknown(length),
        },
        _ if rest.starts_with("--") => {
            Scan::Hidden(rest.find('\n').map_or(rest.len(), |end| end + 1))
        }
        '/' if rest.starts_with("/*") => match rest[2..].find("*/") {
            Some(end) => Scan::Hidden(end + 4),
            None => Scan::Token(1, Kind::Slash),
        },
        _ if rest.starts_with("<>") => Scan::Token(2, Kind::NotEqual),
        _ => {
            let two = rest.get(..2).and_then(Kind::keyword).map(|kind| (2, kind));
            let one = || Kind::keyword(&rest[..first.len_utf8()]).map(|kind| (1, kind));
            match two.or_else(one) {
                Some((length, kind)) => Scan::Token(length, kind),
                None => Scan::Unknown(first.len_utf8()),
            }
        }
    }
}

/// Longueur d'un texte entre apostrophes (`''` = une apostrophe, retours à
/// la ligne permis, jamais vide). `Err` : étendue du texte illisible.
fn string_length(rest: &str) -> Result<usize, usize> {
    let bytes = rest.as_bytes();
    let mut accepted = None;
    let mut at = 1;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'\'' => {
                if at > 1 {
                    accepted = Some(at + 1);
                }
                if bytes.get(at + 1) != Some(&b'\'') {
                    break;
                }
                at += 2;
            }
            b'\r' if bytes.get(at + 1) != Some(&b'\n') => break,
            _ => at += 1,
        }
    }
    accepted.ok_or_else(|| {
        // Le caractère fautif est compris dans le texte rejeté.
        let next = rest.get(at..).and_then(|tail| tail.chars().next());
        at.min(rest.len()) + next.map_or(0, char::len_utf8)
    })
}

/// Contenu d'un texte entre apostrophes.
pub(crate) fn unquote(text: &str) -> String {
    text.strip_prefix('\'')
        .and_then(|text| text.strip_suffix('\''))
        .map_or_else(|| text.to_owned(), |text| text.replace("''", "'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(source: &str) -> Vec<(Kind, &str)> {
        let lexed = lex(source, "");
        assert!(lexed.errors.is_empty(), "{:?}", lexed.errors);
        lexed.tokens.iter().map(|t| (t.kind, t.text)).collect()
    }

    #[test]
    fn longest_match() {
        assert_eq!(
            kinds("DEFINE DEFINED <> <= 'l''été' -- fin\n/* x */ a#1"),
            [
                (Kind::Define, "DEFINE"),
                (Kind::Ident, "DEFINED"),
                (Kind::NotEqual, "<>"),
                (Kind::LessEqual, "<="),
                (Kind::Text, "'l''été'"),
                (Kind::Ident, "a#1"),
                (Kind::Eof, "<EOF>"),
            ]
        );
    }

    #[test]
    fn positions_count_characters() {
        let lexed = lex("'é' x\n y", "");
        let at: Vec<_> = lexed
            .tokens
            .iter()
            .map(|t| (t.position.line, t.position.column, t.index))
            .collect();
        assert_eq!(at, [(1, 0, 0), (1, 4, 4), (2, 1, 7), (2, 2, 8)]);
    }

    #[test]
    fn unclosed_string_is_reported_once() {
        let lexed = lex("NAME 'abc\ndef", "");
        assert_eq!(lexed.errors.len(), 1);
        assert_eq!((lexed.errors[0].line, lexed.errors[0].column), (1, 5));
    }
}
