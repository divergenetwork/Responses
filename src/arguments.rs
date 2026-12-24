//! The arguments a tool of this image is made with: the `arguments` of
//! its template.

use serde::{Deserialize, Serialize};

// Every member is stated here and nowhere else: `--schema` prints this
// type's JSON Schema, which is the `schema` of the image's
// `.diverge/DIVERGE.md`, and `/register` reads the arguments as this
// type. An unknown member is refused, so a misspelled setting is never
// silently ignored.

/// Responses takes no arguments: `{}`. Any member is refused.
//
// That there are none is what lets an asker name an agent's Responses
// without being told anything: every agent given this image the same
// way has one tool template, and each agent's Responses is that
// template's tool of that agent's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arguments {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_are_read() {
        assert_eq!(serde_json::from_str::<Arguments>("{}").expect("no member is required"), Arguments {});
        // Whose requests are heard is a call's to say, and no argument.
        for member in [r#"{"senders":"any"}"#, r#"{"listening":true}"#] {
            assert!(serde_json::from_str::<Arguments>(member).is_err(), "{member}");
        }
    }
}
