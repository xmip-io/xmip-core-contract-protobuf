//! A `.proto` file read into its messages: proto3, and the proto2 that
//! reads the same — packages, nested messages, enums, `oneof`, `map`,
//! `repeated`, `optional`, `reserved`, `option`, `import`.
//!
//! Imports are recorded and not followed: a type the file does not define
//! is [`Kind::Opaque`], a length-delimited field of any content. Following
//! an import needs a file system and a search path, which is the factory's
//! next layer, not the parser's.

use codec::char_reader::CharReader;
use contract::ContractError;
use std::collections::HashMap;

/// What a field's bytes are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `int32`, `int64`, `uint32`, `uint64`, `sint32`, `sint64`, `bool`,
    /// and an enum: wire type 0.
    Varint,
    /// `fixed64`, `sfixed64`, `double`: wire type 1.
    Fixed64,
    /// `fixed32`, `sfixed32`, `float`: wire type 5.
    Fixed32,
    /// `string`: wire type 2, UTF-8.
    Text,
    /// `bytes`: wire type 2, anything.
    Bytes,
    /// An embedded message, by full name: wire type 2, decoded.
    Message(String),
    /// A `map<K, V>`: wire type 2, each entry a message of fields 1 and 2.
    Map(Box<Kind>, Box<Kind>),
    /// A type this file does not define: wire type 2, not looked into.
    Opaque,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub kind: Kind,
    pub repeated: bool,
}

/// One message: its fields by number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub fields: HashMap<u32, Field>,
}

/// A parsed file: its package, and every message by full name.
#[derive(Clone, Debug, Default)]
pub struct File {
    pub package: String,
    pub messages: HashMap<String, Message>,
    pub imports: Vec<String>,
    enums: Vec<String>,
}

impl File {
    /// Read `text`.
    ///
    /// # Errors
    /// Not a proto file: a statement the language does not have, a field
    /// without a number, a brace that does not close.
    pub fn parse(text: &str) -> Result<Self, ContractError> {
        let tokens = tokenize(text)?;
        let mut parser = Parser {
            tokens,
            at: 0,
            file: Self::default(),
            pending: Vec::new(),
        };
        while !parser.done() {
            parser.statement(&[])?;
        }
        let mut file = parser.file;
        // Type names were kept as written; resolve them now that every
        // message and enum is known.
        for (message, number, scope, written) in parser.pending {
            let kind = file.resolve(&scope, written);
            if let Some(field) = file
                .messages
                .get_mut(&message)
                .and_then(|m| m.fields.get_mut(&number))
            {
                field.kind = match std::mem::replace(&mut field.kind, Kind::Opaque) {
                    Kind::Map(key, _) => Kind::Map(key, Box::new(kind)),
                    _ => kind,
                };
            }
        }
        Ok(file)
    }

    /// The message `full_name`, or `None`.
    #[must_use]
    pub fn message(&self, full_name: &str) -> Option<&Message> {
        self.messages
            .get(full_name)
            .or_else(|| self.messages.get(&format!("{}.{full_name}", self.package)))
    }

    /// `written` as seen from inside `scope` (the enclosing message names):
    /// a scalar, a known message or enum in the nearest scope, else opaque.
    fn resolve(&self, scope: &[&str], written: &str) -> Kind {
        if let Some(scalar) = scalar(written) {
            return scalar;
        }
        let written = written.trim_start_matches('.');
        // Nearest scope first, the bare name last: each candidate is written
        // into one buffer and looked up before the next is.
        let mut candidate = String::new();
        for depth in (0..=scope.len()).rev() {
            let enclosing = scope.get(..depth).unwrap_or_default();
            full_name_into(&mut candidate, &self.package, enclosing, written);
            if let Some(kind) = self.kind_named(&candidate) {
                return kind;
            }
        }
        self.kind_named(written).unwrap_or(Kind::Opaque)
    }

    /// What the message or enum `name` is, where the file defines one.
    fn kind_named(&self, name: &str) -> Option<Kind> {
        if self.messages.contains_key(name) {
            return Some(Kind::Message(name.to_string()));
        }
        self.enums
            .iter()
            .any(|known| known == name)
            .then_some(Kind::Varint)
    }
}

fn scalar(name: &str) -> Option<Kind> {
    Some(match name {
        "int32" | "int64" | "uint32" | "uint64" | "sint32" | "sint64" | "bool" => Kind::Varint,
        "fixed64" | "sfixed64" | "double" => Kind::Fixed64,
        "fixed32" | "sfixed32" | "float" => Kind::Fixed32,
        "string" => Kind::Text,
        "bytes" => Kind::Bytes,
        _ => return None,
    })
}

/// The parser over the file's tokens, each a view of its text.
struct Parser<'a> {
    tokens: Vec<&'a str>,
    at: usize,
    file: File,
    /// Fields whose type is a name: message, number, scope, type as written.
    pending: Vec<(String, u32, Vec<&'a str>, &'a str)>,
}

impl<'a> Parser<'a> {
    fn done(&self) -> bool {
        self.at >= self.tokens.len()
    }

    fn peek(&self) -> &'a str {
        self.tokens.get(self.at).copied().unwrap_or_default()
    }

    fn take(&mut self) -> Result<&'a str, ContractError> {
        let token = self
            .tokens
            .get(self.at)
            .copied()
            .ok_or_else(|| ContractError::new("the file ends inside a definition"))?;
        self.skip(1);
        Ok(token)
    }

    /// Past the next `count` tokens.
    const fn skip(&mut self, count: usize) {
        self.at = self.at.saturating_add(count);
    }

    fn expect(&mut self, token: &str) -> Result<(), ContractError> {
        let found = self.take()?;
        (found == token)
            .ok_or_else(|| ContractError::new(format!("expected {token:?}, found {found:?}")))
    }

    /// Everything up to and including the next `;`.
    fn skip_statement(&mut self) -> Result<(), ContractError> {
        while self.take()? != ";" {}
        Ok(())
    }

    fn statement(&mut self, scope: &[&'a str]) -> Result<(), ContractError> {
        match self.take()? {
            "syntax" | "edition" | "option" | "reserved" | "extensions" => self.skip_statement(),
            "package" => {
                self.file.package = self.take()?.to_string();
                self.expect(";")
            }
            "import" => {
                let mut path = self.take()?;
                if path == "public" || path == "weak" {
                    path = self.take()?;
                }
                self.file.imports.push(path.trim_matches('"').to_string());
                self.expect(";")
            }
            "message" => self.message(scope),
            "enum" => {
                let name = self.take()?;
                self.file
                    .enums
                    .push(full_name(&self.file.package, scope, name));
                self.expect("{")?;
                let mut depth = 1usize;
                while depth > 0 {
                    match self.take()? {
                        "{" => depth = depth.saturating_add(1),
                        "}" => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                }
                Ok(())
            }
            ";" => Ok(()),
            other => Err(ContractError::new(format!(
                "{other:?} does not begin a statement"
            ))),
        }
    }

    fn message(&mut self, scope: &[&'a str]) -> Result<(), ContractError> {
        let name = self.take()?;
        let full = full_name(&self.file.package, scope, name);
        if self
            .file
            .messages
            .insert(full.clone(), Message::default())
            .is_some()
        {
            return Err(ContractError::new(format!("duplicate message {full}")));
        }
        let mut inner = scope.to_vec();
        inner.push(name);
        let mut field_names = std::collections::HashSet::new();
        self.expect("{")?;
        loop {
            match self.peek() {
                "}" => {
                    self.skip(1);
                    return Ok(());
                }
                "message" | "enum" | "option" | "reserved" | "extensions" => {
                    self.statement(&inner)?;
                }
                "oneof" => {
                    self.skip(2); // oneof and its name
                    self.expect("{")?;
                    while self.peek() != "}" {
                        if self.peek() == "option" {
                            self.skip(1);
                            self.skip_statement()?;
                        } else {
                            self.field(&full, &inner, &mut field_names, false)?;
                        }
                    }
                    self.skip(1);
                }
                "" => {
                    return Err(ContractError::new(format!("message {full} never closes")));
                }
                _ => self.field(&full, &inner, &mut field_names, true)?,
            }
        }
    }

    fn field(
        &mut self,
        message: &str,
        scope: &[&'a str],
        field_names: &mut std::collections::HashSet<&'a str>,
        labels: bool,
    ) -> Result<(), ContractError> {
        let mut repeated = false;
        let mut kind_token = self.take()?;
        if labels {
            while matches!(kind_token, "repeated" | "optional" | "required") {
                repeated = kind_token == "repeated";
                kind_token = self.take()?;
            }
        }
        let (kind, deferred) = if kind_token == "map" {
            self.expect("<")?;
            let key = self.take()?;
            self.expect(",")?;
            let value = self.take()?;
            self.expect(">")?;
            let key = scalar(key).unwrap_or(Kind::Varint);
            (
                Kind::Map(Box::new(key), Box::new(Kind::Opaque)),
                Some(value),
            )
        } else if let Some(scalar) = scalar(kind_token) {
            (scalar, None)
        } else {
            (Kind::Opaque, Some(kind_token))
        };
        let name = self.take()?;
        if !field_names.insert(name) {
            return Err(ContractError::new(format!(
                "duplicate field name in {message}"
            )));
        }
        self.expect("=")?;
        #[expect(
            clippy::map_err_ignore,
            reason = "empty, not digits or too large, the refusal is the same: no field number"
        )]
        let number: u32 = self
            .take()?
            .parse()
            .map_err(|_| ContractError::new(format!("field {name} of {message} has no number")))?;
        if self.peek() == "[" {
            while self.take()? != "]" {}
        }
        self.expect(";")?;
        if let Some(written) = deferred {
            self.pending
                .push((message.to_string(), number, scope.to_vec(), written));
        }
        let fields = &mut self
            .file
            .messages
            .entry(message.to_string())
            .or_default()
            .fields;
        if fields.contains_key(&number) {
            return Err(ContractError::new(format!(
                "duplicate field number in {message}"
            )));
        }
        fields.insert(
            number,
            Field {
                name: name.to_string(),
                kind,
                repeated,
            },
        );
        Ok(())
    }
}

/// `name` inside `scope` of `package`, dotted: `shop.v1.Order.Line`.
fn full_name(package: &str, scope: &[&str], name: &str) -> String {
    let mut full = String::new();
    full_name_into(&mut full, package, scope, name);
    full
}

/// [`full_name`] written into `out`, what it held before cleared.
fn full_name_into(out: &mut String, package: &str, scope: &[&str], name: &str) {
    out.clear();
    if !package.is_empty() {
        out.push_str(package);
        out.push('.');
    }
    for part in scope {
        out.push_str(part);
        out.push('.');
    }
    out.push_str(name);
}

/// Names, numbers, strings and the punctuation that matters, comments gone,
/// each a view of `text`. Whitespace is any Unicode whitespace; a string
/// keeps its quotes.
fn tokenize(text: &str) -> Result<Vec<&str>, ContractError> {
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const ORDER: &str = r#"
        syntax = "proto3";
        package shop.v1;
        import "google/protobuf/timestamp.proto";
        option java_package = "com.shop";

        /* the order */
        message Order {
            int64 id = 1;
            string customer = 2; // who
            repeated Line lines = 3;
            Status status = 4;
            map<string, bool> tags = 5;
            oneof note { string text = 6; bytes blob = 7; }
            google.protobuf.Timestamp placed = 8;
            Line.Price total = 9;
            reserved 10, 11;
            message Line {
                string sku = 1;
                int32 qty = 2 [deprecated = true];
                Price price = 3;
                message Price { double amount = 1; }
            }
        }
        enum Status { NEW = 0; PAID = 1; }
    "#;

    #[test]
    fn a_file_reads_into_its_messages_with_types_resolved() {
        let file = File::parse(ORDER).expect("the order schema should parse");
        assert_eq!(file.package, "shop.v1");
        assert_eq!(file.imports, ["google/protobuf/timestamp.proto"]);
        let order = file
            .message("shop.v1.Order")
            .expect("the file should define Order");
        assert_eq!(order.fields.len(), 9);
        assert_eq!(order.fields[&1].kind, Kind::Varint);
        assert_eq!(order.fields[&2].kind, Kind::Text);
        assert_eq!(
            order.fields[&3].kind,
            Kind::Message("shop.v1.Order.Line".into())
        );
        assert!(order.fields[&3].repeated);
        assert_eq!(order.fields[&4].kind, Kind::Varint, "an enum is a varint");
        assert_eq!(
            order.fields[&5].kind,
            Kind::Map(Box::new(Kind::Text), Box::new(Kind::Varint))
        );
        assert_eq!(order.fields[&7].kind, Kind::Bytes);
        assert_eq!(order.fields[&8].kind, Kind::Opaque, "an import is opaque");
        assert_eq!(
            order.fields[&9].kind,
            Kind::Message("shop.v1.Order.Line.Price".into())
        );
        let line = file
            .message("Order.Line")
            .expect("a message should be found by its name in the package");
        assert_eq!(
            line.fields[&3].kind,
            Kind::Message("shop.v1.Order.Line.Price".into())
        );
        assert_eq!(line.fields[&2].name, "qty");
    }

    #[test]
    fn what_is_not_a_proto_file_is_refused() {
        for duplicate in [
            "message A { string a = 1; int32 b = 1; }",
            "message A { string a = 1; int32 a = 2; }",
            "message A {} message A {}",
        ] {
            assert!(File::parse(duplicate).is_err(), "{duplicate}");
        }
        assert!(File::parse("message A { string x; }").is_err(), "no number");
        assert!(
            File::parse("message A { string x = 1;").is_err(),
            "unclosed"
        );
        assert!(File::parse("banana A {}").is_err(), "statement");
        assert!(File::parse("/* open").is_err(), "comment");
        assert!(File::parse("option x = \"open;").is_err(), "string");
        let empty =
            File::parse("syntax = \"proto3\";").expect("a file with no messages should parse");
        assert!(empty.messages.is_empty());
    }

    #[test]
    fn multibyte_whitespace_comments_and_strings_read_without_panic() {
        let text = "package\u{a0}shop;\u{3000}// é\nmessage\u{2003}Größe /* 名前 */ {\n\
                    string\u{a0}naïve = 1;\u{a0}}\noption x = \"Zoë\u{a0}\";";
        let file = File::parse(text).expect("text past ASCII should parse");
        assert_eq!(file.package, "shop");
        let message = file
            .message("shop.Größe")
            .expect("the file should define Größe");
        assert_eq!(message.fields[&1].name, "naïve");
        assert_eq!(message.fields[&1].kind, Kind::Text);
        assert!(File::parse("message A { string x = 1; } € ").is_err());
        assert!(File::parse("option x = \"öpen\u{a0}").is_err());
        assert!(File::parse("/* öpen\u{a0}").is_err());
    }
}
