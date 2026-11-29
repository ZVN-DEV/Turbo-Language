//! Shared frontend for Turbo source loading.
//!
//! This crate keeps project/edition/import behavior in one place so the CLI
//! and LSP do not grow subtly different language pipelines.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

pub use turbo_ast::Edition;
use turbo_ast::{Expr, FnDef, InterpolPart, Item, Module, Pattern, Span, Spanned, Stmt, TypeExpr};
pub use turbo_sema::SemaResult;

#[derive(Debug, Clone)]
pub struct ProjectConfig {
    pub root: PathBuf,
    pub name: Option<String>,
    pub edition: Edition,
}

#[derive(Debug, Clone)]
pub struct SourceOptions {
    pub edition_override: Option<Edition>,
    pub resolve_imports: bool,
    pub library: bool,
}

impl Default for SourceOptions {
    fn default() -> Self {
        Self {
            edition_override: None,
            resolve_imports: true,
            library: false,
        }
    }
}

pub struct SourceLoad {
    pub source: String,
    pub filename: String,
    pub path: PathBuf,
    pub project: Option<ProjectConfig>,
    pub source_module: Module,
    pub checked_module: Module,
    pub sema: SemaResult,
    pub lex_time: std::time::Duration,
    pub parse_time: std::time::Duration,
    pub sema_time: std::time::Duration,
}

#[derive(Debug, Clone)]
pub enum FrontendError {
    Io {
        path: PathBuf,
        kind: std::io::ErrorKind,
    },
    Lex {
        spans: Vec<Span>,
    },
    Parse {
        errors: Vec<turbo_parser::ParseError>,
    },
    Import {
        message: String,
    },
    Config {
        path: PathBuf,
        message: String,
    },
}

impl fmt::Display for FrontendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, kind } => write!(f, "could not read `{}`: {kind}", path.display()),
            Self::Lex { spans } => write!(f, "{} lex error(s)", spans.len()),
            Self::Parse { errors } => write!(f, "{} parse error(s)", errors.len()),
            Self::Import { message } => f.write_str(message),
            Self::Config { path, message } => {
                write!(f, "invalid project config `{}`: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for FrontendError {}

pub fn parse_edition(value: &str) -> Result<Edition, String> {
    Edition::parse(value)
        .ok_or_else(|| format!("unknown edition `{value}`; expected `2026` or `2027`"))
}

pub fn parse_edition_opt(value: Option<&str>) -> Result<Option<Edition>, String> {
    value.map(parse_edition).transpose()
}

pub fn find_project_root(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_dir() {
        start.to_path_buf()
    } else {
        start
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    };

    loop {
        if dir.join("turbo.toml").exists() {
            return Some(dir);
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent.to_path_buf(),
            _ => return None,
        }
    }
}

pub fn read_project_config_for_path(path: &Path) -> Result<Option<ProjectConfig>, FrontendError> {
    let Some(root) = find_project_root(path) else {
        return Ok(None);
    };
    read_project_config(&root).map(Some)
}

pub fn read_project_config(root: &Path) -> Result<ProjectConfig, FrontendError> {
    let path = root.join("turbo.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| FrontendError::Io {
        path: path.clone(),
        kind: e.kind(),
    })?;

    let mut in_package = false;
    let mut name = None;
    let mut edition = Edition::Legacy2026;

    for (idx, raw_line) in text.lines().enumerate() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let value =
            parse_quoted_toml_value(raw_value.trim()).ok_or_else(|| FrontendError::Config {
                path: path.clone(),
                message: format!("line {}: `{key}` must be a quoted string", idx + 1),
            })?;
        match key {
            "name" => name = Some(value),
            "edition" => {
                edition = parse_edition(&value).map_err(|message| FrontendError::Config {
                    path: path.clone(),
                    message: format!("line {}: {message}", idx + 1),
                })?;
            }
            _ => {}
        }
    }

    Ok(ProjectConfig {
        root: root.to_path_buf(),
        name,
        edition,
    })
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut quote = '\0';
    for (idx, ch) in line.char_indices() {
        if in_string {
            if ch == quote {
                in_string = false;
            }
        } else if ch == '"' || ch == '\'' {
            in_string = true;
            quote = ch;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn parse_quoted_toml_value(value: &str) -> Option<String> {
    let quote = value.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &value[quote.len_utf8()..];
    let end = rest.find(quote)?;
    if !rest[end + quote.len_utf8()..].trim().is_empty() {
        return None;
    }
    Some(rest[..end].to_string())
}

pub fn source_edition(
    path: &Path,
    override_edition: Option<Edition>,
) -> Result<Edition, FrontendError> {
    if let Some(edition) = override_edition {
        return Ok(edition);
    }
    Ok(read_project_config_for_path(path)?
        .map(|project| project.edition)
        .unwrap_or_default())
}

pub fn parse_source(source: &str, edition: Edition) -> Result<Module, FrontendError> {
    let (tokens, lex_errors) = turbo_lexer::tokenize(source);
    if !lex_errors.is_empty() {
        return Err(FrontendError::Lex { spans: lex_errors });
    }

    let (module, parse_errors) = turbo_parser::parse_with_edition(tokens, edition);
    if !parse_errors.is_empty() {
        return Err(FrontendError::Parse {
            errors: parse_errors,
        });
    }
    Ok(module)
}

pub fn load_source_file(path: &Path, options: SourceOptions) -> Result<SourceLoad, FrontendError> {
    let source = std::fs::read_to_string(path).map_err(|e| FrontendError::Io {
        path: path.to_path_buf(),
        kind: e.kind(),
    })?;
    load_source_text(path, source, options)
}

pub fn load_source_text(
    path: &Path,
    source: String,
    options: SourceOptions,
) -> Result<SourceLoad, FrontendError> {
    let project = read_project_config_for_path(path)?;
    let edition = options
        .edition_override
        .or_else(|| project.as_ref().map(|p| p.edition))
        .unwrap_or_default();
    let filename = path
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "<unknown>".to_string());

    let lex_start = std::time::Instant::now();
    let (tokens, lex_errors) = turbo_lexer::tokenize(&source);
    let lex_time = lex_start.elapsed();
    if !lex_errors.is_empty() {
        return Err(FrontendError::Lex { spans: lex_errors });
    }

    let parse_start = std::time::Instant::now();
    let (source_module, parse_errors) = turbo_parser::parse_with_edition(tokens, edition);
    let parse_time = parse_start.elapsed();
    if !parse_errors.is_empty() {
        return Err(FrontendError::Parse {
            errors: parse_errors,
        });
    }

    let mut checked_module = source_module.clone();
    if options.resolve_imports {
        let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let canonical_self = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let mut loading = HashSet::new();
        loading.insert(canonical_self);
        resolve_imports_with_options(&mut checked_module, base_dir, edition, &mut loading)
            .map_err(|message| FrontendError::Import { message })?;
    }

    let sema_start = std::time::Instant::now();
    let (prepared_module, sema) = turbo_sema::prepare(&checked_module, options.library);
    checked_module = prepared_module;
    let sema_time = sema_start.elapsed();

    Ok(SourceLoad {
        source,
        filename,
        path: path.to_path_buf(),
        project,
        source_module,
        checked_module,
        sema,
        lex_time,
        parse_time,
        sema_time,
    })
}

/// Resolve the file path for an import.
///
/// Resolution order:
/// 1. Relative path from `base_dir` for `./foo` and `../foo`.
/// 2. Bare names are pinned packages under `turbo_modules/<name>/src`.
/// 3. Legacy fallback: same-directory bare `.tb` files.
pub fn resolve_import_path(base_dir: &Path, import_path: &str) -> PathBuf {
    if import_path.starts_with("./") || import_path.starts_with("../") {
        let mut path = base_dir.join(import_path);
        if path.extension().is_none() {
            path.set_extension("tb");
        }
        return path;
    }

    let mut search_dir = base_dir.to_path_buf();
    loop {
        let modules_dir = search_dir.join("turbo_modules");
        if modules_dir.is_dir() {
            let lib_path = modules_dir.join(import_path).join("src/lib.tb");
            if lib_path.exists() {
                return lib_path;
            }
            let named_path = modules_dir
                .join(import_path)
                .join("src")
                .join(format!("{}.tb", import_path));
            if named_path.exists() {
                return named_path;
            }
            if modules_dir.join(import_path).is_dir() {
                return lib_path;
            }
        }
        if !search_dir.pop() {
            break;
        }
    }

    let mut relative_path = base_dir.join(import_path);
    if relative_path.extension().is_none() {
        relative_path.set_extension("tb");
    }
    relative_path
}

pub fn resolve_imports_with_options(
    module: &mut Module,
    base_dir: &Path,
    parent_edition: Edition,
    loading: &mut HashSet<PathBuf>,
) -> Result<(), String> {
    let mut imported_files: Vec<ImportedFile> = Vec::new();

    for item in &module.items {
        if let Item::Import { names, path } = &item.node {
            if turbo_ast::stdlib_modules::is_stdlib_path(path) {
                validate_stdlib_import(names, path)?;
                continue;
            }

            let resolved_path = resolve_import_path(base_dir, path);
            let canonical = resolved_path.canonicalize().map_err(|_| {
                format!(
                    "could not resolve import `{}` (looked for `{}`)",
                    path,
                    resolved_path.display()
                )
            })?;

            if loading.contains(&canonical) {
                return Err(format!(
                    "circular import detected: `{}`",
                    resolved_path.display()
                ));
            }

            loading.insert(canonical.clone());

            let source = std::fs::read_to_string(&resolved_path).map_err(|e| {
                format!(
                    "could not read imported file `{}`: {}",
                    resolved_path.display(),
                    e.kind()
                )
            })?;

            let edition = import_edition(base_dir, &resolved_path, path, parent_edition)
                .map_err(|e| e.to_string())?;
            let (tokens, lex_errors) = turbo_lexer::tokenize(&source);
            if !lex_errors.is_empty() {
                return Err(format!(
                    "lex errors in imported file `{}`",
                    resolved_path.display()
                ));
            }

            let (mut imported_module, parse_errors) =
                turbo_parser::parse_with_edition(tokens, edition);
            if !parse_errors.is_empty() {
                return Err(format!(
                    "parse errors in imported file `{}`: {}",
                    resolved_path.display(),
                    parse_errors[0].message
                ));
            }

            validate_explicit_exports(&imported_module, &resolved_path, names)?;

            let imported_dir = resolved_path.parent().unwrap_or(base_dir);
            resolve_imports_with_options(&mut imported_module, imported_dir, edition, loading)?;

            loading.remove(&canonical);

            let imported_module = if edition == Edition::TypeScript2027 {
                let (prepared_module, sema) = turbo_sema::prepare(&imported_module, true);
                if !sema.errors.is_empty() {
                    return Err(format!(
                        "semantic errors in imported file `{}`: {}",
                        resolved_path.display(),
                        sema.errors[0].message
                    ));
                }
                prepared_module
            } else {
                imported_module
            };

            imported_files.push(ImportedFile {
                resolved_path,
                module: imported_module,
                explicit_names: names.clone(),
            });
        }
    }

    let mut wanted: Vec<HashSet<String>> = imported_files
        .iter()
        .map(|f| f.explicit_names.iter().cloned().collect())
        .collect();

    loop {
        let mut discovered: HashSet<String> = HashSet::new();
        for (fi, file) in imported_files.iter().enumerate() {
            for imported_item in &file.module.items {
                if item_is_wanted(&imported_item.node, &wanted[fi]) {
                    collect_names_in_item(&imported_item.node, &mut discovered);
                }
            }
        }

        let mut changed = false;
        for name in discovered {
            for (fi, file) in imported_files.iter().enumerate() {
                if wanted[fi].contains(&name) {
                    continue;
                }
                let defined_here = file.module.items.iter().any(|it| {
                    item_def_name(&it.node)
                        .map(|defined| defined == name)
                        .unwrap_or(false)
                });
                if defined_here {
                    wanted[fi].insert(name.clone());
                    changed = true;
                }
            }
        }

        if !changed {
            break;
        }
    }

    let mut import_items: Vec<ImportItem> = Vec::new();

    for (fi, file) in imported_files.into_iter().enumerate() {
        let ImportedFile {
            resolved_path,
            module: imported_module,
            explicit_names,
        } = file;
        let imported_edition = imported_module.edition;
        let imported_records: HashSet<String> = imported_module.records.iter().cloned().collect();
        let imported_exports: HashSet<String> = imported_module.exports.iter().cloned().collect();
        let imported_preserved: HashSet<String> =
            imported_module.preserved_items.iter().cloned().collect();
        let imported_legacy: HashSet<String> =
            imported_module.legacy_items.iter().cloned().collect();
        let file_wanted = &wanted[fi];

        let mut found_for_file: Vec<Spanned<Item>> = Vec::new();
        for imported_item in imported_module.items {
            if item_is_wanted(&imported_item.node, file_wanted) {
                found_for_file.push(imported_item);
            }
        }

        for name in &explicit_names {
            let found = found_for_file.iter().any(|item| {
                item_def_name(&item.node)
                    .map(|defined| defined == name)
                    .unwrap_or(false)
            });
            if !found {
                return Err(format!(
                    "name `{name}` not found in `{}`",
                    resolved_path.display()
                ));
            }
        }

        let ownership_by_name: HashMap<String, ImportedOwnership> = found_for_file
            .iter()
            .filter_map(|item| {
                let name = item_def_name(&item.node)?;
                Some((
                    name.to_string(),
                    imported_item_ownership(
                        name,
                        imported_edition,
                        &imported_preserved,
                        &imported_legacy,
                    ),
                ))
            })
            .collect();

        let rename_map = isolate_private_import_items(
            &mut found_for_file,
            &explicit_names,
            imported_edition,
            &resolved_path,
            fi,
        );
        let final_ownership = renamed_ownership(&ownership_by_name, &rename_map);

        for item in &found_for_file {
            let Some(name) = item_def_name(&item.node) else {
                continue;
            };
            match final_ownership
                .get(name)
                .copied()
                .unwrap_or_else(|| default_import_ownership(imported_edition))
            {
                ImportedOwnership::Legacy => {
                    push_unique(&mut module.legacy_items, name.to_string())
                }
                ImportedOwnership::Preserved => {
                    push_unique(&mut module.preserved_items, name.to_string())
                }
            }
        }

        for original_record in imported_records {
            if file_wanted.contains(&original_record) {
                let final_record = rename_map
                    .get(&original_record)
                    .cloned()
                    .unwrap_or(original_record);
                push_unique(&mut module.records, final_record);
            }
        }
        for export in imported_exports {
            if explicit_names.iter().any(|name| name == &export) {
                push_unique(&mut module.exports, export);
            }
        }

        import_items.extend(found_for_file.into_iter().map(|item| {
            let ownership = item_def_name(&item.node)
                .and_then(|name| final_ownership.get(name).copied())
                .unwrap_or_else(|| default_import_ownership(imported_edition));
            ImportItem {
                path: resolved_path.clone(),
                item,
                legacy_global: ownership == ImportedOwnership::Legacy,
            }
        }));
    }

    let deduped = dedupe_import_items(import_items)?;

    module
        .items
        .retain(|item| !matches!(&item.node, Item::Import { .. }));
    let mut new_items = deduped;
    new_items.append(&mut module.items);
    module.items = new_items;

    Ok(())
}

fn import_edition(
    importing_base_dir: &Path,
    resolved_path: &Path,
    import_path: &str,
    parent_edition: Edition,
) -> Result<Edition, FrontendError> {
    let imported_project = read_project_config_for_path(resolved_path)?;
    if import_path.starts_with("./") || import_path.starts_with("../") {
        let importing_root = find_project_root(importing_base_dir);
        if let Some(project) = imported_project.as_ref() {
            if importing_root.as_ref() != Some(&project.root) {
                return Ok(project.edition);
            }
        }
        return Ok(parent_edition);
    }
    Ok(imported_project
        .map(|project| project.edition)
        .unwrap_or_default())
}

fn validate_stdlib_import(names: &[String], path: &str) -> Result<(), String> {
    match turbo_ast::stdlib_modules::find_stdlib_module(path) {
        Some(stdlib_mod) => {
            for name in names {
                if !stdlib_mod.functions.contains(&name.as_str()) {
                    return Err(format!(
                        "`{}` is not exported by module `{}`. Available: {}",
                        name,
                        path,
                        stdlib_mod.functions.join(", ")
                    ));
                }
            }
            Ok(())
        }
        None => Err(format!(
            "unknown standard library module `{}`. Available modules: {}",
            path,
            turbo_ast::stdlib_modules::STDLIB_MODULES
                .iter()
                .map(|m| m.path)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn validate_explicit_exports(
    module: &Module,
    resolved_path: &Path,
    names: &[String],
) -> Result<(), String> {
    if module.edition != Edition::TypeScript2027 {
        return Ok(());
    }
    if module.exports.is_empty() {
        return Err(format!(
            "`{}` is an edition 2027 module but does not export `{}`",
            resolved_path.display(),
            names.join(", ")
        ));
    }
    for name in names {
        if !module.exports.iter().any(|export| export == name) {
            return Err(format!(
                "`{name}` is private in `{}`; add an explicit export",
                resolved_path.display()
            ));
        }
    }
    Ok(())
}

fn item_is_wanted(item: &Item, wanted: &HashSet<String>) -> bool {
    match item {
        Item::Impl(imp) => wanted.contains(&imp.type_name),
        other => item_def_name(other)
            .map(|name| wanted.contains(name))
            .unwrap_or(false),
    }
}

fn isolate_private_import_items(
    items: &mut [Spanned<Item>],
    explicit_names: &[String],
    edition: Edition,
    resolved_path: &Path,
    import_index: usize,
) -> HashMap<String, String> {
    if edition != Edition::TypeScript2027 {
        return HashMap::new();
    }

    let explicit: HashSet<&str> = explicit_names.iter().map(String::as_str).collect();
    let mut rename_map = HashMap::new();
    for item in items.iter() {
        let Some(name) = item_def_name(&item.node) else {
            continue;
        };
        if explicit.contains(name) {
            continue;
        }
        rename_map.insert(
            name.to_string(),
            private_import_name(resolved_path, import_index, name),
        );
    }

    if rename_map.is_empty() {
        return rename_map;
    }

    for item in items {
        rename_item(item, &rename_map);
    }
    rename_map
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportedOwnership {
    Legacy,
    Preserved,
}

fn imported_item_ownership(
    name: &str,
    imported_edition: Edition,
    imported_preserved: &HashSet<String>,
    imported_legacy: &HashSet<String>,
) -> ImportedOwnership {
    if imported_preserved.contains(name) {
        ImportedOwnership::Preserved
    } else if imported_legacy.contains(name) {
        ImportedOwnership::Legacy
    } else {
        default_import_ownership(imported_edition)
    }
}

fn default_import_ownership(imported_edition: Edition) -> ImportedOwnership {
    match imported_edition {
        Edition::Legacy2026 => ImportedOwnership::Legacy,
        Edition::TypeScript2027 => ImportedOwnership::Preserved,
    }
}

fn renamed_ownership(
    ownership_by_name: &HashMap<String, ImportedOwnership>,
    rename_map: &HashMap<String, String>,
) -> HashMap<String, ImportedOwnership> {
    ownership_by_name
        .iter()
        .map(|(name, ownership)| {
            (
                rename_map
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| name.clone()),
                *ownership,
            )
        })
        .collect()
}

fn private_import_name(path: &Path, import_index: usize, original: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let sanitized = original
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("__turbo_import_{import_index}_{hash:016x}_{sanitized}")
}

fn rename_item(item: &mut Spanned<Item>, rename_map: &HashMap<String, String>) {
    match &mut item.node {
        Item::Function(function) => rename_function(function, rename_map),
        Item::Struct(struct_def) => {
            rename_named(&mut struct_def.name, rename_map);
            let type_params: HashSet<String> = struct_def
                .type_params
                .iter()
                .map(|tp| tp.name.clone())
                .collect();
            for type_param in &mut struct_def.type_params {
                for bound in &mut type_param.bounds {
                    rename_named(bound, rename_map);
                }
            }
            for field in &mut struct_def.fields {
                rename_type(&mut field.ty.node, rename_map, &type_params);
            }
        }
        Item::Enum(enum_def) => {
            rename_named(&mut enum_def.name, rename_map);
            let type_params: HashSet<String> = enum_def
                .type_params
                .iter()
                .map(|tp| tp.name.clone())
                .collect();
            for type_param in &mut enum_def.type_params {
                for bound in &mut type_param.bounds {
                    rename_named(bound, rename_map);
                }
            }
            for variant in &mut enum_def.variants {
                for field in &mut variant.fields {
                    rename_type(&mut field.node, rename_map, &type_params);
                }
            }
        }
        Item::Impl(impl_block) => {
            rename_named(&mut impl_block.type_name, rename_map);
            if let Some(trait_name) = &mut impl_block.trait_name {
                rename_named(trait_name, rename_map);
            }
            let type_params: HashSet<String> = impl_block
                .type_params
                .iter()
                .map(|tp| tp.name.clone())
                .collect();
            for type_param in &mut impl_block.type_params {
                for bound in &mut type_param.bounds {
                    rename_named(bound, rename_map);
                }
            }
            for method in &mut impl_block.methods {
                rename_function_with_type_scope(&mut method.node, rename_map, &type_params);
            }
        }
        Item::Trait(trait_def) => {
            rename_named(&mut trait_def.name, rename_map);
            for method in &mut trait_def.methods {
                rename_params(&mut method.params, rename_map, &HashSet::new());
                if let Some(return_type) = &mut method.return_type {
                    rename_type(&mut return_type.node, rename_map, &HashSet::new());
                }
                if let Some(default_body) = &mut method.default_body {
                    let mut value_scopes = vec![param_scope(&method.params)];
                    rename_expr(&mut default_body.node, rename_map, &mut value_scopes);
                }
            }
        }
        Item::Const(const_def) => {
            rename_named(&mut const_def.name, rename_map);
            if let Some(ty) = &mut const_def.ty {
                rename_type(&mut ty.node, rename_map, &HashSet::new());
            }
            let mut value_scopes = Vec::new();
            rename_expr(&mut const_def.value.node, rename_map, &mut value_scopes);
        }
        Item::Import { .. } => {}
        Item::Extern(extern_block) => {
            for function in &mut extern_block.functions {
                rename_named(&mut function.node.name, rename_map);
                rename_params(&mut function.node.params, rename_map, &HashSet::new());
                if let Some(return_type) = &mut function.node.return_type {
                    rename_type(&mut return_type.node, rename_map, &HashSet::new());
                }
            }
        }
    }
}

fn rename_function(function: &mut FnDef, rename_map: &HashMap<String, String>) {
    rename_function_with_type_scope(function, rename_map, &HashSet::new());
}

fn rename_function_with_type_scope(
    function: &mut FnDef,
    rename_map: &HashMap<String, String>,
    outer_type_scope: &HashSet<String>,
) {
    rename_named(&mut function.name, rename_map);

    let mut type_scope = outer_type_scope.clone();
    type_scope.extend(function.type_params.iter().map(|tp| tp.name.clone()));
    for type_param in &mut function.type_params {
        for bound in &mut type_param.bounds {
            rename_named(bound, rename_map);
        }
    }
    rename_params(&mut function.params, rename_map, &type_scope);
    if let Some(return_type) = &mut function.return_type {
        rename_type(&mut return_type.node, rename_map, &type_scope);
    }
    let mut value_scopes = vec![param_scope(&function.params)];
    rename_expr(&mut function.body.node, rename_map, &mut value_scopes);
}

fn rename_params(
    params: &mut [turbo_ast::Param],
    rename_map: &HashMap<String, String>,
    type_scope: &HashSet<String>,
) {
    for param in params {
        rename_type(&mut param.ty.node, rename_map, type_scope);
    }
}

fn rename_type(
    ty: &mut TypeExpr,
    rename_map: &HashMap<String, String>,
    type_scope: &HashSet<String>,
) {
    match ty {
        TypeExpr::Named(name) => {
            if !type_scope.contains(name) {
                rename_named(name, rename_map);
            }
        }
        TypeExpr::Array(inner)
        | TypeExpr::Buffer(inner)
        | TypeExpr::View(inner)
        | TypeExpr::MutView(inner)
        | TypeExpr::Optional(inner)
        | TypeExpr::Future(inner) => rename_type(&mut inner.node, rename_map, type_scope),
        TypeExpr::FnType { params, ret } => {
            for param in params {
                rename_type(&mut param.node, rename_map, type_scope);
            }
            rename_type(&mut ret.node, rename_map, type_scope);
        }
        TypeExpr::Result { ok_type, err_type } => {
            rename_type(&mut ok_type.node, rename_map, type_scope);
            rename_type(&mut err_type.node, rename_map, type_scope);
        }
        TypeExpr::HashMap(key, value) => {
            rename_type(&mut key.node, rename_map, type_scope);
            rename_type(&mut value.node, rename_map, type_scope);
        }
        TypeExpr::Unit | TypeExpr::Inferred => {}
    }
}

fn rename_expr(
    expr: &mut Expr,
    rename_map: &HashMap<String, String>,
    value_scopes: &mut Vec<HashSet<String>>,
) {
    match expr {
        Expr::Ident(name) => {
            if !is_value_shadowed(name, value_scopes) {
                rename_named(name, rename_map);
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            rename_expr(&mut left.node, rename_map, value_scopes);
            rename_expr(&mut right.node, rename_map, value_scopes);
        }
        Expr::UnaryOp { expr, .. } | Expr::Await(expr) | Expr::Spawn(expr) | Expr::Try(expr) => {
            rename_expr(&mut expr.node, rename_map, value_scopes);
        }
        Expr::Cast { expr, ty } => {
            rename_expr(&mut expr.node, rename_map, value_scopes);
            rename_type(&mut ty.node, rename_map, &HashSet::new());
        }
        Expr::Call { callee, args } => {
            rename_expr(&mut callee.node, rename_map, value_scopes);
            for arg in args {
                rename_expr(&mut arg.node, rename_map, value_scopes);
            }
        }
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            rename_expr(&mut condition.node, rename_map, value_scopes);
            rename_expr(&mut then_branch.node, rename_map, value_scopes);
            if let Some(else_branch) = else_branch {
                rename_expr(&mut else_branch.node, rename_map, value_scopes);
            }
        }
        Expr::Block { stmts, tail_expr } => {
            value_scopes.push(HashSet::new());
            for stmt in stmts {
                rename_stmt(&mut stmt.node, rename_map, value_scopes);
            }
            if let Some(tail_expr) = tail_expr {
                rename_expr(&mut tail_expr.node, rename_map, value_scopes);
            }
            value_scopes.pop();
        }
        Expr::Assign { target, value } | Expr::CompoundAssign { target, value, .. } => {
            if !is_value_shadowed(target, value_scopes) {
                rename_named(target, rename_map);
            }
            rename_expr(&mut value.node, rename_map, value_scopes);
        }
        Expr::FieldAssign { object, value, .. } => {
            rename_expr(&mut object.node, rename_map, value_scopes);
            rename_expr(&mut value.node, rename_map, value_scopes);
        }
        Expr::IndexAssign {
            object,
            index,
            value,
        } => {
            rename_expr(&mut object.node, rename_map, value_scopes);
            rename_expr(&mut index.node, rename_map, value_scopes);
            rename_expr(&mut value.node, rename_map, value_scopes);
        }
        Expr::While { condition, body } => {
            rename_expr(&mut condition.node, rename_map, value_scopes);
            rename_expr(&mut body.node, rename_map, value_scopes);
        }
        Expr::ForIn {
            var_name,
            iterable,
            body,
            ..
        } => {
            rename_expr(&mut iterable.node, rename_map, value_scopes);
            value_scopes.push(HashSet::from([var_name.clone()]));
            rename_expr(&mut body.node, rename_map, value_scopes);
            value_scopes.pop();
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            value_scopes.push(HashSet::new());
            if let Some(init) = init {
                rename_stmt(&mut init.node, rename_map, value_scopes);
            }
            rename_expr(&mut condition.node, rename_map, value_scopes);
            if let Some(step) = step {
                rename_expr(&mut step.node, rename_map, value_scopes);
            }
            rename_expr(&mut body.node, rename_map, value_scopes);
            value_scopes.pop();
        }
        Expr::Update { target, .. } | Expr::ArrayPush { target, .. } => {
            if !is_value_shadowed(target, value_scopes) {
                rename_named(target, rename_map);
            }
            if let Expr::ArrayPush { value, .. } = expr {
                rename_expr(&mut value.node, rename_map, value_scopes);
            }
        }
        Expr::Range { start, end } => {
            rename_expr(&mut start.node, rename_map, value_scopes);
            rename_expr(&mut end.node, rename_map, value_scopes);
        }
        Expr::ArrayLit(elements) => {
            for element in elements {
                rename_expr(&mut element.node, rename_map, value_scopes);
            }
        }
        Expr::Index { object, index } => {
            rename_expr(&mut object.node, rename_map, value_scopes);
            rename_expr(&mut index.node, rename_map, value_scopes);
        }
        Expr::StructLit { name, fields } => {
            rename_named(name, rename_map);
            for (_, value) in fields {
                rename_expr(&mut value.node, rename_map, value_scopes);
            }
        }
        Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => {
            rename_expr(&mut object.node, rename_map, value_scopes);
        }
        Expr::EnumVariant { enum_name, .. } => rename_named(enum_name, rename_map),
        Expr::Match { subject, arms } => {
            rename_expr(&mut subject.node, rename_map, value_scopes);
            for arm in arms {
                value_scopes.push(pattern_bindings(&arm.pattern.node));
                if let Some(guard) = &mut arm.guard {
                    rename_expr(&mut guard.node, rename_map, value_scopes);
                }
                rename_expr(&mut arm.body.node, rename_map, value_scopes);
                value_scopes.pop();
            }
        }
        Expr::Interpolation(parts) => {
            for part in parts {
                if let InterpolPart::Expr(expr) = part {
                    rename_expr(&mut expr.node, rename_map, value_scopes);
                }
            }
        }
        Expr::Closure {
            params,
            return_type,
            body,
            ..
        } => {
            rename_params(params, rename_map, &HashSet::new());
            if let Some(return_type) = return_type {
                rename_type(&mut return_type.node, rename_map, &HashSet::new());
            }
            value_scopes.push(param_scope(params));
            rename_expr(&mut body.node, rename_map, value_scopes);
            value_scopes.pop();
        }
        Expr::OkExpr(expr) | Expr::ErrExpr(expr) | Expr::SomeExpr(expr) => {
            rename_expr(&mut expr.node, rename_map, value_scopes);
        }
        Expr::NullCoalesce { value, default } => {
            rename_expr(&mut value.node, rename_map, value_scopes);
            rename_expr(&mut default.node, rename_map, value_scopes);
        }
        Expr::IfLet {
            pattern,
            value,
            then_branch,
            else_branch,
        } => {
            rename_expr(&mut value.node, rename_map, value_scopes);
            value_scopes.push(pattern_bindings(&pattern.node));
            rename_expr(&mut then_branch.node, rename_map, value_scopes);
            value_scopes.pop();
            if let Some(else_branch) = else_branch {
                rename_expr(&mut else_branch.node, rename_map, value_scopes);
            }
        }
        Expr::MapLit(pairs) => {
            for (key, value) in pairs {
                rename_expr(&mut key.node, rename_map, value_scopes);
                rename_expr(&mut value.node, rename_map, value_scopes);
            }
        }
        Expr::IntLit(_)
        | Expr::FloatLit(_)
        | Expr::StringLit(_)
        | Expr::BoolLit(_)
        | Expr::Unit
        | Expr::NoneExpr
        | Expr::Break
        | Expr::Continue => {}
    }
}

fn rename_stmt(
    stmt: &mut Stmt,
    rename_map: &HashMap<String, String>,
    value_scopes: &mut Vec<HashSet<String>>,
) {
    match stmt {
        Stmt::Let {
            name, ty, value, ..
        } => {
            if let Some(ty) = ty {
                rename_type(&mut ty.node, rename_map, &HashSet::new());
            }
            rename_expr(&mut value.node, rename_map, value_scopes);
            define_value(value_scopes, name);
        }
        Stmt::Expr(expr) | Stmt::Defer(expr) => {
            rename_expr(&mut expr.node, rename_map, value_scopes);
        }
        Stmt::Return(expr) => {
            if let Some(expr) = expr {
                rename_expr(&mut expr.node, rename_map, value_scopes);
            }
        }
        Stmt::LetDestructure { fields, value, .. } => {
            rename_expr(&mut value.node, rename_map, value_scopes);
            for field in fields {
                define_value(value_scopes, field);
            }
        }
    }
}

fn rename_named(name: &mut String, rename_map: &HashMap<String, String>) {
    if let Some(replacement) = rename_map.get(name) {
        *name = replacement.clone();
    }
}

fn param_scope(params: &[turbo_ast::Param]) -> HashSet<String> {
    params.iter().map(|param| param.name.clone()).collect()
}

fn pattern_bindings(pattern: &Pattern) -> HashSet<String> {
    match pattern {
        Pattern::Ident(name) if name != "_" => HashSet::from([name.clone()]),
        Pattern::Ok(name) | Pattern::Err(name) | Pattern::Some(name) => {
            HashSet::from([name.clone()])
        }
        Pattern::VariantDestructure { bindings, .. } => bindings.iter().cloned().collect(),
        Pattern::Wildcard
        | Pattern::Ident(_)
        | Pattern::IntLit(_)
        | Pattern::BoolLit(_)
        | Pattern::StringLit(_)
        | Pattern::None => HashSet::new(),
    }
}

fn define_value(scopes: &mut [HashSet<String>], name: &str) {
    if let Some(scope) = scopes.last_mut() {
        scope.insert(name.to_string());
    }
}

fn is_value_shadowed(name: &str, scopes: &[HashSet<String>]) -> bool {
    scopes.iter().rev().any(|scope| scope.contains(name))
}

fn dedupe_import_items(items: Vec<ImportItem>) -> Result<Vec<Spanned<Item>>, String> {
    let mut seen_names: HashMap<String, ImportedName> = HashMap::new();
    let mut deduped = Vec::with_capacity(items.len());
    for imported in items {
        let ImportItem {
            path,
            item,
            legacy_global,
        } = imported;
        match &item.node {
            Item::Impl(_) | Item::Extern(_) => deduped.push(item),
            _ => match item_def_name(&item.node) {
                Some(name) => match seen_names.get(name) {
                    None => {
                        seen_names.insert(
                            name.to_string(),
                            ImportedName {
                                path,
                                legacy_global,
                            },
                        );
                        deduped.push(item);
                    }
                    Some(existing) if existing.path == path => {}
                    Some(existing) if existing.legacy_global && legacy_global => {}
                    Some(existing) => {
                        return Err(format!(
                            "ambiguous imported private helper `{name}` from both `{}` and `{}`",
                            existing.path.display(),
                            path.display()
                        ));
                    }
                },
                None => deduped.push(item),
            },
        }
    }
    Ok(deduped)
}

struct ImportItem {
    path: PathBuf,
    item: Spanned<Item>,
    legacy_global: bool,
}

struct ImportedName {
    path: PathBuf,
    legacy_global: bool,
}

struct ImportedFile {
    resolved_path: PathBuf,
    module: Module,
    explicit_names: Vec<String>,
}

fn collect_names_in_expr(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Ident(name) => {
            out.insert(name.clone());
        }
        Expr::StructLit { name, fields } => {
            out.insert(name.clone());
            for (_, v) in fields {
                collect_names_in_expr(&v.node, out);
            }
        }
        Expr::EnumVariant { enum_name, .. } => {
            out.insert(enum_name.clone());
        }
        Expr::Call { callee, args } => {
            collect_names_in_expr(&callee.node, out);
            for arg in args {
                collect_names_in_expr(&arg.node, out);
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_names_in_expr(&left.node, out);
            collect_names_in_expr(&right.node, out);
        }
        Expr::UnaryOp { expr, .. } => collect_names_in_expr(&expr.node, out),
        Expr::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_names_in_expr(&condition.node, out);
            collect_names_in_expr(&then_branch.node, out);
            if let Some(e) = else_branch {
                collect_names_in_expr(&e.node, out);
            }
        }
        Expr::Block { stmts, tail_expr } => {
            for stmt in stmts {
                collect_names_in_stmt(&stmt.node, out);
            }
            if let Some(tail) = tail_expr {
                collect_names_in_expr(&tail.node, out);
            }
        }
        Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. } => {
            collect_names_in_expr(&value.node, out);
        }
        Expr::FieldAssign { object, value, .. } => {
            collect_names_in_expr(&object.node, out);
            collect_names_in_expr(&value.node, out);
        }
        Expr::IndexAssign {
            object,
            index,
            value,
        } => {
            collect_names_in_expr(&object.node, out);
            collect_names_in_expr(&index.node, out);
            collect_names_in_expr(&value.node, out);
        }
        Expr::While { condition, body } => {
            collect_names_in_expr(&condition.node, out);
            collect_names_in_expr(&body.node, out);
        }
        Expr::ForIn { iterable, body, .. } => {
            collect_names_in_expr(&iterable.node, out);
            collect_names_in_expr(&body.node, out);
        }
        Expr::ForClassic {
            init,
            condition,
            step,
            body,
        } => {
            if let Some(init) = init {
                collect_names_in_stmt(&init.node, out);
            }
            collect_names_in_expr(&condition.node, out);
            if let Some(step) = step {
                collect_names_in_expr(&step.node, out);
            }
            collect_names_in_expr(&body.node, out);
        }
        Expr::ArrayPush { value, .. } => collect_names_in_expr(&value.node, out),
        Expr::Range { start, end } => {
            collect_names_in_expr(&start.node, out);
            collect_names_in_expr(&end.node, out);
        }
        Expr::ArrayLit(elements) => {
            for element in elements {
                collect_names_in_expr(&element.node, out);
            }
        }
        Expr::Index { object, index } => {
            collect_names_in_expr(&object.node, out);
            collect_names_in_expr(&index.node, out);
        }
        Expr::FieldAccess { object, .. } | Expr::OptionalChain { object, .. } => {
            collect_names_in_expr(&object.node, out);
        }
        Expr::Match { subject, arms } => {
            collect_names_in_expr(&subject.node, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_names_in_expr(&guard.node, out);
                }
                collect_names_in_expr(&arm.body.node, out);
            }
        }
        Expr::Interpolation(parts) => {
            for part in parts {
                if let InterpolPart::Expr(expr) = part {
                    collect_names_in_expr(&expr.node, out);
                }
            }
        }
        Expr::Closure {
            params,
            return_type,
            body,
            ..
        } => {
            for param in params {
                collect_names_in_type(&param.ty.node, out);
            }
            if let Some(return_type) = return_type {
                collect_names_in_type(&return_type.node, out);
            }
            collect_names_in_expr(&body.node, out);
        }
        Expr::OkExpr(expr)
        | Expr::ErrExpr(expr)
        | Expr::SomeExpr(expr)
        | Expr::Await(expr)
        | Expr::Spawn(expr)
        | Expr::Try(expr) => collect_names_in_expr(&expr.node, out),
        Expr::Cast { expr, ty } => {
            collect_names_in_expr(&expr.node, out);
            collect_names_in_type(&ty.node, out);
        }
        Expr::NullCoalesce { value, default } => {
            collect_names_in_expr(&value.node, out);
            collect_names_in_expr(&default.node, out);
        }
        Expr::IfLet {
            value,
            then_branch,
            else_branch,
            ..
        } => {
            collect_names_in_expr(&value.node, out);
            collect_names_in_expr(&then_branch.node, out);
            if let Some(else_branch) = else_branch {
                collect_names_in_expr(&else_branch.node, out);
            }
        }
        Expr::MapLit(pairs) => {
            for (key, value) in pairs {
                collect_names_in_expr(&key.node, out);
                collect_names_in_expr(&value.node, out);
            }
        }
        Expr::Update { .. }
        | Expr::IntLit(_)
        | Expr::FloatLit(_)
        | Expr::StringLit(_)
        | Expr::BoolLit(_)
        | Expr::Unit
        | Expr::NoneExpr
        | Expr::Break
        | Expr::Continue => {}
    }
}

fn collect_names_in_stmt(stmt: &Stmt, out: &mut HashSet<String>) {
    match stmt {
        Stmt::Let { ty, value, .. } => {
            if let Some(ty) = ty {
                collect_names_in_type(&ty.node, out);
            }
            collect_names_in_expr(&value.node, out);
        }
        Stmt::LetDestructure { value, .. } => collect_names_in_expr(&value.node, out),
        Stmt::Expr(expr) => collect_names_in_expr(&expr.node, out),
        Stmt::Return(expr) => {
            if let Some(expr) = expr {
                collect_names_in_expr(&expr.node, out);
            }
        }
        Stmt::Defer(expr) => collect_names_in_expr(&expr.node, out),
    }
}

fn collect_names_in_type(ty: &TypeExpr, out: &mut HashSet<String>) {
    match ty {
        TypeExpr::Named(name) => {
            out.insert(name.clone());
        }
        TypeExpr::Array(inner)
        | TypeExpr::Buffer(inner)
        | TypeExpr::View(inner)
        | TypeExpr::MutView(inner)
        | TypeExpr::Optional(inner)
        | TypeExpr::Future(inner) => collect_names_in_type(&inner.node, out),
        TypeExpr::FnType { params, ret } => {
            for param in params {
                collect_names_in_type(&param.node, out);
            }
            collect_names_in_type(&ret.node, out);
        }
        TypeExpr::Result { ok_type, err_type } => {
            collect_names_in_type(&ok_type.node, out);
            collect_names_in_type(&err_type.node, out);
        }
        TypeExpr::HashMap(key, value) => {
            collect_names_in_type(&key.node, out);
            collect_names_in_type(&value.node, out);
        }
        TypeExpr::Unit | TypeExpr::Inferred => {}
    }
}

fn collect_names_in_item(item: &Item, out: &mut HashSet<String>) {
    match item {
        Item::Function(f) => {
            for param in &f.params {
                collect_names_in_type(&param.ty.node, out);
            }
            if let Some(return_type) = &f.return_type {
                collect_names_in_type(&return_type.node, out);
            }
            collect_names_in_expr(&f.body.node, out);
        }
        Item::Struct(s) => {
            for field in &s.fields {
                collect_names_in_type(&field.ty.node, out);
            }
        }
        Item::Enum(e) => {
            for variant in &e.variants {
                for field in &variant.fields {
                    collect_names_in_type(&field.node, out);
                }
            }
        }
        Item::Impl(imp) => {
            out.insert(imp.type_name.clone());
            for method in &imp.methods {
                for param in &method.node.params {
                    collect_names_in_type(&param.ty.node, out);
                }
                if let Some(return_type) = &method.node.return_type {
                    collect_names_in_type(&return_type.node, out);
                }
                collect_names_in_expr(&method.node.body.node, out);
            }
        }
        Item::Const(c) => {
            if let Some(ty) = &c.ty {
                collect_names_in_type(&ty.node, out);
            }
            collect_names_in_expr(&c.value.node, out);
        }
        Item::Trait(_) | Item::Import { .. } | Item::Extern(_) => {}
    }
}

fn item_def_name(item: &Item) -> Option<&str> {
    match item {
        Item::Function(f) => Some(&f.name),
        Item::Struct(s) => Some(&s.name),
        Item::Enum(e) => Some(&e.name),
        Item::Impl(imp) => Some(&imp.type_name),
        Item::Const(c) => Some(&c.name),
        Item::Trait(t) => Some(&t.name),
        Item::Import { .. } | Item::Extern(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unversioned_source_defaults_to_legacy() {
        let dir = tempfile_dir();
        let source = dir.join("main.tb");
        std::fs::write(&source, "fn main() {}\n").unwrap();
        assert_eq!(source_edition(&source, None).unwrap(), Edition::Legacy2026);
    }

    #[test]
    fn project_config_rejects_unknown_edition() {
        let dir = tempfile_dir();
        std::fs::write(
            dir.join("turbo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2099\"\n",
        )
        .unwrap();
        let err = read_project_config(&dir).unwrap_err();
        assert!(err.to_string().contains("unknown edition `2099`"));
    }

    #[test]
    fn transitive_2027_leaf_through_2026_wrapper_preserves_leaf_ownership() {
        let dir = tempfile_dir();
        std::fs::write(
            dir.join("turbo.toml"),
            "[package]\nname = \"root\"\nedition = \"2027\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("leaf2027")).unwrap();
        std::fs::write(
            dir.join("leaf2027/turbo.toml"),
            "[package]\nname = \"leaf2027\"\nedition = \"2027\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("leaf2027/leaf.tb"),
            "export function leaf_value(): number {\n  return 7 / 2;\n}\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("wrapper2026")).unwrap();
        std::fs::write(
            dir.join("wrapper2026/turbo.toml"),
            "[package]\nname = \"wrapper2026\"\nedition = \"2026\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("wrapper2026/wrapper.tb"),
            "import { leaf_value } from \"../leaf2027/leaf.tb\"\n\nfn wrapper_value() -> float {\n    leaf_value()\n}\n",
        )
        .unwrap();
        let main = dir.join("main.tb");
        std::fs::write(
            &main,
            "import { wrapper_value } from \"./wrapper2026/wrapper.tb\";\n\nfunction main(): void {\n  print(wrapper_value());\n}\n",
        )
        .unwrap();

        let load = load_source_file(&main, SourceOptions::default()).expect("source loads");
        assert!(
            load.checked_module
                .preserved_items
                .iter()
                .any(|name| name == "leaf_value"),
            "2027 leaf should remain preserved, got preserved={:?} legacy={:?}",
            load.checked_module.preserved_items,
            load.checked_module.legacy_items
        );
        assert!(
            load.checked_module
                .legacy_items
                .iter()
                .any(|name| name == "wrapper_value"),
            "2026 wrapper should remain legacy, got preserved={:?} legacy={:?}",
            load.checked_module.preserved_items,
            load.checked_module.legacy_items
        );
    }

    #[test]
    fn transitive_2026_leaf_through_2027_wrapper_preserves_leaf_ownership() {
        let dir = tempfile_dir();
        std::fs::write(
            dir.join("turbo.toml"),
            "[package]\nname = \"root\"\nedition = \"2027\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("leaf2026")).unwrap();
        std::fs::write(
            dir.join("leaf2026/turbo.toml"),
            "[package]\nname = \"leaf2026\"\nedition = \"2026\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("leaf2026/leaf.tb"),
            "fn leaf_value() -> int {\n    7 / 2\n}\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("wrapper2027")).unwrap();
        std::fs::write(
            dir.join("wrapper2027/turbo.toml"),
            "[package]\nname = \"wrapper2027\"\nedition = \"2027\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("wrapper2027/wrapper.tb"),
            "import { leaf_value } from \"../leaf2026/leaf.tb\";\n\nexport function wrapper_value(): i64 {\n  return leaf_value();\n}\n",
        )
        .unwrap();
        let main = dir.join("main.tb");
        std::fs::write(
            &main,
            "import { wrapper_value } from \"./wrapper2027/wrapper.tb\";\n\nfunction main(): void {\n  print(wrapper_value());\n}\n",
        )
        .unwrap();

        let load = load_source_file(&main, SourceOptions::default()).expect("source loads");
        assert!(
            load.checked_module
                .legacy_items
                .iter()
                .any(|name| name == "leaf_value" || name.ends_with("_leaf_value")),
            "2026 leaf should remain legacy after any private rename, got preserved={:?} legacy={:?}",
            load.checked_module.preserved_items,
            load.checked_module.legacy_items
        );
        assert!(
            load.checked_module
                .preserved_items
                .iter()
                .any(|name| name == "wrapper_value"),
            "2027 wrapper should remain preserved, got preserved={:?} legacy={:?}",
            load.checked_module.preserved_items,
            load.checked_module.legacy_items
        );
    }

    fn tempfile_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "turbo-frontend-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("anon")
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
}
