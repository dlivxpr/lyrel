//! Pure-data `ExprNode` AST, parser, template compiler, and evaluator.
//!
//! Zero closures, zero `eval`, deterministic JSON-only semantics matching Paseo.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Error returned when parsing or evaluating a workflow expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpressionError {
    Syntax(String),
    Evaluation(String),
}

impl fmt::Display for ExpressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(msg) => write!(f, "invalid workflow expression: {msg}"),
            Self::Evaluation(msg) => write!(f, "workflow expression could not be evaluated: {msg}"),
        }
    }
}

impl std::error::Error for ExpressionError {}

/// Binary operators supported by `ExprNode::Binary`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinaryOperator {
    #[serde(rename = "==")]
    Eq,
    #[serde(rename = "!=")]
    Neq,
    #[serde(rename = "&&")]
    And,
    #[serde(rename = "||")]
    Or,
    #[serde(rename = "??")]
    Nullish,
}

impl BinaryOperator {
    fn precedence(self) -> u8 {
        match self {
            Self::Nullish => 1,
            Self::Or => 2,
            Self::And => 3,
            Self::Eq | Self::Neq => 4,
        }
    }
}

/// Fields selectable under the `steps.<stepId>` namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepField {
    Outcome,
    Attempts,
    Outputs { path: Vec<String> },
}

/// Fields selectable under the `gate` namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateField {
    Choice,
    Note,
    Actor,
}

/// Canonical 8-namespace reference path used by `ExprNode::Path`.
///
/// Parser aliases normalized into these variants:
/// - `paseo.context[.a.b]` -> `ExprPath::Event { path }`
/// - `paseo.inputs.<name>` -> `ExprPath::Inputs { name }`
/// - `paseo.execution.id` -> `ExprPath::ExecutionId`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprPath {
    Event { path: Vec<String> },
    Inputs { name: String },
    SubjectKey,
    SubjectData { path: Vec<String> },
    Steps { step_id: String, field: StepField },
    Gate { field: GateField },
    ExecutionId,
    PaseoPrompt,
    Values { name: String },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "namespace", rename_all = "snake_case")]
enum ExprPathWire {
    Event { path: Vec<String> },
    Inputs { name: String },
    Subject(SubjectPathWire),
    Steps(StepsPathWire),
    Gate { field: GateField },
    Execution { field: ExecutionFieldWire },
    Paseo { field: PaseoFieldWire },
    Values { name: String },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "field", rename_all = "snake_case")]
enum SubjectPathWire {
    Key,
    Data { path: Vec<String> },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StepsPathWire {
    step_id: String,
    field: StepFieldWire,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StepFieldWire {
    Outcome,
    Attempts,
    Outputs,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExecutionFieldWire {
    Id,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PaseoFieldWire {
    Prompt,
}

impl Serialize for ExprPath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Self::Event { path } => ExprPathWire::Event { path: path.clone() },
            Self::Inputs { name } => ExprPathWire::Inputs { name: name.clone() },
            Self::SubjectKey => ExprPathWire::Subject(SubjectPathWire::Key),
            Self::SubjectData { path } => {
                ExprPathWire::Subject(SubjectPathWire::Data { path: path.clone() })
            }
            Self::Steps { step_id, field } => {
                let (field, path) = match field {
                    StepField::Outcome => (StepFieldWire::Outcome, None),
                    StepField::Attempts => (StepFieldWire::Attempts, None),
                    StepField::Outputs { path } => (StepFieldWire::Outputs, Some(path.clone())),
                };
                ExprPathWire::Steps(StepsPathWire {
                    step_id: step_id.clone(),
                    field,
                    path,
                })
            }
            Self::Gate { field } => ExprPathWire::Gate { field: *field },
            Self::ExecutionId => ExprPathWire::Execution {
                field: ExecutionFieldWire::Id,
            },
            Self::PaseoPrompt => ExprPathWire::Paseo {
                field: PaseoFieldWire::Prompt,
            },
            Self::Values { name } => ExprPathWire::Values { name: name.clone() },
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ExprPath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ExprPathWire::deserialize(deserializer)?;
        match wire {
            ExprPathWire::Event { path } => {
                if path.iter().any(|s| s.is_empty()) {
                    return Err(serde::de::Error::custom(
                        "event path segments must be non-empty",
                    ));
                }
                Ok(Self::Event { path })
            }
            ExprPathWire::Inputs { name } => {
                if name.is_empty() {
                    return Err(serde::de::Error::custom("input name must be non-empty"));
                }
                Ok(Self::Inputs { name })
            }
            ExprPathWire::Subject(SubjectPathWire::Key) => Ok(Self::SubjectKey),
            ExprPathWire::Subject(SubjectPathWire::Data { path }) => {
                if path.is_empty() || path.iter().any(|s| s.is_empty()) {
                    return Err(serde::de::Error::custom(
                        "subject.data path must contain non-empty segments",
                    ));
                }
                Ok(Self::SubjectData { path })
            }
            ExprPathWire::Steps(s) => {
                if s.step_id.is_empty() {
                    return Err(serde::de::Error::custom("steps.stepId must be non-empty"));
                }
                match (s.field, s.path) {
                    (StepFieldWire::Outcome, None) => Ok(Self::Steps {
                        step_id: s.step_id,
                        field: StepField::Outcome,
                    }),
                    (StepFieldWire::Attempts, None) => Ok(Self::Steps {
                        step_id: s.step_id,
                        field: StepField::Attempts,
                    }),
                    (StepFieldWire::Outputs, Some(path))
                        if !path.is_empty() && path.iter().all(|seg| !seg.is_empty()) =>
                    {
                        Ok(Self::Steps {
                            step_id: s.step_id,
                            field: StepField::Outputs { path },
                        })
                    }
                    (StepFieldWire::Outputs, _) => Err(serde::de::Error::custom(
                        "steps.outputs requires a non-empty path",
                    )),
                    (_, Some(_)) => Err(serde::de::Error::custom(
                        "unexpected path field for steps outcome/attempts",
                    )),
                }
            }
            ExprPathWire::Gate { field } => Ok(Self::Gate { field }),
            ExprPathWire::Execution {
                field: ExecutionFieldWire::Id,
            } => Ok(Self::ExecutionId),
            ExprPathWire::Paseo {
                field: PaseoFieldWire::Prompt,
            } => Ok(Self::PaseoPrompt),
            ExprPathWire::Values { name } => {
                if name.is_empty() {
                    return Err(serde::de::Error::custom("value name must be non-empty"));
                }
                Ok(Self::Values { name })
            }
        }
    }
}

/// Element of an `ExprNode::Template`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TemplatePart {
    Text(String),
    Expr(ExprNode),
}

/// Pure-data expression AST with exact 5 variants matching Paseo `ExprNode`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExprNode {
    Literal {
        value: Value,
    },
    Path {
        path: ExprPath,
    },
    Not {
        value: Box<ExprNode>,
    },
    Binary {
        operator: BinaryOperator,
        left: Box<ExprNode>,
        right: Box<ExprNode>,
    },
    Template {
        parts: Vec<TemplatePart>,
    },
}

/// Evaluation snapshot of a workflow step's prior attempts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StepEvalState {
    pub outcome: Option<String>,
    pub outputs: Option<Map<String, Value>>,
    pub attempts: u32,
}

/// Evaluation snapshot of the most recently resolved gate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GateEvalState {
    pub choice: Option<String>,
    pub note: Option<String>,
    pub actor: Option<String>,
}

/// Evaluation snapshot of the workflow run's subject.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubjectEvalState {
    pub key: Option<String>,
    pub data: Map<String, Value>,
}

/// Read-only scope against which `ExprNode` expressions are evaluated.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExpressionContext {
    pub event: Value,
    pub prompt: String,
    pub inputs: BTreeMap<String, Value>,
    pub subject: SubjectEvalState,
    pub steps: BTreeMap<String, StepEvalState>,
    pub gate: GateEvalState,
    pub values: BTreeMap<String, ExprNode>,
    pub execution_id: Option<String>,
}

#[derive(Debug, Clone)]
enum Token {
    Literal(Value),
    Ident(String),
    Op(Operator),
    Dot,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    Not,
    Binary(BinaryOperator),
}

/// Parse a dotted reference path (including `paseo.*` aliases) into canonical `ExprPath`.
pub fn parse_expr_path(dotted: &str) -> Result<ExprPath, ExpressionError> {
    let parts: Vec<&str> = dotted
        .trim()
        .split('.')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(ExpressionError::Syntax("empty reference path".into()));
    }
    parse_path_segments(&parts)
}

/// Parse a standalone expression (optionally wrapped in `${{ ... }}` or `{{ ... }}`).
pub fn parse_expression(source: &str) -> Result<ExprNode, ExpressionError> {
    let unwrapped = unwrap_expression(source)?;
    let tokens = tokenize(unwrapped)?;
    let mut parser = Parser { tokens, index: 0 };
    let node = parser.parse_binary(0)?;
    if !matches!(parser.peek(), Token::End) {
        return Err(ExpressionError::Syntax("unexpected trailing token".into()));
    }
    Ok(node)
}

/// Parse a string containing zero, one, or many `${{ ... }}` or `{{ ... }}` interpolations.
///
/// - Plain string -> `ExprNode::Literal(Value::String(_))`
/// - Single interpolation spanning the whole string -> inner `ExprNode` (preserving type)
/// - Mixed template -> `ExprNode::Template` with adjacent strings merged
pub fn parse_template_expression(template: &str) -> Result<ExprNode, ExpressionError> {
    let mut parts: Vec<TemplatePart> = Vec::new();
    let mut cursor = 0usize;

    while cursor < template.len() {
        let Some((start, expr_start)) = find_next_interpolation(template, cursor) else {
            parts.push(TemplatePart::Text(template[cursor..].to_string()));
            break;
        };
        if start > cursor {
            parts.push(TemplatePart::Text(template[cursor..start].to_string()));
        }
        let Some(rel_end) = template[expr_start..].find("}}") else {
            return Err(ExpressionError::Syntax(
                "unterminated template interpolation".into(),
            ));
        };
        let end = expr_start + rel_end;
        let expr_text = template[expr_start..end].trim();
        if expr_text.is_empty() {
            return Err(ExpressionError::Syntax(
                "empty template interpolation".into(),
            ));
        }
        parts.push(TemplatePart::Expr(parse_expression(expr_text)?));
        cursor = end + 2;
    }

    Ok(normalize_template_parts(parts))
}

/// Collect all `ExprPath` references contained in an expression tree.
pub fn collect_expr_paths(expr: &ExprNode) -> Vec<&ExprPath> {
    let mut out = Vec::new();
    collect_paths_into(expr, &mut out);
    out
}

fn collect_paths_into<'a>(expr: &'a ExprNode, out: &mut Vec<&'a ExprPath>) {
    match expr {
        ExprNode::Literal { .. } => {}
        ExprNode::Path { path } => out.push(path),
        ExprNode::Not { value } => collect_paths_into(value, out),
        ExprNode::Binary { left, right, .. } => {
            collect_paths_into(left, out);
            collect_paths_into(right, out);
        }
        ExprNode::Template { parts } => {
            for part in parts {
                if let TemplatePart::Expr(node) = part {
                    collect_paths_into(node, out);
                }
            }
        }
    }
}

/// Evaluate an `ExprNode` against a read-only `ExpressionContext`.
pub fn evaluate_expression(
    expr: &ExprNode,
    context: &ExpressionContext,
) -> Result<Value, ExpressionError> {
    let mut seen_values = BTreeSet::new();
    eval_internal(expr, context, &mut seen_values)
}

/// Evaluate an `ExprNode` and format the resulting JSON value as a string.
pub fn evaluate_string_expression(
    expr: &ExprNode,
    context: &ExpressionContext,
) -> Result<String, ExpressionError> {
    let value = evaluate_expression(expr, context)?;
    Ok(format_interpolated_value(&value))
}

fn eval_internal(
    expr: &ExprNode,
    context: &ExpressionContext,
    seen_values: &mut BTreeSet<String>,
) -> Result<Value, ExpressionError> {
    match expr {
        ExprNode::Literal { value } => Ok(value.clone()),
        ExprNode::Path { path } => read_path(path, context, seen_values),
        ExprNode::Not { value } => {
            let v = eval_internal(value, context, seen_values)?;
            Ok(Value::Bool(!is_truthy(&v)))
        }
        ExprNode::Binary {
            operator,
            left,
            right,
        } => {
            let left_val = eval_internal(left, context, seen_values)?;
            match operator {
                BinaryOperator::And => {
                    if is_truthy(&left_val) {
                        eval_internal(right, context, seen_values)
                    } else {
                        Ok(left_val)
                    }
                }
                BinaryOperator::Or => {
                    if is_truthy(&left_val) {
                        Ok(left_val)
                    } else {
                        eval_internal(right, context, seen_values)
                    }
                }
                BinaryOperator::Nullish => {
                    if left_val.is_null() {
                        eval_internal(right, context, seen_values)
                    } else {
                        Ok(left_val)
                    }
                }
                BinaryOperator::Eq => {
                    let right_val = eval_internal(right, context, seen_values)?;
                    Ok(Value::Bool(same_json_value(&left_val, &right_val)))
                }
                BinaryOperator::Neq => {
                    let right_val = eval_internal(right, context, seen_values)?;
                    Ok(Value::Bool(!same_json_value(&left_val, &right_val)))
                }
            }
        }
        ExprNode::Template { parts } => {
            let mut output = String::new();
            for part in parts {
                match part {
                    TemplatePart::Text(text) => output.push_str(text),
                    TemplatePart::Expr(node) => {
                        let val = eval_internal(node, context, seen_values)?;
                        output.push_str(&format_interpolated_value(&val));
                    }
                }
            }
            Ok(Value::String(output))
        }
    }
}

fn read_path(
    path: &ExprPath,
    context: &ExpressionContext,
    seen_values: &mut BTreeSet<String>,
) -> Result<Value, ExpressionError> {
    match path {
        ExprPath::Event { path } => Ok(read_nested(&context.event, path)),
        ExprPath::Inputs { name } => Ok(context.inputs.get(name).cloned().unwrap_or(Value::Null)),
        ExprPath::SubjectKey => Ok(context
            .subject
            .key
            .clone()
            .map_or(Value::Null, Value::String)),
        ExprPath::SubjectData { path } => Ok(read_nested_map(&context.subject.data, path)),
        ExprPath::Steps { step_id, field } => {
            let Some(step) = context.steps.get(step_id) else {
                return Ok(match field {
                    StepField::Attempts => Value::Number(0.into()),
                    StepField::Outcome | StepField::Outputs { .. } => Value::Null,
                });
            };
            Ok(match field {
                StepField::Outcome => step.outcome.clone().map_or(Value::Null, Value::String),
                StepField::Attempts => Value::Number(step.attempts.into()),
                StepField::Outputs { path } => match &step.outputs {
                    Some(map) => read_nested_map(map, path),
                    None => Value::Null,
                },
            })
        }
        ExprPath::Gate { field } => {
            let value = match field {
                GateField::Choice => &context.gate.choice,
                GateField::Note => &context.gate.note,
                GateField::Actor => &context.gate.actor,
            };
            Ok(value.clone().map_or(Value::Null, Value::String))
        }
        ExprPath::ExecutionId => Ok(context
            .execution_id
            .clone()
            .map_or(Value::Null, Value::String)),
        ExprPath::PaseoPrompt => Ok(Value::String(context.prompt.clone())),
        ExprPath::Values { name } => {
            let Some(value_expr) = context.values.get(name) else {
                return Err(ExpressionError::Evaluation(format!(
                    "value {name} is unavailable"
                )));
            };
            if !seen_values.insert(name.clone()) {
                return Err(ExpressionError::Evaluation(format!(
                    "cyclic value reference: {name}"
                )));
            }
            let result = eval_internal(value_expr, context, seen_values);
            seen_values.remove(name);
            result
        }
    }
}

fn read_nested_map(root: &Map<String, Value>, segments: &[String]) -> Value {
    let Some((first, rest)) = segments.split_first() else {
        return Value::Object(root.clone());
    };
    let Some(next) = root.get(first) else {
        return Value::Null;
    };
    read_nested(next, rest)
}

fn read_nested(root: &Value, segments: &[String]) -> Value {
    let mut current = root;
    for seg in segments {
        let Some(obj) = current.as_object() else {
            return Value::Null;
        };
        let Some(next) = obj.get(seg) else {
            return Value::Null;
        };
        current = next;
    }
    current.clone()
}

/// Truthiness matching JS/Paseo: `null`, `false`, `0`, and `""` are falsy.
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn same_json_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| same_json_value(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|bv| same_json_value(v, bv)))
        }
        _ => false,
    }
}

fn format_interpolated_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn normalize_template_parts(raw: Vec<TemplatePart>) -> ExprNode {
    let mut merged: Vec<TemplatePart> = Vec::new();
    for part in raw {
        append_template_part(&mut merged, part);
    }

    match merged.len() {
        0 => ExprNode::Literal {
            value: Value::String(String::new()),
        },
        1 => match merged.pop().expect("len checked") {
            TemplatePart::Text(s) => ExprNode::Literal {
                value: Value::String(s),
            },
            TemplatePart::Expr(node) => node,
        },
        _ => ExprNode::Template { parts: merged },
    }
}

fn append_template_part(merged: &mut Vec<TemplatePart>, part: TemplatePart) {
    match part {
        TemplatePart::Text(text) => {
            if text.is_empty() {
                return;
            }
            if let Some(TemplatePart::Text(prev)) = merged.last_mut() {
                prev.push_str(&text);
            } else {
                merged.push(TemplatePart::Text(text));
            }
        }
        TemplatePart::Expr(ExprNode::Template { parts }) => {
            for nested in parts {
                append_template_part(merged, nested);
            }
        }
        TemplatePart::Expr(node) => merged.push(TemplatePart::Expr(node)),
    }
}

fn find_next_interpolation(template: &str, from: usize) -> Option<(usize, usize)> {
    let slice = &template[from..];
    let dollar = slice.find("${{").map(|i| from + i);
    let bare = slice.find("{{").map(|i| from + i);

    match (dollar, bare) {
        (None, None) => None,
        (Some(d), None) => Some((d, d + 3)),
        (Some(d), Some(b)) if d <= b => Some((d, d + 3)),
        (_, Some(b)) => {
            if b > 0 && template.as_bytes()[b - 1] == b'$' {
                Some((b - 1, b + 2))
            } else {
                Some((b, b + 2))
            }
        }
    }
}

fn unwrap_expression(source: &str) -> Result<&str, ExpressionError> {
    let trimmed = source.trim();
    if let Some(rest) = trimmed.strip_prefix("${{") {
        let inner = rest
            .strip_suffix("}}")
            .ok_or_else(|| ExpressionError::Syntax("unterminated expression".into()))?;
        return Ok(inner.trim());
    }
    if let Some(rest) = trimmed.strip_prefix("{{") {
        let inner = rest
            .strip_suffix("}}")
            .ok_or_else(|| ExpressionError::Syntax("unterminated expression".into()))?;
        return Ok(inner.trim());
    }
    Ok(trimmed)
}

fn parse_path_segments(parts: &[&str]) -> Result<ExprPath, ExpressionError> {
    match parts[0] {
        "event" => Ok(ExprPath::Event {
            path: parts[1..].iter().map(|s| (*s).to_string()).collect(),
        }),
        "inputs" if parts.len() == 2 => Ok(ExprPath::Inputs {
            name: parts[1].to_string(),
        }),
        "subject" => parse_subject_path(parts),
        "steps" => parse_steps_path(parts),
        "gate" if parts.len() == 2 => {
            let field = match parts[1] {
                "choice" => GateField::Choice,
                "note" => GateField::Note,
                "actor" => GateField::Actor,
                _ => {
                    return Err(ExpressionError::Syntax(format!(
                        "unsupported path {}",
                        parts.join(".")
                    )));
                }
            };
            Ok(ExprPath::Gate { field })
        }
        "execution" if parts.len() == 2 && parts[1] == "id" => Ok(ExprPath::ExecutionId),
        "values" if parts.len() == 2 => Ok(ExprPath::Values {
            name: parts[1].to_string(),
        }),
        "paseo" => parse_paseo_alias_path(parts),
        _ => Err(ExpressionError::Syntax(format!(
            "unsupported path {}",
            parts.join(".")
        ))),
    }
}

fn parse_subject_path(parts: &[&str]) -> Result<ExprPath, ExpressionError> {
    if parts.len() == 2 && parts[1] == "key" {
        return Ok(ExprPath::SubjectKey);
    }
    if parts.len() >= 3 && parts[1] == "data" {
        return Ok(ExprPath::SubjectData {
            path: parts[2..].iter().map(|s| (*s).to_string()).collect(),
        });
    }
    Err(ExpressionError::Syntax(format!(
        "unsupported path {}",
        parts.join(".")
    )))
}

fn parse_steps_path(parts: &[&str]) -> Result<ExprPath, ExpressionError> {
    if parts.len() < 3 {
        return Err(ExpressionError::Syntax(format!(
            "unsupported path {}",
            parts.join(".")
        )));
    }
    let step_id = parts[1].to_string();
    match parts[2] {
        "outcome" if parts.len() == 3 => Ok(ExprPath::Steps {
            step_id,
            field: StepField::Outcome,
        }),
        "attempts" if parts.len() == 3 => Ok(ExprPath::Steps {
            step_id,
            field: StepField::Attempts,
        }),
        "outputs" if parts.len() >= 4 => Ok(ExprPath::Steps {
            step_id,
            field: StepField::Outputs {
                path: parts[3..].iter().map(|s| (*s).to_string()).collect(),
            },
        }),
        _ => Err(ExpressionError::Syntax(format!(
            "unsupported path {}",
            parts.join(".")
        ))),
    }
}

fn parse_paseo_alias_path(parts: &[&str]) -> Result<ExprPath, ExpressionError> {
    match parts.get(1).copied() {
        Some("prompt") if parts.len() == 2 => Ok(ExprPath::PaseoPrompt),
        Some("context") => Ok(ExprPath::Event {
            path: parts[2..].iter().map(|s| (*s).to_string()).collect(),
        }),
        Some("inputs") if parts.len() == 3 => Ok(ExprPath::Inputs {
            name: parts[2].to_string(),
        }),
        Some("execution") if parts.len() == 3 && parts[2] == "id" => Ok(ExprPath::ExecutionId),
        _ => Err(ExpressionError::Syntax(format!(
            "unsupported path {}",
            parts.join(".")
        ))),
    }
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        self.tokens.get(self.index).unwrap_or(&Token::End)
    }

    fn next(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.index < self.tokens.len() {
            self.index += 1;
        }
        tok
    }

    fn parse_binary(&mut self, min_prec: u8) -> Result<ExprNode, ExpressionError> {
        let mut left = self.parse_prefix()?;
        while let Token::Op(Operator::Binary(op)) = *self.peek() {
            let prec = op.precedence();
            if prec < min_prec {
                break;
            }
            self.next();
            let right = self.parse_binary(prec + 1)?;
            left = ExprNode::Binary {
                operator: op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_prefix(&mut self) -> Result<ExprNode, ExpressionError> {
        match self.next() {
            Token::Literal(value) => Ok(ExprNode::Literal { value }),
            Token::Op(Operator::Not) => Ok(ExprNode::Not {
                value: Box::new(self.parse_prefix()?),
            }),
            Token::LParen => {
                let inner = self.parse_binary(0)?;
                match self.next() {
                    Token::RParen => Ok(inner),
                    _ => Err(ExpressionError::Syntax("missing ')'".into())),
                }
            }
            Token::LBracket => self.parse_array_literal(),
            Token::LBrace => self.parse_object_literal(),
            Token::Ident(first) => self.parse_path(first),
            Token::End => Err(ExpressionError::Syntax(
                "expression ended unexpectedly".into(),
            )),
            _ => Err(ExpressionError::Syntax("expected a value".into())),
        }
    }

    fn parse_path(&mut self, first: String) -> Result<ExprNode, ExpressionError> {
        let mut parts = vec![first];
        while matches!(self.peek(), Token::Dot) {
            self.next();
            match self.next() {
                Token::Ident(seg) => parts.push(seg),
                _ => return Err(ExpressionError::Syntax("expected path segment".into())),
            }
        }
        let borrowed: Vec<&str> = parts.iter().map(String::as_str).collect();
        Ok(ExprNode::Path {
            path: parse_path_segments(&borrowed)?,
        })
    }

    fn parse_array_literal(&mut self) -> Result<ExprNode, ExpressionError> {
        let mut values = Vec::new();
        if matches!(self.peek(), Token::RBracket) {
            self.next();
            return Ok(ExprNode::Literal {
                value: Value::Array(values),
            });
        }
        loop {
            values.push(self.read_json_literal()?);
            match self.next() {
                Token::RBracket => break,
                Token::Comma => {
                    if matches!(self.peek(), Token::RBracket) {
                        return Err(ExpressionError::Syntax(
                            "trailing comma in array literal".into(),
                        ));
                    }
                }
                _ => return Err(ExpressionError::Syntax("expected ',' or ']'".into())),
            }
        }
        Ok(ExprNode::Literal {
            value: Value::Array(values),
        })
    }

    fn parse_object_literal(&mut self) -> Result<ExprNode, ExpressionError> {
        let mut map = Map::new();
        if matches!(self.peek(), Token::RBrace) {
            self.next();
            return Ok(ExprNode::Literal {
                value: Value::Object(map),
            });
        }
        loop {
            let key = match self.next() {
                Token::Literal(Value::String(s)) => s,
                _ => {
                    return Err(ExpressionError::Syntax(
                        "object keys must be strings".into(),
                    ));
                }
            };
            if !matches!(self.next(), Token::Colon) {
                return Err(ExpressionError::Syntax("expected ':'".into()));
            }
            map.insert(key, self.read_json_literal()?);
            match self.next() {
                Token::RBrace => break,
                Token::Comma => {
                    if matches!(self.peek(), Token::RBrace) {
                        return Err(ExpressionError::Syntax(
                            "trailing comma in object literal".into(),
                        ));
                    }
                }
                _ => return Err(ExpressionError::Syntax("expected ',' or '}'".into())),
            }
        }
        Ok(ExprNode::Literal {
            value: Value::Object(map),
        })
    }

    fn read_json_literal(&mut self) -> Result<Value, ExpressionError> {
        match self.parse_prefix()? {
            ExprNode::Literal { value } => Ok(value),
            _ => Err(ExpressionError::Syntax(
                "JSON literals cannot contain paths or operators".into(),
            )),
        }
    }
}

fn tokenize(source: &str) -> Result<Vec<Token>, ExpressionError> {
    let mut tokens = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let c = source[i..].chars().next().expect("valid utf8 boundary");
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        match c {
            '.' => {
                tokens.push(Token::Dot);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '[' => {
                tokens.push(Token::LBracket);
                i += 1;
            }
            ']' => {
                tokens.push(Token::RBracket);
                i += 1;
            }
            '{' => {
                tokens.push(Token::LBrace);
                i += 1;
            }
            '}' => {
                tokens.push(Token::RBrace);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            ':' => {
                tokens.push(Token::Colon);
                i += 1;
            }
            '!' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    tokens.push(Token::Op(Operator::Binary(BinaryOperator::Neq)));
                    i += 2;
                } else {
                    tokens.push(Token::Op(Operator::Not));
                    i += 1;
                }
            }
            '=' if bytes.get(i + 1) == Some(&b'=') => {
                tokens.push(Token::Op(Operator::Binary(BinaryOperator::Eq)));
                i += 2;
            }
            '&' if bytes.get(i + 1) == Some(&b'&') => {
                tokens.push(Token::Op(Operator::Binary(BinaryOperator::And)));
                i += 2;
            }
            '|' if bytes.get(i + 1) == Some(&b'|') => {
                tokens.push(Token::Op(Operator::Binary(BinaryOperator::Or)));
                i += 2;
            }
            '?' if bytes.get(i + 1) == Some(&b'?') => {
                tokens.push(Token::Op(Operator::Binary(BinaryOperator::Nullish)));
                i += 2;
            }
            '"' => {
                let (s, next_i) = read_double_quoted(source, i)?;
                tokens.push(Token::Literal(Value::String(s)));
                i = next_i;
            }
            '\'' => {
                let (s, next_i) = read_single_quoted(source, i)?;
                tokens.push(Token::Literal(Value::String(s)));
                i = next_i;
            }
            '-' | '0'..='9' => {
                let (num, next_i) = read_number(source, i)?;
                tokens.push(Token::Literal(Value::Number(num)));
                i = next_i;
            }
            ch if ch.is_ascii_alphabetic() || ch == '_' => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
                {
                    i += 1;
                }
                let word = &source[start..i];
                match word {
                    "true" => tokens.push(Token::Literal(Value::Bool(true))),
                    "false" => tokens.push(Token::Literal(Value::Bool(false))),
                    "null" => tokens.push(Token::Literal(Value::Null)),
                    _ => tokens.push(Token::Ident(word.to_string())),
                }
            }
            other => {
                return Err(ExpressionError::Syntax(format!("unexpected token {other}")));
            }
        }
    }
    tokens.push(Token::End);
    Ok(tokens)
}

fn read_double_quoted(source: &str, start: usize) -> Result<(String, usize), ExpressionError> {
    let bytes = source.as_bytes();
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'"' {
            let raw = &source[start..=i];
            let parsed: String = serde_json::from_str(raw)
                .map_err(|_| ExpressionError::Syntax("invalid string literal".into()))?;
            return Ok((parsed, i + 1));
        }
        i += 1;
    }
    Err(ExpressionError::Syntax(
        "unterminated string literal".into(),
    ))
}

fn read_single_quoted(source: &str, start: usize) -> Result<(String, usize), ExpressionError> {
    let mut out = String::new();
    let mut chars = source[start + 1..].char_indices();
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some((_, '\\')) => out.push('\\'),
                Some((_, '\'')) => out.push('\''),
                Some((_, other)) => {
                    out.push('\\');
                    out.push(other);
                }
                None => {
                    return Err(ExpressionError::Syntax(
                        "unterminated string literal".into(),
                    ));
                }
            },
            '\'' => return Ok((out, start + 1 + offset + 1)),
            other => out.push(other),
        }
    }
    Err(ExpressionError::Syntax(
        "unterminated string literal".into(),
    ))
}

fn read_number(source: &str, start: usize) -> Result<(serde_json::Number, usize), ExpressionError> {
    let bytes = source.as_bytes();
    let mut i = start;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == int_start {
        return Err(ExpressionError::Syntax("invalid number literal".into()));
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return Err(ExpressionError::Syntax("invalid number literal".into()));
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return Err(ExpressionError::Syntax("invalid number literal".into()));
        }
    }
    let raw = &source[start..i];
    let num: serde_json::Number = serde_json::from_str(raw)
        .map_err(|_| ExpressionError::Syntax(format!("invalid number literal {raw}")))?;
    Ok((num, i))
}
