use turbo_ast::Edition;

#[test]
fn typescript_bare_return_accepts_its_statement_terminator() {
    for source in [
        "function main(): void { return; }",
        "function main(): void { if (true) { return; } print(1); }",
        "function stop(): void { return; print(1); } function main(): void { stop(); }",
    ] {
        let (tokens, errors) = turbo_lexer::tokenize(source);
        assert!(errors.is_empty(), "{errors:?}");
        let (_, errors) = turbo_parser::parse_with_edition(tokens, Edition::TypeScript2027);
        assert!(errors.is_empty(), "{source}: {errors:?}");
    }
}
