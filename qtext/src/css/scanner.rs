// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 QCss::Scanner and QCss::Symbol: qcssparser_p.h:689-756 (TokenType, Symbol,
// Scanner), qcssparser.cpp:2306-2395 (preprocess, handleCommentStart, scan, Symbol::lexem). The
// state machine itself (qcssscanner.cpp) is generated into generated.rs by scripts/gen_css.py.
// SPDX-License-Identifier: LGPL-3.0-only

use super::generated::lex;
use super::qstring::to_ushort_hex;

/// QCss::TokenType.
#[allow(non_camel_case_types, clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum TokenType {
    #[default]
    NONE = 0,
    S,
    CDO,
    CDC,
    INCLUDES,
    DASHMATCH,
    BEGINSWITH,
    ENDSWITH,
    CONTAINS,
    LBRACE,
    PLUS,
    GREATER,
    COMMA,
    TILDE,
    STRING,
    INVALID,
    IDENT,
    HASH,
    ATKEYWORD_SYM,
    EXCLAMATION_SYM,
    LENGTH,
    PERCENTAGE,
    NUMBER,
    FUNCTION,
    COLON,
    SEMICOLON,
    RBRACE,
    SLASH,
    MINUS,
    DOT,
    STAR,
    LBRACKET,
    RBRACKET,
    EQUAL,
    LPAREN,
    RPAREN,
    OR,
}

impl TokenType {
    const ALL: [TokenType; 37] = [
        TokenType::NONE,
        TokenType::S,
        TokenType::CDO,
        TokenType::CDC,
        TokenType::INCLUDES,
        TokenType::DASHMATCH,
        TokenType::BEGINSWITH,
        TokenType::ENDSWITH,
        TokenType::CONTAINS,
        TokenType::LBRACE,
        TokenType::PLUS,
        TokenType::GREATER,
        TokenType::COMMA,
        TokenType::TILDE,
        TokenType::STRING,
        TokenType::INVALID,
        TokenType::IDENT,
        TokenType::HASH,
        TokenType::ATKEYWORD_SYM,
        TokenType::EXCLAMATION_SYM,
        TokenType::LENGTH,
        TokenType::PERCENTAGE,
        TokenType::NUMBER,
        TokenType::FUNCTION,
        TokenType::COLON,
        TokenType::SEMICOLON,
        TokenType::RBRACE,
        TokenType::SLASH,
        TokenType::MINUS,
        TokenType::DOT,
        TokenType::STAR,
        TokenType::LBRACKET,
        TokenType::RBRACKET,
        TokenType::EQUAL,
        TokenType::LPAREN,
        TokenType::RPAREN,
        TokenType::OR,
    ];

    pub fn from_i32(i: i32) -> Option<TokenType> {
        TokenType::ALL.get(usize::try_from(i).ok()?).copied()
    }

    /// The enumerator's name, as the scanner test data spells tokens.
    pub fn name(self) -> String {
        format!("{self:?}")
    }
}

/// QCss::Symbol. Qt keeps a shared copy of the scanned text in each symbol; here the Parser owns
/// the text and a symbol holds its token and span (UTF-16 code units).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub token: TokenType,
    pub start: usize,
    pub len: usize,
}

impl Symbol {
    /// Symbol::lexem (qcssparser.cpp:2384-2395): the text with each backslash dropped and the
    /// character after it kept (except a trailing backslash, which stays).
    pub fn lexem(&self, text: &[u16]) -> Vec<u16> {
        let mut result = Vec::with_capacity(self.len);
        let mut i = 0;
        while i < self.len {
            if text[self.start + i] == b'\\' as u16 && i < self.len - 1 {
                i += 1;
            }
            result.push(text[self.start + i]);
            i += 1;
        }
        result
    }
}

pub struct Scanner;

impl Scanner {
    /// Scanner::preprocess (qcssparser.cpp:2314-2355): replaces each `\` followed by 1-6 hex
    /// digits (up to 7 are consumed when counting) with the UTF-16 code unit they spell, when
    /// it fits in 16 bits. Returns the text and whether any other escape (a backslash not
    /// followed by a hex digit) was seen.
    pub fn preprocess(input: &[u16]) -> (Vec<u16>, bool) {
        let mut output = input.to_vec();
        let mut has_escape_sequences = false;
        let mut i = 0;
        while i < output.len() {
            if output[i] == b'\\' as u16 {
                i += 1;
                let mut hex_count = 0;
                let hex_start = i;
                while i < output.len() && is_hex_digit(to_latin1(output[i])) && hex_count < 7 {
                    hex_count += 1;
                    i += 1;
                }
                if hex_count == 0 {
                    has_escape_sequences = true;
                    continue;
                }
                hex_count = hex_count.min(6);
                let (code, ok) = to_ushort_hex(&output[hex_start..hex_start + hex_count]);
                if ok {
                    output.splice(hex_start - 1..hex_start + hex_count, [code]);
                }
                i = hex_start;
            } else {
                i += 1;
            }
        }
        (output, has_escape_sequences)
    }

    /// Scanner::scan (qcssparser.cpp:2369-2382): tokens until the scanner returns -1, which it
    /// does at the end and also at the first character no token can start with (the rest of
    /// the input is then dropped).
    pub fn scan(preprocessed_input: &[u16]) -> Vec<Symbol> {
        let mut symbols = Vec::new();
        let mut pos = 0usize;
        loop {
            let (tok, start, len) = lex(preprocessed_input, &mut pos);
            if tok == -1 {
                break;
            }
            symbols.push(Symbol { token: TokenType::from_i32(tok).unwrap(), start, len });
        }
        symbols
    }
}

/// QChar::toLatin1: 0 above U+00FF.
fn to_latin1(u: u16) -> u8 {
    if u > 0xff { 0 } else { u as u8 }
}

fn is_hex_digit(c: u8) -> bool {
    c.is_ascii_hexdigit()
}
