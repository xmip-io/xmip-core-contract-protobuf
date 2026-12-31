#![forbid(unsafe_code)]
// A Party's Stream is read here, so no count or index taken from it wraps or
// panics; the tests' own made-up input is left to them.
#![cfg_attr(
    not(test),
    warn(clippy::arithmetic_side_effects, clippy::indexing_slicing)
)]

//! The Protocol Buffers content contract — a technology of
//! `xmip-core-contract`.
//!
//! Two claims, decided 2026-09-07 (ADR-0042): **well-formedness is a given**
//! and **conformance is a given once a contract is named**.
//!
//! Well-formed here is *sound wire format*: every tag a field number and a
//! wire type that exists, every value as long as its wire type says, no
//! byte over. That is all the bytes can say on their own — protobuf carries
//! no schema — and it is what separates a message from a file that is not
//! one.
//!
//! Conformance is the *message type*: a Location that names this contract
//! with `orders.proto#shop.v1.Order` bound has every Stream walked as that
//! message — each known field's wire type the schema's, every string UTF-8,
//! every embedded message walked as its own type, every map entry a key and
//! a value, unknown fields skipped as the format requires. Imports are not
//! followed: a field of an imported type is length-delimited and not looked
//! into. Following them is the factory's next layer.
//!
//! **Built with its `declaration` feature alone** the crate is
//! [`declaration`].

#[cfg(feature = "declaration")]
pub mod declaration;

#[cfg(feature = "default")]
pub mod proto;
#[cfg(feature = "default")]
pub mod wire;

#[cfg(feature = "default")]
use contract::place::Place;
#[cfg(feature = "default")]
use contract::{
    Contract, ContractDescriptor, ContractError, ContractFactory, ContractId, ValidationIssue,
    ValidationResult,
};
#[cfg(feature = "default")]
pub use proto::File;
#[cfg(feature = "default")]
use stream::BaseStream;
#[cfg(feature = "default")]
use xcore::settings::Settings;

/// The protobuf contract, bare or bound to a message type.
#[cfg(feature = "default")]
#[derive(Debug)]
pub struct Protobuf {
    descriptor: ContractDescriptor,
    bound: Option<(File, String)>,
}

#[cfg(feature = "default")]
impl Protobuf {
    /// Sound wire format, of any message.
    #[must_use]
    pub fn new() -> Self {
        Self {
            descriptor: descriptor("protobuf".to_string()),
            bound: None,
        }
    }

    /// Every Stream a `message` of `file`: `message` as its full name, or
    /// as named inside the file's package.
    ///
    /// # Errors
    /// A message `file` does not define.
    pub fn of(file: File, message: &str) -> Result<Self, ContractError> {
        let full_name = if file.messages.contains_key(message) {
            message.to_string()
        } else {
            let qualified = format!("{}.{message}", file.package);
            if !file.messages.contains_key(&qualified) {
                return Err(ContractError::new(format!(
                    "the file does not define message {message}"
                )));
            }
            qualified
        };
        Ok(Self {
            descriptor: descriptor(format!("protobuf:{full_name}")),
            bound: Some((file, full_name)),
        })
    }

    /// Whether a message type is bound.
    #[must_use]
    pub fn is_bound(&self) -> bool {
        self.bound.is_some()
    }
}

#[cfg(feature = "default")]
impl Default for Protobuf {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "default")]
fn descriptor(id: String) -> ContractDescriptor {
    ContractDescriptor {
        id: ContractId(id),
        version: "1".to_string(),
        representation: codec::mime::PROTOBUF.to_string(),
    }
}

#[cfg(feature = "default")]
impl Contract for Protobuf {
    fn descriptor(&self) -> &ContractDescriptor {
        &self.descriptor
    }

    /// Wire format has no magic; the media type is the only mark it carries.
    fn identify(&self, stream: &BaseStream) -> Result<bool, ContractError> {
        Ok(stream
            .media_type()
            .map(contract::media::essence)
            .is_some_and(|essence| {
                essence.eq_ignore_ascii_case(codec::mime::PROTOBUF)
                    || essence.eq_ignore_ascii_case(codec::mime::X_PROTOBUF)
                    || essence.eq_ignore_ascii_case(codec::mime::GOOGLE_PROTOBUF)
            }))
    }

    fn validate(&self, stream: &BaseStream) -> Result<ValidationResult, ContractError> {
        let outcome = match &self.bound {
            Some((file, name)) => match file.messages.get(name) {
                Some(message) => {
                    wire::walk(stream.load()?, message, file, &Place::Root.field(name))
                }
                None => Err(ContractError::new(format!(
                    "the schema lost message {name}"
                ))),
            },
            None => wire::walk_bare(stream.load()?),
        };
        Ok(match outcome {
            Ok(()) => ValidationResult::of(Vec::new()),
            Err(error) => {
                // A bound walk says where it stopped last: ` at <path>`.
                let mut message = error.message;
                let path = match message.rsplit_once(" at ") {
                    Some((before, path)) if self.bound.is_some() => {
                        let (cut, path) = (before.len(), path.to_string());
                        message.truncate(cut);
                        Some(path)
                    }
                    _ => None,
                };
                ValidationResult::of(vec![ValidationIssue::new("malformed", message, path)])
            }
        })
    }
}

/// Loads the contract a Location names: an empty reference is the bare
/// contract, anything else `path/to/file.proto#package.Message`.
#[cfg(feature = "default")]
#[derive(Debug)]
pub struct ProtobufFactory;

#[cfg(feature = "default")]
impl ContractFactory for ProtobufFactory {
    fn technology(&self) -> &'static str {
        declaration::NAME
    }

    fn settings(&self) -> &'static Settings {
        declaration::SETTINGS
    }

    fn load(&self, reference: &str) -> Result<Box<dyn Contract>, ContractError> {
        let reference = reference.trim();
        if reference.is_empty() {
            return Ok(Box::new(Protobuf::new()));
        }
        let Some((path, message)) = reference.split_once('#') else {
            return Err(ContractError::new(format!(
                "{reference:?} is not file.proto#package.Message"
            )));
        };
        let text = std::fs::read_to_string(path)
            .map_err(|error| ContractError::new(format!("cannot read {path}: {error}")))?;
        let file = File::parse(&text)
            .map_err(|error| ContractError::new(format!("{path} is not a proto file: {error}")))?;
        Ok(Box::new(Protobuf::of(file, message)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::tests::ORDER;
    use codec::varint;
    use message::protobuf::{WireType, encode_delimited, encode_tag};
    use stream::XmipStream;
    use xcore::XmipStreamId;

    fn order() -> Vec<u8> {
        let mut out = encode_tag(1, WireType::Varint);
        out.extend(varint::encode(4711));
        out.extend(encode_delimited(2, b"party-x"));
        let mut line = encode_delimited(1, b"X001");
        line.extend(encode_tag(2, WireType::Varint));
        line.push(2);
        out.extend(encode_delimited(3, &line));
        out
    }

    fn stream(bytes: Vec<u8>, media_type: Option<&str>) -> XmipStream {
        XmipStream::new(
            XmipStreamId::new(1),
            bytes,
            media_type.map(xcore::Word::given),
        )
    }

    const SCHEMA: &str = "the order schema should parse";
    const JUDGED: &str = "the bytes should be judged";

    #[test]
    fn sound_wire_format_holds_bare_and_bound() {
        let bare = Protobuf::new();
        assert!(
            bare.identify(&stream(vec![], Some(codec::mime::X_PROTOBUF)))
                .expect("a typed Stream should be looked at")
        );
        assert!(
            !bare
                .identify(&stream(order(), None))
                .expect("bytes should be looked at")
        );
        assert!(bare.validate(&stream(order(), None)).expect(JUDGED).valid);
        assert!(bare.validate(&stream(vec![], None)).expect(JUDGED).valid);
        let file = File::parse(ORDER).expect(SCHEMA);
        let bound = Protobuf::of(file, "Order").expect("Order should be bound by its short name");
        assert!(bound.is_bound());
        assert_eq!(bound.descriptor().id.0, "protobuf:shop.v1.Order");
        assert!(bound.validate(&stream(order(), None)).expect(JUDGED).valid);
        assert!(Protobuf::of(File::parse(ORDER).expect(SCHEMA), "Nope").is_err());
    }

    #[test]
    fn a_departure_is_named_with_its_path() {
        let file = File::parse(ORDER).expect(SCHEMA);
        let bound =
            Protobuf::of(file, "shop.v1.Order").expect("Order should be bound by its full name");
        let mut bad = order();
        bad[0] = encode_tag(2, WireType::Varint)[0]; // customer as a varint
        let result = bound.validate(&stream(bad, None)).expect(JUDGED);
        assert!(!result.valid);
        assert_eq!(result.issues[0].code, "malformed");
        assert_eq!(
            result.issues[0].path.as_deref(),
            Some("shop.v1.Order.customer")
        );
        let result = Protobuf::new()
            .validate(&stream(vec![0x80], None))
            .expect(JUDGED);
        assert!(!result.valid);
        assert!(result.issues[0].path.is_none());
    }

    #[test]
    fn the_factory_reads_a_file_and_names_a_message() {
        let dir = file::temporary::Folder::new("protobuf");
        let path = dir.join("orders.proto");
        std::fs::write(&path, ORDER).expect("the schema file should be written");
        let reference = format!(
            "{}#shop.v1.Order",
            path.to_str().expect("the temporary path should be UTF-8")
        );
        let loaded = ProtobufFactory
            .load(&reference)
            .expect("a schema file and a message should load");
        assert_eq!(loaded.descriptor().id.0, "protobuf:shop.v1.Order");
        assert!(loaded.validate(&stream(order(), None)).expect(JUDGED).valid);
        assert!(ProtobufFactory.load("orders.proto").is_err(), "no #");
        assert!(ProtobufFactory.load("/no/such.proto#A").is_err());
        assert!(
            !ProtobufFactory
                .load(" ")
                .expect("a blank reference should load the bare contract")
                .descriptor()
                .id
                .0
                .contains(':')
        );
    }

    #[test]
    fn protobuf_declares_its_settings_and_reads_through_them() {
        use declaration::SETTINGS;
        use xcore::settings::{Applies, given};
        SETTINGS.assert_sound();
        assert!(ProtobufFactory.open(Applies::Both, &[]).is_ok(), "bare");
        let unread = ProtobufFactory
            .open(
                Applies::Receive,
                &[given("reference", "/no/such/orders.proto#shop.Order")],
            )
            .err()
            .expect("an unread file should be refused");
        assert!(
            unread.message.contains("/no/such/orders.proto"),
            "{}",
            unread.message
        );
        let refused = ProtobufFactory
            .open(Applies::Send, &[given("unheard_of", "x")])
            .err()
            .expect("an unknown setting should be refused");
        assert!(
            refused.message.contains("unheard_of"),
            "{}",
            refused.message
        );
    }
}
