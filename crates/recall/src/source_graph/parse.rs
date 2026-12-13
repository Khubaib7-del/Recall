//! Rust source parsing and symbol extraction with tree-sitter.
//!
//! One real parser handles malformed input without failing: tree-sitter
//! recovers from syntax errors, so a broken file still yields the declarations
//! it could parse, and the count of error nodes is recorded. Comments and
//! string contents are never identifiers, because they are real AST nodes of
//! their own - a `fn` in a comment cannot become a symbol.
//!
//! The extractor produces three things per file: nodes (declarations with
//! exact spans and qualified paths), pending references (imports, type names,
//! call targets) that the index resolves against the whole graph, and
//! fingerprints for duplicate detection.

use super::duplicates::Fingerprint;
use super::graph::EdgeKind;
use super::{SourceSpan, SymbolKind};
use tree_sitter::{Node, Parser};

/// Parsing support per path. Rust is the first-class language; anything else
/// is reported as unsupported rather than guessed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
}

impl Language {
    pub fn label(self) -> &'static str {
        match self {
            Language::Rust => "rust",
        }
    }
}

/// Language from a workspace-relative path, if supported.
pub fn language_for(path: &str) -> Option<Language> {
    let extension = std::path::Path::new(path)
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
    match extension.as_deref() {
        Some("rs") => Some(Language::Rust),
        _ => None,
    }
}

/// A reference the extractor saw but cannot resolve by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingRef {
    /// Node that owns the evidence (the current scope or function).
    pub from: String,
    pub kind: EdgeKind,
    pub target: Target,
    pub span: SourceSpan,
}

/// What a reference points at, before graph-wide resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// An already-known node (structural edges such as Defines/Contains).
    Node(String),
    /// A normalized `use` path (`crate::a::b`, `std::fmt::Debug`); the last
    /// segment may be `*` for a glob.
    ImportPath(Vec<String>),
    /// A path written in type position (`crate::b::Beta`).
    TypePath(Vec<String>),
    /// A bare name in type position.
    TypeName(String),
    /// A bare name in call position.
    CallName(String),
    /// `receiver::name` or `value.name()`.
    Method {
        receiver: Option<String>,
        name: String,
    },
}

/// Everything one file contributes to the index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FileExtraction {
    pub nodes: Vec<super::SymbolNode>,
    pub refs: Vec<PendingRef>,
    pub fingerprints: Vec<Fingerprint>,
    /// Tree-sitter ERROR or MISSING nodes; zero for a clean parse.
    pub error_nodes: usize,
}

/// Parse one Rust file. `file` is workspace-relative, `digest` the SHA-256 of
/// exactly `source`.
pub(crate) fn parse_rust(file: &str, digest: &str, source: &str) -> FileExtraction {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .is_err()
    {
        // The grammar is compiled in; this cannot happen at runtime, but a
        // failed setup must not index anything.
        return FileExtraction::default();
    }
    let Some(tree) = parser.parse(source, None) else {
        return FileExtraction::default();
    };
    let root = tree.root_node();
    let error_nodes = count_errors(root);
    let module = module_path(file);
    let file_id = format!("file:{file}");
    let mut extractor = Extractor {
        file,
        digest,
        source,
        nodes: Vec::new(),
        refs: Vec::new(),
        fingerprints: Vec::new(),
        used_ids: std::collections::BTreeSet::new(),
    };
    extractor.nodes.push(super::SymbolNode {
        id: file_id.clone(),
        kind: SymbolKind::File,
        name: file.to_string(),
        qualified_path: module.clone(),
        file: file.to_string(),
        span: span_of(root),
        file_digest: digest.to_string(),
        is_test: false,
    });
    extractor.used_ids.insert(file_id.clone());
    let context = Context {
        module,
        scope: file_id.clone(),
        path_prefix: extractor.nodes[0].qualified_path.clone(),
        owner: file_id,
        in_body: false,
        scope_is_module: true,
    };
    extractor.visit_list(root, &context);
    FileExtraction {
        nodes: extractor.nodes,
        refs: extractor.refs,
        fingerprints: extractor.fingerprints,
        error_nodes,
    }
}

/// Crate-style module path for a file: `src/lib.rs` and `src/main.rs` are the
/// crate root, `src/foo/bar.rs` is `crate::foo::bar`, `src/foo/mod.rs` is
/// `crate::foo`. Files outside `src/` keep their own path segments
/// (`tests/cli.rs` is `tests::cli`), because they are separate targets.
pub fn module_path(file: &str) -> String {
    let components: Vec<&str> = file.split('/').filter(|part| !part.is_empty()).collect();
    let (mut segments, name) = match components.split_first() {
        Some((first, rest)) if *first == "src" => (vec![String::from("crate")], rest.join("/")),
        _ => (Vec::new(), components.join("/")),
    };
    let stem = name
        .strip_suffix(".rs")
        .unwrap_or(name.as_str())
        .to_string();
    let mut parts: Vec<&str> = stem.split('/').collect();
    if let Some(last) = parts.last() {
        if matches!(*last, "lib" | "main" | "mod") {
            parts.pop();
        }
    }
    for part in parts {
        if !part.is_empty() {
            segments.push(part.to_string());
        }
    }
    if segments.is_empty() {
        String::from("crate")
    } else {
        segments.join("::")
    }
}

fn count_errors(node: Node) -> usize {
    let mut count = usize::from(node.is_error() || node.is_missing());
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        count += count_errors(child);
    }
    count
}

fn span_of(node: Node) -> SourceSpan {
    SourceSpan::new(
        node.start_byte(),
        node.end_byte(),
        node.start_position().row + 1,
        node.end_position().row + 1,
    )
}

struct Context {
    /// Module path used to normalize `self`/`super` imports.
    module: String,
    /// Nearest scope node (file, module, trait, impl).
    scope: String,
    /// Prefix for the qualified path of declarations in this scope.
    path_prefix: String,
    /// Nearest symbol that owns references and calls.
    owner: String,
    /// Inside an implementation or trait body (functions are methods).
    in_body: bool,
    /// The current scope declares items (file or module) rather than
    /// containing them (impl, trait, function body).
    scope_is_module: bool,
}

struct Extractor<'a> {
    file: &'a str,
    digest: &'a str,
    source: &'a str,
    nodes: Vec<super::SymbolNode>,
    refs: Vec<PendingRef>,
    fingerprints: Vec<Fingerprint>,
    used_ids: std::collections::BTreeSet<String>,
}

impl<'a> Extractor<'a> {
    fn text(&self, node: Node) -> &'a str {
        &self.source[node.start_byte()..node.end_byte()]
    }

    fn unique_id(&mut self, qualified: &str) -> String {
        let base = format!("sym:{}#{qualified}", self.file);
        let mut id = base.clone();
        let mut ordinal = 2;
        while !self.used_ids.insert(id.clone()) {
            id = format!("{base}#{ordinal}");
            ordinal += 1;
        }
        id
    }

    fn add_node(
        &mut self,
        kind: SymbolKind,
        name: String,
        qualified: String,
        node: Node,
        is_test: bool,
    ) -> String {
        let id = self.unique_id(&qualified);
        self.nodes.push(super::SymbolNode {
            id: id.clone(),
            kind,
            name,
            qualified_path: qualified,
            file: self.file.to_string(),
            span: span_of(node),
            file_digest: self.digest.to_string(),
            is_test,
        });
        id
    }

    fn push_ref(&mut self, from: &str, kind: EdgeKind, target: Target, node: Node) {
        self.refs.push(PendingRef {
            from: from.to_string(),
            kind,
            target,
            span: span_of(node),
        });
    }

    /// Visit a node's children in source order, pairing `#[...]` attributes
    /// with the item that follows them.
    fn visit_list(&mut self, node: Node, context: &Context) {
        let mut pending: Vec<String> = Vec::new();
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "attribute_item" | "inner_attribute_item" => {
                    pending.push(self.text(child).to_string());
                }
                "line_comment" | "block_comment" => {}
                _ => {
                    let is_test = pending.iter().any(|attribute| marks_test(attribute));
                    pending.clear();
                    self.visit(child, context, is_test);
                }
            }
        }
    }

    fn visit(&mut self, node: Node, context: &Context, is_test: bool) {
        match node.kind() {
            "mod_item" => self.visit_mod(node, context),
            "function_item" => self.visit_function(node, context, is_test),
            "struct_item" | "union_item" => {
                self.visit_type_declaration(node, context, SymbolKind::Struct)
            }
            "enum_item" => self.visit_type_declaration(node, context, SymbolKind::Enum),
            "trait_item" => self.visit_trait(node, context),
            "impl_item" => self.visit_impl(node, context),
            "type_item" => self.visit_type_declaration(node, context, SymbolKind::TypeAlias),
            "const_item" => self.visit_type_declaration(node, context, SymbolKind::Const),
            "static_item" => self.visit_type_declaration(node, context, SymbolKind::Static),
            "macro_definition" => self.visit_named(node, context, SymbolKind::Macro, false),
            "use_declaration" => self.visit_use(node, context),
            "call_expression" => self.visit_call(node, context),
            "type_identifier" => {
                let name = self.text(node).to_string();
                self.push_ref(
                    &context.owner,
                    EdgeKind::References,
                    Target::TypeName(name),
                    node,
                );
            }
            "scoped_type_identifier" => {
                let path = flatten_path(self.text(node));
                if path.len() > 1 {
                    let owner = context.owner.clone();
                    self.push_ref(&owner, EdgeKind::References, Target::TypePath(path), node);
                } else {
                    let owner = context.owner.clone();
                    self.push_ref(
                        &owner,
                        EdgeKind::References,
                        Target::TypeName(self.text(node).to_string()),
                        node,
                    );
                }
            }
            // Content of comments and strings is data, never code.
            "line_comment" | "block_comment" | "string_literal" | "raw_string_literal"
            | "char_literal" => {}
            _ => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.visit(child, context, false);
                }
            }
        }
    }

    fn visit_mod(&mut self, node: Node, context: &Context) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_string();
        let qualified = format!("{}::{name}", context.path_prefix);
        // `mod a;` is represented by the file it names when that file is
        // indexed; only an inline body is a node of its own.
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let id = self.add_node(SymbolKind::Module, name, qualified.clone(), node, false);
        self.link_scope(context, &id, node);
        let inner = Context {
            module: qualified.clone(),
            scope: id.clone(),
            path_prefix: qualified,
            owner: id,
            in_body: false,
            scope_is_module: true,
        };
        self.visit_list(body, &inner);
    }

    fn visit_function(&mut self, node: Node, context: &Context, is_test: bool) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_string();
        let qualified = format!("{}::{name}", context.path_prefix);
        let kind = if context.in_body {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let id = self.add_node(kind, name.clone(), qualified, node, is_test);
        self.link_scope(context, &id, node);
        let inner = Context {
            module: context.module.clone(),
            scope: id.clone(),
            path_prefix: context.path_prefix.clone(),
            owner: id.clone(),
            in_body: true,
            scope_is_module: false,
        };
        // Parameters and return type belong to the function; the body keeps
        // the function as the owner of its references and calls.
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.id() == name_node.id() {
                continue;
            }
            self.visit(child, &inner, false);
        }
        self.fingerprint(&id, &name, node);
    }

    fn visit_type_declaration(&mut self, node: Node, context: &Context, kind: SymbolKind) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_string();
        let qualified = format!("{}::{name}", context.path_prefix);
        let id = self.add_node(kind, name, qualified, node, false);
        self.link_scope(context, &id, node);
        let inner = Context {
            module: context.module.clone(),
            scope: context.scope.clone(),
            path_prefix: context.path_prefix.clone(),
            owner: id,
            in_body: context.in_body,
            scope_is_module: context.scope_is_module,
        };
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.id() == name_node.id() {
                continue;
            }
            self.visit(child, &inner, false);
        }
    }

    fn visit_trait(&mut self, node: Node, context: &Context) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_string();
        let qualified = format!("{}::{name}", context.path_prefix);
        let id = self.add_node(SymbolKind::Trait, name, qualified.clone(), node, false);
        self.link_scope(context, &id, node);
        let inner = Context {
            module: context.module.clone(),
            scope: id.clone(),
            path_prefix: qualified,
            owner: id.clone(),
            in_body: true,
            scope_is_module: false,
        };
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.id() == name_node.id() {
                continue;
            }
            self.visit(child, &inner, false);
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_list(body, &inner);
        }
    }

    fn visit_impl(&mut self, node: Node, context: &Context) {
        let type_node = node.child_by_field_name("type");
        let trait_node = node.child_by_field_name("trait");
        let type_name = type_node.map(|child| self.text(child).to_string());
        let trait_name = trait_node.map(|child| self.text(child).to_string());
        let display = match (&trait_name, &type_name) {
            (Some(trait_name), Some(type_name)) => format!("{trait_name} for {type_name}"),
            (None, Some(type_name)) => type_name.clone(),
            _ => String::from("?"),
        };
        let qualified = format!("{}::impl:{display}", context.path_prefix);
        let id = self.add_node(
            SymbolKind::Impl,
            format!("impl {display}"),
            qualified,
            node,
            false,
        );
        self.link_scope(context, &id, node);
        if let Some(trait_name) = &trait_name {
            self.push_ref(
                &id,
                EdgeKind::Implements,
                Target::TypeName(trait_name.clone()),
                trait_node.unwrap_or(node),
            );
        }
        if let Some(type_name) = &type_name {
            self.push_ref(
                &id,
                EdgeKind::Implements,
                Target::TypeName(type_name.clone()),
                type_node.unwrap_or(node),
            );
        }
        // Methods are named under their type so a call `Type::method` can
        // resolve; the impl node still records the trait relation.
        let base = type_name
            .as_deref()
            .map(type_base_name)
            .unwrap_or_else(|| String::from("?"));
        let inner = Context {
            module: context.module.clone(),
            scope: id.clone(),
            path_prefix: format!("{}::{base}", context.path_prefix),
            owner: id.clone(),
            in_body: true,
            scope_is_module: false,
        };
        if let Some(body) = node.child_by_field_name("body") {
            self.visit_list(body, &inner);
        }
    }

    fn visit_named(&mut self, node: Node, context: &Context, kind: SymbolKind, is_test: bool) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_string();
        let qualified = format!("{}::{name}", context.path_prefix);
        let id = self.add_node(kind, name, qualified, node, is_test);
        self.link_scope(context, &id, node);
    }

    /// Record the structural relation between the current scope and a
    /// declaration: a file or module *defines* it, an impl, trait or function
    /// body *contains* it.
    fn link_scope(&mut self, context: &Context, id: &str, node: Node) {
        let kind = if context.scope_is_module {
            EdgeKind::Defines
        } else {
            EdgeKind::Contains
        };
        self.push_ref(&context.scope, kind, Target::Node(id.to_string()), node);
    }

    fn visit_use(&mut self, node: Node, context: &Context) {
        let Some(argument) = node.child_by_field_name("argument") else {
            return;
        };
        let mut paths = Vec::new();
        flatten_use(self.text(argument), &mut paths);
        for (segments, _alias) in paths {
            let normalized = normalize_use_path(&segments, &context.module);
            if normalized.is_empty() {
                continue;
            }
            self.push_ref(
                &context.scope,
                EdgeKind::Imports,
                Target::ImportPath(normalized),
                argument,
            );
        }
    }

    fn visit_call(&mut self, node: Node, context: &Context) {
        if let Some(function) = node.child_by_field_name("function") {
            match function.kind() {
                "identifier" => {
                    let name = self.text(function).to_string();
                    self.push_ref(
                        &context.owner,
                        EdgeKind::Calls,
                        Target::CallName(name),
                        function,
                    );
                }
                "field_expression" => {
                    let receiver = function
                        .child_by_field_name("value")
                        .map(|value| self.text(value).trim().to_string());
                    if let Some(field) = function.child_by_field_name("field") {
                        let name = self.text(field).to_string();
                        self.push_ref(
                            &context.owner,
                            EdgeKind::Calls,
                            Target::Method { receiver, name },
                            field,
                        );
                    }
                }
                "scoped_identifier" => {
                    let receiver = function
                        .child_by_field_name("path")
                        .map(|path| self.text(path).trim().to_string());
                    if let Some(name_node) = function.child_by_field_name("name") {
                        let name = self.text(name_node).to_string();
                        self.push_ref(
                            &context.owner,
                            EdgeKind::Calls,
                            Target::Method { receiver, name },
                            name_node,
                        );
                    }
                }
                "generic_function" => {
                    if let Some(inner) = function.child_by_field_name("function") {
                        self.visit_call_target(inner, context);
                    }
                }
                _ => {}
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.visit(child, context, false);
        }
    }

    fn visit_call_target(&mut self, function: Node, context: &Context) {
        if function.kind() == "identifier" {
            let name = self.text(function).to_string();
            self.push_ref(
                &context.owner,
                EdgeKind::Calls,
                Target::CallName(name),
                function,
            );
        }
    }

    /// Exact and structural token fingerprints of one function body, for the
    /// duplicate foundation. Only functions above a small token threshold are
    /// recorded; tiny accessors and one-liners would only produce noise.
    fn fingerprint(&mut self, id: &str, name: &str, node: Node) {
        let mut exact: Vec<String> = Vec::new();
        let mut structural: Vec<String> = Vec::new();
        let mut cursor = node.walk();
        let mut stack = vec![node];
        while let Some(current) = stack.pop() {
            if current.child_count() == 0 {
                let kind = current.kind();
                let text = self.text(current);
                match kind {
                    "line_comment" | "block_comment" => continue,
                    _ => {}
                }
                exact.push(text.to_string());
                if matches!(
                    kind,
                    "identifier" | "type_identifier" | "field_identifier" | "lifetime"
                ) {
                    structural.push(String::from("ID"));
                } else if kind.ends_with("_literal") || kind == "string_content" {
                    structural.push(String::from("LIT"));
                } else {
                    structural.push(text.to_string());
                }
                continue;
            }
            let children: Vec<Node> = current.children(&mut cursor).collect();
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        }
        if exact.len() < duplicates::MIN_TOKENS {
            return;
        }
        let signature = signature_of(self.source, node);
        self.fingerprints.push(Fingerprint {
            node: id.to_string(),
            file: self.file.to_string(),
            name: name.to_string(),
            signature,
            exact_key: exact.join("\u{1f}"),
            structural_key: structural.join("\u{1f}"),
            token_count: exact.len(),
            span: span_of(node),
        });
    }
}

use super::duplicates;

fn marks_test(attribute: &str) -> bool {
    let inner = attribute
        .trim()
        .strip_prefix("#[")
        .and_then(|rest| rest.strip_suffix(']'))
        .map(str::trim)
        .unwrap_or("");
    inner == "test" || inner.starts_with("test(")
}

/// Split a Rust path text into segments (`crate::a::B<T>` keeps `B<T>` whole).
pub(crate) fn flatten_path(text: &str) -> Vec<String> {
    text.split("::")
        .map(|segment| segment.trim().trim_start_matches("&").trim().to_string())
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// The base type name of an impl target: `Foo<T>` → `Foo`, `crate::a::Foo` →
/// `Foo`.
fn type_base_name(text: &str) -> String {
    let without_generics = text.split('<').next().unwrap_or(text).trim();
    without_generics
        .rsplit("::")
        .next()
        .unwrap_or(without_generics)
        .trim()
        .to_string()
}

/// Flatten a `use` tree into (path segments, alias) pairs.
fn flatten_use(text: &str, out: &mut Vec<(Vec<String>, Option<String>)>) {
    // Strip the trailing semicolon and whitespace a use tree carries.
    let text = text.trim().trim_end_matches(';').trim();
    parse_use_tree(text, out);
}

fn parse_use_tree(text: &str, out: &mut Vec<(Vec<String>, Option<String>)>) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    // A braced group: `prefix::{a, b::{c, d}, self}`.
    if let Some(open) = find_top_level_open_brace(text) {
        let prefix = text[..open].trim().trim_end_matches("::").trim();
        let group = text[open + 1..].trim_end_matches('}').trim();
        let mut base = split_segments(prefix);
        for item in split_top_level(group) {
            let mut nested = Vec::new();
            parse_use_tree(&item, &mut nested);
            for (mut path, alias) in nested {
                let mut combined = base.clone();
                combined.append(&mut path);
                out.push((combined, alias));
            }
        }
        base.clear();
        return;
    }
    // `path as alias`.
    let (path_text, alias) = match text.rsplit_once(" as ") {
        Some((path, alias)) => (path.trim(), Some(alias.trim().to_string())),
        None => (text, None),
    };
    let path_text = path_text.trim();
    if path_text == "*" || path_text.ends_with("::*") {
        let mut segments = split_segments(path_text.trim_end_matches('*'));
        segments.push(String::from("*"));
        out.push((segments, alias));
        return;
    }
    let segments = split_segments(path_text);
    if segments.is_empty() {
        return;
    }
    out.push((segments, alias));
}

fn find_top_level_open_brace(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, character) in text.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            '{' if depth == 0 => return Some(index),
            _ => {}
        }
    }
    None
}

fn split_top_level(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for character in text.chars() {
        match character {
            '{' | '<' => {
                depth += 1;
                current.push(character);
            }
            '}' | '>' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ',' if depth == 0 => {
                if !current.trim().is_empty() {
                    items.push(current.trim().to_string());
                }
                current.clear();
            }
            _ => current.push(character),
        }
    }
    if !current.trim().is_empty() {
        items.push(current.trim().to_string());
    }
    items
}

fn split_segments(text: &str) -> Vec<String> {
    text.split("::")
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

/// Normalize a use path against the importing module: `self` and `super` are
/// relative, `crate` is the workspace crate root, anything else is external.
fn normalize_use_path(segments: &[String], module: &str) -> Vec<String> {
    let mut resolved: Vec<String> = Vec::new();
    let rest: Vec<String>;
    if segments.first().map(String::as_str) == Some("crate") {
        resolved = vec![String::from("crate")];
        rest = segments[1..].to_vec();
    } else if matches!(
        segments.first().map(String::as_str),
        Some("self") | Some("super")
    ) {
        let mut base: Vec<String> = module.split("::").map(str::to_string).collect();
        let mut index = 0;
        while let Some(segment) = segments.get(index) {
            match segment.as_str() {
                "self" => {}
                "super" => {
                    base.pop();
                }
                _ => break,
            }
            index += 1;
        }
        resolved = base;
        rest = segments[index..].to_vec();
    } else {
        rest = segments.to_vec();
    }
    // A trailing `self` imports the module itself.
    let mut rest = rest;
    if rest.last().map(String::as_str) == Some("self") {
        rest.pop();
    }
    resolved.extend(rest);
    resolved
}

/// Parameter types and return type, normalized for the semantic-similarity
/// bucket: whitespace collapsed, patterns dropped.
fn signature_of(source: &str, node: Node) -> String {
    let parameters = node
        .child_by_field_name("parameters")
        .map(|parameters| {
            let mut cursor = parameters.walk();
            let mut types = Vec::new();
            for child in parameters.named_children(&mut cursor) {
                if child.kind() == "parameter" {
                    if let Some(type_node) = child.child_by_field_name("type") {
                        types.push(collapse_ws(
                            &source[type_node.start_byte()..type_node.end_byte()],
                        ));
                    }
                }
            }
            types.join(",")
        })
        .unwrap_or_default();
    let returns = node
        .child_by_field_name("return_type")
        .map(|returns| collapse_ws(&source[returns.start_byte()..returns.end_byte()]))
        .unwrap_or_default();
    format!("({parameters})->{returns}")
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
