use rusqlite::types::Value;

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Word(String),
    Phrase(String),
    Tag(String),
    Not(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Phrase(String),
    Tag(String),
    And,
    Or,
    Not,
    LParen,
    RParen,
    Minus,
}

#[derive(Debug)]
pub enum TextQuery {
    /// No text was entered.
    Empty,
    /// The text cannot match anything, such as a string of symbols.
    MatchNone,
    Sql {
        sql: String,
        values: Vec<Value>,
    },
}

const TEXT_COLUMNS: &str = "{name description author_name note}";

pub fn compile(input: &str) -> Result<TextQuery, String> {
    if input.trim().is_empty() {
        return Ok(TextQuery::Empty);
    }
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Ok(TextQuery::MatchNone);
    }
    let mut parser = Parser { tokens, index: 0 };
    let expr = parser.parse_or()?;
    if parser.index != parser.tokens.len() {
        return Err("The search has an extra operator or parenthesis.".into());
    }
    let mut values = Vec::new();
    let sql = compile_expr(&expr, &mut values);
    Ok(TextQuery::Sql { sql, values })
}

fn compile_expr(expr: &Expr, values: &mut Vec<Value>) -> String {
    match expr {
        Expr::Word(term) => fts_clause(&word_match(term), values),
        Expr::Phrase(phrase) => fts_clause(&format!("{TEXT_COLUMNS} : \"{phrase}\""), values),
        Expr::Tag(name) => format!(
            "EXISTS (
                SELECT 1 FROM world_tags wt
                JOIN tags t ON t.id = wt.tag_id
                WHERE wt.world_id = w.id AND {}
            )",
            tag_match(name, values)
        ),
        Expr::Not(inner) => format!("NOT ({})", compile_expr(inner, values)),
        Expr::And(items) => join_group(items, "AND", values),
        Expr::Or(items) => join_group(items, "OR", values),
    }
}

pub fn tag_match(name: &str, values: &mut Vec<Value>) -> String {
    values.push(Value::Text(name.to_string()));
    values.push(Value::Text(child_like_pattern(name)));
    "(t.name = ? COLLATE NOCASE OR t.name LIKE ? ESCAPE '\\')".to_string()
}

fn child_like_pattern(name: &str) -> String {
    let mut pattern = String::new();
    for character in name.chars() {
        if character == '\\' || character == '%' || character == '_' {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('/');
    pattern.push('%');
    pattern
}

fn fts_clause(match_query: &str, values: &mut Vec<Value>) -> String {
    values.push(Value::Text(match_query.to_string()));
    "w.rowid IN (SELECT rowid FROM worlds_fts WHERE worlds_fts MATCH ?)".to_string()
}

fn join_group(items: &[Expr], op: &str, values: &mut Vec<Value>) -> String {
    if items.len() == 1 {
        return compile_expr(&items[0], values);
    }
    let parts: Vec<String> = items
        .iter()
        .map(|item| format!("({})", compile_expr(item, values)))
        .collect();
    parts.join(&format!(" {op} "))
}

fn word_match(term: &str) -> String {
    let mut parts = Vec::new();
    for variant in fuzzy_terms(term) {
        let exact = variant == term;
        if exact {
            parts.push(format!("{TEXT_COLUMNS} : \"{variant}\""));
        }
        parts.push(format!("{TEXT_COLUMNS} : \"{variant}\"*"));
    }
    format!("({})", parts.join(" OR "))
}

fn fuzzy_terms(term: &str) -> Vec<String> {
    let mut terms = vec![term.to_string()];
    let chars: Vec<char> = term.chars().collect();
    if !(4..=24).contains(&chars.len()) {
        return terms;
    }
    for index in 0..chars.len() {
        let mut variant = chars.clone();
        variant.remove(index);
        push_variant(&mut terms, &variant);
    }
    for index in 0..chars.len().saturating_sub(1) {
        let mut variant = chars.clone();
        variant.swap(index, index + 1);
        push_variant(&mut terms, &variant);
    }
    terms.truncate(16);
    terms
}

fn push_variant(terms: &mut Vec<String>, chars: &[char]) {
    if chars.len() < 3 {
        return;
    }
    let variant: String = chars.iter().collect();
    if !terms.iter().any(|existing| existing == &variant) {
        terms.push(variant);
    }
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut items = vec![self.parse_and()?];
        while self.eat(&Token::Or) {
            items.push(self.parse_and()?);
        }
        Ok(group(Expr::Or, items))
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut items = vec![self.parse_unary()?];
        loop {
            if self.eat(&Token::And) {
                items.push(self.parse_unary()?);
                continue;
            }
            if self.starts_primary() {
                items.push(self.parse_unary()?);
                continue;
            }
            break;
        }
        Ok(group(Expr::And, items))
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        if self.eat(&Token::Not) || self.eat(&Token::Minus) {
            let inner = self.parse_unary()?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        if self.eat(&Token::LParen) {
            let inner = self.parse_or()?;
            if !self.eat(&Token::RParen) {
                return Err("The search is missing a closing parenthesis.".into());
            }
            return Ok(inner);
        }
        match self.bump() {
            Some(Token::Word(word)) => Ok(Expr::Word(word)),
            Some(Token::Phrase(phrase)) => Ok(Expr::Phrase(phrase)),
            Some(Token::Tag(tag)) => Ok(Expr::Tag(tag)),
            Some(Token::RParen) => Err("The search has an extra closing parenthesis.".into()),
            Some(_) => Err("The search has an operator with nothing after it.".into()),
            None => Err("The search has an operator with nothing after it.".into()),
        }
    }

    fn starts_primary(&self) -> bool {
        matches!(
            self.tokens.get(self.index),
            Some(
                Token::Word(_)
                    | Token::Phrase(_)
                    | Token::Tag(_)
                    | Token::Not
                    | Token::Minus
                    | Token::LParen
            )
        )
    }

    fn eat(&mut self, expected: &Token) -> bool {
        match self.tokens.get(self.index) {
            Some(token) if token == expected => {
                self.index += 1;
                true
            }
            _ => false,
        }
    }

    fn bump(&mut self) -> Option<Token> {
        if self.index >= self.tokens.len() {
            return None;
        }
        let token = self.tokens[self.index].clone();
        self.index += 1;
        Some(token)
    }
}

fn group(kind: fn(Vec<Expr>) -> Expr, items: Vec<Expr>) -> Expr {
    if items.len() == 1 {
        items.into_iter().next().unwrap()
    } else {
        kind(items)
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut index = 0;
    let mut tokens = Vec::new();
    while index < chars.len() {
        let character = chars[index];
        if character.is_whitespace() {
            index += 1;
            continue;
        }
        if character == '(' {
            tokens.push(Token::LParen);
            index += 1;
            continue;
        }
        if character == ')' {
            tokens.push(Token::RParen);
            index += 1;
            continue;
        }
        if character == '-'
            && chars
                .get(index + 1)
                .is_some_and(|next| !next.is_whitespace())
        {
            tokens.push(Token::Minus);
            index += 1;
            continue;
        }
        if character == '"' {
            let phrase = read_quoted(&chars, &mut index, false)?;
            if phrase.is_empty() {
                return Err("A quote needs words.".into());
            }
            tokens.push(Token::Phrase(phrase));
            continue;
        }
        if character == '#' {
            index += 1;
            if chars.get(index) == Some(&'"') {
                let tag = read_quoted(&chars, &mut index, true)?;
                if tag.is_empty() {
                    return Err("A # needs a tag name.".into());
                }
                tokens.push(Token::Tag(tag));
                continue;
            }
            let tag = read_tag(&chars, &mut index);
            if tag.is_empty() {
                return Err("A # needs a tag name.".into());
            }
            tokens.push(Token::Tag(tag));
            continue;
        }
        let word = read_word(&chars, &mut index);
        if word.is_empty() {
            index += 1;
            continue;
        }
        tokens.push(match word.to_ascii_lowercase().as_str() {
            "and" => Token::And,
            "or" => Token::Or,
            "not" => Token::Not,
            _ => Token::Word(word),
        });
    }
    Ok(tokens)
}

fn read_quoted(chars: &[char], index: &mut usize, tag: bool) -> Result<String, String> {
    if chars.get(*index) != Some(&'"') {
        return Err("The search has an unfinished quote.".into());
    }
    *index += 1;
    let mut phrase = String::new();
    while *index < chars.len() {
        let character = chars[*index];
        *index += 1;
        if character == '"' {
            return Ok(if tag {
                sanitize_tag(&phrase)
            } else {
                sanitize_phrase(&phrase)
            });
        }
        if character == '\\' && *index < chars.len() {
            phrase.push(chars[*index]);
            *index += 1;
            continue;
        }
        phrase.push(character);
    }
    Err("The search has an unfinished quote.".into())
}

fn read_word(chars: &[char], index: &mut usize) -> String {
    let start = *index;
    while *index < chars.len() {
        let character = chars[*index];
        if character.is_alphanumeric() || character == '_' || character == '-' || character == '\''
        {
            *index += 1;
        } else {
            break;
        }
    }
    sanitize_word(&chars[start..*index].iter().collect::<String>())
}

fn sanitize_word(word: &str) -> String {
    word.chars()
        .filter(|character| character.is_alphanumeric() || *character == '_' || *character == '-')
        .collect()
}

fn read_tag(chars: &[char], index: &mut usize) -> String {
    let start = *index;
    while *index < chars.len() {
        let character = chars[*index];
        if character.is_alphanumeric() || character == '_' || character == '-' || character == '/' {
            *index += 1;
        } else {
            break;
        }
    }
    sanitize_tag(&chars[start..*index].iter().collect::<String>())
}

fn sanitize_tag(raw: &str) -> String {
    raw.split('/')
        .map(|part| {
            part.split_whitespace()
                .map(sanitize_word)
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn sanitize_phrase(phrase: &str) -> String {
    phrase
        .split_whitespace()
        .map(sanitize_word)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_symbol_queries() {
        assert!(matches!(compile("   ").unwrap(), TextQuery::Empty));
        assert!(matches!(compile("***").unwrap(), TextQuery::MatchNone));
    }

    #[test]
    fn parses_boolean_hashtags_and_phrases() {
        let parsed = compile(r#"forge OR "quiet room" AND #filming NOT #chill"#).unwrap();
        let TextQuery::Sql { sql, values } = parsed else {
            panic!("expected sql");
        };
        assert!(sql.contains(" OR "));
        assert!(sql.contains(" AND "));
        assert!(sql.contains("NOT ("));
        assert!(sql.contains("world_tags"));
        assert!(values
            .iter()
            .any(|value| matches!(value, Value::Text(text) if text == "filming")));
        assert!(values
            .iter()
            .any(|value| matches!(value, Value::Text(text) if text == "chill")));
        assert!(values
            .iter()
            .any(|value| matches!(value, Value::Text(text) if text.contains("quiet room"))));
        let nested = compile("#Vibe/Dark").unwrap();
        let TextQuery::Sql { values, .. } = nested else {
            panic!("expected sql");
        };
        assert!(values
            .iter()
            .any(|value| matches!(value, Value::Text(text) if text == "Vibe/Dark")));
    }

    #[test]
    fn rejects_unbalanced_parentheses() {
        assert!(compile("(forge").is_err());
        assert!(compile("forge)").is_err());
        assert!(compile("#").is_err());
    }

    #[test]
    fn fuzzy_terms_include_a_transposition() {
        let terms = fuzzy_terms("forge");
        assert!(terms.iter().any(|term| term == "fogre"));
        assert!(terms.iter().any(|term| term == "forge"));
    }
}
