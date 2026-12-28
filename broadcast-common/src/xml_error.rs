//! Error text the XML readers hand to callers and logs.
//!
//! quick-xml's own `Error::fmt` no longer describes the fault: it prints only
//! `ill-formed XML`, `syntax error` or `undecodable XML`. The description a
//! caller sees is this crate's, one arm per fault, computed from the
//! quick-xml error variant, in the wording quick-xml 0.42 and earlier used.

use alloc::format;
use alloc::string::{String, ToString};

use quick_xml::Error;
use quick_xml::errors::{IllFormedError, SyntaxError};

/// One sentence naming the quick-xml reader fault `error` reports.
#[must_use]
pub fn describe_reader(error: &Error) -> String {
    describe(error)
}

fn describe(error: &Error) -> String {
    match error {
        Error::Io(e) => format!("I/O error: {e}"),
        Error::Syntax(e) => format!("syntax error: {}", syntax(*e)),
        Error::IllFormed(e) => format!("ill-formed document: {}", ill_formed(e)),
        Error::InvalidAttr(e) => format!("error while parsing attribute: {e}"),
        Error::Encoding(e) => e.to_string(),
        Error::Escape(e) => e.to_string(),
        Error::Namespace(e) => e.to_string(),
    }
}

/// The label a write refusal carries when quick-xml's writer refuses it.
#[must_use]
pub fn describe_write(error: &std::io::Error) -> String {
    format!("I/O error: {error}")
}

const fn syntax(e: SyntaxError) -> &'static str {
    match e {
        SyntaxError::InvalidBangMarkup => "unknown or missed symbol in markup",
        SyntaxError::UnclosedPI => "processing instruction not closed",
        SyntaxError::UnclosedXmlDecl => "XML declaration not closed",
        SyntaxError::UnclosedComment => "comment not closed",
        SyntaxError::UnclosedDoctype => "DOCTYPE not closed",
        SyntaxError::UnclosedCData => "CDATA not closed",
        SyntaxError::UnclosedTag => "tag not closed",
        SyntaxError::UnclosedSingleQuotedAttributeValue => {
            "attribute value not closed, single quote missing"
        }
        SyntaxError::UnclosedDoubleQuotedAttributeValue => {
            "attribute value not closed, double quote missing"
        }
    }
}

fn ill_formed(e: &IllFormedError) -> String {
    match e {
        IllFormedError::MissingDeclVersion(None) => {
            String::from("an XML declaration does not contain `version` attribute")
        }
        IllFormedError::MissingDeclVersion(Some(attr)) => format!(
            "an XML declaration must start with `version` attribute, but in starts with `{attr}`"
        ),
        IllFormedError::UnknownVersion => {
            String::from("unknown XML version: either 1.0 or 1.1 is expected")
        }
        IllFormedError::MissingDoctypeName => {
            String::from("the DOCTYPE declaration has no document type name")
        }
        IllFormedError::MissingEndTag(tag) => {
            format!("start tag not closed: `</{tag}>` not found before end of input")
        }
        IllFormedError::UnmatchedEndTag(tag) => {
            format!("close tag `</{tag}>` does not match any open tag")
        }
        IllFormedError::MismatchedEndTag { expected, found } => {
            format!("expected `</{expected}>`, but `</{found}>` was found")
        }
        IllFormedError::DoubleHyphenInComment => {
            String::from("forbidden string `--` was found in a comment")
        }
        IllFormedError::UnclosedReference => {
            String::from("entity or character reference not closed")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatched_end_tag_names_both_tags() {
        let error = Error::IllFormed(IllFormedError::MismatchedEndTag {
            expected: String::from("a"),
            found: String::from("Root"),
        });
        assert_eq!(
            describe_reader(&error),
            "ill-formed document: expected `</a>`, but `</Root>` was found"
        );
    }

    #[test]
    fn unmatched_end_tag_and_missing_end_tag() {
        assert_eq!(
            describe_reader(&Error::IllFormed(IllFormedError::UnmatchedEndTag(
                String::from("a")
            ))),
            "ill-formed document: close tag `</a>` does not match any open tag"
        );
        assert_eq!(
            describe_reader(&Error::IllFormed(IllFormedError::MissingEndTag(
                String::from("a")
            ))),
            "ill-formed document: start tag not closed: `</a>` not found before end of input"
        );
    }

    #[test]
    fn syntax_errors_keep_their_prefix() {
        assert_eq!(
            describe_reader(&Error::Syntax(SyntaxError::UnclosedTag)),
            "syntax error: tag not closed"
        );
        assert_eq!(
            describe_reader(&Error::Syntax(
                SyntaxError::UnclosedDoubleQuotedAttributeValue
            )),
            "syntax error: attribute value not closed, double quote missing"
        );
    }

    #[test]
    fn write_errors_name_the_io_fault() {
        let error = std::io::Error::new(std::io::ErrorKind::Other, "disk full");
        assert_eq!(describe_write(&error), "I/O error: disk full");
    }
}
