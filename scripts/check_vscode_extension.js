#!/usr/bin/env node

const fs = require("fs");
const Module = require("module");
const path = require("path");

const repoRoot = path.resolve(__dirname, "..");
const extensionRoot = path.join(repoRoot, "editors", "vscode", "turbo-lang");
const packagePath = path.join(extensionRoot, "package.json");
const grammarPath = path.join(extensionRoot, "syntaxes", "turbo.tmLanguage.json");
const snippetsPath = path.join(extensionRoot, "snippets", "turbo.json");
const languageConfigurationPath = path.join(extensionRoot, "language-configuration.json");

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

function existingContributionPath(relativePath, label) {
  assert(typeof relativePath === "string" && relativePath.length > 0, `${label} path is missing`);
  const fullPath = path.join(extensionRoot, relativePath);
  assert(fs.existsSync(fullPath), `${label} path does not exist: ${relativePath}`);
  return fullPath;
}

function validateManifest() {
  const pkg = readJson(packagePath);

  assert(pkg.name === "turbo-lang", "package name must stay turbo-lang");
  assert(pkg.main === "./extension.js", "package main must point at ./extension.js");
  assert(pkg.activationEvents?.includes("onLanguage:turbo"), "extension must activate for Turbo files");
  assert(pkg.dependencies?.["vscode-languageclient"], "extension must depend on vscode-languageclient");
  assert(pkg.contributes?.languages?.some((language) => language.id === "turbo"), "Turbo language contribution is missing");

  const config = pkg.contributes?.configuration?.properties ?? {};
  assert(config["turbo.lsp.enable"]?.default === true, "turbo.lsp.enable must default to true");
  assert(config["turbo.lsp.path"]?.default === "turbo-lsp", "turbo.lsp.path must default to turbo-lsp");
  assert(
    /formatting/i.test(config["turbo.lsp.enable"]?.description ?? ""),
    "turbo.lsp.enable description should mention formatting"
  );

  for (const language of pkg.contributes.languages ?? []) {
    if (language.configuration) {
      readJson(existingContributionPath(language.configuration, "language configuration"));
    }
  }

  for (const grammar of pkg.contributes.grammars ?? []) {
    readJson(existingContributionPath(grammar.path, "grammar"));
  }

  for (const snippet of pkg.contributes.snippets ?? []) {
    readJson(existingContributionPath(snippet.path, "snippet"));
  }

  existingContributionPath(pkg.main, "extension main");
}

function flattenGrammarMatches(node, out = []) {
  if (!node || typeof node !== "object") {
    return out;
  }
  if (typeof node.match === "string") {
    out.push(node.match);
  }
  if (typeof node.begin === "string") {
    out.push(node.begin);
  }
  if (typeof node.end === "string") {
    out.push(node.end);
  }
  for (const value of Object.values(node)) {
    if (Array.isArray(value)) {
      for (const item of value) {
        flattenGrammarMatches(item, out);
      }
    } else if (value && typeof value === "object") {
      flattenGrammarMatches(value, out);
    }
  }
  return out;
}

function assertPatternIncludes(patterns, needle, label) {
  assert(patterns.some((pattern) => pattern.includes(needle)), `${label} pattern is missing ${needle}`);
}

function validateGrammarAssets() {
  const grammar = readJson(grammarPath);
  const patterns = flattenGrammarMatches(grammar);

  for (const keyword of ["function", "export", "of"]) {
    assertPatternIncludes(patterns, keyword, "keyword");
  }
  for (const typeName of ["number", "string", "boolean", "void"]) {
    assertPatternIncludes(patterns, typeName, "type");
  }
  assertPatternIncludes(patterns, "null", "constant");
  assertPatternIncludes(patterns, "`", "template string");
  assertPatternIncludes(patterns, "\\$\\{", "template interpolation");
  for (const operator of ["===", "!==", "\\+\\+", "--"]) {
    assertPatternIncludes(patterns, operator, "operator");
  }
}

function validateSnippets() {
  const snippets = readJson(snippetsPath);
  const entries = Object.entries(snippets);
  const labels = entries.map(([label]) => label);
  const prefixes = entries.map(([, snippet]) => snippet.prefix);

  for (const legacyLabel of ["Main function (2026)", "Function (2026)", "Let binding"]) {
    assert(labels.includes(legacyLabel), `snippet label is missing ${legacyLabel}`);
  }
  assert(
    snippets["Let binding"].description.includes("2026 legacy"),
    "legacy let snippet must not claim 2027 immutability"
  );

  const required2027 = [
    ["Main function (2027)", "tsmain"],
    ["Function (2027)", "tsfn"],
    ["Const binding (2027)", "tsconst"],
    ["Let binding (2027)", "tslet"],
    ["If statement (2027)", "tsif"],
    ["While loop (2027)", "tswhile"],
    ["Classic for loop (2027)", "tsfor"],
    ["For-of loop (2027)", "tsforof"],
    ["Record alias (2027)", "tsrecord"],
    ["Import names (2027)", "tsimport"],
    ["Export declaration (2027)", "tsexport"],
  ];
  for (const [label, prefix] of required2027) {
    assert(snippets[label], `missing ${label} snippet`);
    assert(snippets[label].prefix === prefix, `${label} must use prefix ${prefix}`);
    assert(snippets[label].description.includes("2027"), `${label} description must mention 2027`);
  }

  const duplicatePrefixes = prefixes.filter((prefix, index) => prefixes.indexOf(prefix) !== index);
  assert(duplicatePrefixes.length === 0, `snippet prefixes must be unique: ${duplicatePrefixes.join(", ")}`);
}

function validateLanguageConfiguration() {
  const config = readJson(languageConfigurationPath);
  assert(
    config.autoClosingPairs?.some((pair) => pair.open === "`" && pair.close === "`"),
    "language configuration must auto-close backticks"
  );
  assert(
    config.surroundingPairs?.some((pair) => pair[0] === "`" && pair[1] === "`"),
    "language configuration must surround with backticks"
  );
}

function validateExtensionModule() {
  const originalLoad = Module._load;
  Module._load = function mockExtensionDependencies(request, parent, isMain) {
    if (request === "vscode") {
      return {
        workspace: {
          getConfiguration: () => ({ get: (_key, fallback) => fallback }),
          createFileSystemWatcher: () => ({}),
        },
        window: { showErrorMessage: () => undefined },
      };
    }

    if (request === "vscode-languageclient/node") {
      return {
        LanguageClient: class {
          start() {
            return Promise.resolve();
          }

          stop() {
            return Promise.resolve();
          }
        },
        TransportKind: { stdio: "stdio" },
      };
    }

    return originalLoad.call(this, request, parent, isMain);
  };

  try {
    const extension = require(path.join(extensionRoot, "extension.js"));
    assert(Array.isArray(extension.serverArgsFor("turbolang")), "serverArgsFor must return an array");
    assert(extension.serverArgsFor("turbolang").join(" ") === "lsp", "turbolang must use the lsp subcommand");
    assert(extension.serverArgsFor("turbolang.exe").join(" ") === "lsp", "turbolang.exe must use the lsp subcommand");
    assert(extension.serverArgsFor("turbo-lsp").length === 0, "turbo-lsp must run directly over stdio");
  } finally {
    Module._load = originalLoad;
  }
}

validateManifest();
validateGrammarAssets();
validateSnippets();
validateLanguageConfiguration();
validateExtensionModule();
console.log("VS Code extension smoke passed");
