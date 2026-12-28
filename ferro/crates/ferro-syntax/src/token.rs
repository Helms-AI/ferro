use ferro_core::diag::{Diagnostic, FileId, Span};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Kw {
    Namespace,
    Pub,
    Priv,
    Fn,
    Struct,
    Enum,
    Linear,
    Type,
    Where,
    Trait,
    Impl,
    For,
    Service,
    Default,
    Layer,
    Bundle,
    Shareable,
    Extern,
    Const,
    Let,
    Mut,
    Move,
    View,
    If,
    Else,
    Is,
    Match,
    While,
    Loop,
    In,
    Return,
    Break,
    Continue,
    Needs,
    Fails,
    Fail,
    Try,
    Catch,
    Provide,
    Requires,
    Ensures,
    From,
    Defer,
    Errdefer,
    Assert,
    Test,
    True,
    False,
    SelfValue,
    SelfType,
}

impl Kw {
    pub fn from_ident(s: &str) -> Option<Self> {
        Some(match s {
            "namespace" => Self::Namespace,
            "pub" => Self::Pub,
            "priv" => Self::Priv,
            "fn" => Self::Fn,
            "struct" => Self::Struct,
            "enum" => Self::Enum,
            "linear" => Self::Linear,
            "type" => Self::Type,
            "where" => Self::Where,
            "trait" => Self::Trait,
            "impl" => Self::Impl,
            "for" => Self::For,
            "service" => Self::Service,
            "default" => Self::Default,
            "layer" => Self::Layer,
            "bundle" => Self::Bundle,
            "shareable" => Self::Shareable,
            "extern" => Self::Extern,
            "const" => Self::Const,
            "let" => Self::Let,
            "mut" => Self::Mut,
            "move" => Self::Move,
            "view" => Self::View,
            "if" => Self::If,
            "else" => Self::Else,
            "is" => Self::Is,
            "match" => Self::Match,
            "while" => Self::While,
            "loop" => Self::Loop,
            "in" => Self::In,
            "return" => Self::Return,
            "break" => Self::Break,
            "continue" => Self::Continue,
            "needs" => Self::Needs,
            "fails" => Self::Fails,
            "fail" => Self::Fail,
            "try" => Self::Try,
            "catch" => Self::Catch,
            "provide" => Self::Provide,
            "requires" => Self::Requires,
            "ensures" => Self::Ensures,
            "from" => Self::From,
            "defer" => Self::Defer,
            "errdefer" => Self::Errdefer,
            "assert" => Self::Assert,
            "test" => Self::Test,
            "true" => Self::True,
            "false" => Self::False,
            "self" => Self::SelfValue,
            "Self" => Self::SelfType,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Namespace => "namespace",
            Self::Pub => "pub",
            Self::Priv => "priv",
            Self::Fn => "fn",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Linear => "linear",
            Self::Type => "type",
            Self::Where => "where",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::For => "for",
            Self::Service => "service",
            Self::Default => "default",
            Self::Layer => "layer",
            Self::Bundle => "bundle",
            Self::Shareable => "shareable",
            Self::Extern => "extern",
            Self::Const => "const",
            Self::Let => "let",
            Self::Mut => "mut",
            Self::Move => "move",
            Self::View => "view",
            Self::If => "if",
            Self::Else => "else",
            Self::Is => "is",
            Self::Match => "match",
            Self::While => "while",
            Self::Loop => "loop",
            Self::In => "in",
            Self::Return => "return",
            Self::Break => "break",
            Self::Continue => "continue",
            Self::Needs => "needs",
            Self::Fails => "fails",
            Self::Fail => "fail",
            Self::Try => "try",
            Self::Catch => "catch",
            Self::Provide => "provide",
            Self::Requires => "requires",
            Self::Ensures => "ensures",
            Self::From => "from",
            Self::Defer => "defer",
            Self::Errdefer => "errdefer",
            Self::Assert => "assert",
            Self::Test => "test",
            Self::True => "true",
            Self::False => "false",
            Self::SelfValue => "self",
            Self::SelfType => "Self",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RawInterpPart {
    Text(String),
    ExprSrc { src: String, offset: u32 },
}

#[derive(Clone, PartialEq, Debug)]
pub enum TokenKind {
    Ident(String),
    Kw(Kw),
    DocComment(String),
    Int { value: u128, suffix: Option<String> },
    Float { value: f64, suffix: Option<String> },
    Char(u8),
    ByteStr(Vec<u8>),
    Str(String),
    InterpStr(Vec<RawInterpPart>),
    At,
    Dot,
    DotDot,
    DotDotEq,
    Comma,
    Colon,
    Semi,
    Question,
    QuestionQuestion,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Arrow,
    FatArrow,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    AmpAmp,
    Pipe,
    PipePipe,
    Caret,
    Tilde,
    Bang,
    Shl,
    Shr,
    Eq,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    PipeEq,
    AmpEq,
    CaretEq,
    ShlEq,
    ShrEq,
    Eof,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub had_newline_before: bool,
    pub had_space_before: bool,
}

const NUM_SUFFIXES: &[&str] = &[
    "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64",
];

pub fn lex(file: FileId, src: &str) -> Result<Vec<Token>, Diagnostic> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::with_capacity(len / 4 + 8);
    let mut had_newline = false;
    let mut had_space = false;

    while i < len {
        // SWAR 8-byte ASCII space fast skip (`0x2020_2020_2020_2020`)
        while i + 8 <= len {
            let mut word = [0u8; 8];
            word.copy_from_slice(&bytes[i..i + 8]);
            if u64::from_le_bytes(word) == 0x2020_2020_2020_2020 {
                had_space = true;
                i += 8;
            } else {
                break;
            }
        }
        if i >= len {
            break;
        }
        let b = bytes[i];
        if b == b' ' || b == b'\t' || b == b'\r' {
            had_space = true;
            i += 1;
            continue;
        }
        if b == b'\n' {
            had_newline = true;
            had_space = true;
            i += 1;
            continue;
        }

        let start = i;

        // Comments: `///` doc, `//` line, `/*` refused!
        if b == b'/' && i + 1 < len {
            if bytes[i + 1] == b'*' {
                return Err(Diagnostic::error(
                    "block_comment_refused",
                    "block comments `/* ... */` are refused in Blood/Ferro; use `//` or `///`",
                    Span::new(file, start as u32, (start + 2) as u32),
                ));
            }
            if bytes[i + 1] == b'/' {
                let is_doc = i + 2 < len && bytes[i + 2] == b'/' && (i + 3 >= len || bytes[i + 3] != b'/');
                i += if is_doc { 3 } else { 2 };
                let text_start = i;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                if is_doc {
                    let doc = src[text_start..i].trim().to_owned();
                    out.push(Token {
                        kind: TokenKind::DocComment(doc),
                        span: Span::new(file, start as u32, i as u32),
                        had_newline_before: had_newline,
                        had_space_before: had_space,
                    });
                    had_newline = false;
                    had_space = false;
                }
                continue;
            }
        }

        // Raw identifier `r#keyword`
        if b == b'r' && i + 2 < len && bytes[i + 1] == b'#' && is_ident_start(bytes[i + 2]) {
            i += 2;
            let id_start = i;
            while i < len && is_ident_continue(bytes[i]) {
                i += 1;
            }
            out.push(Token {
                kind: TokenKind::Ident(src[id_start..i].to_owned()),
                span: Span::new(file, start as u32, i as u32),
                had_newline_before: had_newline,
                had_space_before: had_space,
            });
            had_newline = false;
            had_space = false;
            continue;
        }

        // Raw string `r"..."` or `r#"..."#`
        if b == b'r' && i + 1 < len && (bytes[i + 1] == b'"' || bytes[i + 1] == b'#') {
            let mut hashes = 0usize;
            let mut j = i + 1;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                j += 1;
                let content_start = j;
                let mut found_end = None;
                while j < len {
                    if bytes[j] == b'"' && j + hashes < len && bytes[j + 1..j + 1 + hashes].iter().all(|&c| c == b'#') {
                        found_end = Some(j);
                        j += 1 + hashes;
                        break;
                    }
                    j += 1;
                }
                let Some(content_end) = found_end else {
                    return Err(Diagnostic::error(
                        "unterminated_string",
                        "unterminated raw string literal",
                        Span::new(file, start as u32, len as u32),
                    ));
                };
                i = j;
                out.push(Token {
                    kind: TokenKind::Str(src[content_start..content_end].to_owned()),
                    span: Span::new(file, start as u32, i as u32),
                    had_newline_before: had_newline,
                    had_space_before: had_space,
                });
                had_newline = false;
                had_space = false;
                continue;
            }
        }

        // Byte string `b"..."`
        if b == b'b' && i + 1 < len && bytes[i + 1] == b'"' {
            i += 2;
            let mut buf = Vec::new();
            let mut closed = false;
            while i < len {
                let c = bytes[i];
                if c == b'"' {
                    i += 1;
                    closed = true;
                    break;
                }
                if c == b'\\' {
                    i += 1;
                    let esc = lex_escape_byte(file, bytes, &mut i, start)?;
                    buf.push(esc);
                } else {
                    buf.push(c);
                    i += 1;
                }
            }
            if !closed {
                return Err(Diagnostic::error(
                    "unterminated_byte_string",
                    "unterminated byte string literal",
                    Span::new(file, start as u32, i as u32),
                ));
            }
            out.push(Token {
                kind: TokenKind::ByteStr(buf),
                span: Span::new(file, start as u32, i as u32),
                had_newline_before: had_newline,
                had_space_before: had_space,
            });
            had_newline = false;
            had_space = false;
            continue;
        }

        // String or block string (`"..."` / `"""..."""`) with `$` interpolation
        if b == b'"' {
            let is_block = i + 2 < len && bytes[i + 1] == b'"' && bytes[i + 2] == b'"';
            let kind = lex_string(file, src, &mut i, is_block)?;
            out.push(Token {
                kind,
                span: Span::new(file, start as u32, i as u32),
                had_newline_before: had_newline,
                had_space_before: had_space,
            });
            had_newline = false;
            had_space = false;
            continue;
        }

        // ASCII character literal `'a'`, `'\n'`
        if b == b'\'' {
            i += 1;
            if i >= len {
                return Err(Diagnostic::error(
                    "unterminated_char",
                    "unterminated character literal",
                    Span::new(file, start as u32, i as u32),
                ));
            }
            let ch = if bytes[i] == b'\\' {
                i += 1;
                lex_escape_byte(file, bytes, &mut i, start)?
            } else {
                let c = bytes[i];
                if c > 127 {
                    return Err(Diagnostic::error(
                        "non_ascii_char",
                        "character literals must be ASCII (0..=127)",
                        Span::new(file, start as u32, (i + 1) as u32),
                    ));
                }
                i += 1;
                c
            };
            if i >= len || bytes[i] != b'\'' {
                return Err(Diagnostic::error(
                    "unterminated_char",
                    "expected closing `'` for character literal",
                    Span::new(file, start as u32, i as u32),
                ));
            }
            i += 1;
            out.push(Token {
                kind: TokenKind::Char(ch),
                span: Span::new(file, start as u32, i as u32),
                had_newline_before: had_newline,
                had_space_before: had_space,
            });
            had_newline = false;
            had_space = false;
            continue;
        }

        // Identifiers & Keywords
        if is_ident_start(b) {
            i += 1;
            while i < len && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let word = &src[start..i];
            let kind = match Kw::from_ident(word) {
                Some(kw) => TokenKind::Kw(kw),
                None => TokenKind::Ident(word.to_owned()),
            };
            out.push(Token {
                kind,
                span: Span::new(file, start as u32, i as u32),
                had_newline_before: had_newline,
                had_space_before: had_space,
            });
            had_newline = false;
            had_space = false;
            continue;
        }

        // Numeric literals (dec, 0x hex, 0b bin, floats, optional type suffix)
        if b.is_ascii_digit() {
            let kind = lex_number(file, src, &mut i)?;
            out.push(Token {
                kind,
                span: Span::new(file, start as u32, i as u32),
                had_newline_before: had_newline,
                had_space_before: had_space,
            });
            had_newline = false;
            had_space = false;
            continue;
        }

        // Operators & Punctuation
        let (kind, step) = match (b, bytes.get(i + 1).copied(), bytes.get(i + 2).copied()) {
            (b'.', Some(b'.'), Some(b'=')) => (TokenKind::DotDotEq, 3),
            (b'<', Some(b'<'), Some(b'=')) => (TokenKind::ShlEq, 3),
            (b'>', Some(b'>'), Some(b'=')) => (TokenKind::ShrEq, 3),
            (b'.', Some(b'.'), _) => (TokenKind::DotDot, 2),
            (b'?', Some(b'?'), _) => (TokenKind::QuestionQuestion, 2),
            (b'-', Some(b'>'), _) => (TokenKind::Arrow, 2),
            (b'=', Some(b'>'), _) => (TokenKind::FatArrow, 2),
            (b'=', Some(b'='), _) => (TokenKind::EqEq, 2),
            (b'!', Some(b'='), _) => (TokenKind::BangEq, 2),
            (b'<', Some(b'='), _) => (TokenKind::LtEq, 2),
            (b'>', Some(b'='), _) => (TokenKind::GtEq, 2),
            (b'<', Some(b'<'), _) => (TokenKind::Shl, 2),
            (b'>', Some(b'>'), _) => (TokenKind::Shr, 2),
            (b'&', Some(b'&'), _) => (TokenKind::AmpAmp, 2),
            (b'|', Some(b'|'), _) => (TokenKind::PipePipe, 2),
            (b'+', Some(b'='), _) => (TokenKind::PlusEq, 2),
            (b'-', Some(b'='), _) => (TokenKind::MinusEq, 2),
            (b'*', Some(b'='), _) => (TokenKind::StarEq, 2),
            (b'/', Some(b'='), _) => (TokenKind::SlashEq, 2),
            (b'%', Some(b'='), _) => (TokenKind::PercentEq, 2),
            (b'|', Some(b'='), _) => (TokenKind::PipeEq, 2),
            (b'&', Some(b'='), _) => (TokenKind::AmpEq, 2),
            (b'^', Some(b'='), _) => (TokenKind::CaretEq, 2),
            (b'@', _, _) => (TokenKind::At, 1),
            (b'.', _, _) => (TokenKind::Dot, 1),
            (b',', _, _) => (TokenKind::Comma, 1),
            (b':', _, _) => (TokenKind::Colon, 1),
            (b';', _, _) => (TokenKind::Semi, 1),
            (b'?', _, _) => (TokenKind::Question, 1),
            (b'(', _, _) => (TokenKind::LParen, 1),
            (b')', _, _) => (TokenKind::RParen, 1),
            (b'{', _, _) => (TokenKind::LBrace, 1),
            (b'}', _, _) => (TokenKind::RBrace, 1),
            (b'[', _, _) => (TokenKind::LBracket, 1),
            (b']', _, _) => (TokenKind::RBracket, 1),
            (b'+', _, _) => (TokenKind::Plus, 1),
            (b'-', _, _) => (TokenKind::Minus, 1),
            (b'*', _, _) => (TokenKind::Star, 1),
            (b'/', _, _) => (TokenKind::Slash, 1),
            (b'%', _, _) => (TokenKind::Percent, 1),
            (b'&', _, _) => (TokenKind::Amp, 1),
            (b'|', _, _) => (TokenKind::Pipe, 1),
            (b'^', _, _) => (TokenKind::Caret, 1),
            (b'~', _, _) => (TokenKind::Tilde, 1),
            (b'!', _, _) => (TokenKind::Bang, 1),
            (b'=', _, _) => (TokenKind::Eq, 1),
            (b'<', _, _) => (TokenKind::Lt, 1),
            (b'>', _, _) => (TokenKind::Gt, 1),
            _ => {
                return Err(Diagnostic::error(
                    "unexpected_character",
                    format!("unexpected character `{}`", src[start..].chars().next().unwrap_or('?')),
                    Span::new(file, start as u32, (start + 1) as u32),
                ));
            }
        };
        i += step;
        out.push(Token {
            kind,
            span: Span::new(file, start as u32, i as u32),
            had_newline_before: had_newline,
            had_space_before: had_space,
        });
        had_newline = false;
        had_space = false;
    }

    out.push(Token {
        kind: TokenKind::Eof,
        span: Span::new(file, len as u32, len as u32),
        had_newline_before: had_newline,
        had_space_before: had_space,
    });
    Ok(out)
}

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[inline]
fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn lex_escape_byte(file: FileId, bytes: &[u8], i: &mut usize, start: usize) -> Result<u8, Diagnostic> {
    if *i >= bytes.len() {
        return Err(Diagnostic::error(
            "invalid_escape",
            "unterminated escape sequence",
            Span::new(file, start as u32, *i as u32),
        ));
    }
    let c = bytes[*i];
    *i += 1;
    match c {
        b'n' => Ok(b'\n'),
        b'r' => Ok(b'\r'),
        b't' => Ok(b'\t'),
        b'0' => Ok(0),
        b'\\' => Ok(b'\\'),
        b'"' => Ok(b'"'),
        b'\'' => Ok(b'\''),
        b'x' => {
            if *i + 2 > bytes.len() {
                return Err(Diagnostic::error(
                    "invalid_escape",
                    "expected two hex digits after `\\x`",
                    Span::new(file, start as u32, *i as u32),
                ));
            }
            let hex = std::str::from_utf8(&bytes[*i..*i + 2]).unwrap_or("");
            let val = u8::from_str_radix(hex, 16).map_err(|_| {
                Diagnostic::error(
                    "invalid_escape",
                    "invalid hex escape sequence",
                    Span::new(file, (*i - 2) as u32, (*i + 2) as u32),
                )
            })?;
            *i += 2;
            Ok(val)
        }
        _ => Err(Diagnostic::error(
            "invalid_escape",
            format!("unknown escape `\\{}`", c as char),
            Span::new(file, (*i - 2) as u32, *i as u32),
        )),
    }
}

fn lex_string(file: FileId, src: &str, i: &mut usize, is_block: bool) -> Result<TokenKind, Diagnostic> {
    let start = *i;
    let bytes = src.as_bytes();
    let len = bytes.len();
    *i += if is_block { 3 } else { 1 };
    if is_block && *i < len && bytes[*i] == b'\n' {
        *i += 1;
    }

    let mut parts: Vec<RawInterpPart> = Vec::new();
    let mut cur = String::new();
    let mut has_interp = false;
    let mut closed = false;

    while *i < len {
        if is_block {
            if *i + 2 < len && bytes[*i] == b'"' && bytes[*i + 1] == b'"' && bytes[*i + 2] == b'"' {
                *i += 3;
                closed = true;
                break;
            }
        } else if bytes[*i] == b'"' {
            *i += 1;
            closed = true;
            break;
        }

        let b = bytes[*i];
        if b == b'\\' && !is_block {
            *i += 1;
            if *i < len && bytes[*i] == b'u' && bytes.get(*i + 1) == Some(&b'{') {
                *i += 2;
                let hex_start = *i;
                while *i < len && bytes[*i] != b'}' {
                    *i += 1;
                }
                let code = u32::from_str_radix(&src[hex_start..*i], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| {
                        Diagnostic::error(
                            "invalid_unicode_escape",
                            "invalid `\\u{...}` escape",
                            Span::new(file, hex_start as u32, *i as u32),
                        )
                    })?;
                *i += 1;
                cur.push(code);
            } else {
                let esc = lex_escape_byte(file, bytes, i, start)?;
                cur.push(esc as char);
            }
            continue;
        }

        if b == b'$' {
            if *i + 1 < len && bytes[*i + 1] == b'$' {
                cur.push('$');
                *i += 2;
                continue;
            }
            if *i + 1 < len && bytes[*i + 1] == b'{' {
                has_interp = true;
                if !cur.is_empty() {
                    parts.push(RawInterpPart::Text(std::mem::take(&mut cur)));
                }
                *i += 2;
                let expr_start = *i;
                let mut depth = 1usize;
                let mut in_nested_str = false;
                while *i < len && depth > 0 {
                    let ch = bytes[*i];
                    if in_nested_str {
                        if ch == b'\\' {
                            *i += 2;
                            continue;
                        }
                        if ch == b'"' {
                            in_nested_str = false;
                        }
                    } else if ch == b'"' {
                        in_nested_str = true;
                    } else if ch == b'{' {
                        depth += 1;
                    } else if ch == b'}' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    *i += 1;
                }
                if depth != 0 {
                    return Err(Diagnostic::error(
                        "unterminated_interpolation",
                        "unterminated `${...}` string interpolation",
                        Span::new(file, expr_start as u32, *i as u32),
                    ));
                }
                let expr_src = src[expr_start..*i].to_owned();
                *i += 1;
                parts.push(RawInterpPart::ExprSrc {
                    src: expr_src,
                    offset: expr_start as u32,
                });
                continue;
            }
            if *i + 1 < len && is_ident_start(bytes[*i + 1]) {
                has_interp = true;
                if !cur.is_empty() {
                    parts.push(RawInterpPart::Text(std::mem::take(&mut cur)));
                }
                *i += 1;
                let id_start = *i;
                while *i < len && is_ident_continue(bytes[*i]) {
                    *i += 1;
                }
                let ident = &src[id_start..*i];
                if ident == "_" {
                    return Err(Diagnostic::error(
                        "invalid_interpolation",
                        "`$_` is not a valid string interpolation binding",
                        Span::new(file, id_start as u32, *i as u32),
                    ));
                }
                parts.push(RawInterpPart::ExprSrc {
                    src: ident.to_owned(),
                    offset: id_start as u32,
                });
                continue;
            }
        }

        let ch = src[*i..].chars().next().unwrap();
        cur.push(ch);
        *i += ch.len_utf8();
    }

    if !closed {
        return Err(Diagnostic::error(
            "unterminated_string",
            "unterminated string literal",
            Span::new(file, start as u32, *i as u32),
        ));
    }

    if !has_interp {
        Ok(TokenKind::Str(cur))
    } else {
        if !cur.is_empty() {
            parts.push(RawInterpPart::Text(cur));
        }
        Ok(TokenKind::InterpStr(parts))
    }
}

fn lex_number(file: FileId, src: &str, i: &mut usize) -> Result<TokenKind, Diagnostic> {
    let start = *i;
    let bytes = src.as_bytes();
    let len = bytes.len();

    let radix = if bytes[*i] == b'0' && *i + 1 < len {
        match bytes[*i + 1] {
            b'x' | b'X' => {
                *i += 2;
                16
            }
            b'b' | b'B' => {
                *i += 2;
                2
            }
            b'o' | b'O' => {
                *i += 2;
                8
            }
            _ => 10,
        }
    } else {
        10
    };

    let digits_start = *i;
    while *i < len {
        let c = bytes[*i];
        let ok = match radix {
            16 => c.is_ascii_hexdigit() || c == b'_',
            2 => c == b'0' || c == b'1' || c == b'_',
            8 => (b'0'..=b'7').contains(&c) || c == b'_',
            _ => c.is_ascii_digit() || c == b'_',
        };
        if ok {
            *i += 1;
        } else {
            break;
        }
    }

    let mut is_float = false;
    if radix == 10 {
        if *i + 1 < len
            && bytes[*i] == b'.'
            && bytes[*i + 1].is_ascii_digit()
        {
            is_float = true;
            *i += 1;
            while *i < len && (bytes[*i].is_ascii_digit() || bytes[*i] == b'_') {
                *i += 1;
            }
        }
        if *i < len && (bytes[*i] == b'e' || bytes[*i] == b'E') {
            is_float = true;
            *i += 1;
            if *i < len && (bytes[*i] == b'+' || bytes[*i] == b'-') {
                *i += 1;
            }
            while *i < len && (bytes[*i].is_ascii_digit() || bytes[*i] == b'_') {
                *i += 1;
            }
        }
    }

    let num_end = *i;
    let mut suffix = None;
    if *i < len && is_ident_start(bytes[*i]) {
        let suf_start = *i;
        while *i < len && is_ident_continue(bytes[*i]) {
            *i += 1;
        }
        let s = &src[suf_start..*i];
        if NUM_SUFFIXES.contains(&s) {
            if s == "f32" || s == "f64" {
                is_float = true;
            }
            suffix = Some(s.to_owned());
        } else {
            return Err(Diagnostic::error(
                "invalid_number_suffix",
                format!("unknown numeric literal suffix `{s}`"),
                Span::new(file, suf_start as u32, *i as u32),
            ));
        }
    }

    if is_float {
        let cleaned: String = src[start..num_end].chars().filter(|&c| c != '_').collect();
        let value = cleaned.parse::<f64>().map_err(|_| {
            Diagnostic::error(
                "invalid_float",
                "malformed floating-point literal",
                Span::new(file, start as u32, *i as u32),
            )
        })?;
        Ok(TokenKind::Float { value, suffix })
    } else {
        let cleaned: String = src[digits_start..num_end]
            .chars()
            .filter(|&c| c != '_')
            .collect();
        let value = u128::from_str_radix(&cleaned, radix).map_err(|_| {
            Diagnostic::error(
                "invalid_integer",
                "malformed or overflowing integer literal",
                Span::new(file, start as u32, *i as u32),
            )
        })?;
        Ok(TokenKind::Int { value, suffix })
    }
}
