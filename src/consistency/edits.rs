//! Edits of PHP and SQL sources that a consistency check applies to its copy of the project.
//! Pure text functions: `None` means the source has no place for the edit.
use crate::{
    analyzer::AnalysisOptions,
    plugins::php::tokens::{tokenize, Token, TokenKind},
};

/// Every following line moves; no declaration changes.
pub fn shift_lines(source: &str) -> Option<String> {
    if !source.contains("<?") {
        return Some(format!("-- atlas check\n{source}"));
    }
    let at = source.find("<?php")? + "<?php".len();
    source[at..]
        .starts_with(['\n', '\r'])
        .then(|| insert(source, at, "\n// atlas check"))
}

/// `name` may return one more type; its declaration stays the same.
pub fn widen_return(source: &str, name: &str) -> Option<String> {
    let tokens = tokenize(source, &AnalysisOptions::default()).ok()?;
    let function = (0..tokens.len()).find(|&i| {
        tokens[i].is("function")
            && tokens[i + 1..]
                .iter()
                .find(|t| t.text != "&")
                .is_some_and(|t| t.is(name))
    })?;
    let open = (function..tokens.len()).find(|&i| tokens[i].text == "(")?;
    let after = closing(&tokens, open)? + 1;
    let body = tokens[after..]
        .iter()
        .find(|t| matches!(t.text.as_str(), "{" | ";"))
        .filter(|t| t.text == "{")?;
    Some(insert(
        source,
        body.end,
        " if (time()) { return new \\ArrayObject(); }",
    ))
}

/// The first literal `render('view', ['name' => value` passes another type.
pub fn change_render_param(source: &str) -> Option<String> {
    let tokens = tokenize(source, &AnalysisOptions::default()).ok()?;
    let call = tokens.windows(7).position(|w| {
        w[0].text == "->"
            && w[1].text.to_ascii_lowercase().starts_with("render")
            && w[2].text == "("
            && w[3].kind == TokenKind::String
            && w[4].text == ","
            && w[5].text == "["
            && w[6].kind == TokenKind::String
    })?;
    let (array, arrow) = (call + 5, call + 7);
    if tokens.get(arrow)?.text != "=>" {
        return None;
    }
    let mut depth = 0;
    let end = (arrow + 1..closing(&tokens, array)? + 1).find(|&i| {
        let text = tokens[i].text.as_str();
        let last = depth == 0 && matches!(text, "," | "]");
        depth += step(text);
        last
    })?;
    let (from, to) = (tokens[arrow].end, tokens[end].start);
    Some(format!(
        "{} new \\ArrayObject(){}",
        &source[..from],
        &source[to..]
    ))
}

/// The first column of a common type gets another one.
pub fn change_column_type(source: &str) -> Option<String> {
    let types =
        regex::Regex::new(r"(?i)\b(?:integer|bigint|text|boolean|numeric\([0-9, ]+\))").ok()?;
    let found = types.find(source)?;
    Some(format!(
        "{}double precision{}",
        &source[..found.start()],
        &source[found.end()..]
    ))
}

fn insert(source: &str, at: usize, text: &str) -> String {
    format!("{}{text}{}", &source[..at], &source[at..])
}

fn step(text: &str) -> i32 {
    match text {
        "(" | "[" | "{" | "#[" => 1,
        ")" | "]" | "}" => -1,
        _ => 0,
    }
}

fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0;
    (open..tokens.len()).find(|&i| {
        depth += step(&tokens[i].text);
        depth == 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_change_only_the_intended_place() {
        assert_eq!(
            shift_lines("<?php\nclass A {}").unwrap(),
            "<?php\n// atlas check\nclass A {}"
        );
        assert_eq!(shift_lines("<?php echo 1;"), None);
        assert_eq!(
            widen_return(
                "<?php function a($x = [1]) { return 1; } function b() {}",
                "a"
            )
            .unwrap(),
            "<?php function a($x = [1]) { if (time()) { return new \\ArrayObject(); } return 1; } function b() {}"
        );
        assert_eq!(
            widen_return("<?php interface I { function a(); }", "a"),
            None
        );
        assert_eq!(
            change_render_param(
                "<?php // ->render('x', ['a' => 1])\n$this->render('y', ['u' => f(1, [2]), 'z' => 3]);"
            )
            .unwrap(),
            "<?php // ->render('x', ['a' => 1])\n$this->render('y', ['u' => new \\ArrayObject(), 'z' => 3]);"
        );
        assert_eq!(change_render_param("<?php $this->render('y');"), None);
        assert_eq!(
            shift_lines("SELECT 1;").unwrap(),
            "-- atlas check\nSELECT 1;"
        );
        assert_eq!(
            change_column_type("CREATE TABLE t (a numeric(8,2), b text);").unwrap(),
            "CREATE TABLE t (a double precision, b text);"
        );
    }
}
