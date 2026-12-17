//! Bounded linking for a bundle of checked, argument-only entry points.
use super::compile::{Code, Op};
use super::diagnostics::{DiagnosticCode, NodeKey, Origins, SourceLocation, expr_key};
use super::{Expr, Function, Module, Source, SourceDocument, Stmt, error};
use crate::Error;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

// Each name identifies one declaration and one set of source spans within
// this call to the linker. The version, nominal types and argument-only
// environment are fixed. A call operand, however, uses an entry-local index.
// Retain just the last layout per declaration, never across bundles.
pub(super) struct EntryBodies(BTreeMap<String, LinkedBody>);

struct LinkedBody {
    code: Arc<Code>,
    calls: Vec<(usize, String)>,
}

impl EntryBodies {
    pub(super) fn compile(
        &mut self,
        entry: &Source,
        function: &Function,
        build: impl FnOnce() -> Result<Code, Error>,
    ) -> Result<Arc<Code>, Error> {
        if let Some(prior) = self.0.get(&function.name)
            && prior.calls.iter().all(|(index, name)| {
                entry
                    .functions
                    .get(*index)
                    .is_some_and(|target| target.name == *name)
            })
        {
            return Ok(Arc::clone(&prior.code));
        }
        let code = Arc::new(build()?);
        let targets: BTreeSet<_> = code
            .ops
            .iter()
            .filter_map(|instruction| match instruction.op {
                Op::Call(index) => Some(index),
                _ => None,
            })
            .collect();
        let calls = targets
            .into_iter()
            .map(|i| (i, entry.functions[i].name.clone()))
            .collect();
        self.0.insert(
            function.name.clone(),
            LinkedBody {
                code: Arc::clone(&code),
                calls,
            },
        );
        Ok(code)
    }
}

impl SourceDocument {
    /// Compile one independently admitted portable module per public function.
    ///
    /// Functions may call free functions in other documents. Only reachable
    /// bodies belong to each entry module. Module limits and host signatures
    /// therefore apply independently to each entry. This profile requires
    /// explicit arguments and excludes methods and native declarations.
    pub fn compile_entry_modules<'a>(
        documents: impl IntoIterator<Item = &'a str>,
    ) -> Result<BTreeMap<String, Module>, Error> {
        Self::compile_selected_entry_modules(documents, |_| true)
    }

    /// Link only selected public roots. Declarations and cross-document calls
    /// retain the same checking and per-module execution limits as full bundles.
    /// Documents must agree on their parsed semantic version; the notation
    /// header does not select the structured module version.
    pub fn compile_selected_entry_modules<'a>(
        documents: impl IntoIterator<Item = &'a str>,
        select: impl Fn(&str) -> bool,
    ) -> Result<BTreeMap<String, Module>, Error> {
        let mut combined = Source {
            version: 0, // Set from the first parsed document before compilation.
            inputs: vec![],
            records: vec![],
            enums: vec![],
            functions: vec![],
        };
        let mut provenance = BTreeMap::new();
        let mut record_sources = Vec::new();
        let mut enum_sources = Vec::new();
        let mut graph = BTreeMap::new();
        let mut call_provenance = BTreeMap::new();
        let mut bytes = 0usize;
        let mut exports = Vec::new();
        for (i, text) in documents.into_iter().enumerate() {
            bytes = bytes.saturating_add(text.len());
            if i >= 256 || bytes > super::unified_source::MAX_SOURCE_BYTES {
                return Err(error("entry bundle source limit"));
            }
            let doc = Self::parse(text).map_err(|e| e.prefix(&format!("document {}: ", i + 1)))?;
            if i == 0 {
                combined.version = doc.source.version;
            } else if combined.version != doc.source.version {
                return Err(error("entry bundle semantic versions differ"));
            }
            if doc.has_native_items() || !doc.source.inputs.is_empty() {
                return Err(error(
                    "entry bundles require checked argument-only functions",
                ));
            }
            let origins = doc.source_map.origins(&doc.source);
            record_sources.extend(doc.source_map.records.iter().cloned());
            enum_sources.extend(doc.source_map.enums.iter().cloned());
            combined.records.extend(doc.source.records);
            combined.enums.extend(doc.source.enums);
            for (index, (f, mapping)) in doc
                .source
                .functions
                .into_iter()
                .zip(&doc.source_map.functions)
                .enumerate()
            {
                if combined.functions.len() >= 2048 {
                    return Err(error("entry bundle function limit"));
                }
                if f.receiver.is_some() {
                    return Err(error("entry bundles exclude methods"));
                }
                let locations = origins
                    .as_ref()
                    .map(|map| map.function_locations(index, &f))
                    .unwrap_or_default();
                let mut calls = Calls {
                    names: BTreeSet::new(),
                    sites: BTreeMap::new(),
                    locations: &locations,
                };
                let location = Some(SourceLocation {
                    source: mapping.identity.clone(),
                    span: mapping.span,
                });
                collect_statements(&f.body, &mut calls)
                    .map_err(|e| e.annotate(DiagnosticCode::Check, location.clone()))?;
                if graph.insert(f.name.clone(), calls.names).is_some() {
                    return Err(error(format!("duplicate function {}", f.name))
                        .annotate(DiagnosticCode::Check, location));
                }
                for (target, site) in calls.sites {
                    call_provenance.insert((f.name.clone(), target), site);
                }
                provenance.insert(f.name.clone(), mapping.clone());
                if f.export && select(&f.name) {
                    exports.push(f.name.clone());
                    if exports.len() > 256 {
                        return Err(error("entry bundle export limit"));
                    }
                }
                combined.functions.push(f);
            }
        }
        if exports.is_empty() {
            return Err(error("entry bundle has no public functions"));
        }
        let mut result = BTreeMap::new();
        let mut shared = (exports.len() > 1).then(|| EntryBodies(BTreeMap::new()));
        for name in exports {
            let mut names = BTreeSet::new();
            let mut todo = vec![(&name, None)];
            while let Some((current, caller)) = todo.pop() {
                if names.insert(current) {
                    let targets = graph.get(current).ok_or_else(|| {
                        let location = caller
                            .and_then(|caller: &String| {
                                call_provenance.get(&(caller.clone(), current.clone()))
                            })
                            .cloned();
                        Error::coded(
                            DiagnosticCode::UnknownSymbol,
                            format!("unknown function {current}"),
                        )
                        .annotate(DiagnosticCode::UnknownSymbol, location)
                    })?;
                    todo.extend(targets.iter().map(|target| (target, Some(current))));
                }
            }
            let functions = combined
                .functions
                .iter()
                .filter(|f| names.contains(&f.name))
                .map(|f| Function {
                    export: f.name == name,
                    ..f.clone()
                })
                .collect();
            let entry = Source {
                functions,
                version: combined.version,
                inputs: vec![],
                records: combined.records.clone(),
                enums: combined.enums.clone(),
            };
            let map = Origins::linked(&entry, &record_sources, &enum_sources, &provenance);
            let module = Module::compile_unified_mapped(&entry, map, shared.as_mut())
                .map_err(|e| e.prefix(&format!("linking {name}: ")))?;
            result.insert(name, module);
        }
        Ok(result)
    }
}

struct Calls<'a> {
    names: BTreeSet<String>,
    sites: BTreeMap<String, SourceLocation>,
    locations: &'a BTreeMap<NodeKey, SourceLocation>,
}
fn collect_statements(items: &[Stmt], out: &mut Calls<'_>) -> Result<(), Error> {
    for item in items {
        match item {
            Stmt::Set { value, .. }
            | Stmt::SetField { value, .. }
            | Stmt::Push { value, .. }
            | Stmt::Return { value } => collect_expr(value, out)?,
            Stmt::If {
                test,
                then,
                otherwise,
            } => {
                collect_expr(test, out)?;
                collect_statements(then, out)?;
                collect_statements(otherwise, out)?;
            }
            Stmt::While { test, body } => {
                collect_expr(test, out)?;
                collect_statements(body, out)?;
            }
            Stmt::Break | Stmt::Continue | Stmt::Pop { .. } => {}
        }
    }
    Ok(())
}
fn collect_expr(expr: &Expr, out: &mut Calls<'_>) -> Result<(), Error> {
    match expr {
        Expr::Call { name, args } => {
            out.names.insert(name.clone());
            if let Some(location) = out.locations.get(&expr_key(expr)) {
                out.sites
                    .entry(name.clone())
                    .or_insert_with(|| location.clone());
            }
            for arg in args {
                collect_expr(arg, out)?;
            }
        }
        Expr::HostCall { args, .. }
        | Expr::List { items: args, .. }
        | Expr::Record { fields: args, .. } => {
            for arg in args {
                collect_expr(arg, out)?;
            }
        }
        Expr::Method { .. } => return Err(error("entry bundles exclude method calls")),
        Expr::Binary { left, right, .. }
        | Expr::Index {
            list: left,
            index: right,
        } => {
            collect_expr(left, out)?;
            collect_expr(right, out)?;
        }
        Expr::Unary { value, .. }
        | Expr::Field { record: value, .. }
        | Expr::IsVariant { value, .. }
        | Expr::Payload { value, .. }
        | Expr::Empty { list: value }
        | Expr::Last { list: value }
        | Expr::ArgMinF32 { list: value } => collect_expr(value, out)?,
        Expr::Variant {
            payload: Some(value),
            ..
        } => collect_expr(value, out)?,
        Expr::Variant { payload: None, .. }
        | Expr::Unit
        | Expr::Bool { .. }
        | Expr::I64 { .. }
        | Expr::U64 { .. }
        | Expr::F32 { .. }
        | Expr::Local { .. }
        | Expr::Input { .. } => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_code_is_shared_only_with_compatible_call_slots() {
        let modules = SourceDocument::compile_entry_modules(["fluxr 1
fn before 0 int ret 2
fn value 0 int ret 3
fn wrap 0 int ret call value 0
pub a 0 int ret call wrap 0
pub b 0 int ret add call wrap 0 1
pub c 0 int ret add call wrap 0 call before 0"])
        .unwrap();
        let a = &modules["a"].code;
        let b = &modules["b"].code;
        let c = &modules["c"].code;
        assert!(Arc::ptr_eq(&a[0], &c[1])); // value moved but has no calls.
        assert!(Arc::ptr_eq(&a[1], &b[1]));
        assert!(!Arc::ptr_eq(&a[1], &c[2])); // wrap must call slot 1 here.
    }
}
