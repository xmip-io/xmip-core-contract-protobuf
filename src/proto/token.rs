//! The tokens of a `.proto` file.

use codec::char_reader::CharReader;
use contract::ContractError;

/// Names, numbers, strings and the punctuation that matters, comments gone,
/// each a view of `text`. Whitespace is any Unicode whitespace; a string
/// keeps its quotes.
pub(super) fn tokenize(text: &str) -> Result<Vec<&str>, ContractError> {
    let mut reader = CharReader::new(text);
    let mut tokens = Vec::new();
    while let Some(c) = reader.peek() {
        if reader.skip_whitespace() {
            continue;
        }
        if reader.eat_str("//") {
            reader.take_while(|c| c != '\n');
        } else if reader.eat_str("/*") {
            if !reader.skip_past("*/") {
                return Err(ContractError::new("a comment that never closes"));
            }
        } else if c == '"' || c == '\'' {
            let start = reader.offset();
            reader.bump();
            loop {
                match reader.bump() {
                    Some('\\') => {
                        reader.bump();
                    }
                    Some(close) if close == c => break,
                    Some(_) => {}
                    None => return Err(ContractError::new("a string that never closes")),
                }
            }
            tokens.push(reader.since(start));
        } else if c == '_' || c == '.' || c.is_alphanumeric() || c == '-' {
            tokens.push(
                reader.take_while(|c| c == '_' || c == '.' || c == '-' || c.is_alphanumeric()),
            );
        } else {
            let start = reader.offset();
            reader.bump();
            tokens.push(reader.since(start));
        }
    }
    Ok(tokens)
}
