//! Bounded, advisory expression examples over a retained checked source ticket.
use super::*;
use crate::structured::Expr;

const MAX_EXAMPLES: usize = 128;
const MAX_EXAMPLE_BYTES: usize = 4096;
const MAX_PROBE_SOURCE_BYTES: usize = 4 * 1024 * 1024;
const COMPLETION_PROFILE: &str = "fluxr-completions-v1";

/// Select one complete, unambiguous authored expression in the original body.
/// The checked type of that expression is the replacement obligation. Prefixes
/// constrain only the returned example vocabulary, never the admitted language.
#[derive(Clone, Debug, serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionRequest {
    pub before: String,
    #[serde(default)]
    pub prefix: String,
    /// Optional client examples, checked by the same full replacement route.
    #[serde(default)]
    pub candidates: Vec<String>,
}

#[derive(Serialize)]
struct Suggestion {
    text: String,
    origin: &'static str,
}

#[derive(Serialize)]
struct Shape {
    kind: &'static str,
    syntax: String,
    operands: Vec<Type>,
    repeated_operand: Option<Type>,
}

fn type_text(ty: &Type) -> String {
    match ty {
        Type::Unit => "unit".into(),
        Type::Bool => "bool".into(),
        Type::I64 => "int".into(),
        Type::U64 => "uint".into(),
        Type::F32 => "float".into(),
        Type::Record(n) => format!("record {n}"),
        Type::Enum(n) => format!("enum {n}"),
        Type::List(t) => format!("list {}", type_text(t)),
    }
}

// Examples are deliberately small. A missing witness means unknown, not an
// uninhabited type; the ordinary checker remains the only admission authority.
fn witness(source: &Source, ty: &Type, depth: usize) -> Option<String> {
    if depth >= 32 {
        return None;
    }
    let text = match ty {
        Type::Unit => "unit".into(),
        Type::Bool => "false".into(),
        Type::I64 => "0".into(),
        Type::U64 => "0u".into(),
        Type::F32 => "0x00000000f".into(),
        Type::List(t) => format!("list {} 0", type_text(t)),
        Type::Record(n) => {
            let record = source.records.iter().find(|r| r.name == *n)?;
            let mut text = format!("new {n} {}", record.fields.len());
            for field in &record.fields {
                text.push(' ');
                text.push_str(&witness(source, &field.ty, depth + 1)?);
                if text.len() > MAX_EXAMPLE_BYTES {
                    return None;
                }
            }
            text
        }
        Type::Enum(n) => {
            let enumeration = source.enums.iter().find(|e| e.name == *n)?;
            let variant = enumeration
                .variants
                .iter()
                .find(|v| v.payload.is_none())
                .or_else(|| enumeration.variants.first())?;
            if let Some(ty) = &variant.payload {
                format!(
                    "wrap {n} {} {}",
                    variant.name,
                    witness(source, ty, depth + 1)?
                )
            } else {
                format!("tag {n} {}", variant.name)
            }
        }
    };
    (text.len() <= MAX_EXAMPLE_BYTES).then_some(text)
}

// Use the current reader, including decimal floats and authored sugar. Parsing
// a wrapper checks that exactly one expression consumed the complete input.
fn expression(text: &str) -> EditResult<Expr> {
    let doc = SourceDocument::parse(&format!("fluxr 1\npub completion 0 unit ret {text}"))
        .map_err(EditFailure::checked)?;
    if doc.source.functions.len() == 1
        && let [Stmt::Return { value }] = doc.source.functions[0].body.as_slice()
    {
        return Ok(value.clone());
    }
    Err(EditFailure::new(
        FailureKind::InvalidRequest,
        "expected one expression",
    ))
}

impl CurrentDraft {
    /// Return checked complete examples, separate operand shapes and a
    /// deterministic prefix adapter. Results are incomplete analysis, not a hard
    /// decoding mask. Use the returned ticket when editing to retain its reads.
    pub fn complete_context_json(
        &self,
        context: &CurrentContext,
        request: &CompletionRequest,
        limits: QueryLimits,
        cancel: &Cancellation,
    ) -> EditResult<(CurrentContext, String)> {
        self.completion_report(context, request, limits, cancel, false)
    }

    /// Project the same checked search to example strings and prefix guidance.
    /// The retained ticket includes all reads even when examples are omitted.
    pub fn suggest_context_json(
        &self,
        context: &CurrentContext,
        request: &CompletionRequest,
        limits: QueryLimits,
        cancel: &Cancellation,
    ) -> EditResult<(CurrentContext, String)> {
        self.completion_report(context, request, limits, cancel, true)
    }

    fn completion_report(
        &self,
        context: &CurrentContext,
        request: &CompletionRequest,
        limits: QueryLimits,
        cancel: &Cancellation,
        brief: bool,
    ) -> EditResult<(CurrentContext, String)> {
        let index = self.validate_context(context, cancel)?;
        if limits.max_bytes == 0
            || limits.max_bytes > MAX_REPORT_BYTES
            || limits.max_items > MAX_ITEMS
        {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "invalid completion limits",
            ));
        }
        if request.candidates.len() > MAX_EXAMPLES {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "completion candidate count limit",
            ));
        }
        let request_bytes = request
            .candidates
            .iter()
            .fold(0usize, |n, s| n.saturating_add(s.len()));
        if request.before.len() > MAX_SOURCE_BYTES
            || request.prefix.len() > MAX_EXAMPLE_BYTES
            || request_bytes > MAX_REPORT_BYTES
            || request
                .candidates
                .iter()
                .any(|s| s.len() > MAX_EXAMPLE_BYTES)
        {
            return Err(EditFailure::new(
                FailureKind::ResourceLimit,
                "completion request limit",
            ));
        }
        if request.before.is_empty() || request.before.trim() != request.before {
            return Err(EditFailure::new(
                FailureKind::InvalidRequest,
                "expected complete expression text",
            ));
        }
        let source = &self.base.document.source;
        let function = &source.functions[index];
        let text = &self.base.text;
        let (_, selected) = self.unique_node(index, &request.before, cancel)?;
        let (_, parser_budget) = crate::structured::agent::parse_unified_completion(
            Some(self.base.label()),
            text,
            Some(selected),
        )
        .map_err(EditFailure::checked)?;
        let parser_budget = parser_budget.ok_or_else(|| {
            EditFailure::new(
                FailureKind::InvalidRequest,
                "selector must identify an authored expression",
            )
        })?;
        let checker = BodyChecker::new(source).map_err(EditFailure::checked)?;
        let expected = checker
            .expression_type(index, &expression(&request.before)?)
            .map_err(EditFailure::checked)?;
        let mut expanded = context.clone();
        let mut examples = BTreeMap::<String, &'static str>::new();
        let mut shapes = Vec::new();
        let mut roots = Vec::new();
        let mut enumeration_truncated = false;
        if let Some(value) = witness(source, &expected, 0) {
            enumeration_truncated |= !add_example(&mut examples, value, "literal_or_constructor");
        }
        if expected == Type::Bool {
            enumeration_truncated |=
                !add_example(&mut examples, "true".into(), "literal_or_constructor");
        }
        for binding in function.params.iter().chain(&function.locals) {
            check(cancel)?;
            if binding.ty == expected {
                let short = binding.name.clone();
                let value = if expression(&short).ok()
                    == Some(Expr::Local {
                        name: short.clone(),
                    }) {
                    short
                } else {
                    format!("local {short}")
                };
                enumeration_truncated |= !add_example(&mut examples, value, "local");
            }
        }
        for binding in &source.inputs {
            check(cancel)?;
            if binding.ty == expected {
                enumeration_truncated |=
                    !add_example(&mut examples, format!("input {}", binding.name), "input");
            }
        }
        for (i, callable) in source.functions.iter().enumerate() {
            check(cancel)?;
            if callable.result != expected {
                continue;
            }
            // Pin compatible callables even when the response is truncated.
            roots.push(i);
            if shapes.len() >= MAX_EXAMPLES {
                enumeration_truncated = true;
                continue;
            }
            let offset = usize::from(callable.receiver.is_some());
            let count = callable.params.len() - offset;
            let mut syntax = match &callable.receiver {
                Some(_) => format!("m {{1}} {} {count}", callable.name),
                None => format!("call {} {count}", callable.name),
            };
            for operand in offset..callable.params.len() {
                syntax.push_str(&format!(" {{{}}}", operand + 1));
            }
            shapes.push(Shape {
                kind: "callable",
                syntax,
                operands: callable.params.iter().map(|b| b.ty.clone()).collect(),
                repeated_operand: None,
            });
            if i == index {
                continue;
            }
            let args = callable
                .params
                .iter()
                .map(|b| witness(source, &b.ty, 0))
                .collect::<Option<Vec<_>>>();
            if let Some(args) = args {
                let mut value = match &callable.receiver {
                    Some(_) => format!("m {} {} {count}", args[0], callable.name),
                    None => format!("call {} {count}", callable.name),
                };
                for arg in &args[offset..] {
                    value.push(' ');
                    value.push_str(arg);
                    if value.len() > MAX_EXAMPLE_BYTES {
                        break;
                    }
                }
                enumeration_truncated |= !add_example(&mut examples, value, "callable");
            }
        }
        // Operator overloads are kept distinct by their operand obligations.
        let mut operator = |name: &str, operands: Vec<Type>| {
            let syntax = format!(
                "{name} {}",
                (1..=operands.len())
                    .map(|i| format!("{{{i}}}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            let args = operands
                .iter()
                .enumerate()
                .map(|(i, ty)| {
                    if i == 1 && matches!(name, "div" | "rem") {
                        Some(
                            match ty {
                                Type::I64 => "1",
                                Type::U64 => "1u",
                                Type::F32 => "0x3f800000f",
                                _ => unreachable!(),
                            }
                            .into(),
                        )
                    } else {
                        witness(source, ty, 0)
                    }
                })
                .collect::<Option<Vec<_>>>();
            if let Some(args) = args {
                enumeration_truncated |= !add_example(
                    &mut examples,
                    format!("{name} {}", args.join(" ")),
                    "operator",
                );
            }
            shapes.push(Shape {
                kind: "operator",
                syntax,
                operands,
                repeated_operand: None,
            });
        };
        if matches!(expected, Type::I64 | Type::U64 | Type::F32) {
            for name in ["add", "sub", "mul", "div"] {
                operator(name, vec![expected.clone(); 2]);
            }
            if expected != Type::F32 {
                operator("rem", vec![expected.clone(); 2]);
            }
        }
        if expected == Type::Bool {
            for ty in [Type::Bool, Type::I64, Type::U64, Type::F32] {
                operator("eq", vec![ty.clone(); 2]);
                if ty != Type::Bool {
                    for name in ["lt", "le"] {
                        operator(name, vec![ty.clone(); 2]);
                    }
                }
            }
            operator("not", vec![Type::Bool]);
            for name in ["and", "or"] {
                operator(name, vec![Type::Bool; 2]);
            }
        }
        if let Type::List(element) = &expected {
            shapes.push(Shape {
                kind: "list",
                syntax: format!("list {} COUNT ITEMS...", type_text(element)),
                operands: vec![],
                repeated_operand: Some((**element).clone()),
            });
        }
        self.base.retain_reads(
            self.base.capture.snapshot().module(),
            roots,
            &mut expanded.reads,
            cancel,
        )?;
        let mut checked_examples = Vec::new();
        let mut examined = 0;
        let mut rejected_client_candidates = 0;
        let mut candidate_examples = examples.into_iter().collect::<Vec<_>>();
        candidate_examples.extend(request.candidates.iter().cloned().map(|s| (s, "client")));
        let mut seen = BTreeSet::new();
        let probe_limit =
            (MAX_PROBE_SOURCE_BYTES / self.base.text.len().max(1)).min(MAX_EXAMPLES * 2);
        let mut probe_truncated = false;
        for (candidate, origin) in candidate_examples {
            check(cancel)?;
            if !seen.insert(candidate.clone()) {
                continue;
            }
            if examined >= probe_limit {
                probe_truncated = true;
                break;
            }
            examined += 1;
            let valid_type = expression(&candidate)
                .ok()
                .and_then(|expr| checker.expression_type(index, &expr).ok())
                == Some(expected.clone());
            if valid_type {
                match self.replace_node(context, &request.before, &candidate, cancel) {
                    Ok(checked) => {
                        expanded.reads.extend(checked.reads);
                        if candidate.starts_with(&request.prefix) {
                            checked_examples.push(Suggestion {
                                text: candidate,
                                origin,
                            });
                        }
                        continue;
                    }
                    Err(error) if error.kind == FailureKind::Cancelled => return Err(error),
                    Err(_) => {}
                }
            }
            if origin == "client" {
                rejected_client_candidates += 1;
            }
        }
        checked_examples.sort_by(|a, b| a.text.cmp(&b.text));
        shapes.sort_by(|a, b| {
            a.syntax
                .cmp(&b.syntax)
                .then_with(|| type_texts(&a.operands).cmp(&type_texts(&b.operands)))
        });
        let matching_examples = checked_examples.len();
        let available_items = matching_examples + if brief { 0 } else { shapes.len() };
        let mut keep = limits.max_items.min(available_items);
        loop {
            check(cancel)?;
            let example_count = keep.min(matching_examples);
            let shape_count = (keep - example_count).min(shapes.len());
            let suggestions = &checked_examples[..example_count];
            let mut next = BTreeSet::new();
            let mut eos = false;
            for suggestion in suggestions {
                if let Some(ch) = suggestion.text[request.prefix.len()..].chars().next() {
                    next.insert(ch.to_string());
                } else {
                    eos = true;
                }
            }
            let truncated = enumeration_truncated || probe_truncated || keep < available_items;
            let report = if brief {
                let examples: Vec<_> = suggestions.iter().map(|s| s.text.as_str()).collect();
                serde_json::json!({
                    "source": context.source, "expected_type": expected, "examples": examples,
                    "next": next, "eos": eos, "truncated": truncated,
                    "analysis_only": true, "incomplete": true, "hard_mask": false
                })
            } else {
                serde_json::json!({
                    "profile": COMPLETION_PROFILE, "source": context.source,
                    "analysis_only": true, "incomplete": true,
                    "full_admission_required": true, "expected_type": expected,
                    "suggestions": suggestions, "shapes": &shapes[..shape_count],
                    "truncated": truncated,
                    "probe_truncated": probe_truncated,
                    "examined_examples": examined, "rejected_client_candidates": rejected_client_candidates,
                    "prefix": {"text": request.prefix, "next_characters": next, "eos": eos,
                        "domain": "returned_checked_examples", "hard_mask": false, "exhaustive": false,
                        "no_match_is_unknown": true},
                    "bounds": {"replacement_bytes": MAX_SOURCE_BYTES.saturating_sub(context.body_span.end - context.body_span.start).saturating_add(request.before.len()),
                        "replacement_source_bytes": crate::structured::unified_source::MAX_SOURCE_BYTES.saturating_sub(text.len()).saturating_add(request.before.len()),
                        "replacement_checked_source_bytes": MAX_SOURCE_BYTES.saturating_sub(self.base.document.checked_text.len()).saturating_add(request.before.len()),
                        "replacement_parser_nodes": parser_budget.replacement_nodes,
                        "replacement_parser_depth": parser_budget.replacement_depth,
                        "max_list_items": crate::structured::agent::MAX_ITEMS,
                        "example_bytes": MAX_EXAMPLE_BYTES, "max_client_examples": MAX_EXAMPLES,
                        "max_probe_source_bytes": MAX_PROBE_SOURCE_BYTES, "probe_limit": probe_limit,
                        "max_checker_depth": crate::structured::MAX_DEPTH, "remaining_checker_depth": null,
                        "remaining_instructions": null},
                    "unknown": ["other_legal_expressions", "runtime_behavior", "remaining_checker_depth_and_instructions"],
                    "ungranted_services_excluded": true
                })
            };
            match json_limited(&report, limits.max_bytes) {
                Ok(json) => {
                    check(cancel)?;
                    return Ok((expanded, json));
                }
                Err(error) if error.kind == FailureKind::OutputLimit && keep > 0 => keep /= 2,
                Err(error) => return Err(error),
            }
        }
    }
}

fn type_texts(types: &[Type]) -> Vec<String> {
    types.iter().map(type_text).collect()
}

fn add_example(
    examples: &mut BTreeMap<String, &'static str>,
    text: String,
    origin: &'static str,
) -> bool {
    if examples.contains_key(&text) {
        return true;
    }
    if examples.len() >= MAX_EXAMPLES || text.len() > MAX_EXAMPLE_BYTES {
        return false;
    }
    examples.insert(text, origin);
    true
}
