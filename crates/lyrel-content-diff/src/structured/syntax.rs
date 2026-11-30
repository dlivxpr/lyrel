use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::{ControlFlow, Range},
};

use tree_sitter::{Node, ParseOptions, Parser, Tree};

use super::ByteRange;
use crate::languages::{LangSpec, NameRule, kind_spec};

const MAX_NODES: usize = 24_000;
const MAX_DEPTH: usize = 256;
const MAX_PARSE_PROGRESS: usize = 20_000;
pub(super) const NONE: usize = usize::MAX;

pub(super) struct Syntax<'a> {
    pub text: &'a str,
    pub nodes: Vec<SyntaxNode>,
    pub leaves: Vec<usize>,
}

pub(super) struct SyntaxNode {
    pub span: ByteRange,
    pub parent: usize,
    pub end: usize,
    pub leaves: Range<usize>,
    pub height: u32,
    pub kind: u16,
    pub field: u16,
    pub hash: u64,
    scope: usize,
    pub declaration: Option<ByteRange>,
    pub identity: Option<ByteRange>,
    pub move_unit: bool,
    pub mapping: bool,
    pub class: TokenClass,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum TokenClass {
    Code,
    Delimiter,
    Comment,
    Recovery,
    Literal,
}

pub(super) fn parse(parser: &mut Parser, text: &str) -> Option<Tree> {
    let mut remaining = MAX_PARSE_PROGRESS;
    let mut progress = |_: &_| {
        remaining -= 1;
        if remaining == 0 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let options = ParseOptions::new().progress_callback(&mut progress);
    let result = parser.parse_with_options(
        &mut |offset, _| text.as_bytes().get(offset..).unwrap_or_default(),
        None,
        Some(options),
    );
    parser.reset();
    result
}

impl<'a> Syntax<'a> {
    pub fn collect(tree: &Tree, spec: &LangSpec, text: &'a str) -> Option<Self> {
        let mut syntax = Self {
            text,
            nodes: Vec::new(),
            leaves: Vec::new(),
        };
        let mut cursor = tree.walk();
        let mut parent = NONE;
        let mut depth = 0;
        'walk: loop {
            let node = cursor.node();
            let span = ByteRange {
                start: node.start_byte(),
                end: node.end_byte(),
            };
            // Empty/missing nodes must neither paint nor take ownership of a gap.
            // Skip invalid non-root spans without discarding other subtrees.
            if let Some(slice) = text.get(span.start..span.end)
                && (parent == NONE || span.start < span.end)
            {
                if syntax.nodes.len() == MAX_NODES || depth == MAX_DEPTH {
                    return None;
                }
                let class = token_class(node, slice);
                let declaration = declaration(spec, node, text);
                let index = syntax.nodes.len();
                let scope = if declaration.is_some() {
                    index
                } else if parent == NONE {
                    NONE
                } else {
                    syntax.nodes[parent].scope
                };
                syntax.nodes.push(SyntaxNode {
                    span,
                    parent,
                    end: 0,
                    leaves: syntax.leaves.len()..0,
                    height: 0,
                    kind: node.kind_id(),
                    field: cursor.field_id().map_or(0, |id| id.get()),
                    hash: 0,
                    scope,
                    declaration: declaration.map(|(header, _)| header),
                    identity: declaration.and_then(|(_, identity)| identity),
                    move_unit: node.is_named()
                        && !node.has_error()
                        && is_move_unit(node, declaration.is_some()),
                    mapping: matches!(
                        (spec.name, node.kind()),
                        ("json", "object") | ("yaml", "flow_mapping")
                    ),
                    class,
                });
                if !matches!(class, TokenClass::Comment | TokenClass::Literal)
                    && cursor.goto_first_child()
                {
                    parent = index;
                    depth += 1;
                    continue;
                }
                syntax.finish(index);
            }
            loop {
                if cursor.goto_next_sibling() {
                    continue 'walk;
                }
                if parent == NONE || !cursor.goto_parent() {
                    break 'walk;
                }
                syntax.finish(parent);
                parent = syntax.nodes[parent].parent;
                depth -= 1;
            }
        }
        if syntax.nodes.is_empty()
            || syntax
                .leaves
                .windows(2)
                .any(|pair| syntax.nodes[pair[0]].span.end > syntax.nodes[pair[1]].span.start)
        {
            return None;
        }
        Some(syntax)
    }

    fn finish(&mut self, index: usize) {
        let end = self.nodes.len();
        let node = &self.nodes[index];
        let mut hash = DefaultHasher::new();
        node.kind.hash(&mut hash);
        let mut height = 0;
        if index + 1 == end {
            self.text[node.span.start..node.span.end].hash(&mut hash);
            if node.span.start != node.span.end {
                self.leaves.push(index);
            }
        } else {
            for child in self.children(index, end) {
                let child = &self.nodes[child];
                child.field.hash(&mut hash);
                child.hash.hash(&mut hash);
                height = height.max(child.height + 1);
            }
        }
        let node = &mut self.nodes[index];
        node.hash = hash.finish();
        node.height = height;
        node.end = end;
        node.leaves.end = self.leaves.len();
    }

    pub fn children(&self, root: usize, end: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors((root + 1 < end).then_some(root + 1), move |&i| {
            let next = self.nodes[i].end;
            (next < end).then_some(next)
        })
    }

    pub fn slice(&self, range: ByteRange) -> &'a str {
        &self.text[range.start..range.end]
    }

    pub fn leaf_text(&self, index: usize) -> &'a str {
        self.slice(self.nodes[index].span)
    }

    pub fn gap(&self, index: usize) -> ByteRange {
        ByteRange {
            start: if index == 0 {
                0
            } else {
                self.nodes[self.leaves[index - 1]].span.end
            },
            end: if index == self.leaves.len() {
                self.text.len()
            } else {
                self.nodes[self.leaves[index]].span.start
            },
        }
    }

    pub fn header(&self, index: usize) -> Option<ByteRange> {
        self.nodes
            .get(self.nodes[index].scope)
            .and_then(|scope| scope.declaration)
    }

    pub fn gap_header(&self, index: usize, gap: ByteRange) -> Option<ByteRange> {
        let &node = self.leaves.get(index).or_else(|| self.leaves.last())?;
        let mut scope = self.nodes[node].scope;
        while let Some(node) = self.nodes.get(scope) {
            if node.span.start <= gap.start && gap.end <= node.span.end {
                return node.declaration;
            }
            scope = self
                .nodes
                .get(node.parent)
                .map_or(NONE, |parent| parent.scope);
        }
        None
    }
}

fn token_class(node: Node<'_>, text: &str) -> TokenClass {
    let kind = node.kind();
    if node.is_error() {
        // ERROR containers can still have valid children; descend through them.
        // An opaque recovery leaf uses the same lexical painting as literals.
        TokenClass::Recovery
    } else if kind.ends_with("comment") {
        TokenClass::Comment
    } else if matches!(
        kind,
        "string"
            | "string_literal"
            | "raw_string_literal"
            | "interpreted_string_literal"
            | "basic_string"
            | "literal_string"
            | "multiline_basic_string"
            | "multiline_literal_string"
            | "double_quote_scalar"
            | "single_quote_scalar"
            | "string_scalar"
            | "block_scalar"
            | "string_fragment"
            | "string_content"
            | "jsx_text"
    ) && !(kind == "string"
        && node
            .named_children(&mut node.walk())
            .any(|child| child.kind() == "interpolation"))
    {
        TokenClass::Literal
    } else if !node.is_named()
        && matches!(text, "(" | ")" | "[" | "]" | "{" | "}" | "," | ";" | ":")
    {
        TokenClass::Delimiter
    } else {
        TokenClass::Code
    }
}

fn declaration(
    spec: &LangSpec,
    node: Node<'_>,
    text: &str,
) -> Option<(ByteRange, Option<ByteRange>)> {
    let rule = kind_spec(spec, node.kind())
        .map(|kind| &kind.name)
        .or_else(|| {
            matches!(
                node.kind(),
                "method_definition"
                    | "abstract_method_signature"
                    | "method_signature"
                    | "flow_pair"
            )
            .then_some(&NameRule::Field(&["name", "key"]))
        })?;
    let header_end;
    let mut identity = None;
    match rule {
        NameRule::Field(fields) => {
            identity = fields
                .iter()
                .find_map(|field| node.child_by_field_name(field));
            header_end = node
                .child_by_field_name("body")
                .map(|body| body.start_byte())
                .or_else(|| {
                    node.child_by_field_name("value")
                        .map(|value| value.start_byte())
                })
                .or_else(|| {
                    matches!(node.kind(), "pair" | "block_mapping_pair" | "flow_pair").then(|| {
                        node.children(&mut node.walk())
                            .find(|child| matches!(child.kind(), "=" | ":"))
                            .map_or_else(
                                || first_line_end(node, text),
                                |separator| separator.end_byte(),
                            )
                    })
                })
                .unwrap_or_else(|| first_line_end(node, text));
        }
        NameRule::Header => {
            header_end = node
                .child_by_field_name("body")
                .map_or(node.end_byte(), |body| body.start_byte());
        }
        NameRule::FirstLine => header_end = first_line_end(node, text),
        NameRule::Declarator => {
            let mut cursor = node.walk();
            let declarator = node
                .named_children(&mut cursor)
                .find(|child| child.kind() == "variable_declarator")?;
            identity = declarator.child_by_field_name("name");
            header_end = declarator
                .child_by_field_name("value")
                .map_or(declarator.end_byte(), |value| value.start_byte());
        }
        NameRule::Text => return None,
    }
    let start = node.start_byte();
    let end = start + text.get(start..header_end)?.trim_end().len();
    let header = ByteRange { start, end };
    let identity = identity
        .map(|name| ByteRange {
            start: name.start_byte(),
            end: name.end_byte(),
        })
        .or_else(|| matches!(rule, NameRule::Header | NameRule::FirstLine).then_some(header));
    (start < end).then_some((header, identity))
}

fn first_line_end(node: Node<'_>, text: &str) -> usize {
    let start = node.start_byte();
    text.get(start..node.end_byte())
        .and_then(|slice| slice.find('\n'))
        .map_or(node.end_byte(), |length| start + length)
}

fn is_move_unit(node: Node<'_>, declaration: bool) -> bool {
    let kind = node.kind();
    declaration
        || kind.ends_with("_statement")
        || matches!(
            kind,
            "let_declaration"
                | "assignment"
                | "augmented_assignment"
                | "assignment_expression"
                | "block_sequence_item"
                | "flow_pair"
        )
        || node
            .parent()
            .is_some_and(|parent| matches!(parent.kind(), "array" | "flow_sequence"))
}
