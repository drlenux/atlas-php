//! PHP code inside comments: which comments carry it and which function owns each one.
use super::syntax::{Function, Unit};
use std::{collections::HashMap, ops::Range, sync::Arc};

/// Comments with PHP signals by the id of their innermost function.
///
/// Built once per analysis: the cost for a file depends on its own functions and comments,
/// never on the size of the project.
#[derive(Default)]
pub struct CommentOwners(HashMap<String, Vec<usize>>);

impl CommentOwners {
    /// `functions` are all functions of the analyzed files, nested closures included.
    pub(super) fn build<'a>(
        units: &[Arc<Unit>],
        functions: impl Iterator<Item = &'a Function>,
    ) -> Self {
        let mut bodies: HashMap<usize, Vec<(Range<usize>, &str)>> = HashMap::new();
        for function in functions {
            if let Some(span) = body_span(&units[function.unit], function) {
                bodies
                    .entry(function.unit)
                    .or_default()
                    .push((span, &function.id));
            }
        }
        let mut owners = Self::default();
        for (unit, mut bodies) in bodies {
            // Outer before inner when both start at the same byte.
            bodies.sort_by_key(|(span, _)| (span.start, std::cmp::Reverse(span.end)));
            owners.assign(&units[unit], &bodies);
        }
        owners
    }

    /// Indexes into `Unit::comments`, in source order.
    pub(super) fn of(&self, function: &str) -> &[usize] {
        self.0.get(function).map_or(&[], Vec::as_slice)
    }

    /// Bodies nest and comments are sorted, so one sweep with a stack of open bodies is enough.
    fn assign(&mut self, unit: &Unit, bodies: &[(Range<usize>, &str)]) {
        let mut upcoming = bodies.iter().peekable();
        let mut open: Vec<&(Range<usize>, &str)> = Vec::new();
        for (index, comment) in unit.comments.iter().enumerate() {
            while let Some(body) = upcoming.next_if(|(span, _)| span.start <= comment.start) {
                while open
                    .last()
                    .is_some_and(|(span, _)| span.end <= body.0.start)
                {
                    open.pop();
                }
                open.push(body);
            }
            while open.last().is_some_and(|(span, _)| span.end < comment.end) {
                open.pop();
            }
            if let Some((_, owner)) = open.last() {
                if comment_signal(&comment.text) {
                    self.0.entry((*owner).to_owned()).or_default().push(index);
                }
            }
        }
    }
}

/// Source bytes where a comment belongs to `function`.
fn body_span(unit: &Unit, function: &Function) -> Option<Range<usize>> {
    let (first, end) = function.body?;
    let start = match first.checked_sub(1) {
        // `{` or `=>`.
        Some(opening) => unit.tokens.get(opening)?.end,
        // The file scope has no opening token; a file header is not part of it.
        None => unit.tokens.first()?.start,
    };
    let closing_brace = unit
        .tokens
        .get(end)
        .filter(|_| first > 0 && !function.arrow);
    let end = match closing_brace {
        Some(brace) => brace.start,
        None => unit.tokens.get(end.checked_sub(1)?)?.end,
    };
    Some(start..end)
}

fn comment_signal(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    text.contains('$')
        || text.contains("->")
        || text.contains("::")
        || free_function_call_comment(text)
        || lower.contains("function")
        || lower.contains("class")
        || lower.contains("return")
}

/// `memory_get_usage()`, `$end = memory_get_usage()`, `gc_collect_cycles()` in comments.
pub(super) fn free_function_call_comment(text: &str) -> bool {
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = chars.peek() {
                if d.is_ascii_alphanumeric() || d == '_' {
                    end = j + d.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            let _ = end;
            while matches!(chars.peek(), Some(&(_, d)) if d.is_whitespace()) {
                chars.next();
            }
            if matches!(chars.peek(), Some(&(_, '('))) {
                let before = &text[..start];
                if before.ends_with("->") || before.ends_with("?->") || before.ends_with("::") {
                    continue;
                }
                return true;
            }
        }
    }
    false
}
