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
    #[serde(default)]
    pub base: Option<Base>,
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
    DraftHandle {
        declaration: DeclarationKey,
    },
    BindHandle {
        draft: String,
        generation: Counter,
    },
    RefreshHandle {
        draft: String,
        generation: Counter,
        handle: String,
    },
    Handle {
        handle: String,
        action: HandleAction,
        #[serde(default, rename = "continue")]
        advance: bool,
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
            Self::Inspect { .. }
            | Self::Draft { .. }
            | Self::DraftHandle { .. }
            | Self::Behavior { .. }
            | Self::Handle { .. } => None,
            Self::BindHandle { draft, generation }
            | Self::RefreshHandle {
                draft, generation, ..
            }
            | Self::Context {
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

/// A selector-free spelling of the same checked draft operations. A handle is
/// only a lookup: opaque host client authority is still required on every call.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum HandleAction {
    Context {
        #[serde(default = "brief_default")]
        brief: bool,
    },
    Expand {
        selection: ContextSelection,
    },
    Complete {
        request: CompletionRequest,
    },
    Suggest {
        request: CompletionRequest,
    },
    Edit {
        edit: StructureEdit,
    },
    Check {},
    Preview {},
    Publish {},
    Drop {},
    Revoke {},
}
impl HandleAction {
    pub fn into_command(self, draft: String, generation: Counter) -> Command {
        match self {
            Self::Context { brief } => Command::Context {
                draft,
                generation,
                brief,
            },
            Self::Expand { selection } => Command::Expand {
                draft,
                generation,
                selection,
            },
            Self::Complete { request } => Command::Complete {
                draft,
                generation,
                request,
            },
            Self::Suggest { request } => Command::Suggest {
                draft,
                generation,
                request,
            },
            Self::Edit { edit } => Command::Edit {
                draft,
                generation,
                edit,
            },
            Self::Check {} => Command::Check { draft, generation },
            Self::Preview {} => Command::Preview { draft, generation },
            Self::Publish {} => Command::Publish { draft, generation },
            Self::Drop {} => Command::Drop { draft, generation },
            Self::Revoke {} => unreachable!("revoke is resolved before draft dispatch"),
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
