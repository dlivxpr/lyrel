//! Grammar selection and declaration kinds for the structural matcher.

use tree_sitter::Language;

/// How a structural item's identity name is read off its node.
pub(crate) enum NameRule {
    /// The text of the first present node field — an identifier, key, or
    /// declaration name.
    Field(&'static [&'static str]),
    /// The first line of the node — a TOML table's `[section]` header, as
    /// opposed to the keys inside it.
    FirstLine,
    /// The node's header: its text up to the start of its `body` field (or
    /// the whole text when there is no body). What an `impl Foo for Bar`
    /// answers to, as opposed to the hundreds of lines inside it.
    Header,
    /// The name of the node's only `variable_declarator`. Several declarators
    /// in one statement (`const a = 1, b = 2`) have no single identity, so
    /// they stay anonymous.
    Declarator,
    /// Anonymous: identity is the full normalized text.
    Text,
}

pub(crate) struct KindSpec {
    /// The tree-sitter node kind, e.g. `function_item`.
    pub(crate) kind: &'static str,
    pub(crate) name: NameRule,
}

pub(crate) struct LangSpec {
    pub(crate) name: &'static str,
    pub(crate) extensions: &'static [&'static str],
    pub(crate) language: fn() -> Language,
    pub(crate) kinds: &'static [KindSpec],
}

const RUST_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "function_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "struct_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "union_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "enum_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "trait_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "impl_item",
        name: NameRule::Header,
    },
    KindSpec {
        kind: "mod_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "const_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "static_item",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "type_item",
        name: NameRule::Field(&["type_identifier", "name"]),
    },
    KindSpec {
        kind: "macro_definition",
        name: NameRule::Field(&["name"]),
    },
];

const PYTHON_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "function_definition",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "class_definition",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "import_statement",
        name: NameRule::Text,
    },
    KindSpec {
        kind: "import_from_statement",
        name: NameRule::Text,
    },
];

const GO_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "function_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "method_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "type_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "type_spec",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "type_alias",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "const_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "const_spec",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "var_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "var_spec",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "import_declaration",
        name: NameRule::Text,
    },
];

const JS_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "function_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "generator_function_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "class_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "lexical_declaration",
        name: NameRule::Declarator,
    },
    KindSpec {
        kind: "variable_declaration",
        name: NameRule::Declarator,
    },
    KindSpec {
        kind: "import_statement",
        name: NameRule::Text,
    },
];

/// TypeScript and TSX share these declarations; the two grammars differ only
/// in whether JSX is part of the expression grammar.
const TS_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "function_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "generator_function_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "function_signature",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "class_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "abstract_class_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "interface_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "type_alias_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "enum_declaration",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "module",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "internal_module",
        name: NameRule::Field(&["name"]),
    },
    KindSpec {
        kind: "lexical_declaration",
        name: NameRule::Declarator,
    },
    KindSpec {
        kind: "variable_declaration",
        name: NameRule::Declarator,
    },
    KindSpec {
        kind: "import_statement",
        name: NameRule::Text,
    },
];

const JSON_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "pair",
        name: NameRule::Field(&["key"]),
    },
    KindSpec {
        kind: "array",
        name: NameRule::Text,
    },
];

const TOML_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "pair",
        name: NameRule::Field(&["key"]),
    },
    KindSpec {
        kind: "table",
        name: NameRule::FirstLine,
    },
    KindSpec {
        kind: "table_array_element",
        name: NameRule::FirstLine,
    },
    KindSpec {
        kind: "comment",
        name: NameRule::Text,
    },
];

const YAML_KINDS: &[KindSpec] = &[
    KindSpec {
        kind: "block_mapping_pair",
        name: NameRule::Field(&["key"]),
    },
    KindSpec {
        kind: "block_sequence",
        name: NameRule::Text,
    },
    KindSpec {
        kind: "comment",
        name: NameRule::Text,
    },
];

pub(crate) const SPECS: &[LangSpec] = &[
    LangSpec {
        name: "rust",
        extensions: &["rs"],
        language: || tree_sitter_rust::LANGUAGE.into(),
        kinds: RUST_KINDS,
    },
    LangSpec {
        name: "javascript",
        extensions: &["js", "mjs", "cjs", "jsx"],
        language: || tree_sitter_javascript::LANGUAGE.into(),
        kinds: JS_KINDS,
    },
    LangSpec {
        name: "typescript",
        extensions: &["ts", "mts", "cts"],
        language: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        kinds: TS_KINDS,
    },
    LangSpec {
        name: "tsx",
        extensions: &["tsx"],
        language: || tree_sitter_typescript::LANGUAGE_TSX.into(),
        kinds: TS_KINDS,
    },
    LangSpec {
        name: "python",
        extensions: &["py", "pyi"],
        language: || tree_sitter_python::LANGUAGE.into(),
        kinds: PYTHON_KINDS,
    },
    LangSpec {
        name: "go",
        extensions: &["go"],
        language: || tree_sitter_go::LANGUAGE.into(),
        kinds: GO_KINDS,
    },
    LangSpec {
        name: "json",
        extensions: &["json"],
        language: || tree_sitter_json::LANGUAGE.into(),
        kinds: JSON_KINDS,
    },
    LangSpec {
        name: "toml",
        extensions: &["toml"],
        language: || tree_sitter_toml_ng::LANGUAGE.into(),
        kinds: TOML_KINDS,
    },
    LangSpec {
        name: "yaml",
        extensions: &["yaml", "yml"],
        language: || tree_sitter_yaml::LANGUAGE.into(),
        kinds: YAML_KINDS,
    },
];

pub(crate) fn spec(name: &str) -> Option<&'static LangSpec> {
    SPECS.iter().find(|s| s.name == name)
}

pub(crate) fn spec_for_extension(ext: &str) -> Option<&'static LangSpec> {
    SPECS.iter().find(|s| s.extensions.contains(&ext))
}

pub(crate) fn kind_spec(spec: &LangSpec, kind: &str) -> Option<&'static KindSpec> {
    spec.kinds.iter().find(|k| k.kind == kind)
}
