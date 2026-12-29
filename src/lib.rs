//! SCSS parser plugin - full-parse mode.
//!
//! Handles `.scss` and `.sass` files.
//! Parses source with tree-sitter-scss directly.
//!
//! SCSS is a superset of CSS.  This parser includes all CSS semantic types
//! and adds SCSS-specific constructs: variables, mixins, functions, includes,
//! extends, control-flow, and placeholder selectors.

use intentumdiff_plugin_sdk::{
    cst::CstNode,
    hash::structural_hash_with_memo,
    tree::{SemanticNode, SemanticNodeBuilder},
};

wit_bindgen::generate!({
    path: "wit/plugin.wit",
    world: "parser-plugin",
});

use crate::exports::intentdiff::plugin::parser::ExamplePair;
use crate::exports::intentdiff::plugin::parser::Guest;
use crate::exports::intentdiff::plugin::parser::LanguageInfoRecord;
use crate::exports::intentdiff::plugin::parser::ParserMode;

const PLUGIN_METADATA: &str = include_str!("../plugin_metadata.info");

fn language_info_for(ids: Vec<String>) -> Vec<LanguageInfoRecord> {
    let metadata = intentumdiff_plugin_sdk::metadata::parse_plugin_metadata(PLUGIN_METADATA);
    ids.into_iter()
        .map(|language_id| {
            let info = metadata.language_or_default(&language_id);
            LanguageInfoRecord {
                language_id: info.language_id,
                language_name: info.language_name,
                language_short_name: info.language_short_name,
                monaco_language: info.monaco_language,
                default_filename: info.default_filename,
                language_file_extensions: info.language_file_extensions,
                author: metadata.author().to_string(),
                plugin_version: metadata.plugin_version().to_string(),
                last_updated: metadata.last_updated().to_string(),
            }
        })
        .collect()
}
struct ScssParser;

const TRIVIA: &[&str] = &["comment", "single_line_comment", "whitespace"];

const SEMANTIC_TYPES: &[&str] = &[
    // ── CSS base ────────────────────────────────────────────────────────────
    "stylesheet",
    "rule_set",
    "declaration",
    "media_statement",
    "keyframes_statement",
    "keyframe_block",
    "import_statement",
    "supports_statement",
    "charset_statement",
    "namespace_statement",
    "at_rule",
    // CSS Selectors
    "class_selector",
    "id_selector",
    "type_selector",
    "pseudo_class_selector",
    "pseudo_element_selector",
    "attribute_selector",
    "universal_selector",
    "child_selector",
    "sibling_selector",
    "adjacent_sibling_selector",
    "descendant_selector",
    "selectors",
    // ── SCSS extensions ─────────────────────────────────────────────────────
    // Variable declaration: $var: value;
    "variable_declaration",
    // Mixin definition: @mixin name($args) { }
    "mixin_statement",
    "parameters",
    "parameter",
    // Mixin inclusion: @include mixin-name($args);
    "include_statement",
    // Function definition: @function name($args) { @return ...; }
    "function_statement",
    // Placeholder selector: %placeholder { }
    "placeholder_selector",
    // Extend: @extend %placeholder;
    "extend_statement",
    // Control flow
    "if_statement",
    "else_clause",
    "each_statement",
    "for_statement",
    "while_statement",
    // Return: @return value;
    "return_statement",
    // Error / warn / debug
    "error_statement",
    "warn_statement",
    "debug_statement",
];

fn is_semantic(node_type: &str) -> bool {
    SEMANTIC_TYPES.contains(&node_type)
}

fn label_for(node: &CstNode) -> String {
    if node.is_leaf() {
        return node.text_or_empty().to_string();
    }
    // Literal containers label with their captured source text (SDK-shared, issue #47).
    if let Some(label) = intentumdiff_plugin_sdk::ts_convert::literal_label(node) {
        return label;
    }
    match node.node_type.as_str() {
        "rule_set" => {
            for child in &node.children {
                if child.node_type == "selectors" {
                    return selector_text(child);
                }
            }
        }
        "declaration" => {
            for child in &node.children {
                if child.node_type == "property_name" {
                    return child.text_or_empty().to_string();
                }
            }
        }
        "variable_declaration" => {
            // "$var-name: value" — first child is typically the variable name
            for child in &node.children {
                if child.node_type == "variable_name" || child.is_leaf() {
                    let t = child.text_or_empty();
                    if !t.is_empty() && t != ":" {
                        return t.to_string();
                    }
                }
            }
        }
        "mixin_statement" | "function_statement" => {
            // @mixin name(...) — look for the name identifier
            let mut name: Option<String> = None;
            let mut parameters: Option<String> = None;
            for child in &node.children {
                if child.node_type == "parameters" {
                    let params = label_for(child);
                    if !params.is_empty() {
                        parameters = Some(params);
                    }
                    continue;
                }
                if child.node_type == "name" || child.node_type == "identifier" {
                    let t = child.text_or_empty();
                    if !t.is_empty() {
                        name = Some(t.to_string());
                    }
                    continue;
                }
                if child.is_leaf() {
                    let t = child.text_or_empty();
                    if !t.is_empty() && !matches!(t, "@mixin" | "@function" | "{" | "}" | "(") {
                        name = Some(t.to_string());
                    }
                }
            }
            if let Some(name) = name {
                if let Some(parameters) = parameters {
                    return format!("{}({})", name, parameters);
                }
                return name;
            }
        }
        "parameters" => {
            let parts: Vec<String> = node
                .children
                .iter()
                .map(label_for)
                .filter(|s| !s.is_empty())
                .collect();
            if !parts.is_empty() {
                return parts.join(", ");
            }
        }
        "parameter" => {
            for child in &node.children {
                if child.node_type == "variable" || child.node_type == "variable_name" {
                    return child.text_or_empty().to_string();
                }
                if child.is_leaf() {
                    let t = child.text_or_empty();
                    if !t.is_empty() {
                        return t.to_string();
                    }
                }
            }
        }
        "include_statement" => {
            // @include mixin-name(...)
            for child in &node.children {
                if child.node_type == "name" || child.node_type == "identifier" {
                    return child.text_or_empty().to_string();
                }
                if child.is_leaf() {
                    let t = child.text_or_empty();
                    if !t.is_empty() && !matches!(t, "@include" | "(") {
                        return t.to_string();
                    }
                }
            }
        }
        "extend_statement" => {
            // @extend %placeholder or @extend .selector
            for child in &node.children {
                if child.node_type == "placeholder_selector"
                    || child.node_type == "class_selector"
                    || child.is_leaf()
                {
                    let t = child.text_or_empty();
                    if !t.is_empty() && t != "@extend" {
                        return t.to_string();
                    }
                }
            }
        }
        "placeholder_selector" => {
            // %name
            for child in &node.children {
                if child.is_leaf() {
                    let t = child.text_or_empty();
                    if !t.is_empty() && t != "%" {
                        return format!("%{}", t);
                    }
                }
            }
        }
        "media_statement" => {
            if let Some(prelude) = node.text.as_deref().filter(|t| !t.is_empty()) {
                return prelude.to_string();
            }
            for child in &node.children {
                if matches!(
                    child.node_type.as_str(),
                    "keyword_query" | "feature_query" | "binary_query" | "media_query"
                ) {
                    return child.text_or_empty().to_string();
                }
            }
        }
        "keyframes_statement" => {
            for child in &node.children {
                if child.node_type == "keyframes_name" {
                    return child.text_or_empty().to_string();
                }
            }
        }
        "class_selector" => {
            for child in &node.children {
                if child.node_type == "class_name" || child.is_leaf() {
                    let t = child.text_or_empty();
                    if !t.is_empty() && t != "." {
                        return format!(".{}", t);
                    }
                }
            }
        }
        "id_selector" => {
            for child in &node.children {
                if child.node_type == "id_name" || child.is_leaf() {
                    let t = child.text_or_empty();
                    if !t.is_empty() && t != "#" {
                        return format!("#{}", t);
                    }
                }
            }
        }
        _ => {}
    }
    // Fallback: first non-empty leaf text
    for child in &node.children {
        if child.is_leaf() {
            let t = child.text_or_empty();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    node.node_type.clone()
}

/// Take the comments out of the tree, so that none is part of the name of a rule or of the file.
/// Those in a declaration stay: a script can read the text of a custom property.
fn drop_comments(node: &mut CstNode) {
    node.children.retain(|child| !matches!(child.node_type.as_str(), "comment" | "single_line_comment" | "js_comment"));
    node.children.iter_mut().filter(|child| child.node_type != "declaration").for_each(drop_comments);
}

fn selector_text(node: &CstNode) -> String {
    if node.is_leaf() {
        return node.text_or_empty().to_string();
    }
    let parts: Vec<String> = node
        .children
        .iter()
        .map(|c| {
            if c.is_leaf() {
                c.text_or_empty().to_string()
            } else {
                label_for(c)
            }
        })
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        node.node_type.clone()
    } else {
        parts.join(", ")
    }
}

/// Strict conversion: a node is kept only when its type is semantic; a non-semantic node
/// (a `block`, a property value, ...) is not converted. Declarations and nested rules under
/// a rule set's `block` are reconstructed from source by the host's style enrichment, which
/// lists every item under the enclosing rule set / mixin / function FLAT and gives
/// `@include` only its mixin name. Arguments are not recoverable that way, so
/// `include_statement`s are harvested from inside non-semantic subtrees and kept, flat,
/// under the nearest kept ancestor, the same place the host puts the items it rebuilds,
/// so it recognises them and does not add a second, argument-less copy (scss-parser#4).
///
/// The host rebuilds only rule sets, mixins and functions. Outside them, the contents of a
/// statement's `block` (and a `@keyframes` block list) are nobody else's, so they are
/// converted here, as children of the statement: the rule sets inside a top-level `@media`,
/// `@supports` or `@if`, and the declarations in a keyframe (scss-parser#6).
fn convert(
    node: &CstNode,
    id_prefix: &str,
    memo: &mut std::collections::HashMap<usize, String>,
) -> Option<SemanticNode> {
    convert_in(node, id_prefix, memo, false)
}

/// Node types whose block contents the host rebuilds from source (`enrich_style_children`).
fn host_rebuilds_contents(node_type: &str) -> bool {
    matches!(node_type, "rule_set" | "mixin_statement" | "function_statement")
}

fn convert_in(
    node: &CstNode,
    id_prefix: &str,
    memo: &mut std::collections::HashMap<usize, String>,
    host_rebuilt: bool,
) -> Option<SemanticNode> {
    if TRIVIA.contains(&node.node_type.as_str()) || !is_semantic(&node.node_type) {
        return None;
    }
    let host_rebuilt = host_rebuilt || host_rebuilds_contents(&node.node_type);
    let mut children = Vec::new();
    for (i, child) in node.children.iter().enumerate() {
        let id = format!("{}.{}", id_prefix, i);
        if node.node_type == "include_statement" {
            if child.node_type == "arguments" {
                include_arguments(child, &id, &mut children);
            }
            // A content block's includes are harvested by the enclosing statement.
            continue;
        }
        push_child(child, &id, memo, host_rebuilt, &mut children);
    }
    let hash = structural_hash_with_memo(node, memo);
    Some(
        SemanticNodeBuilder::new(
            id_prefix,
            &node.node_type,
            label_for(node),
            node.start_line,
            node.start_col,
            node.end_line,
            node.end_col,
            hash,
        )
        .children(children)
        .build(),
    )
}

/// Convert one CST child into `out`: kept when semantic; else, outside host-rebuilt
/// contents, a `block` / `keyframe_block_list` is looked through; else only its includes
/// are harvested.
fn push_child(
    child: &CstNode,
    id: &str,
    memo: &mut std::collections::HashMap<usize, String>,
    host_rebuilt: bool,
    out: &mut Vec<SemanticNode>,
) {
    match convert_in(child, id, memo, host_rebuilt) {
        Some(converted) => {
            out.push(converted);
            if child.node_type == "include_statement" {
                // Its content block's includes become its siblings.
                harvest_includes(child, id, memo, out);
            }
        }
        None if !host_rebuilt
            && matches!(child.node_type.as_str(), "block" | "keyframe_block_list") =>
        {
            for (j, grandchild) in child.children.iter().enumerate() {
                if TRIVIA.contains(&grandchild.node_type.as_str()) {
                    continue;
                }
                push_child(grandchild, &format!("{}.{}", id, j), memo, host_rebuilt, out);
            }
        }
        None => harvest_includes(child, id, memo, out),
    }
}

/// Every `include_statement` below a node that was not converted (trivia excepted),
/// including those nested in other includes' content blocks, in source order.
fn harvest_includes(
    node: &CstNode,
    id_prefix: &str,
    memo: &mut std::collections::HashMap<usize, String>,
    out: &mut Vec<SemanticNode>,
) {
    if TRIVIA.contains(&node.node_type.as_str()) {
        return;
    }
    for (i, child) in node.children.iter().enumerate() {
        let id = format!("{}.{}", id_prefix, i);
        if child.node_type == "include_statement" {
            if let Some(converted) = convert(child, &id, memo) {
                out.push(converted);
            }
        }
        harvest_includes(child, &id, memo, out);
    }
}

/// An `@include` argument as a leaf: `$name: value` for a keyword argument, else the value.
/// The value is its source text with whitespace runs collapsed (whitespace can separate
/// list items in Sass, so it is kept, not dropped); the label is also what the leaf hashes,
/// so `1px + 2px` -> `1px + 3px` changes both. Its text comes from `attach_source_text`.
fn include_arguments(arguments: &CstNode, id_prefix: &str, out: &mut Vec<SemanticNode>) {
    for (i, argument) in arguments.children.iter().enumerate() {
        if argument.node_type != "argument" {
            continue;
        }
        out.push(
            SemanticNodeBuilder::new(
                format!("{}.{}", id_prefix, i),
                "argument",
                argument.text_or_empty(),
                argument.start_line,
                argument.start_col,
                argument.end_line,
                argument.end_col,
                "",
            )
            .build(),
        );
    }
}

fn compact_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn line_starts(source: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

/// The source text between two CST positions (0-based row, byte column).
fn span_text<'a>(
    source: &'a str,
    starts: &[usize],
    (start_line, start_col): (u32, u32),
    (end_line, end_col): (u32, u32),
) -> Option<&'a str> {
    let start = starts.get(start_line as usize)? + start_col as usize;
    let end = starts.get(end_line as usize)? + end_col as usize;
    source.get(start..end)
}

/// Text the named-only CST cannot carry: an include argument's value lives in unnamed
/// tokens and in non-leaf literals (`integer_value(unit)`) whose digits never reach the
/// CST, and a media query's prelude is spread over query nodes. Both are read from source
/// here (scss-parser#4).
fn attach_source_text(node: &mut CstNode, source: &str, starts: &[usize]) {
    if node.node_type == "include_statement" {
        for arguments in node.children.iter_mut().filter(|c| c.node_type == "arguments") {
            for argument in arguments.children.iter_mut().filter(|c| c.node_type == "argument") {
                let end = (argument.end_line, argument.end_col);
                let named = argument.children.len() > 1 && argument.children[0].node_type == "variable";
                let text = if named {
                    let name = argument.children[0].text_or_empty().to_string();
                    let value = &argument.children[1];
                    span_text(source, starts, (value.start_line, value.start_col), end)
                        .map(|value| format!("{}: {}", name, compact_ws(value)))
                } else {
                    span_text(source, starts, (argument.start_line, argument.start_col), end)
                        .map(compact_ws)
                };
                argument.text = text;
            }
        }
    }
    if node.node_type == "media_statement" {
        // `@media <prelude> {`: the at-keyword is 6 bytes in any letter case.
        if let Some(block) = node.children.iter().find(|c| c.node_type == "block") {
            node.text = span_text(
                source,
                starts,
                (node.start_line, node.start_col + 6),
                (block.start_line, block.start_col),
            )
            .map(compact_ws);
        }
    }
    for child in &mut node.children {
        attach_source_text(child, source, starts);
    }
}

use intentumdiff_plugin_sdk::ts_convert::node_to_cst;

/// Deepest syntax tree the recursive conversion below will walk. The grammar nests some
/// inputs one level per line (bare `x` lines become a left-nested `descendant_selector`
/// chain under ERROR), so a few thousand lines would otherwise overflow the stack, which
/// in the Wasm sandbox is a trap rather than an error. Real stylesheets nest far less.
const MAX_TREE_DEPTH: usize = 256;

/// Depth of the tree-sitter tree, measured without recursion.
fn tree_depth(root: tree_sitter::Node<'_>) -> usize {
    let mut cursor = root.walk();
    let (mut depth, mut max) = (1usize, 1usize);
    loop {
        if cursor.goto_first_child() {
            depth += 1;
            max = max.max(depth);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return max;
            }
            depth -= 1;
        }
    }
}

fn parse_source(source: &str) -> Result<CstNode, String> {
    let mut parser = tree_sitter::Parser::new();
    let lang = tree_sitter_scss::LANGUAGE.into();
    parser
        .set_language(&lang)
        .map_err(|_| "Failed to load SCSS grammar".to_string())?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| "Parse failed".to_string())?;
    let depth = tree_depth(tree.root_node());
    if depth > MAX_TREE_DEPTH {
        return Err(format!(
            "SCSS syntax tree nests {depth} levels deep (limit {MAX_TREE_DEPTH})"
        ));
    }
    let mut cst = node_to_cst(tree.root_node(), source.as_bytes());
    attach_source_text(&mut cst, source, &line_starts(source));
    drop_comments(&mut cst);
    Ok(cst)
}

fn process_impl(source: &str) -> String {
    let root: CstNode = match parse_source(source) {
        Ok(n) => n,
        Err(e) => return format!(r#"{{"error":"{}"}}"#, e),
    };
    let mut memo: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
    let sem = match convert(&root, "0", &mut memo) {
        Some(n) => n,
        None => return r#"{"error":"Empty semantic tree"}"#.to_string(),
    };
    match serde_json::to_string(&sem) {
        Ok(s) => s,
        Err(e) => format!(r#"{{"error":"Serialisation error: {}"}}"#, e),
    }
}

impl Guest for ScssParser {
    fn get_parser_mode() -> ParserMode {
        ParserMode::FullParse
    }
    fn grammar_id() -> String {
        "scss".to_string()
    }
    fn detect_language(filename: String, _content: String) -> String {
        let lower = filename.to_lowercase();
        if lower.ends_with(".scss") || lower.ends_with(".sass") {
            return "scss".to_string();
        }
        String::new()
    }
    fn preprocess_source(source: String) -> String {
        source
    }
    fn example(_language: String) -> ExamplePair {
        ExamplePair {
            old: "$primary: blue;\n\n.button {\n  background: $primary;\n  color: white;\n  padding: 10px;\n}\n".to_string(),
            new: "$primary:     #2563eb;\n$primary-dark: #1d4ed8;\n$white:        #ffffff;\n\n@mixin button-base {\n  border: none;\n  border-radius: 6px;\n  cursor: pointer;\n  transition: background-color 0.2s ease;\n}\n\n.button {\n  @include button-base;\n  background-color: $primary;\n  color: $white;\n  padding: 8px 16px;\n\n  &:hover { background-color: $primary-dark; }\n  &:focus { outline: 2px solid #93c5fd; }\n}\n".to_string(),
        }
    }
    fn process(input: String, _language: String, _filename: String) -> String {
        process_impl(&input)
    }
    fn trivia_node_types() -> Vec<String> {
        TRIVIA.iter().map(|s| s.to_string()).collect()
    }
    fn language_ids() -> Vec<String> {
        vec!["scss".to_string()]
    }
    fn language_info() -> Vec<LanguageInfoRecord> {
        language_info_for(Self::language_ids())
    }
    fn priority() -> i32 {
        0
    }
}

export!(ScssParser);

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn compliance_process(source: &str) -> String {
        ScssParser::process(source.to_string(), "scss".to_string(), String::new())
    }

    fn compliance_detect(filename: &str, content: &str) -> String {
        ScssParser::detect_language(filename.to_string(), content.to_string())
    }

    intentumdiff_plugin_sdk::plugin_compliance_tests! {
        process: compliance_process,
        detect_fn: compliance_detect,
        detect_cases: [
            ("styles.scss", "", "scss"),
            ("THEME.SASS", "", "scss"),
            ("main.css", "", ""),
            ("notes.txt", "", ""),
        ],
        grammar_id: "scss",
        language_ids: ["scss"],
        samples: [
            &ScssParser::example("scss".to_string()).old,
            &ScssParser::example("scss".to_string()).new,
        ],
        exported_grammar_id: ScssParser::grammar_id,
        exported_language_ids: ScssParser::language_ids,
    }
    use crate::exports::intentdiff::plugin::parser::Guest;
    use intentumdiff_plugin_sdk::testing as t;
    use intentumdiff_plugin_sdk::tree::SemanticNode;

    #[test]
    fn grammar_id_nonempty() {
        assert!(!ScssParser::grammar_id().is_empty());
    }

    #[test]
    fn language_ids_contain_grammar_id() {
        let gid = ScssParser::grammar_id();
        let ids = ScssParser::language_ids();
        assert!(
            ids.contains(&gid),
            "language_ids {:?} must contain {:?}",
            ids,
            gid
        );
    }

    #[test]
    fn detect_language_scss() {
        assert_eq!(
            ScssParser::detect_language("styles.scss".to_string(), "".to_string()),
            "scss"
        );
    }

    #[test]
    fn detect_language_sass() {
        assert_eq!(
            ScssParser::detect_language("theme.sass".to_string(), "".to_string()),
            "scss"
        );
    }

    #[test]
    fn detect_language_unknown() {
        let r = ScssParser::detect_language("main.css".to_string(), "".to_string());
        assert_eq!(r.as_str(), "");
    }

    #[test]
    fn process_impl_empty_returns_valid_json() {
        let out = process_impl("");
        t::assert_valid_json(&out, "process(empty)");
    }

    fn parse(source: &str) -> SemanticNode {
        serde_json::from_str(&process_impl(source)).unwrap()
    }

    fn labels_by_type(node: &SemanticNode, node_type: &str, out: &mut Vec<String>) {
        if node.node_type == node_type {
            out.push(node.label.clone());
        }
        for child in &node.children {
            labels_by_type(child, node_type, out);
        }
    }

    fn labels(source: &str, node_type: &str) -> Vec<String> {
        let mut out = Vec::new();
        labels_by_type(&parse(source), node_type, &mut out);
        out
    }

    #[test]
    fn include_arguments_reach_the_tree() {
        // scss-parser#4: `.x { @include m(1px + 2px); }` had no node for the include or its
        // arguments, so `2px` -> `3px` diffed as style-only.
        let old = ".x { @include m(1px + 2px); }\n";
        let new = ".x { @include m(1px + 3px); }\n";
        assert_eq!(labels(old, "include_statement"), vec!["m".to_string()]);
        assert_eq!(labels(old, "argument"), vec!["1px + 2px".to_string()]);
        assert_eq!(labels(new, "argument"), vec!["1px + 3px".to_string()]);
        let argument_hash = |source: &str| {
            let root = parse(source);
            root.children[0].children[1].children[0].structural_hash.clone()
        };
        assert_ne!(argument_hash(old), argument_hash(new));

        // The include is kept under the rule set that owns it, flat, wherever it is nested:
        // in a nested rule, an `@if`, or another include's content block.
        let nested = "@mixin q { .y { @if $a { @include n($w: 1px, 2em) { @include k; } } } }\n";
        let root = parse(nested);
        let mixin = &root.children[0];
        let includes: Vec<(&str, Vec<&str>)> = mixin
            .children
            .iter()
            .filter(|c| c.node_type == "include_statement")
            .map(|c| (c.label.as_str(), c.children.iter().map(|a| a.label.as_str()).collect()))
            .collect();
        assert_eq!(includes, vec![("n", vec!["$w: 1px", "2em"]), ("k", vec![])]);
        let top_level: Vec<String> = parse("@include m { @include n(1px); }\n")
            .children
            .iter()
            .map(|c| c.label.clone())
            .collect();
        assert_eq!(top_level, vec!["m".to_string(), "n".to_string()]);

        // Spacing around a keyword argument's colon is not part of its value.
        assert_eq!(
            labels(".x { @include m(1px, $a: 2px); }\n", "argument"),
            labels(".x { @include m(1px,$a:2px); }\n", "argument")
        );
    }

    fn types_under(source: &str, parent: &str) -> Vec<(String, String)> {
        fn find<'a>(n: &'a SemanticNode, t: &str) -> Option<&'a SemanticNode> {
            if n.node_type == t {
                return Some(n);
            }
            n.children.iter().find_map(|c| find(c, t))
        }
        let root: SemanticNode = serde_json::from_str(&process_impl(source)).unwrap();
        find(&root, parent)
            .map(|n| n.children.iter().map(|c| (c.node_type.clone(), c.label.clone())).collect())
            .unwrap_or_default()
    }

    // buchochelliq-labs/intentumdiff-scss-parser#6: the contents of a top-level `@media`
    // block were not in the tree (the block is not semantic and the host rebuilds only rule
    // sets, mixins and functions), so `.a { color: red }` -> `blue` inside it was style-only.
    #[test]
    fn statement_blocks_outside_rule_sets_keep_their_contents() {
        let media = "@media (min-width: 600px) {\n  .a { color: red; }\n  .b { margin: 0; }\n}\n";
        let kids = types_under(media, "media_statement");
        let rules: Vec<_> = kids.iter().filter(|(t, _)| t == "rule_set").collect();
        assert_eq!(rules.len(), 2, "{kids:?}");
        let old: SemanticNode = serde_json::from_str(&process_impl(media)).unwrap();
        let new: SemanticNode =
            serde_json::from_str(&process_impl(&media.replace("red", "blue"))).unwrap();
        assert_ne!(old.structural_hash, new.structural_hash);

        let supports = "@supports (display: grid) {\n  .g { display: grid; }\n}\n";
        assert!(types_under(supports, "supports_statement").iter().any(|(t, _)| t == "rule_set"));

        let frames = "@keyframes fade {\n  from { opacity: 0; }\n  to { opacity: 1; }\n}\n";
        let blocks = types_under(frames, "keyframes_statement");
        assert_eq!(
            blocks.iter().filter(|(t, _)| t == "keyframe_block").count(),
            2,
            "{blocks:?}"
        );
        assert!(types_under(frames, "keyframe_block").iter().any(|(t, _)| t == "declaration"));
    }

    // Inside a rule set the host rebuilds the contents from source, so the parser must not
    // add them too: a nested `@media` keeps no converted rule sets of its own.
    #[test]
    fn nested_statement_blocks_stay_for_the_host_to_rebuild() {
        let nested = ".card {\n  @media (min-width: 600px) {\n    .a { color: red; }\n  }\n}\n";
        let kids = types_under(nested, "media_statement");
        assert!(!kids.iter().any(|(t, _)| t == "rule_set"), "{kids:?}");
    }

    #[test]
    fn media_queries_are_labelled_by_their_prelude() {
        // The scorecard cases filed with scss-parser#4: `@media (max-width: 300px)` was
        // labelled "" because query nodes carry no text in the CST.
        assert_eq!(
            labels("@media (max-width: 300px) {\n  a {b: c}\n}\n", "media_statement"),
            vec!["(max-width: 300px)".to_string()]
        );
        assert_eq!(
            labels("@media #{\"only screen\"} and\n       #{\"(min-width: 700px)\"} { x {y: z} }\n", "media_statement"),
            vec!["#{\"only screen\"} and #{\"(min-width: 700px)\"}".to_string()]
        );
    }

    #[test]
    fn process_impl_whitespace_returns_valid_json() {
        let out = process_impl("   \n  ");
        t::assert_valid_json(&out, "process(whitespace)");
    }
}
#[cfg(test)]
mod depth_limit_tests {
    use super::*;

    #[test]
    fn deeply_nested_input_is_an_error_not_a_stack_overflow() {
        let out = process_impl(&"x\n".repeat(2_000));
        let v: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        let message = v["error"].as_str().expect("error envelope");
        assert!(message.contains("nests"), "{message}");
    }

    #[test]
    fn nesting_up_to_the_limit_still_parses() {
        let out = process_impl(&"x\n".repeat(200));
        let v: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert!(v.get("error").is_none(), "{out}");
    }

    #[test]
    fn tree_depth_counts_levels() {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&tree_sitter_scss::LANGUAGE.into()).unwrap();
        let tree = parser.parse(".a { color: red; }", None).unwrap();
        assert!(tree_depth(tree.root_node()) >= 4);
        assert!(tree_depth(tree.root_node()) < 10);
    }

    #[test]
    fn a_comment_is_no_part_of_a_name() {
        let tree = |source: &str| {
            let mut tree: serde_json::Value = serde_json::from_str(&process_impl(source)).unwrap();
            fn without_places(node: &mut serde_json::Value) {
                node.as_object_mut().unwrap().remove("position");
                node["children"].as_array_mut().unwrap().iter_mut().for_each(without_places);
            }
            without_places(&mut tree);
            tree
        };
        let source = "@import url(\"a.css\");\na,\nb {\n  c: d;\n}\n";
        for commented in [
            source.replace("a,\n", "a,\n/* n */\n"),
            source.replace("a,\n", "/* n */\na,\n"),
            source.replace("  c", "  // n\n  c"),
            format!("{source}/* n */\n"),
        ] {
            assert_eq!(tree(source), tree(&commented), "{commented}");
        }
        assert_ne!(tree(source), tree(&source.replace("b {", "e {")));
        assert!(!tree("/* n */\n").to_string().contains("/* n */"));
    }
}
