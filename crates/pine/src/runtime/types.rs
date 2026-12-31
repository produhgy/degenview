//! Per-bar runtime scaffolding: bar-state flags, flow control, the evaluation context and a
//! user-defined function. Ported from `PineRuntimeContext.swift` + `PineRuntimeFunction.swift`.

use crate::runtime::fast_hash::FastSet;
use crate::runtime::session::INTERNAL_PREFIX;
use crate::syntax::ast::{Blank, DeclarationMode, Expression, Parameter, Statement};
use crate::syntax::traversal::blocks_within;
use degenview_market_core::Kline;

/// How a block of statements ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Flow {
    Normal,
    Break,
    Continue,
}

/// `barstate.*` for one bar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BarFlags {
    pub is_first: bool,
    pub is_last: bool,
    pub is_history: bool,
    pub is_realtime: bool,
    pub is_new: bool,
    pub is_confirmed: bool,
    pub is_last_confirmed_history: bool,
}

impl BarFlags {
    /// Every `barstate.*` name `value` resolves.
    pub fn value(&self, name: &str) -> Option<bool> {
        match name {
            "barstate.isfirst" => Some(self.is_first),
            "barstate.islast" => Some(self.is_last),
            "barstate.ishistory" => Some(self.is_history),
            "barstate.isrealtime" => Some(self.is_realtime),
            "barstate.isnew" => Some(self.is_new),
            "barstate.isconfirmed" => Some(self.is_confirmed),
            "barstate.islastconfirmedhistory" => Some(self.is_last_confirmed_history),
            _ => None,
        }
    }
}

/// Per-bar, per-call evaluation context.
#[derive(Clone, Debug)]
pub struct RuntimeContext {
    pub bar: Kline,
    /// The bar's `time`: when it opens, which is not the stamp of a stock's day or longer bar
    /// (`Session::bar_opens`). What a script is told comes from here, never from the stamp.
    pub time: i64,
    pub flags: BarFlags,
    /// Names declared `varip` in this bar's run, which persist across realtime ticks.
    pub intrabar_names: FastSet<String>,
    /// Non-zero inside a user function: the caller's call-site key, so builtins called in the
    /// body keep separate histories per call site.
    pub site_prefix: usize,
    pub depth: usize,
    /// The library whose code is running (`user/name/version`); None for the script itself.
    pub scope: Option<String>,
    /// Inside a user function: the locals the body reads a history of (`value[1]`), which keep a
    /// series per call site.
    pub history_locals: Option<std::sync::Arc<FastSet<String>>>,
    /// Inside a user function: the names its call site keeps those series under.
    pub call_keys: Option<std::sync::Arc<CallKeys>>,
}

/// The names one call site of a user function keeps its lasting locals under. They depend on the
/// site and the function alone, so they are written once and not on every bar.
#[derive(Debug)]
pub struct CallKeys {
    /// The function's own sets: two functions that meet on one site key are told apart by them.
    persistent_locals: std::sync::Arc<FastSet<String>>,
    history_locals: std::sync::Arc<FastSet<String>>,
    /// Each `var`/`varip` local, and the variable that holds its value between calls.
    pub persistent: Vec<(String, String)>,
    /// Each local whose history the body reads, and the series it is kept in.
    pub history: Vec<(String, String)>,
}

impl CallKeys {
    pub fn new(function: &RuntimeFunction, prefix: usize) -> Self {
        Self {
            persistent_locals: function.persistent_locals.clone(),
            history_locals: function.history_locals.clone(),
            persistent: function
                .persistent_locals
                .iter()
                .map(|local| {
                    (
                        local.clone(),
                        format!("{INTERNAL_PREFIX}fn:{prefix}:{local}"),
                    )
                })
                .collect(),
            history: function
                .history_locals
                .iter()
                .map(|local| (local.clone(), format!("fn:{prefix}:{local}")))
                .collect(),
        }
    }

    pub fn are_of(&self, function: &RuntimeFunction) -> bool {
        std::sync::Arc::ptr_eq(&self.persistent_locals, &function.persistent_locals)
            && std::sync::Arc::ptr_eq(&self.history_locals, &function.history_locals)
    }

    /// The series the local `name` is kept in, if the body reads its history.
    pub fn series_of(&self, name: &str) -> Option<&str> {
        self.history
            .iter()
            .find(|(local, _)| local == name)
            .map(|(_, series)| series.as_str())
    }
}

impl RuntimeContext {
    pub fn new(bar: Kline, flags: BarFlags) -> Self {
        Self {
            time: bar.open_time,
            bar,
            flags,
            intrabar_names: FastSet::default(),
            site_prefix: 0,
            depth: 0,
            scope: None,
            history_locals: None,
            call_keys: None,
        }
    }

    pub fn record(&mut self, mode: DeclarationMode, name: &str) {
        if mode == DeclarationMode::Intrabar {
            self.intrabar_names.insert(name.to_owned());
        } else if !self.intrabar_names.is_empty() {
            self.intrabar_names.remove(name);
        }
    }
}

/// A user-defined function, with the name sets needed to give each call a clean scope.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeFunction {
    pub parameters: std::sync::Arc<Vec<Parameter>>,
    pub body: std::sync::Arc<Vec<Statement>>,
    /// Parameters and every name declared in the body; restored after each call.
    pub locals: std::sync::Arc<FastSet<String>>,
    /// `locals` as a list, the order of a call's `saved`.
    pub saved_order: std::sync::Arc<Vec<String>>,
    /// `var`/`varip` locals, which persist per call site between calls.
    pub persistent_locals: std::sync::Arc<FastSet<String>>,
    /// The locals (and parameters) whose history the body reads: only those keep a series.
    pub history_locals: std::sync::Arc<FastSet<String>>,
    /// The library that defines the function; its body runs in that library's scope.
    pub scope: Option<String>,
    /// Whether the importing script may call it (a library's helpers are private).
    pub is_exported: bool,
    /// Where its declaration starts in the source: what names the function to the profiler. The
    /// body cannot, since the session may put statements of its own ahead of the first one.
    pub declared_at: usize,
    /// What a call gives where the body's last line gives nothing.
    pub blank: Blank,
}

impl RuntimeFunction {
    pub fn new(parameters: Vec<Parameter>, body: Vec<Statement>, declared_at: usize) -> Self {
        let mut locals: FastSet<String> = parameters.iter().map(|p| p.slot.clone()).collect();
        let mut persistent = FastSet::default();
        collect_declarations(&body, &mut locals, &mut persistent);
        // Shared, so handing a function to a call does not copy its body.
        // Only the function's own names: `close[1]` inside a function still reads the chart's series.
        let history: FastSet<String> = history_bases(&body)
            .into_iter()
            .filter(|name| locals.contains(name))
            .collect();
        let saved_order: Vec<String> = locals.iter().cloned().collect();
        Self {
            parameters: parameters.into(),
            body: body.into(),
            locals: locals.into(),
            saved_order: saved_order.into(),
            persistent_locals: persistent.into(),
            history_locals: history.into(),
            scope: None,
            is_exported: true,
            declared_at,
            blank: Blank::Na,
        }
    }
}

fn collect_declarations(
    statements: &[Statement],
    names: &mut FastSet<String>,
    persistent: &mut FastSet<String>,
) {
    for statement in statements {
        match statement {
            Statement::Declaration { name, mode, .. } => {
                names.insert(name.clone());
                if *mode != DeclarationMode::Ordinary {
                    persistent.insert(name.clone());
                }
            }
            Statement::ForRange { variable, .. } => {
                names.insert(variable.clone());
            }
            Statement::ForIn { index, value, .. } => {
                if let Some(index) = index {
                    names.insert(index.clone());
                }
                names.insert(value.clone());
            }
            Statement::TupleDeclaration {
                names: tuple_names, ..
            } => {
                names.extend(tuple_names.iter().cloned());
            }
            _ => {}
        }
        for block in blocks_within(statement) {
            collect_declarations(block, names, persistent);
        }
    }
}

/// The plain names the statements read a history of: `value` in `value[1]`.
fn history_bases(statements: &[Statement]) -> FastSet<String> {
    fn visit_expression(expression: &Expression, found: &mut FastSet<String>) {
        if let Expression::History { base, .. } = expression
            && let Expression::Identifier(name, _) = base.as_ref()
        {
            found.insert(name.clone());
        }
        if let Expression::Statement(statement, _) = expression {
            visit_statements(std::slice::from_ref(statement.as_ref()), found);
        }
        for child in crate::syntax::traversal::children(expression) {
            visit_expression(child, found);
        }
    }
    fn visit_statements(statements: &[Statement], found: &mut FastSet<String>) {
        for statement in statements {
            for expression in crate::syntax::traversal::expressions(statement) {
                visit_expression(expression, found);
            }
            for block in crate::syntax::traversal::nested_blocks(statement) {
                visit_statements(block, found);
            }
        }
    }
    let mut found = FastSet::default();
    visit_statements(statements, &mut found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_flags_resolve_barstate_names() {
        let flags = BarFlags {
            is_first: true,
            is_confirmed: true,
            ..BarFlags::default()
        };
        assert_eq!(flags.value("barstate.isfirst"), Some(true));
        assert_eq!(flags.value("barstate.islast"), Some(false));
        assert_eq!(flags.value("barstate.nope"), None);
    }

    #[test]
    fn a_call_sites_names_are_those_of_the_function_they_were_made_for() {
        let named = |local: &str| {
            let mut function = RuntimeFunction::new(Vec::new(), Vec::new(), 0);
            function.persistent_locals = FastSet::from_iter([local.to_owned()]).into();
            function.history_locals = function.persistent_locals.clone();
            function
        };
        let (first, second) = (named("a"), named("b"));
        let keys = CallKeys::new(&first, 7);
        assert_eq!(keys.series_of("a"), Some("fn:7:a"));
        assert_eq!(keys.series_of("b"), None);
        assert_eq!(
            keys.persistent,
            [("a".to_owned(), "\u{0}fn:7:a".to_owned())]
        );
        assert!(keys.are_of(&first.clone()), "a call hands its function on");
        assert!(!keys.are_of(&second));
    }
}
