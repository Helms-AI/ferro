pub mod ast;
pub mod fmt;
pub mod parse;
pub mod token;

use ast::{AstArena, ItemId};
use ferro_core::diag::{Diagnostic, FileId};
use ferro_core::intern::Interner;

pub fn parse_source_into(
    file: FileId,
    src: &str,
    arena: &mut AstArena,
    interner: &mut Interner,
) -> Result<Vec<ItemId>, Diagnostic> {
    let tokens = token::lex(file, src)?;
    let mut parser = parse::Parser::new(file, tokens, arena, interner);
    parser.parse_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn blood_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../blood")
    }

    #[test]
    fn refuses_block_comments_and_let_mut_with_blood_diagnostic_codes() {
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let err_comment = parse_source_into(FileId(0), "/* bad */\nfn f() {}", &mut arena, &mut interner)
            .expect_err("must reject block comments");
        assert_eq!(err_comment.code, "block_comment_refused");

        let err_let_mut = parse_source_into(
            FileId(1),
            "namespace t\npub fn f() {\n    let mut x: u64 = 1\n}\n",
            &mut arena,
            &mut interner,
        )
        .expect_err("must reject let mut");
        assert_eq!(err_let_mut.code, "old_syntax");
    }

    #[test]
    fn parses_real_blood_hello_and_tour_examples_and_manifests() {
        let root = blood_root();

        let pkg_src = fs::read_to_string(root.join("package.blood")).unwrap();
        let pkg = parse::parse_package_manifest(FileId(0), &pkg_src).unwrap();
        assert_eq!(pkg.name, "blood");
        assert_eq!(pkg.entry.as_deref(), Some("blood.drive.main"));
        assert!(pkg.caps.contains(&"Fs".to_owned()));

        let ws_src = fs::read_to_string(root.join("workspace.blood")).unwrap();
        let ws = parse::parse_workspace_manifest(FileId(1), &ws_src).unwrap();
        assert_eq!(ws.members[0], "std");
        assert_eq!(ws.members[1], "compiler");

        let hello_src = fs::read_to_string(root.join("skills/blood/examples/hello.blood")).unwrap();
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let hello_items = parse_source_into(FileId(2), &hello_src, &mut arena, &mut interner)
            .expect("hello.blood must parse cleanly");
        assert_eq!(hello_items.len(), 3);

        let tour_src = fs::read_to_string(root.join("skills/blood/examples/tour.blood")).unwrap();
        let tour_items = parse_source_into(FileId(3), &tour_src, &mut arena, &mut interner)
            .expect("tour.blood must parse cleanly");
        assert!(tour_items.len() >= 20);
    }

    #[test]
    fn parses_real_blood_bvr_benchmark_suites_verbatim() {
        let root = blood_root();
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let mut sm = ferro_core::diag::SourceMap::new();

        for rel in ["bench/bvr/suite.blood", "bench/bvr/suite_ext.blood"] {
            let path = root.join(rel);
            let src = fs::read_to_string(&path).unwrap();
            let fid = sm.add_file(&path, src.clone());
            match parse_source_into(fid, &src, &mut arena, &mut interner) {
                Ok(items) => assert!(items.len() > 20, "{rel} parsed too few items"),
                Err(diag) => panic!(
                    "failed to parse {rel}:\n{}",
                    sm.render_diagnostic(&diag, false)
                ),
            }
        }
    }

    #[test]
    fn canonical_formatter_roundtrips_parsed_items() {
        let src = "namespace demo\npub struct Pair {\n    pub a: u64\n    pub b: u64\n}\npub fn sum(p: Pair) -> u64 {\n    let x: u64 = 1 + 2\n    x\n}\n";
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let items = parse_source_into(FileId(0), src, &mut arena, &mut interner).unwrap();
        let formatted = fmt::format_items(&arena, &interner, &items);
        let mut arena2 = AstArena::new();
        let mut interner2 = Interner::new();
        let reparsed = parse_source_into(FileId(1), &formatted, &mut arena2, &mut interner2).unwrap();
        assert_eq!(items.len(), reparsed.len());
    }

    #[test]
    fn parses_newline_separated_leading_dot_match_arms_and_multiline_chains() {
        let src = "namespace demo\npub enum Node { LitInt { v: i64 }, LitBool { b: bool } }\npub fn eval(n: Node) -> u64 {\n    match n {\n        .LitInt { v } => v\n            .to_u64()\n        .LitBool { b } => if b { 1 } else { 0 }\n    }\n}\n";
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let items = parse_source_into(FileId(0), src, &mut arena, &mut interner).unwrap();
        assert_eq!(items.len(), 2);
    }
}
