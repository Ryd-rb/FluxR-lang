use rusqlite::{
    Connection,
    hooks::{AuthAction, AuthContext, Authorization},
};

/// Sole owner of the private app connection's authorizer. The ordinary policy
/// is SQLite's default. Hold the guard across prepare, reprepare and stepping,
/// then restore that policy before executing any host-owned savepoint SQL.
pub(super) struct ReadPolicy<'a>(&'a Connection);

impl<'a> ReadPolicy<'a> {
    pub(super) fn enter(db: &'a Connection) -> Self {
        db.authorizer(Some(authorize));
        Self(db)
    }
}

impl Drop for ReadPolicy<'_> {
    fn drop(&mut self) {
        self.0
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    }
}

fn authorize(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        AuthAction::Function { function_name } if read_function(function_name) => {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }
}

fn read_function(name: &str) -> bool {
    // Include the four read-only scalar functions registered by open_database.
    // A new extension or application function requires explicit review.
    matches!(
        name.to_ascii_lowercase().as_str(),
        "abs"
            | "avg"
            | "coalesce"
            | "concat"
            | "concat_ws"
            | "count"
            | "date"
            | "datetime"
            | "dense_rank"
            | "first_value"
            | "format"
            | "glob"
            | "group_concat"
            | "hex"
            | "ifnull"
            | "iif"
            | "instr"
            | "json"
            | "json_array"
            | "json_array_length"
            | "json_extract"
            | "json_group_array"
            | "json_group_object"
            | "json_insert"
            | "json_object"
            | "json_patch"
            | "json_quote"
            | "json_remove"
            | "json_replace"
            | "json_set"
            | "json_type"
            | "json_valid"
            | "julianday"
            | "lag"
            | "last_value"
            | "lead"
            | "length"
            | "like"
            | "likelihood"
            | "likely"
            | "lower"
            | "ltrim"
            | "max"
            | "min"
            | "nullif"
            | "octet_length"
            | "printf"
            | "quote"
            | "rank"
            | "replace"
            | "round"
            | "row_number"
            | "rtrim"
            | "sign"
            | "strftime"
            | "string_agg"
            | "substr"
            | "substring"
            | "sum"
            | "time"
            | "total"
            | "trim"
            | "typeof"
            | "unicode"
            | "unixepoch"
            | "unlikely"
            | "upper"
            | "->"
            | "->>"
            | "single_line"
            | "unicode_fold"
            | "unicode_words"
            | "base64_json_sizes"
    )
}
