use std::collections::BTreeMap;
use winbelt_core::{Result, WinBeltError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainOp {
    Seq, // ;
    And, // &&
    Or,  // ||
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedirectKind {
    StdoutTrunc,
    StdoutAppend,
    StderrTrunc,
    StderrAppend,
    StderrToStdout,
    BothTrunc,
    Stdin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub kind: RedirectKind,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleCommand {
    pub assignments: Vec<(String, String)>,
    pub argv: Vec<String>,
    pub redirects: Vec<Redirect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub commands: Vec<SimpleCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandList {
    pub first: Pipeline,
    pub rest: Vec<(ChainOp, Pipeline)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Pipe,
    AndIf,
    OrIf,
    Semi,
    Gt,
    GtGt,
    Lt,
    TwoGt,
    TwoGtGt,
    TwoGtAmpOne,
    AmpGt,
}

/// Expand `$VAR`, `${VAR}`, `${VAR:-default}`, and `$?` inside an unquoted or double-quoted slice.
pub fn expand_vars(input: &str, env: &BTreeMap<String, String>, last_status: i32) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() {
            if chars[i + 1] == '?' {
                out.push_str(&last_status.to_string());
                i += 2;
                continue;
            }
            if chars[i + 1] == '{'
                && let Some(end) = chars[i + 2..].iter().position(|&c| c == '}')
            {
                let expr: String = chars[i + 2..i + 2 + end].iter().collect();
                let val = resolve_braced(&expr, env);
                out.push_str(&val);
                i = i + 3 + end;
                continue;
            }
            if chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '_' {
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                let key: String = chars[i + 1..j].iter().collect();
                if let Some(v) = lookup_env(&key, env) {
                    out.push_str(&v);
                }
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn resolve_braced(expr: &str, env: &BTreeMap<String, String>) -> String {
    if let Some((name, default_val)) = expr.split_once(":-") {
        match lookup_env(name, env) {
            Some(v) if !v.is_empty() => v,
            _ => default_val.to_owned(),
        }
    } else if let Some((name, default_val)) = expr.split_once('-') {
        lookup_env(name, env).unwrap_or_else(|| default_val.to_owned())
    } else {
        lookup_env(expr, env).unwrap_or_default()
    }
}

fn lookup_env(key: &str, env: &BTreeMap<String, String>) -> Option<String> {
    if let Some(v) = env.get(key) {
        return Some(v.clone());
    }
    // Windows environment variable lookup is case-insensitive.
    if let Some((_, v)) = env.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
        return Some(v.clone());
    }
    std::env::var(key).ok()
}

/// Tokenize a POSIX shell string while deferring variable expansion markers cleanly.
/// Single-quoted content is tagged with sentinel `\x01` so later expansion leaves it untouched.
fn tokenize(input: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        // Skip whitespace
        if chars[i].is_whitespace() {
            if chars[i] == '\n'
                && !matches!(
                    tokens.last(),
                    None | Some(Token::Semi)
                        | Some(Token::AndIf)
                        | Some(Token::OrIf)
                        | Some(Token::Pipe)
                )
            {
                tokens.push(Token::Semi);
            }
            i += 1;
            continue;
        }

        // Comments at word boundary
        if chars[i] == '#' {
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        // Operators
        if chars[i] == '|' {
            if i + 1 < len && chars[i + 1] == '|' {
                tokens.push(Token::OrIf);
                i += 2;
            } else {
                tokens.push(Token::Pipe);
                i += 1;
            }
            continue;
        }
        if chars[i] == '&' {
            if i + 1 < len && chars[i + 1] == '&' {
                tokens.push(Token::AndIf);
                i += 2;
                continue;
            }
            if i + 1 < len && chars[i + 1] == '>' {
                tokens.push(Token::AmpGt);
                i += 2;
                continue;
            }
        }
        if chars[i] == ';' {
            tokens.push(Token::Semi);
            i += 1;
            continue;
        }
        if chars[i] == '<' {
            tokens.push(Token::Lt);
            i += 1;
            continue;
        }
        if chars[i] == '>' {
            if i + 1 < len && chars[i + 1] == '>' {
                tokens.push(Token::GtGt);
                i += 2;
            } else {
                tokens.push(Token::Gt);
                i += 1;
            }
            continue;
        }
        // `2>&1`, `2>>`, `2>`
        if chars[i] == '2' && i + 1 < len && chars[i + 1] == '>' {
            if i + 3 < len && chars[i + 2] == '&' && chars[i + 3] == '1' {
                tokens.push(Token::TwoGtAmpOne);
                i += 4;
                continue;
            }
            if i + 2 < len && chars[i + 2] == '>' {
                tokens.push(Token::TwoGtGt);
                i += 3;
                continue;
            }
            tokens.push(Token::TwoGt);
            i += 2;
            continue;
        }

        // Word (may combine unquoted, single-quoted, and double-quoted segments)
        let mut word = String::new();
        while i < len {
            let c = chars[i];
            if c.is_whitespace() || matches!(c, '|' | ';' | '<' | '>') {
                break;
            }
            if c == '&' && i + 1 < len && (chars[i + 1] == '&' || chars[i + 1] == '>') {
                break;
            }
            if c == '\'' {
                i += 1;
                let mut closed = false;
                while i < len {
                    if chars[i] == '\'' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    // Escape `$`, `*`, `?` inside single quotes using private-use sentinels
                    match chars[i] {
                        '$' => word.push('\u{E000}'),
                        '*' => word.push('\u{E001}'),
                        '?' => word.push('\u{E002}'),
                        other => word.push(other),
                    }
                    i += 1;
                }
                if !closed {
                    return Err(WinBeltError::Message(
                        "Unterminated single quote".to_owned(),
                    ));
                }
            } else if c == '"' {
                i += 1;
                let mut closed = false;
                while i < len {
                    if chars[i] == '"' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if chars[i] == '\\' && i + 1 < len {
                        let next = chars[i + 1];
                        if matches!(next, '"' | '\\' | '$' | '`') {
                            if next == '$' {
                                word.push('\u{E000}');
                            } else {
                                word.push(next);
                            }
                            i += 2;
                            continue;
                        }
                    }
                    match chars[i] {
                        '*' => word.push('\u{E001}'),
                        '?' => word.push('\u{E002}'),
                        other => word.push(other),
                    }
                    i += 1;
                }
                if !closed {
                    return Err(WinBeltError::Message(
                        "Unterminated double quote".to_owned(),
                    ));
                }
            } else if c == '\\'
                && i + 1 < len
                && matches!(
                    chars[i + 1],
                    ' ' | '\'' | '"' | '$' | '|' | ';' | '&' | '>' | '<'
                )
            {
                // Only treat backslash as escape before shell metacharacters, preserving Windows paths like C:\Users\foo!
                let next = chars[i + 1];
                if next == '$' {
                    word.push('\u{E000}');
                } else {
                    word.push(next);
                }
                i += 2;
            } else {
                word.push(c);
                i += 1;
            }
        }
        tokens.push(Token::Word(word));
    }

    // Trim trailing semicolons
    while matches!(tokens.last(), Some(Token::Semi)) {
        tokens.pop();
    }

    Ok(tokens)
}

/// Expand variables on a tokenized raw word, restoring literal escaped `$`, `*`, `?`.
pub fn finalize_word(raw: &str, env: &BTreeMap<String, String>, last_status: i32) -> String {
    let expanded = expand_vars(raw, env, last_status);
    expanded
        .replace('\u{E000}', "$")
        .replace('\u{E001}', "*")
        .replace('\u{E002}', "?")
}

/// Expand variables and keep glob-escape sentinels intact so the executor can distinguish
/// unquoted wildcards (`*`, `?`) from quoted literals (`"*.rs"`).
pub fn expand_word_preserving_glob_escapes(
    raw: &str,
    env: &BTreeMap<String, String>,
    last_status: i32,
) -> String {
    expand_vars(raw, env, last_status).replace('\u{E000}', "$")
}

pub fn parse_command_list(input: &str) -> Result<Option<CommandList>> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Ok(None);
    }

    let mut idx = 0;
    let first = parse_pipeline(&tokens, &mut idx)?;
    let mut rest = Vec::new();

    while idx < tokens.len() {
        let op = match tokens[idx] {
            Token::Semi => ChainOp::Seq,
            Token::AndIf => ChainOp::And,
            Token::OrIf => ChainOp::Or,
            _ => {
                return Err(WinBeltError::Message(format!(
                    "Unexpected token near position {idx}: {:?}",
                    tokens[idx]
                )));
            }
        };
        idx += 1;
        if idx >= tokens.len() {
            if op == ChainOp::Seq {
                break;
            }
            return Err(WinBeltError::Message(
                "Expected command after chaining operator".to_owned(),
            ));
        }
        let next = parse_pipeline(&tokens, &mut idx)?;
        rest.push((op, next));
    }

    Ok(Some(CommandList { first, rest }))
}

fn parse_pipeline(tokens: &[Token], idx: &mut usize) -> Result<Pipeline> {
    let mut commands = Vec::new();
    loop {
        let cmd = parse_simple_command(tokens, idx)?;
        commands.push(cmd);
        if *idx < tokens.len() && tokens[*idx] == Token::Pipe {
            *idx += 1;
            continue;
        }
        break;
    }
    Ok(Pipeline { commands })
}

fn parse_simple_command(tokens: &[Token], idx: &mut usize) -> Result<SimpleCommand> {
    let mut assignments = Vec::new();
    let mut argv = Vec::new();
    let mut redirects = Vec::new();

    while *idx < tokens.len() {
        match &tokens[*idx] {
            Token::Pipe | Token::AndIf | Token::OrIf | Token::Semi => break,
            Token::TwoGtAmpOne => {
                redirects.push(Redirect {
                    kind: RedirectKind::StderrToStdout,
                    target: String::new(),
                });
                *idx += 1;
            }
            Token::Gt | Token::GtGt | Token::Lt | Token::TwoGt | Token::TwoGtGt | Token::AmpGt => {
                let kind = match tokens[*idx] {
                    Token::Gt => RedirectKind::StdoutTrunc,
                    Token::GtGt => RedirectKind::StdoutAppend,
                    Token::Lt => RedirectKind::Stdin,
                    Token::TwoGt => RedirectKind::StderrTrunc,
                    Token::TwoGtGt => RedirectKind::StderrAppend,
                    Token::AmpGt => RedirectKind::BothTrunc,
                    _ => unreachable!(),
                };
                *idx += 1;
                match tokens.get(*idx) {
                    Some(Token::Word(target)) => {
                        redirects.push(Redirect {
                            kind,
                            target: target.clone(),
                        });
                        *idx += 1;
                    }
                    _ => {
                        return Err(WinBeltError::Message(
                            "Expected filename after redirection operator".to_owned(),
                        ));
                    }
                }
            }
            Token::Word(w) => {
                if argv.is_empty()
                    && let Some((k, v)) = parse_assignment(w)
                {
                    assignments.push((k, v));
                    *idx += 1;
                    continue;
                }
                argv.push(w.clone());
                *idx += 1;
            }
        }
    }

    if argv.is_empty() && assignments.is_empty() && redirects.is_empty() {
        return Err(WinBeltError::Message("Empty command segment".to_owned()));
    }

    Ok(SimpleCommand {
        assignments,
        argv,
        redirects,
    })
}

fn parse_assignment(word: &str) -> Option<(String, String)> {
    let (key, val) = word.split_once('=')?;
    if key.is_empty() {
        return None;
    }
    let mut chars = key.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Some((key.to_owned(), val.to_owned()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chaining_pipelines_and_windows_paths() {
        let ast = parse_command_list(
            r#"FOO=1 echo "hello $FOO" | grep hello && ls C:\Users\dev 2>/dev/null"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(ast.first.commands.len(), 2);
        assert_eq!(
            ast.first.commands[0].assignments,
            vec![("FOO".into(), "1".into())]
        );
        assert_eq!(ast.rest.len(), 1);
        assert_eq!(ast.rest[0].0, ChainOp::And);
        assert_eq!(ast.rest[0].1.commands[0].argv, vec!["ls", r"C:\Users\dev"]);
        assert_eq!(ast.rest[0].1.commands[0].redirects[0].target, "/dev/null");
    }

    #[test]
    fn single_quotes_prevent_var_expansion() {
        let mut env = BTreeMap::new();
        env.insert("NAME".into(), "WinBelt".into());
        let ast = parse_command_list("echo '$NAME' \"$NAME\"")
            .unwrap()
            .unwrap();
        let w1 = finalize_word(&ast.first.commands[0].argv[1], &env, 0);
        let w2 = finalize_word(&ast.first.commands[0].argv[2], &env, 0);
        assert_eq!(w1, "$NAME");
        assert_eq!(w2, "WinBelt");
    }
}
