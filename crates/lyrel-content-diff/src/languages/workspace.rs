//! Grammars already resolved by the workspace lockfile.

use super::{KindSpec, LangSpec, NameRule};

macro_rules! named {
    ($($kind:literal),+ $(,)?) => {
        &[$(KindSpec { kind: $kind, name: NameRule::Field(&["name", "declarator"]) }),+]
    };
}

pub(super) const SPECS: &[LangSpec] = &[
    LangSpec {
        name: "astro",
        extensions: &["astro"],
        language: || tree_sitter_astro_next::LANGUAGE.into(),
        kinds: named!("element"),
    },
    LangSpec {
        name: "bash",
        extensions: &["sh", "bash", "bats", "zsh"],
        language: || tree_sitter_bash::LANGUAGE.into(),
        kinds: named!("function_definition"),
    },
    LangSpec {
        name: "c",
        extensions: &["c", "h"],
        language: || tree_sitter_c::LANGUAGE.into(),
        kinds: named!("function_definition", "struct_specifier", "enum_specifier"),
    },
    LangSpec {
        name: "c_sharp",
        extensions: &["cs", "csx"],
        language: || tree_sitter_c_sharp::LANGUAGE.into(),
        kinds: named!(
            "method_declaration",
            "class_declaration",
            "struct_declaration",
            "interface_declaration",
            "namespace_declaration"
        ),
    },
    LangSpec {
        name: "cmake",
        extensions: &["cmake"],
        language: || tree_sitter_cmake::LANGUAGE.into(),
        kinds: named!("function_def", "macro_def"),
    },
    LangSpec {
        name: "cpp",
        extensions: &[
            "cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "h++", "ipp", "inl", "ixx",
        ],
        language: || tree_sitter_cpp::LANGUAGE.into(),
        kinds: named!(
            "function_definition",
            "class_specifier",
            "struct_specifier",
            "namespace_definition"
        ),
    },
    LangSpec {
        name: "css",
        extensions: &["css"],
        language: || tree_sitter_css::LANGUAGE.into(),
        kinds: named!("rule_set", "declaration"),
    },
    LangSpec {
        name: "diff",
        extensions: &["diff", "patch"],
        language: || tree_sitter_diff::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "elixir",
        extensions: &["ex", "exs"],
        language: || tree_sitter_elixir::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "embedded_template",
        extensions: &["erb", "ejs", "eex", "heex", "rhtml"],
        language: || tree_sitter_embedded_template::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "graphql",
        extensions: &["graphql", "gql", "graphqls"],
        language: || tree_sitter_graphql::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "html",
        extensions: &["html", "htm", "xhtml", "svg"],
        language: || tree_sitter_html::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "java",
        extensions: &["java"],
        language: || tree_sitter_java::LANGUAGE.into(),
        kinds: named!(
            "method_declaration",
            "constructor_declaration",
            "class_declaration",
            "interface_declaration",
            "enum_declaration",
            "record_declaration"
        ),
    },
    LangSpec {
        name: "jsdoc",
        extensions: &["jsdoc"],
        language: || tree_sitter_jsdoc::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "kotlin",
        extensions: &["kt", "kts"],
        language: || tree_sitter_kotlin_sg::LANGUAGE.into(),
        kinds: named!(
            "function_declaration",
            "class_declaration",
            "object_declaration"
        ),
    },
    LangSpec {
        name: "lua",
        extensions: &["lua"],
        language: || tree_sitter_lua::LANGUAGE.into(),
        kinds: named!("function_declaration"),
    },
    LangSpec {
        name: "make",
        extensions: &["mk", "mak"],
        language: || tree_sitter_make::LANGUAGE.into(),
        kinds: named!("rule"),
    },
    LangSpec {
        name: "markdown",
        extensions: &["md", "markdown", "mdown", "mkd", "mdx"],
        language: || tree_sitter_md::LANGUAGE.into(),
        kinds: named!("atx_heading", "setext_heading"),
    },
    LangSpec {
        name: "php",
        extensions: &["php", "phtml"],
        language: || tree_sitter_php::LANGUAGE_PHP.into(),
        kinds: named!(
            "function_definition",
            "method_declaration",
            "class_declaration",
            "interface_declaration"
        ),
    },
    LangSpec {
        name: "proto",
        extensions: &["proto"],
        language: || tree_sitter_proto::LANGUAGE.into(),
        kinds: named!("message", "enum", "service", "rpc"),
    },
    LangSpec {
        name: "ruby",
        extensions: &["rb", "rake", "gemspec", "ru"],
        language: || tree_sitter_ruby::LANGUAGE.into(),
        kinds: named!("method", "singleton_method", "class", "module"),
    },
    LangSpec {
        name: "scala",
        extensions: &["scala", "sc", "sbt"],
        language: || tree_sitter_scala::LANGUAGE.into(),
        kinds: named!(
            "function_definition",
            "class_definition",
            "object_definition",
            "trait_definition"
        ),
    },
    LangSpec {
        name: "sql",
        extensions: &["sql"],
        language: || tree_sitter_sequel::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "svelte",
        extensions: &["svelte"],
        language: || tree_sitter_svelte_next::LANGUAGE.into(),
        kinds: &[],
    },
    LangSpec {
        name: "swift",
        extensions: &["swift"],
        language: || tree_sitter_swift::LANGUAGE.into(),
        kinds: named!(
            "function_declaration",
            "class_declaration",
            "protocol_declaration"
        ),
    },
    LangSpec {
        name: "zig",
        extensions: &["zig", "zon"],
        language: || tree_sitter_zig::LANGUAGE.into(),
        kinds: named!("function_declaration"),
    },
    LangSpec {
        name: "php_only",
        extensions: &[],
        language: || tree_sitter_php::LANGUAGE_PHP_ONLY.into(),
        kinds: named!(
            "function_definition",
            "method_declaration",
            "class_declaration"
        ),
    },
    LangSpec {
        name: "markdown_inline",
        extensions: &[],
        language: || tree_sitter_md::INLINE_LANGUAGE.into(),
        kinds: &[],
    },
];
