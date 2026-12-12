use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counter(pub u64);
impl Serialize for Counter {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for Counter {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.is_empty()
            || (text.len() > 1 && text.starts_with('0'))
            || !text.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(serde::de::Error::custom(
                "counter must be a canonical decimal string",
            ));
        }
        text.parse().map(Self).map_err(serde::de::Error::custom)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    pub source_sha256: String,
    pub epoch: Counter,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub protocol: String,
    pub id: Counter,
    pub base: Base,
    pub command: Command,
}

fn brief_default() -> bool {
    true
}
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    Behavior {
        query: BehaviorQuery,
        #[serde(default)]
        brief: bool,
        #[serde(default)]
        cursor: Option<BehaviorCursor>,
        #[serde(default)]
        limits: BehaviorLimits,
    },
    Inspect {
        #[serde(default)]
        declaration: Option<DeclarationKey>,
        #[serde(default = "brief_default")]
        brief: bool,
    },
    Draft {
        declaration: DeclarationKey,
    },
    Context {
        draft: String,
        generation: Counter,
        #[serde(default = "brief_default")]
        brief: bool,
    },
    Expand {
        draft: String,
        generation: Counter,
        selection: ContextSelection,
    },
    Complete {
        draft: String,
        generation: Counter,
        request: CompletionRequest,
    },
    Suggest {
        draft: String,
        generation: Counter,
        request: CompletionRequest,
    },
    Edit {
        draft: String,
        generation: Counter,
        edit: StructureEdit,
    },
    Check {
        draft: String,
        generation: Counter,
    },
    Preview {
        draft: String,
        generation: Counter,
    },
    Publish {
        draft: String,
        generation: Counter,
    },
    Drop {
        draft: String,
        generation: Counter,
    },
}
impl Command {
    pub fn draft_pin(&self) -> Option<(&str, Counter)> {
        match self {
            Self::Inspect { .. } | Self::Draft { .. } | Self::Behavior { .. } => None,
            Self::Context {
                draft, generation, ..
            }
            | Self::Expand {
                draft, generation, ..
            }
            | Self::Complete {
                draft, generation, ..
            }
            | Self::Suggest {
                draft, generation, ..
            }
            | Self::Edit {
                draft, generation, ..
            }
            | Self::Check { draft, generation }
            | Self::Preview { draft, generation }
            | Self::Publish { draft, generation }
            | Self::Drop { draft, generation } => Some((draft, *generation)),
        }
    }
}

/// Shared current-source structural wire operations, preserving the offline CLI.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructureEdit {
    Node(String, String),
    Insert(usize, usize, String),
    Delete(usize, usize),
    Block(usize, Vec<String>),
    Body(String),
    Implementation(String),
}
impl StructureEdit {
    pub fn apply(
        &self,
        draft: &CurrentDraft,
        context: &CurrentContext,
        cancel: &Cancellation,
    ) -> std::result::Result<CurrentDraft, EditFailure> {
        match self {
            Self::Node(before, after) => draft.replace_node(context, before, after, cancel),
            Self::Insert(block, position, statement) => {
                draft.insert_statement(context, *block, *position, statement, cancel)
            }
            Self::Delete(block, position) => {
                draft.delete_statement(context, *block, *position, cancel)
            }
            Self::Block(block, statements) => {
                draft.replace_block(context, *block, statements, cancel)
            }
            Self::Body(tail) => draft.replace_body(context, tail, cancel),
            Self::Implementation(tail) => draft.replace_implementation(context, tail, cancel),
        }
    }
}
