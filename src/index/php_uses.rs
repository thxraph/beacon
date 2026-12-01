//! Imports and uses of a PHP file, from the blob alone (decision 0041). Every class, function
//! and constant name is resolved here, by PHP's rules, against the file's `namespace` and its
//! `use` statements, into a fully qualified specifier: `App\Models\User` for a class-like,
//! `function App\Support\format` and `const App\LIMIT` for a function and a constant, and
//! `function App\Http\count|count` for an unqualified function or constant inside a namespace,
//! which PHP looks up in that namespace and then in the global one. `require` and `include`
//! of a literal path give an import edge only (`./x.php` for `__DIR__ . '/x.php'`). What the
//! file declares (class-likes, functions, constants) is listed as exports with no specifier,
//! named by the same fully qualified form, for the resolver's map of declared names. In a
//! method, `$this->m()`, `self::m()` and `static::m()` are uses of the receiver's member
//! (`uses::RECEIVER`) when its class-like declares a method `m`, and `parent::m()` a use of the
//! class's `extends` name with member `m`; `X::m()` and `X::CONST` are uses of `X` with the
//! member besides the use of `X` (decision 0069). A class-like's `extends` and used traits are
//! also stored as its bases (`uses::BASE`), and with one, a call through its receiver of a
//! method it does not declare, which the graph looks up along them (decision 0070).

use super::php;
use super::uses::{BASE, Binding, Export, RECEIVER, Use, Uses};
use super::{Extracted, Symbol, node_text};
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree};

/// What a name stands for: PHP keeps classes, functions and constants apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Space {
    Class,
    Function,
    Const,
}

/// Nodes whose text holds no name to read (a namespace's name is read from its statement).
const SKIPPED: [&str; 17] = [
    "namespace_name",
    "comment",
    "string",
    "encapsed_string",
    "heredoc",
    "nowdoc",
    "shell_command_expression",
    "variable_name",
    "text",
    "text_interpolation",
    "php_tag",
    "primitive_type",
    "relative_scope",
    "integer",
    "float",
    "boolean",
    "null",
];

/// PHP's built-in functions most code calls, lowercase and sorted (for a binary search): an
/// unqualified call of one is no use and gives no import edge unless the file declares a
/// function of that name (sixth audit H3).
#[rustfmt::skip]
const BUILTIN_FUNCTIONS: &[&str] = &[
    "abs", "addcslashes", "addslashes", "array_change_key_case", "array_chunk", "array_column",
    "array_combine", "array_count_values", "array_diff", "array_diff_assoc", "array_diff_key",
    "array_fill", "array_fill_keys", "array_filter", "array_flip", "array_intersect",
    "array_intersect_key", "array_is_list", "array_key_exists", "array_key_first",
    "array_key_last", "array_keys", "array_map", "array_merge", "array_merge_recursive",
    "array_pad", "array_pop", "array_product", "array_push", "array_rand", "array_reduce",
    "array_replace", "array_replace_recursive", "array_reverse", "array_search", "array_shift",
    "array_slice", "array_splice", "array_sum", "array_udiff", "array_uintersect",
    "array_unique", "array_unshift", "array_values", "array_walk", "array_walk_recursive",
    "arsort", "asort", "assert", "base64_decode", "base64_encode", "base_convert", "basename",
    "bin2hex", "bindec", "boolval", "call_user_func", "call_user_func_array", "ceil",
    "checkdate", "chop", "chr", "chunk_split", "class_exists", "compact", "constant", "copy",
    "cos", "count", "crc32", "ctype_alnum", "ctype_alpha", "ctype_digit", "ctype_lower",
    "ctype_punct", "ctype_space", "ctype_upper", "ctype_xdigit", "current", "date",
    "date_default_timezone_get", "date_default_timezone_set", "debug_backtrace", "decbin",
    "dechex", "decoct", "define", "defined", "dirname", "end", "enum_exists", "error_log",
    "error_reporting", "exp", "explode", "extension_loaded", "extract", "fclose", "feof",
    "fgetcsv", "fgets", "file", "file_exists", "file_get_contents", "file_put_contents",
    "filemtime", "filesize", "filter_var", "floatval", "floor", "fmod", "fopen", "fprintf",
    "fputcsv", "fread", "func_get_args", "func_num_args", "function_exists", "fwrite",
    "gc_collect_cycles", "get_class", "get_class_methods", "get_debug_type", "get_object_vars",
    "get_parent_class", "getenv", "gettype", "glob", "gmdate", "hash", "hash_hmac", "header",
    "headers_sent", "hexdec", "hrtime", "html_entity_decode", "htmlentities",
    "htmlspecialchars", "htmlspecialchars_decode", "http_build_query", "implode", "in_array",
    "ini_get", "ini_set", "intdiv", "interface_exists", "intval", "is_a", "is_array", "is_bool",
    "is_callable", "is_countable", "is_dir", "is_file", "is_finite", "is_float", "is_infinite",
    "is_int", "is_integer", "is_iterable", "is_nan", "is_null", "is_numeric", "is_object",
    "is_readable", "is_resource", "is_scalar", "is_string", "is_subclass_of", "is_writable",
    "iterator_count", "iterator_to_array", "join", "json_decode", "json_encode",
    "json_last_error", "json_last_error_msg", "json_validate", "key", "key_exists", "krsort",
    "ksort", "lcfirst", "levenshtein", "log", "ltrim", "max", "mb_convert_case",
    "mb_convert_encoding", "mb_internal_encoding", "mb_str_pad", "mb_str_split", "mb_strlen",
    "mb_strpos", "mb_strtolower", "mb_strtoupper", "mb_substr", "md5", "memory_get_usage",
    "method_exists", "microtime", "min", "mkdir", "mktime", "mt_rand", "mt_srand",
    "natcasesort", "natsort", "next", "nl2br", "number_format", "ob_end_clean", "ob_get_clean",
    "ob_start", "octdec", "ord", "parse_str", "parse_url", "password_hash", "password_verify",
    "pathinfo", "php_sapi_name", "php_uname", "phpversion", "pi", "pow", "preg_grep",
    "preg_last_error", "preg_match", "preg_match_all", "preg_quote", "preg_replace",
    "preg_replace_callback", "preg_split", "prev", "print_r", "printf", "property_exists",
    "putenv", "quotemeta", "rand", "random_bytes", "random_int", "range", "rawurldecode",
    "rawurlencode", "realpath", "rename", "reset", "restore_error_handler", "rmdir", "round",
    "rsort", "rtrim", "scandir", "serialize", "session_start", "set_error_handler",
    "set_exception_handler", "setcookie", "settype", "sha1", "shuffle", "similar_text", "sin",
    "sizeof", "sleep", "sort", "spl_autoload_register", "spl_object_hash", "spl_object_id",
    "sprintf", "sqrt", "srand", "sscanf", "str_contains", "str_ends_with", "str_ireplace",
    "str_pad", "str_repeat", "str_replace", "str_split", "str_starts_with", "str_word_count",
    "strcasecmp", "strcmp", "strcspn", "strip_tags", "stripcslashes", "stripos", "stripslashes",
    "strlen", "strncasecmp", "strncmp", "strpbrk", "strpos", "strrchr", "strrev", "strripos",
    "strrpos", "strspn", "strstr", "strtolower", "strtotime", "strtoupper", "strtr", "strval",
    "substr", "substr_compare", "substr_count", "substr_replace", "sys_get_temp_dir", "tan",
    "tempnam", "time", "touch", "trait_exists", "trigger_error", "trim", "uasort", "ucfirst",
    "ucwords", "uksort", "uniqid", "unlink", "unserialize", "urldecode", "urlencode", "usleep",
    "usort", "var_dump", "var_export", "version_compare", "vprintf", "vsprintf", "wordwrap",
];

/// PHP's built-in constants most code reads, sorted: an unqualified one is no use and gives no
/// import edge (sixth audit H3).
#[rustfmt::skip]
const BUILTIN_CONSTANTS: &[&str] = &[
    "ARRAY_FILTER_USE_BOTH", "ARRAY_FILTER_USE_KEY", "COUNT_NORMAL", "COUNT_RECURSIVE",
    "DATE_ATOM", "DATE_RFC3339", "DIRECTORY_SEPARATOR", "ENT_COMPAT", "ENT_HTML401",
    "ENT_HTML5", "ENT_NOQUOTES", "ENT_QUOTES", "ENT_SUBSTITUTE", "E_ALL", "E_COMPILE_ERROR",
    "E_COMPILE_WARNING", "E_CORE_ERROR", "E_CORE_WARNING", "E_DEPRECATED", "E_ERROR",
    "E_NOTICE", "E_PARSE", "E_RECOVERABLE_ERROR", "E_STRICT", "E_USER_DEPRECATED",
    "E_USER_ERROR", "E_USER_NOTICE", "E_USER_WARNING", "E_WARNING", "FILE_APPEND",
    "FILE_IGNORE_NEW_LINES", "FILE_SKIP_EMPTY_LINES", "FILE_USE_INCLUDE_PATH", "FILTER_DEFAULT",
    "FILTER_FLAG_ALLOW_FRACTION", "FILTER_NULL_ON_FAILURE", "FILTER_VALIDATE_BOOL",
    "FILTER_VALIDATE_BOOLEAN", "FILTER_VALIDATE_EMAIL", "FILTER_VALIDATE_FLOAT",
    "FILTER_VALIDATE_INT", "FILTER_VALIDATE_IP", "FILTER_VALIDATE_URL", "INF",
    "JSON_BIGINT_AS_STRING", "JSON_ERROR_NONE", "JSON_FORCE_OBJECT", "JSON_HEX_AMP",
    "JSON_HEX_APOS", "JSON_HEX_QUOT", "JSON_HEX_TAG", "JSON_INVALID_UTF8_IGNORE",
    "JSON_INVALID_UTF8_SUBSTITUTE", "JSON_NUMERIC_CHECK", "JSON_OBJECT_AS_ARRAY",
    "JSON_PARTIAL_OUTPUT_ON_ERROR", "JSON_PRESERVE_ZERO_FRACTION", "JSON_PRETTY_PRINT",
    "JSON_THROW_ON_ERROR", "JSON_UNESCAPED_SLASHES", "JSON_UNESCAPED_UNICODE", "LC_ALL",
    "LC_NUMERIC", "LOCK_EX", "LOCK_SH", "LOCK_UN", "MB_CASE_LOWER", "MB_CASE_TITLE",
    "MB_CASE_UPPER", "M_E", "M_PI", "NAN", "PASSWORD_ARGON2I", "PASSWORD_ARGON2ID",
    "PASSWORD_BCRYPT", "PASSWORD_DEFAULT", "PATH_SEPARATOR", "PHP_BINARY", "PHP_EOL",
    "PHP_FLOAT_DIG", "PHP_FLOAT_EPSILON", "PHP_FLOAT_MAX", "PHP_FLOAT_MIN", "PHP_INT_MAX",
    "PHP_INT_MIN", "PHP_INT_SIZE", "PHP_MAJOR_VERSION", "PHP_MAXPATHLEN", "PHP_MINOR_VERSION",
    "PHP_OS", "PHP_OS_FAMILY", "PHP_RELEASE_VERSION", "PHP_ROUND_HALF_DOWN",
    "PHP_ROUND_HALF_EVEN", "PHP_ROUND_HALF_ODD", "PHP_ROUND_HALF_UP", "PHP_SAPI",
    "PHP_URL_HOST", "PHP_URL_PATH", "PHP_URL_PORT", "PHP_URL_QUERY", "PHP_URL_SCHEME",
    "PHP_VERSION", "PHP_VERSION_ID", "PREG_OFFSET_CAPTURE", "PREG_PATTERN_ORDER",
    "PREG_SET_ORDER", "PREG_SPLIT_DELIM_CAPTURE", "PREG_SPLIT_NO_EMPTY",
    "PREG_SPLIT_OFFSET_CAPTURE", "PREG_UNMATCHED_AS_NULL", "SEEK_CUR", "SEEK_END", "SEEK_SET",
    "SORT_ASC", "SORT_DESC", "SORT_FLAG_CASE", "SORT_NATURAL", "SORT_NUMERIC", "SORT_REGULAR",
    "SORT_STRING", "STDERR", "STDIN", "STDOUT", "STR_PAD_BOTH", "STR_PAD_LEFT", "STR_PAD_RIGHT",
];

/// Nodes whose name children are class-likes.
const CLASS_HOLDERS: [&str; 7] = [
    "named_type",
    "base_clause",
    "class_interface_clause",
    "attribute",
    "use_declaration",
    "use_instead_of_clause",
    "object_creation_expression",
];

pub(super) fn extract(tree: &Tree, src: &[u8]) -> Extracted {
    let (symbols, nodes) = php::symbols(tree, src);
    let mut w = Walk {
        src,
        symbols: &symbols,
        owners: nodes
            .iter()
            .enumerate()
            .map(|(k, &id)| (id, k as u32))
            .collect(),
        ns: String::new(),
        imported: HashMap::new(),
        uses: Uses::default(),
        imports: Vec::new(),
        edges: HashSet::new(),
        bound: HashSet::new(),
        declared: HashSet::new(),
        refs: Vec::new(),
        functions: symbols
            .iter()
            .filter(|s| s.kind == "function")
            .map(|s| s.name.to_ascii_lowercase())
            .collect(),
        bases: HashMap::new(),
        methods: super::methods_by_class(&symbols),
        based: HashMap::new(),
        inherited: Vec::new(),
        aliases: HashSet::new(),
    };
    w.walk(tree.root_node());
    // A member the class-like does not declare, through its receiver: kept when it has a base
    // or a used trait to inherit it from (decision 0070), and is no name a trait use gives a
    // trait's method, which the lookup along the bases would not find (audit 34 WO2).
    for (class, u) in std::mem::take(&mut w.inherited) {
        let alias = u
            .member
            .as_ref()
            .is_some_and(|m| w.aliases.contains(&(class, m.clone())));
        if w.based.contains_key(&class) && !alias {
            w.refs.push(u);
        }
    }
    let mut refs = std::mem::take(&mut w.refs);
    refs.sort();
    refs.dedup();
    let mut uses = std::mem::take(&mut w.uses);
    uses.uses = refs;
    let imports = std::mem::take(&mut w.imports);
    Extracted {
        symbols,
        imports,
        uses,
    }
}

struct Walk<'s> {
    src: &'s [u8],
    symbols: &'s [Symbol],
    /// A symbol's node id to its position.
    owners: HashMap<usize, u32>,
    /// The current namespace, `""` for the global one.
    ns: String,
    /// The current namespace's `use` imports: per space, alias to fully qualified name.
    imported: HashMap<(Space, String), String>,
    uses: Uses,
    imports: Vec<String>,
    /// `imports`, to add each once without a scan.
    edges: HashSet<String>,
    /// The local names bindings were made for: the first one of a name wins.
    bound: HashSet<String>,
    /// The export names written, each once.
    declared: HashSet<String>,
    refs: Vec<Use>,
    /// The functions the file declares, lowercase: a built-in's name among them is a use.
    functions: HashSet<String>,
    /// Per class (by position), the name its `extends` clause names, as written.
    bases: HashMap<u32, String>,
    /// Per class-like (by position), the names of its methods.
    methods: HashMap<u32, HashSet<&'s str>>,
    /// Per class-like (by position) with an `extends` or a used trait, how many such bases it
    /// has stored (`uses::BASE`, decision 0070).
    based: HashMap<u32, u32>,
    /// Uses of a member the class-like (by position) does not declare, through its receiver.
    inherited: Vec<(u32, Use)>,
    /// Per class-like (by position), the names its trait uses give a trait's method
    /// (`use T { x as y; }`).
    aliases: HashSet<(u32, String)>,
}

fn is_name(node: Node) -> bool {
    matches!(node.kind(), "name" | "qualified_name" | "relative_name")
}

/// `ns\name`, or `name` in the global namespace.
fn join(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_string()
    } else {
        format!("{ns}\\{name}")
    }
}

/// The specifier of the fully qualified name `fqn` in `space`.
fn spec_of(space: Space, fqn: &str) -> String {
    match space {
        Space::Class => fqn.to_string(),
        Space::Function => format!("function {fqn}"),
        Space::Const => format!("const {fqn}"),
    }
}

/// The last segment of a qualified name.
fn last(fqn: &str) -> &str {
    fqn.rsplit('\\').next().unwrap_or(fqn)
}

/// A node's text without whitespace: a name as PHP reads it.
fn written(src: &[u8], node: Node) -> String {
    node_text(src, node)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The text of a string literal without interpolation, else `None`.
fn literal(src: &[u8], node: Node) -> Option<String> {
    if !matches!(node.kind(), "string" | "encapsed_string") {
        return None;
    }
    let mut out = String::new();
    let mut c = node.walk();
    for part in node.named_children(&mut c) {
        if part.kind() != "string_content" {
            return None;
        }
        out.push_str(&node_text(src, part));
    }
    Some(out)
}

/// Most folders an include path climbs; one that climbs more gives nothing.
const MAX_UP: i64 = 32;

/// How many folders above the file's own an expression names: `__DIR__` is 0, `__FILE__` is
/// -1 (the file), `dirname(x, n)` is `x`'s plus `n` (1 without it). `None` for anything else,
/// or above `MAX_UP`. A loop, not a recursion: the nesting is the file's (sixth audit H1).
fn depth(src: &[u8], node: Node) -> Option<i64> {
    let mut node = node;
    let mut levels: i64 = 0;
    loop {
        match node.kind() {
            "name" => {
                let base = match node_text(src, node).as_str() {
                    "__DIR__" => 0,
                    "__FILE__" => -1,
                    _ => return None,
                };
                return Some(base + levels);
            }
            "parenthesized_expression" => node = node.named_child(0)?,
            "function_call_expression" => {
                let f = node.child_by_field_name("function")?;
                if !node_text(src, f).eq_ignore_ascii_case("dirname") {
                    return None;
                }
                let args = node.child_by_field_name("arguments")?;
                let mut c = args.walk();
                let values: Vec<Node> = args
                    .named_children(&mut c)
                    .filter(|a| a.kind() == "argument")
                    .filter_map(|a| a.named_child((a.named_child_count() as u32).checked_sub(1)?))
                    .collect();
                let up = match values.get(1) {
                    Some(n) if n.kind() == "integer" => node_text(src, *n).parse::<i64>().ok()?,
                    Some(_) => return None,
                    None => 1,
                };
                if !(1..=MAX_UP).contains(&up) || levels + up > MAX_UP {
                    return None;
                }
                levels += up;
                node = *values.first()?;
            }
            _ => return None,
        }
    }
}

/// The path an `include` or `require` names when it is a literal: as written (`lib/x.php`), or
/// from the file's folder for `__DIR__ . '/x.php'` and `dirname(…) . '/x.php'` (`./x.php`,
/// `../x.php`). `None` for a dynamic or absolute path.
fn include_path(src: &[u8], node: Node) -> Option<String> {
    let mut n = node;
    while n.kind() == "parenthesized_expression" {
        n = n.named_child(0)?;
    }
    if let Some(s) = literal(src, n) {
        let plain = !s.is_empty()
            && !s.starts_with('/')
            && !s.contains(':')
            && (s.contains('/') || s.contains('.'));
        return plain.then_some(s);
    }
    if n.kind() != "binary_expression"
        || n.child_by_field_name("operator").map(|o| o.kind()) != Some(".")
    {
        return None;
    }
    let up = depth(src, n.child_by_field_name("left")?)?;
    let rest = literal(src, n.child_by_field_name("right")?)?;
    if up < 0 || !rest.starts_with('/') {
        return None;
    }
    let mut segs: Vec<&str> = vec![".."; up as usize];
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." if segs.last().is_some_and(|s| *s != "..") => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    if segs.is_empty() {
        return None;
    }
    let path = segs.join("/");
    Some(if path.starts_with("..") {
        path
    } else {
        format!("./{path}")
    })
}

impl Walk<'_> {
    fn edge(&mut self, spec: &str) {
        if self.edges.insert(spec.to_string()) {
            self.imports.push(spec.to_string());
        }
    }

    /// A binding of `local` to `spec` (once per local name: the first wins) with its edge.
    fn bind(&mut self, local: &str, imported: &str, spec: &str) {
        self.edge(spec);
        if self.bound.insert(local.to_string()) {
            self.uses.bindings.push(Binding {
                local: local.to_string(),
                imported: imported.to_string(),
                spec: spec.to_string(),
                owner: None,
            });
        }
    }

    /// A declaration of the file, under its specifier.
    fn declare(&mut self, spec: String, name: &str) {
        if self.declared.insert(spec.clone()) {
            self.uses.exports.push(Export {
                name: spec,
                target: name.to_string(),
                spec: None,
            });
        }
    }

    /// A member of the receiver, `$this->m()`, `self::m()` or `static::m()` in a method of
    /// `class`: a use when the class-like declares `m`, else one kept if it has a base
    /// (`extract`).
    fn receiver(&mut self, class: Option<u32>, owner: Option<u32>, member: Option<Node>) {
        let (Some(class), Some(m)) = (class, member.filter(|m| m.kind() == "name")) else {
            return;
        };
        let m = node_text(self.src, m);
        let declared = self
            .methods
            .get(&class)
            .is_some_and(|n| n.contains(m.as_str()));
        let u = Use {
            owner,
            name: RECEIVER.into(),
            member: Some(m),
        };
        if declared {
            self.refs.push(u);
        } else {
            self.inherited.push((class, u));
        }
    }

    /// A base of the class-like `class`, the class-like name written `w`: its `extends` or a
    /// trait it uses, a use whose member is `uses::BASE` and the base's position.
    fn base(&mut self, class: u32, w: String) {
        let at = self.based.entry(class).or_insert(0);
        let member = format!("{BASE}{at}");
        *at += 1;
        self.reference_text(w, Space::Class, Some(class), Some(member), false);
    }

    /// The walk, in source order with its own stack; each node carries the symbol it is in and,
    /// in a class-like and its methods and the closures inside them, the class-like (by
    /// position) its `$this`, `self` and `static` stand for.
    fn walk(&mut self, root: Node) {
        let mut stack: Vec<(Node, Option<u32>, Option<u32>)> = vec![(root, None, None)];
        while let Some((node, mut owner, mut class)) = stack.pop() {
            if let Some(&k) = self.owners.get(&node.id()) {
                owner = Some(k);
                self.declaration(k);
                match self.symbols[k as usize].kind {
                    // A method's is the class-like holding it.
                    "method" => {}
                    "function" => class = None,
                    "interface" | "trait" | "enum" => class = Some(k),
                    "class" => {
                        class = Some(k);
                        let mut c = node.walk();
                        let base = node
                            .named_children(&mut c)
                            .find(|n| n.kind() == "base_clause")
                            .and_then(|b| {
                                let mut c = b.walk();
                                b.named_children(&mut c).find(|n| is_name(*n))
                            });
                        if let Some(b) = base {
                            let b = written(self.src, b);
                            self.bases.insert(k, b);
                        }
                    }
                    _ => {}
                }
            }
            let kind = node.kind();
            if SKIPPED.contains(&kind) {
                continue;
            }
            // An anonymous class, a class-like or a function declared inside a method has its
            // own `$this` and `self`, or none (audit 33).
            if matches!(
                kind,
                "anonymous_class"
                    | "function_definition"
                    | "class_declaration"
                    | "interface_declaration"
                    | "trait_declaration"
                    | "enum_declaration"
            ) && !self.owners.contains_key(&node.id())
            {
                class = None;
            }
            // Children to walk, in source order; `None`: every named child but a declared name.
            let mut next: Option<Vec<Node>> = None;
            match kind {
                "namespace_definition" => {
                    self.ns = node
                        .child_by_field_name("name")
                        .map(|n| written(self.src, n))
                        .unwrap_or_default()
                        .trim_start_matches('\\')
                        .to_string();
                    self.imported.clear();
                    next = Some(node.child_by_field_name("body").into_iter().collect());
                }
                "namespace_use_declaration" => {
                    self.use_declaration(node);
                    continue;
                }
                "include_expression"
                | "include_once_expression"
                | "require_expression"
                | "require_once_expression" => {
                    if let Some(path) = node.named_child(0).and_then(|e| include_path(self.src, e))
                    {
                        self.edge(&path);
                        continue;
                    }
                }
                "function_call_expression" => {
                    if let Some(f) = node.child_by_field_name("function")
                        && is_name(f)
                    {
                        self.reference(f, Space::Function, owner, None);
                        if written(self.src, f).eq_ignore_ascii_case("define") {
                            self.define(node);
                        }
                        next = Some(node.child_by_field_name("arguments").into_iter().collect());
                    }
                }
                "member_call_expression" | "nullsafe_member_call_expression" => {
                    if node.child_by_field_name("object").is_some_and(|o| {
                        o.kind() == "variable_name" && node_text(self.src, o) == "$this"
                    }) {
                        self.receiver(class, owner, node.child_by_field_name("name"));
                    }
                }
                "scoped_call_expression" | "scoped_property_access_expression" => {
                    if let Some(scope) = node.child_by_field_name("scope") {
                        let member = node
                            .child_by_field_name("name")
                            .filter(|n| n.kind() == "name" && kind == "scoped_call_expression")
                            .map(|n| node_text(self.src, n));
                        let mut rest = Vec::new();
                        let relative = (scope.kind() == "relative_scope")
                            .then(|| node_text(self.src, scope).to_ascii_lowercase());
                        match relative.as_deref() {
                            Some("self" | "static") if kind == "scoped_call_expression" => {
                                self.receiver(class, owner, node.child_by_field_name("name"));
                            }
                            // `parent::m()`: the class's `extends` name with the member.
                            Some("parent") if member.is_some() => {
                                let base = class.and_then(|c| self.bases.get(&c)).cloned();
                                if let Some(base) = base {
                                    self.reference_text(
                                        base,
                                        Space::Class,
                                        owner,
                                        member.clone(),
                                        false,
                                    );
                                }
                            }
                            _ => {}
                        }
                        if is_name(scope) {
                            self.reference(scope, Space::Class, owner, member);
                        } else {
                            rest.push(scope);
                        }
                        rest.extend(node.child_by_field_name("arguments"));
                        next = Some(rest);
                    }
                }
                "class_constant_access_expression" => {
                    let mut c = node.walk();
                    let parts: Vec<Node> = node.named_children(&mut c).collect();
                    if let [scope, member, ..] = parts.as_slice() {
                        if is_name(*scope) {
                            let member = node_text(self.src, *member);
                            let member = (member != "class").then_some(member);
                            self.reference(*scope, Space::Class, owner, member);
                            next = Some(Vec::new());
                        } else {
                            next = Some(vec![*scope]);
                        }
                    }
                }
                "binary_expression"
                    if node.child_by_field_name("operator").map(|o| o.kind())
                        == Some("instanceof") =>
                {
                    let mut rest: Vec<Node> =
                        node.child_by_field_name("left").into_iter().collect();
                    match node.child_by_field_name("right") {
                        Some(r) if is_name(r) => self.reference(r, Space::Class, owner, None),
                        Some(r) => rest.push(r),
                        None => {}
                    }
                    next = Some(rest);
                }
                "const_element" => {
                    // The first child is the constant declared; one outside a class is the file's.
                    let mut c = node.walk();
                    let mut parts = node.named_children(&mut c);
                    if let Some(name) = parts.next().filter(|n| n.kind() == "name") {
                        let in_class = node.parent().and_then(|d| d.parent()).is_some_and(|b| {
                            matches!(b.kind(), "declaration_list" | "enum_declaration_list")
                        });
                        if !in_class {
                            let name = node_text(self.src, name);
                            self.declare(spec_of(Space::Const, &join(&self.ns, &name)), &name);
                        }
                    }
                    next = Some(parts.collect());
                }
                // A trait's method renamed (`B::bar as baz`): only the class is a name to read.
                // The new name (not a visibility alone, `bar as protected`) is the class-like's
                // own, so a call of it is not looked up along its bases (audit 34 WO2).
                "use_as_clause" => {
                    let mut c = node.walk();
                    let parts: Vec<Node> = node.named_children(&mut c).collect();
                    if let (Some(k), [_, .., alias]) = (class, parts.as_slice())
                        && alias.kind() == "name"
                    {
                        self.aliases.insert((k, node_text(self.src, *alias)));
                    }
                    next = Some(
                        parts
                            .into_iter()
                            .filter(|n| n.kind() == "class_constant_access_expression")
                            .collect(),
                    );
                }
                "named_label_statement" | "goto_statement" => continue,
                _ if CLASS_HOLDERS.contains(&kind) => {
                    let mut rest = Vec::new();
                    // A class's `extends` and the traits a class-like's body uses (`use T;`) are
                    // its bases too (decision 0070).
                    let mut based = class.filter(|&k| {
                        owner == Some(k)
                            && match kind {
                                "use_declaration" => true,
                                "base_clause" => self.symbols[k as usize].kind == "class",
                                _ => false,
                            }
                    });
                    let mut c = node.walk();
                    for (i, child) in node.children(&mut c).enumerate() {
                        if !child.is_named() || node.field_name_for_child(i as u32) == Some("name")
                        {
                            continue;
                        }
                        if is_name(child) {
                            if let Some(k) = based {
                                let w = written(self.src, child);
                                self.base(k, w);
                                // A class extends one class.
                                if kind == "base_clause" {
                                    based = None;
                                }
                            }
                            self.reference(child, Space::Class, owner, None);
                        } else {
                            rest.push(child);
                        }
                    }
                    next = Some(rest);
                }
                "name" | "qualified_name" | "relative_name" => {
                    // A name in an expression: a constant.
                    self.reference(node, Space::Const, owner, None);
                    continue;
                }
                _ => {}
            }
            let children = match next {
                Some(list) => list,
                None => {
                    let error = kind == "ERROR";
                    let mut c = node.walk();
                    let all: Vec<Node> = node.children(&mut c).collect();
                    let mut list = Vec::new();
                    for (i, &child) in all.iter().enumerate() {
                        let field = node.field_name_for_child(i as u32);
                        if error && is_name(child) {
                            // In a syntax error's flat tokens, only a name before `::` or after
                            // `new` is surely a class-like (sixth audit H5).
                            let kind_at = |k: usize| all.get(k).map(|n| n.kind());
                            if kind_at(i + 1) == Some("::") {
                                let member = all
                                    .get(i + 2)
                                    .filter(|n| n.kind() == "name")
                                    .map(|n| node_text(self.src, *n));
                                self.reference(child, Space::Class, owner, member);
                            } else if i > 0 && kind_at(i - 1) == Some("new") {
                                self.reference(child, Space::Class, owner, None);
                            }
                        } else if child.is_named() && !matches!(field, Some("name" | "alias")) {
                            list.push(child);
                        }
                    }
                    list
                }
            };
            stack.extend(children.into_iter().rev().map(|c| (c, owner, class)));
        }
    }

    /// A top-level class-like or function: the file declares it in the current namespace.
    fn declaration(&mut self, k: u32) {
        let symbols = self.symbols;
        let s = &symbols[k as usize];
        if s.parent.is_some() || s.kind == "method" {
            return;
        }
        let space = if s.kind == "function" {
            Space::Function
        } else {
            Space::Class
        };
        self.declare(spec_of(space, &join(&self.ns, &s.name)), &s.name);
    }

    /// `define('NAME', …)` with a literal name: a constant of the file, never relative to the
    /// namespace.
    fn define(&mut self, call: Node) {
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let first = args
            .named_child(0)
            .filter(|a| a.kind() == "argument")
            .and_then(|a| a.named_child((a.named_child_count() as u32).checked_sub(1)?));
        if let Some(name) = first.and_then(|n| literal(self.src, n)) {
            let name = name.trim_start_matches('\\');
            if !name.is_empty() && !name.contains(char::is_whitespace) {
                self.declare(spec_of(Space::Const, name), last(name));
            }
        }
    }

    /// A `use` statement: a binding per name, in the current namespace's imports.
    fn use_declaration(&mut self, node: Node) {
        let space_of = |n: Node| match n.child_by_field_name("type").map(|t| t.kind()) {
            Some("function") => Some(Space::Function),
            Some("const") => Some(Space::Const),
            _ => None,
        };
        let default = space_of(node).unwrap_or(Space::Class);
        let mut c = node.walk();
        let prefix = node
            .named_children(&mut c)
            .find(|n| n.kind() == "namespace_name")
            .map(|n| written(self.src, n));
        let clauses: Vec<Node> = match node.child_by_field_name("body") {
            Some(group) => {
                let mut c = group.walk();
                group.named_children(&mut c).collect()
            }
            None => {
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
        };
        for clause in clauses {
            if clause.kind() != "namespace_use_clause" {
                continue;
            }
            let mut c = clause.walk();
            let Some(name) = clause.named_children(&mut c).find(|n| is_name(*n)) else {
                continue;
            };
            let name = written(self.src, name);
            let name = name.trim_start_matches('\\');
            let fqn = match &prefix {
                Some(p) => format!("{}\\{name}", p.trim_start_matches('\\')),
                None => name.to_string(),
            };
            if fqn.is_empty() {
                continue;
            }
            let space = space_of(clause).unwrap_or(default);
            let alias = clause
                .child_by_field_name("alias")
                .map(|a| node_text(self.src, a))
                .unwrap_or_else(|| last(&fqn).to_string());
            self.bind(&alias, last(&fqn), &spec_of(space, &fqn));
            self.imported.insert((space, alias), fqn);
        }
    }

    /// The name at `node`, written in `space`, used by `owner` (with `member` for `X::m`): a
    /// use of it as written, and a binding of that text unless a `use` statement made one; with
    /// a member, also a use of it without (decision 0069).
    fn reference(&mut self, node: Node, space: Space, owner: Option<u32>, member: Option<String>) {
        let w = written(self.src, node);
        self.reference_text(w, space, owner, member, true);
    }

    /// The name written `w` (see `reference`); with a member, the use without one only when
    /// `plain`.
    fn reference_text(
        &mut self,
        w: String,
        space: Space,
        owner: Option<u32>,
        member: Option<String>,
        plain: bool,
    ) {
        let lower = w.to_ascii_lowercase();
        let special = match space {
            Space::Class => matches!(lower.as_str(), "self" | "static" | "parent"),
            Space::Const => {
                matches!(lower.as_str(), "true" | "false" | "null")
                    || (w.len() > 4 && w.starts_with("__") && w.ends_with("__"))
            }
            Space::Function => false,
        };
        if w.is_empty() || w == "\\" || special {
            return;
        }
        // A built-in function or constant, unqualified or global (`count`, `\count`, `PHP_EOL`),
        // that no `use` imports and the file does not declare: no use, no edge (sixth audit H3).
        let bare = w.strip_prefix('\\').unwrap_or(&w);
        let builtin = !bare.contains('\\')
            && !self.imported.contains_key(&(space, w.clone()))
            && match space {
                Space::Class => false,
                Space::Function => {
                    let lower = bare.to_ascii_lowercase();
                    BUILTIN_FUNCTIONS.binary_search(&lower.as_str()).is_ok()
                        && !self.functions.contains(&lower)
                }
                Space::Const => BUILTIN_CONSTANTS.binary_search(&bare).is_ok(),
            };
        if builtin {
            return;
        }
        let spec = if let Some(full) = w.strip_prefix('\\') {
            spec_of(space, full)
        } else if lower.starts_with("namespace\\") {
            spec_of(space, &join(&self.ns, &w["namespace\\".len()..]))
        } else if let Some((head, rest)) = w.split_once('\\') {
            // A qualified name's first segment goes through the class imports, for every space.
            match self.imported.get(&(Space::Class, head.to_string())) {
                Some(full) => spec_of(space, &format!("{full}\\{rest}")),
                None => spec_of(space, &join(&self.ns, &w)),
            }
        } else if self.imported.contains_key(&(space, w.clone())) {
            // Bound by its `use` statement.
            String::new()
        } else {
            match space {
                Space::Class => join(&self.ns, &w),
                // Looked up in the namespace, then in the global one.
                _ if self.ns.is_empty() => spec_of(space, &w),
                _ => format!("{}|{w}", spec_of(space, &join(&self.ns, &w))),
            }
        };
        if !spec.is_empty() {
            self.bind(&w, last(&w), &spec);
        }
        if member.is_some() && plain {
            self.refs.push(Use {
                owner,
                name: w.clone(),
                member: None,
            });
        }
        self.refs.push(Use {
            owner,
            name: w,
            member,
        });
    }
}
