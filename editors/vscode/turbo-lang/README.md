# Turbo for VS Code

Syntax highlighting, snippets, and full language support for the
[Turbo](https://github.com/ZVN-DEV/Turbo-Language) programming language.

## Features

- Syntax highlighting for both Turbo 2026 syntax and the opt-in 2027 TypeScript-like surface (`function`, `export`, `for...of`, `number`, `string`, `boolean`, `void`, `null`, template strings, strict equality, update operators)
- Snippets for common 2026 patterns (`fn`, `struct`, `type`, `match`, `for`, `test`, …) plus explicitly labelled 2027 snippets with `ts...` prefixes (`tsfn`, `tsmain`, `tsconst`, `tsfor`, `tsforof`, `tsrecord`, `tsimport`, `tsexport`)
- Language server integration via `turbo-lsp`:
  - Diagnostics (errors and warnings with `E0NNN` codes)
  - Format Document
  - Hover
  - Go-to-definition
  - Completions
  - References, rename, document symbols

The 2027 snippets and highlighting are Turbo-specific. They are meant to match
Turbo's TypeScript-like edition surface, not to imply that arbitrary JavaScript
or TypeScript code is accepted.

The experimental 2027 compiler/LSP is currently unreleased: build both from the
matching source checkout, then select `edition = "2027"` in `turbo.toml`.
The `ts...` prefixes do not change a file's edition; unversioned files remain 2026.

## Requirements

The language-server features require the `turbo-lsp` binary on your `PATH`
(install Turbo via Homebrew, the curl installer, Docker image, or build from
source). If it lives elsewhere, set `turbo.lsp.path` in your settings. Older
installs that only expose `turbolang lsp` can set `turbo.lsp.path` to
`turbolang`. To disable the server and keep only syntax highlighting, set
`turbo.lsp.enable` to `false`.

## Building / packaging locally

The client depends on `vscode-languageclient`, so install dependencies before
packaging:

```bash
cd editors/vscode/turbo-lang
npm install
npx @vscode/vsce package   # produces turbo-lang-<version>.vsix
code --install-extension turbo-lang-*.vsix
```

## Settings

| Setting | Default | Description |
|---------|---------|-------------|
| `turbo.lsp.path` | `turbo-lsp` | Path to the Turbo language server executable. Use `turbolang` only for older installs that require `turbolang lsp`. |
| `turbo.lsp.enable` | `true` | Enable diagnostics, formatting, hover, go-to-definition, completions, references, rename, and document symbols. |
