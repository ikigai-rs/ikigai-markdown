//! Stage 1, the generic structural lift, on its own: what the graph says about a
//! document when no mapping interprets it, and the properties that make it safe to
//! cache and diff.

mod common;

use common::*;
use ikigai_markdown::{lift, DocRef, Mapping, Profile};
use oxigraph::model::{GraphName, NamedNode, Quad};
use oxigraph::store::Store;

const MD_PREFIX: &str = "PREFIX md: <https://ikigai-rs.dev/ns/md#>\n";

fn doc(path: &str) -> DocRef {
    DocRef {
        iri: NamedNode::new(format!("urn:markdown:doc:{path}")).unwrap(),
        path: path.to_string(),
        source: None,
    }
}

fn store_of(quads: &[Quad]) -> Store {
    let store = Store::new().unwrap();
    for q in quads {
        store.insert(q).unwrap();
    }
    store
}

fn ask(quads: &[Quad], select_body: &str) -> Vec<Vec<String>> {
    select(&store_of(quads), &format!("{MD_PREFIX}{select_body}"))
}

const SAMPLE: &str = "---
title: Sample
number: 0002
tags: [one, two]
owner:
  name: Someone
list: a; b ;; c
---

# Top

Intro paragraph with a [link](https://example.org/x) and `code`.

## Details

- **Key**: first value
  continues here
  <!--
  - **Key**: hidden
  -->
- plain item
  - nested item
- [x] done task

1. ordered

```sparql
SELECT * WHERE { ?s ?p ?o }
```

| a | b |
|---|---|
| 1 | 2 |

> quoted

---

### Deeper

Tail.
";

#[test]
fn frontmatter_keeps_the_text_the_author_wrote() {
    let profile = Mapping::parse(
        r#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
           <#m> a md:Mapping ; md:split [ md:key "list" ; md:delimiter ";" ] ."#,
        "urn:test:m",
    )
    .unwrap()
    .profile;
    let quads = lift(SAMPLE, &doc("s.md"), &profile);
    assert_eq!(
        ask(
            &quads,
            "SELECT ?key ?value ?line WHERE { ?f a md:Field ; md:key ?key ; md:line ?line
             OPTIONAL { ?f md:value ?value } } ORDER BY ?line ?key"
        ),
        vec![
            row(&["title", "Sample", "2"]),
            // YAML would make this the integer 2; the lift keeps `0002`.
            row(&["number", "0002", "3"]),
            row(&["tags", "", "4"]),
            // Nested keys are dot-joined.
            row(&["owner.name", "Someone", "6"]),
            row(&["list", "a; b ;; c", "7"]),
        ]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?key ?text ?index WHERE { ?f md:key ?key ; md:token ?t . ?t md:text ?text ; md:index ?index }
             ORDER BY ?key ?index"
        ),
        vec![
            // A profile split: trimmed, empties dropped.
            row(&["list", "a", "1"]),
            row(&["list", "b", "2"]),
            row(&["list", "c", "3"]),
            // A YAML sequence becomes tokens with no profile at all.
            row(&["tags", "one", "1"]),
            row(&["tags", "two", "2"]),
        ]
    );
}

#[test]
fn malformed_frontmatter_is_recorded_not_fatal() {
    let quads = lift(
        "---\nkey: [unclosed\n---\n\n# Still here\n",
        &doc("bad.md"),
        &Profile::default(),
    );
    let rows = ask(
        &quads,
        "SELECT ?err ?h WHERE { ?d md:frontmatterError ?err . ?x a md:Heading ; md:text ?h }",
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0][1], "Still here");
}

#[test]
fn sections_nest_and_blocks_know_their_section() {
    let quads = lift(SAMPLE, &doc("s.md"), &Profile::default());
    assert_eq!(
        ask(
            &quads,
            "SELECT ?h ?level ?parent WHERE { ?x a md:Heading ; md:text ?h ; md:level ?level
             OPTIONAL { ?x md:section [ md:text ?parent ] } } ORDER BY ?level"
        ),
        vec![
            row(&["Top", "1", ""]),
            row(&["Details", "2", "Top"]),
            row(&["Deeper", "3", "Details"]),
        ]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?class ?section WHERE { ?b a ?class ; md:section [ md:text ?section ] .
             FILTER(?class IN (md:CodeBlock, md:Table, md:BlockQuote, md:ThematicBreak)) } ORDER BY ?class"
        ),
        vec![
            row(&["https://ikigai-rs.dev/ns/md#BlockQuote", "Details"]),
            row(&["https://ikigai-rs.dev/ns/md#CodeBlock", "Details"]),
            row(&["https://ikigai-rs.dev/ns/md#Table", "Details"]),
            row(&["https://ikigai-rs.dev/ns/md#ThematicBreak", "Details"]),
        ]
    );
}

/// Two headings at the SAME level under one parent, each with their own subtree.
///
/// ★ This is the property every layered document format rests on, and the one whose
/// failure would be silent: if the second `### Item` kept the first one's section, or
/// if `#### Leaf: B` attached to `Item: First`, a mapping would still produce a graph
/// — just one that quietly says the wrong thing. `SAMPLE` cannot catch it, because it
/// has no two headings at the same level anywhere.
///
/// It also pins the distinction between the two containment edges, which are easy to
/// confuse when writing a mapping: `md:parent` is BLOCK containment (a list item's
/// list), so a heading's parent is always the document, however deeply it nests;
/// `md:section` is the HEADING hierarchy.
#[test]
fn heading_siblings_do_not_bleed_into_each_other() {
    const NESTED: &str = "# Doc

## Group

### Item: First

Body of first.

#### Leaf: A

- alpha

### Item: Second

Body of second.

#### Leaf: B

- beta
";
    let quads = lift(NESTED, &doc("n.md"), &Profile::default());

    // Four levels, and the second level-3 heading returns to "Group" rather than
    // nesting under its sibling.
    assert_eq!(
        ask(
            &quads,
            "SELECT ?h ?level ?section WHERE { ?x a md:Heading ; md:text ?h ; md:level ?level ;
               md:order ?o . OPTIONAL { ?x md:section [ md:text ?section ] } } ORDER BY ?o"
        ),
        vec![
            row(&["Doc", "1", ""]),
            row(&["Group", "2", "Doc"]),
            row(&["Item: First", "3", "Group"]),
            row(&["Leaf: A", "4", "Item: First"]),
            row(&["Item: Second", "3", "Group"]),
            row(&["Leaf: B", "4", "Item: Second"]),
        ]
    );

    // Each subtree's content stays in its own subtree: a paragraph under the
    // requirement-shaped heading, a list item under the leaf-shaped one below it.
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text ?section WHERE { ?b a ?c ; md:text ?text ; md:order ?o ;
               md:section [ md:text ?section ] .
               FILTER(?c IN (md:Paragraph, md:ListItem)) } ORDER BY ?o"
        ),
        vec![
            row(&["Body of first.", "Item: First"]),
            row(&["alpha", "Leaf: A"]),
            row(&["Body of second.", "Item: Second"]),
            row(&["beta", "Leaf: B"]),
        ]
    );

    // md:parent is block containment, not heading depth: every heading's parent is
    // the document, and only the list item has a block for a parent.
    assert_eq!(
        ask(
            &quads,
            "SELECT (COUNT(*) AS ?n) WHERE { ?h a md:Heading ; md:parent ?p .
               FILTER(?p = <urn:markdown:doc:n.md>) }"
        ),
        vec![row(&["6"])]
    );
}

#[test]
fn a_list_item_holds_its_own_text_and_nothing_nested() {
    let quads = lift(SAMPLE, &doc("s.md"), &Profile::default());
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text ?raw ?checked WHERE { ?i a md:ListItem ; md:text ?text
             OPTIONAL { ?i md:raw ?raw } OPTIONAL { ?i md:checked ?checked } } ORDER BY ?text"
        ),
        vec![
            row(&[
                "Key: first value continues here",
                "**Key**: first value\n  continues here",
                ""
            ]),
            row(&["done task", "done task", "true"]),
            row(&["nested item", "nested item", ""]),
            row(&["ordered", "ordered", ""]),
            // The nested list is its own block; its text does not leak upward.
            row(&["plain item", "plain item", ""]),
        ]
    );
    // The HTML comment is an HtmlBlock child of the first item, not its text.
    let html = ask(
        &quads,
        "SELECT ?text WHERE { ?h a md:HtmlBlock ; md:text ?text ; md:parent [ a md:ListItem ] }",
    );
    assert_eq!(html.len(), 1);
    assert!(html[0][0].contains("hidden"));
}

#[test]
fn links_code_and_tables_are_structure() {
    let quads = lift(SAMPLE, &doc("s.md"), &Profile::default());
    assert_eq!(
        ask(
            &quads,
            "SELECT ?href ?text ?in WHERE { ?l a md:Link ; md:href ?href ; md:text ?text ; md:block [ md:text ?in ] }"
        ),
        vec![row(&[
            "https://example.org/x",
            "link",
            "Intro paragraph with a link and code."
        ])]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?info ?text WHERE { ?c a md:CodeBlock ; md:info ?info ; md:text ?text }"
        ),
        vec![row(&["sparql", "SELECT * WHERE { ?s ?p ?o }\n"])]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?header ?col ?text WHERE { ?r a md:TableRow ; md:header ?header .
             ?c md:parent ?r ; md:column ?col ; md:text ?text } ORDER BY DESC(?header) ?col"
        ),
        vec![
            row(&["true", "0", "a"]),
            row(&["true", "1", "b"]),
            row(&["false", "0", "1"]),
            row(&["false", "1", "2"]),
        ]
    );
}

#[test]
fn a_citation_pattern_emits_every_match_with_its_line_and_block() {
    let profile = Mapping::parse(
        r#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
           <#m> a md:Mapping ;
             md:citation [ md:name "ticket" ; md:pattern "T-(?P<v>[0-9]+)" ] ,
                         [ md:name "whole" ; md:pattern "KEY" ] ."#,
        "urn:test:m",
    )
    .unwrap()
    .profile;
    let text = "# Head T-1\n\nPara T-22 and T-333.\n\n- item KEY\n";
    let quads = lift(text, &doc("c.md"), &profile);
    assert_eq!(
        ask(
            &quads,
            "SELECT ?pattern ?text ?value ?line ?class WHERE { ?m a md:Match ; md:matchedBy ?pattern ;
             md:text ?text ; md:value ?value ; md:line ?line ; md:block [ a ?class ] } ORDER BY ?line ?text"
        ),
        vec![
            row(&["ticket", "T-1", "1", "1", "https://ikigai-rs.dev/ns/md#Heading"]),
            row(&["ticket", "T-22", "22", "3", "https://ikigai-rs.dev/ns/md#Paragraph"]),
            row(&["ticket", "T-333", "333", "3", "https://ikigai-rs.dev/ns/md#Paragraph"]),
            // No group: the value is the whole match. The innermost block wins.
            row(&["whole", "KEY", "KEY", "5", "https://ikigai-rs.dev/ns/md#ListItem"]),
        ]
    );
}

#[test]
fn the_same_bytes_lift_to_the_same_quads_with_no_blank_nodes() {
    let mapping = Mapping::parse(
        &std::fs::read_to_string(mapping_path()).unwrap(),
        "urn:test:mapping",
    )
    .unwrap();
    let text = std::fs::read_to_string(
        repo().join("tests/fixtures/example/decisions/0002-cache-every-lift.md"),
    )
    .unwrap();
    let d = doc("decisions/0002-cache-every-lift.md");
    let run = || {
        let mut quads = lift(&text, &d, &mapping.profile);
        quads.extend(ikigai_markdown::apply(&quads, &d.iri, &mapping.constructs).unwrap());
        ikigai_markdown::serialize(&quads, false).unwrap()
    };
    let first = run();
    assert_eq!(first, run(), "the lift is a function of its inputs");
    let nq = String::from_utf8(first).unwrap();
    assert!(!nq.contains("_:"), "no blank nodes:\n{nq}");
    for line in nq.lines() {
        assert!(
            line.ends_with("<urn:markdown:doc:decisions/0002-cache-every-lift.md> ."),
            "every quad is in the document's graph: {line}"
        );
    }
    let _ = GraphName::DefaultGraph;
}

#[test]
fn a_construct_that_mints_blank_nodes_is_refused() {
    let err = Mapping::parse(
        r#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
           <#m> a md:Mapping ; md:construct """
             PREFIX md: <https://ikigai-rs.dev/ns/md#>
             CONSTRUCT { [] <urn:ex:p> ?t } WHERE { ?h md:text ?t }""" ."#,
        "urn:test:m",
    )
    .unwrap_err();
    assert!(err.contains("blank node in a CONSTRUCT template"), "{err}");
    assert!(err.contains("stable identifier"), "{err}");
}

#[test]
fn a_mapping_is_refused_with_its_problem_named() {
    let cases = [
        (
            "@prefix md: <https://ikigai-rs.dev/ns/md#> . <#a> md:split [] .",
            "no subject typed md:Mapping",
        ),
        (
            "@prefix md: <https://ikigai-rs.dev/ns/md#> . <#a> a md:Mapping . <#b> a md:Mapping .",
            "exactly one",
        ),
        (
            r#"@prefix md: <https://ikigai-rs.dev/ns/md#> . <#a> a md:Mapping ; md:citation [ md:name "x" ; md:pattern "(" ] ."#,
            "pattern is not a regex",
        ),
        (
            r#"@prefix md: <https://ikigai-rs.dev/ns/md#> . <#a> a md:Mapping ; md:construct "SELECT * WHERE { ?s ?p ?o }" ."#,
            "must be a CONSTRUCT",
        ),
        ("not turtle at all", "not valid Turtle"),
    ];
    for (ttl, expected) in cases {
        let err = Mapping::parse(ttl, "urn:test:m").unwrap_err();
        assert!(err.contains(expected), "{ttl}\n→ {err}");
    }
}

/// ★ The design constraint, as a test: stage 1 knows nothing about any particular
/// document process. Every word a decision-record mapping cares about lives in
/// a mapping, and none of it may appear in the crate's source — not in code, not in
/// comments. If this fails, the branch you just wrote belongs in a mapping.
///
/// The list covers two families, because one family only guards the format that was
/// here first. The second is the vocabulary of SPEC-DRIVEN formats — requirements,
/// scenarios, deltas — which is what a mapping for a layered format would be tempted
/// to teach the lifter. A guard that names only the words already in the repository
/// catches nothing new; these are the words the NEXT dialect would smuggle in.
///
/// ⚠ What this cannot guard, and the reason is worth knowing before trusting it:
/// `capability` is one of ikigai's own kernel concepts and is used in this crate's
/// own documentation, so it can never be denied here. A word this ecosystem already
/// owns is invisible to a word denylist, and the overlap is not a coincidence —
/// document-process vocabularies and this system's vocabulary are drawn from the
/// same well. This test is a tripwire, not a proof.
#[test]
fn no_source_file_knows_a_document_process_vocabulary() {
    let words = regex::Regex::new(
        // ⚠ The boundary is `[^a-zA-Z0-9]`, not `\b`. Regex counts `_` as a word
        // character, so `\b` does not fire inside a snake_case identifier — and
        // snake_case is how format knowledge would actually arrive in Rust. Under
        // `\b`, `fn render_delta()` and `let parse_status` both read as clean. This
        // is the same tokenization `tests/tree_guard.rs` uses, for the same reason.
        r"(?i)(^|[^a-zA-Z0-9])(rdr|rdrs|jdr|jdrs|rfd|rfds|adr|pep|status|state|cluster|supersedes?|predecessors?|overrides?|metadata|seam|lineage|superseded|requirements?|scenarios?|deltas?|proposals?|shall)([^a-zA-Z0-9]|$)",
    )
    .unwrap();

    // Identifiers a DEPENDENCY named, which this crate only spells. They are not
    // this crate knowing a document process; they are the parser's own API surface,
    // and renaming them is not ours to do. Each is removed from the line before the
    // scan, and a second assertion below fails if one goes stale.
    //
    // ⚠ There was exactly one when the boundary above was widened, and it had been
    // in `src/` since the first commit — `\b` never fired on it, because `_` is a
    // word character. A guard that cannot see a snake_case identifier cannot see the
    // shape that format knowledge actually takes in Rust.
    const UPSTREAM: [&str; 1] = ["ENABLE_YAML_STYLE_METADATA_BLOCKS"];

    let mut hits = Vec::new();
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(repo().join("src")).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            let mut scanned = line.to_string();
            for id in UPSTREAM {
                scanned = scanned.replace(id, "");
            }
            if let Some(c) = words.captures(&scanned) {
                hits.push(format!(
                    "{}:{}: `{}` in {line}",
                    path.display(),
                    n + 1,
                    &c[2]
                ));
            }
        }
        sources.push(text);
    }
    assert!(
        hits.is_empty(),
        "stage 1 must not know these words:\n{}",
        hits.join("\n")
    );

    // An exemption nobody needs any more is an exemption that quietly widens the
    // hole, so each one has to still be in use.
    for id in UPSTREAM {
        assert!(
            sources.iter().any(|t| t.contains(id)),
            "`{id}` is exempted but no longer appears in src/; drop it from UPSTREAM"
        );
    }

    // ★ The guard's own reach, asserted rather than assumed. A denylist passes
    // trivially when it happens to name nothing the next author would write, and
    // there is no way to tell the two cases apart from a green run — so state what
    // it catches, and state the hole.
    let caught = |line: &str| words.is_match(line);
    assert!(caught("let requirement = ..."), "a layered format's unit");
    assert!(caught("// one Scenario per branch"), "case is folded");
    assert!(
        caught("/// the document SHALL name it"),
        "RFC 2119 strength"
    );
    // ★ The case `\b` silently misses: format knowledge arriving as an identifier.
    assert!(caught("fn render_delta(&self)"), "snake_case is reached");
    assert!(
        caught("let parse_status = ..."),
        "and so is the older family"
    );
    // A longer word containing one is a different token; like `tree_guard.rs`, this
    // is a guard against a word coming back, not against someone hiding one.
    assert!(!caught("requirementless"));
    // And the hole: ikigai's own word cannot be denied, so nothing here would stop
    // `capability` from becoming format knowledge in `src/`.
    assert!(!caught("the caller's capability"));
}

/// Every `md:` term the lift or a mapping can write is defined in the served
/// vocabulary — the check that keeps `vocabulary.ttl` from drifting behind the code.
#[test]
fn every_term_the_lift_writes_is_in_the_vocabulary() {
    let vocab = ikigai_markdown::VOCABULARY;
    let profile = Mapping::parse(
        r#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
           <#m> a md:Mapping ; md:split [ md:key "list" ] ;
             md:citation [ md:name "k" ; md:pattern "Key" ] ;
             md:wikilink true ; md:tag true ; md:blockAddress true ; md:property true ; md:embed true ."#,
        "urn:test:m",
    )
    .unwrap()
    .profile;
    let mut text = SAMPLE.to_string();
    text.push_str(
        "\n![alt](img.png)\n\n[[Name#Heading|label]] ![[Name]] #tag ^address\n\nkey:: value\n",
    );
    let mut terms = std::collections::BTreeSet::new();
    for q in lift(&text, &doc("s.md"), &profile) {
        terms.insert(q.predicate.as_str().to_string());
        if let oxigraph::model::Term::NamedNode(n) = &q.object {
            terms.insert(n.as_str().to_string());
        }
    }
    // The mapping's own terms, as a mapping author writes them.
    for t in [
        "Mapping",
        "split",
        "key",
        "delimiter",
        "citation",
        "name",
        "pattern",
        "construct",
        "wikilink",
        "tag",
        "blockId",
        "property",
        "embed",
    ] {
        terms.insert(format!("{}{t}", ikigai_markdown::MD));
    }
    let missing: Vec<String> = terms
        .iter()
        .filter_map(|t| t.strip_prefix(ikigai_markdown::MD))
        .filter(|local| !vocab.contains(&format!("md:{local} a ")))
        .map(str::to_string)
        .collect();
    assert!(missing.is_empty(), "undefined md: terms: {missing:?}");
    assert!(terms.contains(&format!("{}Image", ikigai_markdown::MD)));
}

#[test]
fn only_a_yaml_block_that_opens_the_document_is_frontmatter() {
    // pulldown-cmark reads `---`, text, `---` as a metadata block at ANY block start. Later
    // in a document, CommonMark reads it as a thematic break and a setext heading, and so
    // does every renderer that shows the file.
    let text = "---\ntitle: Kept\n---\n\n# Top\n\n---\n## Next\nmore: text\n---\n";
    let quads = lift(text, &doc("later.md"), &Profile::default());
    assert_eq!(
        ask(
            &quads,
            "SELECT ?key ?value WHERE { ?d md:field ?f . ?f md:key ?key ; md:value ?value }"
        ),
        vec![row(&["title", "Kept"])]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text WHERE { ?f a md:Frontmatter ; md:text ?text }"
        ),
        vec![row(&["title: Kept\n"])]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?class ?line ?text WHERE { ?b a ?class ; md:parent ?p ; md:order ?o ; \
             md:line ?line OPTIONAL { ?b md:text ?text } } ORDER BY ?o"
        ),
        vec![
            row(&["https://ikigai-rs.dev/ns/md#Heading", "5", "Top"]),
            row(&["https://ikigai-rs.dev/ns/md#ThematicBreak", "7", ""]),
            row(&["https://ikigai-rs.dev/ns/md#Heading", "8", "Next"]),
            row(&["https://ikigai-rs.dev/ns/md#Heading", "9", "more: text"]),
        ]
    );

    // With no frontmatter, and a blank first line, a YAML-shaped block is not one either.
    let quads = lift(
        "\n---\nkey: value\n---\n",
        &doc("blank.md"),
        &Profile::default(),
    );
    assert!(ask(&quads, "SELECT ?f WHERE { ?f a md:Frontmatter }").is_empty());
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text WHERE { ?h a md:Heading ; md:text ?text }"
        ),
        vec![row(&["key: value"])]
    );
}

#[test]
fn thematic_breaks_have_extents_and_own_their_citations() {
    let profile = Mapping::parse(
        r#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
           <#m> a md:Mapping ;
             md:citation [ md:name "rule" ; md:pattern "\\* \\* \\*" ] ."#,
        "urn:test:m",
    )
    .unwrap()
    .profile;
    let quads = lift("# Top\n\n* * *", &doc("rule.md"), &profile);
    assert_eq!(
        ask(
            &quads,
            "SELECT ?line ?end WHERE { ?b a md:ThematicBreak ; md:line ?line ; md:endLine ?end }"
        ),
        vec![row(&["3", "3"])]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?class WHERE { ?m a md:Match ; md:block [ a ?class ] }"
        ),
        vec![row(&["https://ikigai-rs.dev/ns/md#ThematicBreak"])]
    );
}

#[test]
fn frontmatter_aliases_do_not_shift_following_fields() {
    let quads = lift(
        "---\na: &value first\nb: *value\nc: third\n---\n",
        &doc("alias.md"),
        &Profile::default(),
    );
    assert_eq!(ask(&quads,
        "SELECT ?key ?value WHERE { ?f a md:Field ; md:key ?key ; md:value ?value } ORDER BY ?key"),
        vec![row(&["a", "first"]), row(&["b", "first"]), row(&["c", "third"])]);
}

#[test]
fn repeated_mapping_triples_are_one_rdf_statement() {
    let once = r#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
        <#m> a md:Mapping ; md:split <#s> ; md:citation <#c> ;
             md:construct "CONSTRUCT { <urn:s> <urn:p> <urn:o> } WHERE {}" .
        <#s> md:key "tags" .
        <#c> md:name "ticket" ; md:pattern "T-[0-9]+" ."#;
    let expected = Mapping::parse(once, "urn:test:m").unwrap();
    let repeated = Mapping::parse(&format!("{once}\n{once}"), "urn:test:m").unwrap();
    assert_eq!(repeated.profile.splits.len(), expected.profile.splits.len());
    assert_eq!(
        repeated.profile.citations.len(),
        expected.profile.citations.len()
    );
    assert_eq!(repeated.constructs, expected.constructs);
}

#[test]
fn collection_aliases_are_reported_without_partial_fields() {
    for yaml in [
        "a: &value [one, two]\nb: *value\nc: third\n",
        "a: &value {nested: one}\nb: *value\nc: third\n",
        "a: &value [*value]\n",
    ] {
        let quads = lift(
            &format!("---\n{yaml}---\n\n# Still here"),
            &doc("alias.md"),
            &Profile::default(),
        );
        let errors = ask(&quads, "SELECT ?err WHERE { ?d md:frontmatterError ?err }");
        assert_eq!(errors.len(), 1, "{yaml}");
        assert!(errors[0][0].contains("collection aliases are not supported"));
        assert!(ask(&quads, "SELECT ?f WHERE { ?f a md:Field }").is_empty());
        assert_eq!(
            ask(&quads, "SELECT ?t WHERE { ?h a md:Heading ; md:text ?t }"),
            vec![row(&["Still here"])]
        );
    }
}

#[test]
fn parser_boundaries_keep_nested_content_with_either_line_ending() {
    let text = "# Top\n\n- own **bold and *nested*** [label](https://example.org/a_(b))\n\n  ```text\n  code | with spaces  \n  ```\n\n  ## Inside\n\n| cell | image |\n| --- | --- |\n| a\\|b | ![alt *text*](https://example.org/image_(1).png) |";
    for ending in ["\n", "\r\n"] {
        for trailing in ["", ending] {
            let input = format!("{}{trailing}", text.replace('\n', ending));
            let quads = lift(&input, &doc("edges.md"), &Profile::default());
            assert_eq!(
                ask(
                    &quads,
                    "SELECT ?text WHERE { ?i a md:ListItem ; md:text ?text }"
                ),
                vec![row(&["own bold and nested label"])]
            );
            assert_eq!(ask(&quads,
                "SELECT ?text WHERE { ?c a md:CodeBlock ; md:text ?text ; md:parent [ a md:ListItem ] }"),
                vec![row(&["code | with spaces  \n"])]);
            assert_eq!(ask(&quads,
                "SELECT ?text WHERE { ?h a md:Heading ; md:text ?text ; md:parent [ a md:ListItem ] }"),
                vec![row(&["Inside"])]);
            assert_eq!(
                ask(
                    &quads,
                    "SELECT ?href ?text WHERE { ?l a md:Link ; md:href ?href ; md:text ?text }"
                ),
                vec![row(&["https://example.org/a_(b)", "label"])]
            );
            assert_eq!(ask(&quads,
                "SELECT ?text WHERE { ?c a md:TableCell ; md:text ?text . ?c md:parent [ md:header false ] } ORDER BY ?text"),
                vec![row(&["alt text"]), row(&["a|b"])]);
            assert_eq!(
                ask(
                    &quads,
                    "SELECT ?href ?text WHERE { ?i a md:Image ; md:href ?href ; md:text ?text }"
                ),
                vec![row(&["https://example.org/image_(1).png", "alt text"])]
            );
        }
    }
}

#[test]
fn served_graph_formats_round_trip_exact_literals() {
    use oxigraph::io::{RdfFormat, RdfParser};
    use std::collections::HashSet;

    let code = "\t雪 e\u{301} \"quoted\" \\path\t  \n\nlast\n";
    let quads = lift(
        &format!("```text\n{code}```"),
        &doc("literals.md"),
        &Profile::default(),
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text WHERE { ?c a md:CodeBlock ; md:text ?text }"
        ),
        vec![row(&[code])]
    );
    let expected: HashSet<_> = quads.iter().cloned().collect();
    for (trig, format) in [(false, RdfFormat::NQuads), (true, RdfFormat::TriG)] {
        let bytes = ikigai_markdown::serialize(&quads, trig).unwrap();
        let parsed: HashSet<_> = RdfParser::from_format(format)
            .for_slice(&bytes)
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(parsed, expected);
    }
}

#[test]
fn scalar_aliases_keep_lexical_text_and_the_alias_line() {
    let quads = lift(
        "---\na: &value 0002\nb: *value\nlist: [*value, *value]\n---",
        &doc("alias.md"),
        &Profile::default(),
    );
    assert_eq!(ask(&quads,
        "SELECT ?key ?value ?line WHERE { ?f a md:Field ; md:key ?key ; md:value ?value ; md:line ?line } ORDER BY ?key"),
        vec![row(&["a", "0002", "2"]), row(&["b", "0002", "3"])]);
    assert_eq!(ask(&quads,
        "SELECT ?text ?index WHERE { ?f md:key 'list' ; md:token ?t . ?t md:text ?text ; md:index ?index } ORDER BY ?index"),
        vec![row(&["0002", "1"]), row(&["0002", "2"])]);
}

#[test]
fn commonmark_line_endings_have_the_same_locations() {
    let profile = Profile {
        citations: vec![ikigai_markdown::Citation {
            name: "marker".into(),
            pattern: regex::Regex::new("MARK").unwrap(),
        }],
        ..Profile::default()
    };
    for ending in ["\n", "\r\n", "\r"] {
        for trailing in ["", ending] {
            let input = format!(
                "{}{trailing}",
                "# Heading\n\nParagraph MARK\ncontinued".replace('\n', ending)
            );
            let quads = lift(&input, &doc("lines.md"), &profile);
            assert_eq!(
                ask(
                    &quads,
                    "SELECT ?count WHERE { ?d a md:Document ; md:lineCount ?count }"
                ),
                vec![row(&["4"])],
                "{ending:?}, {trailing:?}"
            );
            assert_eq!(ask(&quads,
                "SELECT ?line ?end WHERE { ?p a md:Paragraph ; md:line ?line ; md:endLine ?end }"),
                vec![row(&["3", "4"])], "{ending:?}, {trailing:?}");
            assert_eq!(
                ask(
                    &quads,
                    "SELECT ?line WHERE { ?m a md:Match ; md:line ?line }"
                ),
                vec![row(&["3"])],
                "{ending:?}, {trailing:?}"
            );
        }
    }
}

#[test]
fn link_and_image_text_follow_the_inline_whitespace_contract() {
    let quads = lift(
        "[a  b\tc\nd](https://example.org) ![e  f\tg\nh](https://example.org/image)",
        &doc("labels.md"),
        &Profile::default(),
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text WHERE { ?l a md:Link ; md:text ?text }"
        ),
        vec![row(&["a b c d"])]
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text WHERE { ?i a md:Image ; md:text ?text }"
        ),
        vec![row(&["e f g h"])]
    );
}

#[test]
fn ordered_lists_preserve_their_start_number() {
    let quads = lift(
        "7. seven\n8. eight\n\n- bullet\n",
        &doc("starts.md"),
        &Profile::default(),
    );
    assert_eq!(ask(&quads,
        "SELECT ?ordered ?start WHERE { ?l a md:List ; md:ordered ?ordered ; md:order ?order . OPTIONAL { ?l md:start ?start } } ORDER BY ?order"),
        vec![row(&["true", "7"]), row(&["false", ""])]);
}

#[test]
fn table_cells_preserve_column_alignment() {
    let quads = lift(
        "| plain | left | center | right |\n| --- | :--- | :---: | ---: |\n| a | b | c | d |\n",
        &doc("alignment.md"),
        &Profile::default(),
    );
    assert_eq!(ask(&quads,
        "SELECT ?text ?alignment WHERE { ?c a md:TableCell ; md:text ?text ; md:order ?order . OPTIONAL { ?c md:alignment ?alignment } } ORDER BY ?order"),
        vec![row(&["plain", "none"]), row(&["left", "left"]), row(&["center", "center"]), row(&["right", "right"]), row(&["a", "none"]), row(&["b", "left"]), row(&["c", "center"]), row(&["d", "right"])]);
}

#[test]
fn a_reused_anchor_resolves_to_its_latest_definition() {
    let quads = lift(
        "---\na: &value first\nb: &value [second]\nc: *value\n---\n",
        &doc("reused-anchor.md"),
        &Profile::default(),
    );
    let errors = ask(&quads, "SELECT ?err WHERE { ?d md:frontmatterError ?err }");
    assert_eq!(errors.len(), 1);
    assert!(errors[0][0].contains("collection aliases are not supported"));
    assert!(ask(&quads, "SELECT ?f WHERE { ?f a md:Field }").is_empty());
}

#[test]
fn tight_list_item_separates_inline_runs_around_a_code_block() {
    let quads = lift(
        "- before\n  ```text\n  # code\n  ```\n  after\n",
        &doc("tight.md"),
        &Profile::default(),
    );
    assert_eq!(
        ask(
            &quads,
            "SELECT ?text ?raw WHERE { ?i a md:ListItem ; md:text ?text ; md:raw ?raw }"
        ),
        vec![row(&["before after", "before\nafter"])]
    );
}

#[test]
fn mapping_constructs_return_a_set_union() {
    let d = doc("union.md");
    let structural = lift("# Sample\n", &d, &Profile::default());
    let constructs = [
        "CONSTRUCT { ?s <urn:test:label> ?label } WHERE { ?s <https://ikigai-rs.dev/ns/md#text> ?label }".into(),
        "CONSTRUCT { ?s <urn:test:label> \"Sample\" } WHERE { ?s <https://ikigai-rs.dev/ns/md#level> 1 }".into(),
    ];
    let quads = ikigai_markdown::apply(&structural, &d.iri, &constructs).unwrap();
    assert_eq!(quads.len(), 1, "{quads:?}");
}

#[test]
fn apply_refuses_a_uuid_construct_before_it_runs() {
    let d = doc("repeat.md");
    let structural = lift("# Sample\n", &d, &Profile::default());
    let constructs = ["CONSTRUCT { ?s <urn:test:identifier> ?id } WHERE {
            ?s <https://ikigai-rs.dev/ns/md#level> 1 .
            BIND(UUID() AS ?id)
        }"
    .into()];
    let err = ikigai_markdown::apply(&structural, &d.iri, &constructs).unwrap_err();
    assert!(err.contains("construct 1 is not repeatable"), "{err}");
    assert!(err.contains("UUID() creates a fresh IRI"), "{err}");
    assert!(
        err.contains("stable identifier derived from the document IRI"),
        "{err}"
    );
}

#[test]
fn lint_and_application_agree_on_nonrepeatable_constructs() {
    let d = doc("repeat.md");
    // There are no matching triples, so evaluating to inspect the output would
    // miss these hazards. Lint and application must reject the query itself.
    let construct = r#"CONSTRUCT { ?s <urn:test:identifier> ?id } WHERE {
        ?s <urn:test:missing> ?key .
        BIND(BNODE(STR(?key)) AS ?id)
        FILTER EXISTS { BIND(NOW() AS ?instant) }
    } LIMIT 1"#;
    let ttl = format!(
        r#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
           <#m> a md:Mapping ; md:construct """{construct}""" ."#
    );
    let err = ikigai_markdown::apply(&[], &d.iri, &[construct.into()]).unwrap_err();
    let report = ikigai_markdown::lint::check_mapping(&ttl, "urn:test:mapping");
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.code == "construct-invalid" && finding.message == err));
    for expected in ["BNODE() allocates", "NOW() depends", "LIMIT or OFFSET"] {
        assert!(err.contains(expected), "{err}");
    }
}

#[test]
fn input_derived_identifiers_repeat_for_the_same_document() {
    let d = doc("repeat.md");
    let structural = lift("# First\n\n# Second\n", &d, &Profile::default());
    for key in ["STR(?position)", "SHA256(STR(?label))"] {
        let construct = format!(
            r#"PREFIX md: <https://ikigai-rs.dev/ns/md#>
            CONSTRUCT {{ ?id <https://example.org/vocab/label> ?label }}
            WHERE {{
              ?heading a md:Heading ; md:document ?doc ; md:order ?position ; md:text ?label .
              # UUID() and BNODE() are only mentioned in a comment.
              BIND(IRI(CONCAT("https://example.org/id/heading/",
                              ENCODE_FOR_URI(STR(?doc)), "/", {key})) AS ?id)
            }}"#
        );
        let run = || {
            let quads =
                ikigai_markdown::apply(&structural, &d.iri, std::slice::from_ref(&construct))
                    .unwrap();
            assert_eq!(quads.len(), 2);
            assert_ne!(quads[0].subject, quads[1].subject);
            ikigai_markdown::serialize(&quads, false).unwrap()
        };
        assert_eq!(run(), run());
    }
}

#[test]
fn wikilink_profile_emits_a_literal_target() {
    let mapping = Mapping::parse(
        "@prefix md: <https://ikigai-rs.dev/ns/md#> . <#m> a md:Mapping ; md:wikilink true .",
        "urn:ex:mapping",
    )
    .unwrap();
    let graph = lift(
        "See [[Name#Heading|label]].",
        &doc("note.md"),
        &mapping.profile,
    );
    assert_eq!(
        ask(&graph, "SELECT ?name ?fragment ?label WHERE { ?link a md:Wikilink ; md:targetName ?name ; md:fragment ?fragment ; md:label ?label }"),
        vec![vec!["Name", "Heading", "label"]]
    );
}

const NOTE_MAPPING: &str = include_str!("../mappings/note/mapping.ttl");
const NOTE: &str = "
title:: Sample

[[Name]] [[A\\|B\\#C^D#Heading|a label]] ![[Name#^part]] and (#nested/tag). ^here

id:: there
";

fn linked_terms(graph: &[Quad]) -> Vec<Vec<String>> {
    ask(
        graph,
        "SELECT DISTINCT ?term WHERE {
           { ?node a ?term . VALUES ?term { md:Wikilink md:Embed md:Tag md:Property } }
           UNION { ?block md:blockId ?id . BIND(md:blockId AS ?term) }
         } ORDER BY ?term",
    )
}

#[test]
fn each_linked_note_switch_is_independent() {
    for (switch, term) in [
        ("wikilink", "Wikilink"),
        ("tag", "Tag"),
        ("blockAddress", "blockId"),
        ("property", "Property"),
        ("embed", "Embed"),
    ] {
        let mapping = Mapping::parse(
            &format!(
                "@prefix md: <https://ikigai-rs.dev/ns/md#> . <#m> a md:Mapping ; md:{switch} true ."
            ),
            "urn:ex:mapping",
        ).unwrap();
        assert_eq!(
            linked_terms(&lift(NOTE, &doc("note.md"), &mapping.profile)),
            vec![vec![format!("{}{}", ikigai_markdown::MD, term)]],
            "{switch}",
        );
    }
}

#[test]
fn linked_note_syntax_keeps_unresolved_names_and_block_ownership() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let doc = doc("note.md");
    let graph = lift(NOTE, &doc, &profile);
    assert_eq!(graph, lift(NOTE, &doc, &profile));
    assert_eq!(linked_terms(&graph).len(), 5);
    assert_eq!(
        ask(
            &graph,
            "SELECT ?name ?fragment ?label WHERE {
          ?a a md:Wikilink ; md:targetName ?name ; md:fragment ?fragment ; md:label ?label .
          FILTER(isLiteral(?name))
        }"
        ),
        vec![row(&["A|B#C^D", "Heading", "a label"])]
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?name WHERE {
          ?a a md:Wikilink ; md:targetName ?name .
          FILTER NOT EXISTS { ?a md:label|md:fragment ?optional }
        }"
        ),
        vec![row(&["Name"])]
    );
    assert_eq!(ask(&graph,
        "SELECT ?name ?fragment ?id ?line WHERE {
          ?a a md:Embed ; md:targetName ?name ; md:fragment ?fragment ; md:block ?b ; md:line ?line .
          ?b md:blockId ?id .
        }"),
        vec![row(&["Name", "^part", "here", "4"])]);
    assert_eq!(
        ask(
            &graph,
            "SELECT ?key ?value ?line WHERE {
          ?p a md:Property ; md:key ?key ; md:value ?value ; md:line ?line ; md:block ?block .
          ?block a md:Paragraph ; md:document <urn:markdown:doc:note.md> .
        }"
        ),
        vec![row(&["title", "Sample", "2"])]
    );
    assert_eq!(ask(&graph,
        "SELECT ?id ?line WHERE { ?b a md:Paragraph ; md:blockId ?id ; md:line ?line } ORDER BY ?line"),
        vec![row(&["here", "4"]), row(&["there", "6"])]);
}

#[test]
fn linked_notes_are_not_scanned_in_code_or_frontmatter() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let markdown = r#"---
quoted: |
  [[Name]] ![[Name]] #tag ^caret
  key:: value
  id:: identifier
---

~~~markdown
[[Name]] ![[Name]] #tag ^caret
key:: value
id:: identifier
~~~

    [[Name]] ![[Name]] #tag ^caret
    key:: value
    id:: identifier

> A multiline code span:
> `[[Name]] ![[Name]] #tag ^caret
key:: value
id:: identifier`

- `[[Name]] ![[Name]] #tag ^caret`

  `key:: value`

  `id:: identifier`
"#;
    for ending in ["\n", "\r\n", "\r"] {
        let graph = lift(&markdown.replace('\n', ending), &doc("opaque.md"), &profile);
        let terms = linked_terms(&graph);
        assert!(terms.is_empty(), "{ending:?}: {terms:?}");
    }
}

#[test]
fn tags_survive_punctuation_but_not_urls_fragments_or_escapes() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let graph = lift(
        r#"Tags: (#nested/tag), **#bold**, ‘#café’, [#label](#hidden).
https://example.org/(#url) www.example.org/#www http://[::1]/(#ipv6)
<https://example.org/#auto> note#suffix [[Name#fragment]] ![[Name#embed]]
\#escaped \[[Hidden]] \![[Hidden]]
Issue #123, #2026 and #4th; color #fff"#,
        &doc("tag.md"),
        &profile,
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?tag WHERE { ?n a md:Tag ; md:value ?tag } ORDER BY ?tag"
        ),
        vec![
            // `#123` and `#2026` are numbers, not tags.
            row(&["4th"]),
            row(&["bold"]),
            row(&["café"]),
            row(&["fff"]),
            row(&["label"]),
            row(&["nested/tag"])
        ],
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?name WHERE {
           ?n a ?class ; md:targetName ?name .
           VALUES ?class { md:Wikilink md:Embed }
         }"
        ),
        vec![row(&["Name"]), row(&["Name"])]
    );
}

#[test]
fn loose_list_paragraphs_own_their_note_nodes_once() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let graph = lift(
        "- `#skip` (#kept) ^item\n\n  key:: `#also-skip`\n",
        &doc("list.md"),
        &profile,
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?tag ?kind ?id WHERE {
            ?n a md:Tag ; md:value ?tag ; md:block ?block .
            ?block a ?kind ; md:blockId ?id
          }"
        ),
        vec![row(&[
            "kept",
            &format!("{}Paragraph", ikigai_markdown::MD),
            "item"
        ])],
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?value WHERE { ?p a md:Property ; md:value ?value }"
        ),
        vec![row(&["`#also-skip`"])],
    );
}

#[test]
fn property_lines_belong_to_paragraphs_and_list_items() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let graph = lift(
        "# not-heading:: value\n\n> first:: a\n> second:: b\n\n- third:: c\n\n| not-cell:: value |\n| --- |",
        &doc("properties.md"),
        &profile,
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?key ?value ?line WHERE {
            ?p a md:Property ; md:key ?key ; md:value ?value ; md:line ?line
          } ORDER BY ?line"
        ),
        vec![
            row(&["first", "a", "3"]),
            row(&["second", "b", "4"]),
            row(&["third", "c", "6"])
        ],
    );
}

#[test]
fn a_mapping_without_linked_note_switches_keeps_the_default_bytes() {
    let doc = doc("note.md");
    let expected = lift(NOTE, &doc, &Profile::default());
    assert!(linked_terms(&expected).is_empty());
    for switches in [
        "",
        "; md:wikilink false ; md:tag false ; md:blockAddress false ; md:property false ; md:embed false",
    ] {
        let mapping = Mapping::parse(
            &format!("@prefix md: <https://ikigai-rs.dev/ns/md#> . <#m> a md:Mapping {switches} ."),
            "urn:ex:mapping",
        ).unwrap();
        let actual = lift(NOTE, &doc, &mapping.profile);
        assert_eq!(actual, expected);
        assert_eq!(
            ikigai_markdown::serialize(&actual, false).unwrap(),
            ikigai_markdown::serialize(&expected, false).unwrap()
        );
    }
}

#[test]
fn the_note_mapping_writes_pages_blocks_annotations_and_concepts() {
    let mapping = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping").unwrap();
    let doc = doc("note.md");
    let quads = lift(NOTE, &doc, &mapping.profile);
    let mapped = ikigai_markdown::apply(&quads, &doc.iri, &mapping.constructs).unwrap();
    assert_eq!(
        ask(
            &mapped,
            "PREFIX dct: <http://purl.org/dc/terms/>
         PREFIX dcmitype: <http://purl.org/dc/dcmitype/>
         PREFIX skos: <http://www.w3.org/2004/02/skos/core#>
         PREFIX oa: <http://www.w3.org/ns/oa#>
         PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
         SELECT ?page ?title ?id ?tag ?form ?name ?fragment WHERE {
            ?page a dcmitype:Text ; dct:title ?title ; dct:subject ?concept .
            ?concept a skos:Concept ; skos:prefLabel ?tag .
            ?block dct:isPartOf ?page ; dct:identifier ?id .
            ?link a oa:Annotation ; oa:hasTarget ?block ; oa:hasBody ?reference .
            ?block ?form ?reference .
            VALUES ?form { dct:references dct:hasPart }
            ?reference oa:hasSource ?body ; oa:hasSelector ?selector .
            ?body a oa:TextualBody ; rdf:value ?name .
            ?selector a oa:FragmentSelector ; rdf:value ?fragment .
            FILTER(isLiteral(?name))
         } ORDER BY ?form"
        ),
        vec![
            row(&[
                doc.iri.as_str(),
                "Sample",
                "here",
                "nested/tag",
                "http://purl.org/dc/terms/hasPart",
                "Name",
                "^part"
            ]),
            row(&[
                doc.iri.as_str(),
                "Sample",
                "here",
                "nested/tag",
                "http://purl.org/dc/terms/references",
                "A|B#C^D",
                "Heading"
            ]),
        ]
    );
}

#[test]
fn properties_require_space_or_end_of_line_after_the_colons() {
    let mapping = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping").unwrap();
    let graph = lift(
        "std::fs::read opens a file.\n\na::b\n\nkey::value\n\nkey:: value\n\nempty::",
        &doc("note.md"),
        &mapping.profile,
    );
    assert_eq!(
        ask(&graph, "SELECT ?key ?value WHERE { ?p a md:Property ; md:key ?key ; md:value ?value } ORDER BY ?key ?value"),
        vec![row(&["empty", ""]), row(&["key", "value"])]
    );
}

#[test]
fn inline_html_attributes_are_not_tags() {
    let graph = lift(
        "Go <a href=\"#x\">here</a> with #visible",
        &doc("note.md"),
        &Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
            .unwrap()
            .profile,
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?tag WHERE { ?t a md:Tag ; md:value ?tag } ORDER BY ?tag"
        ),
        vec![row(&["visible"])]
    );
}

#[test]
fn a_caret_address_must_end_the_last_line_and_be_outside_code() {
    let graph = lift(
        "Earlier ^early\nThen words ^middle stay.\nLast ^yes\n\nEarlier ^early\nmore text here\n\nword^id\n\nTrailing code `^code`\n\nCode then address `literal` ^after",
        &doc("note.md"),
        &Mapping::parse(NOTE_MAPPING, "urn:ex:mapping").unwrap().profile,
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?id WHERE { ?b md:blockId ?id } ORDER BY ?id"
        ),
        vec![row(&["after"]), row(&["yes"])]
    );
}

#[test]
fn a_property_key_cannot_intersect_inline_code() {
    let graph = lift(
        "key::` not a property`\n\n`hidden`:: value\n\nvisible:: `code is allowed in the value`",
        &doc("note.md"),
        &Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
            .unwrap()
            .profile,
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?key ?value WHERE { ?p a md:Property ; md:key ?key ; md:value ?value }"
        ),
        vec![row(&["visible", "`code is allowed in the value`"])]
    );
}

#[test]
fn the_id_property_is_reserved_even_when_block_addresses_are_off() {
    let mapping = Mapping::parse(
        "@prefix md: <https://ikigai-rs.dev/ns/md#> . <#m> a md:Mapping ; md:property true .",
        "urn:ex:mapping",
    )
    .unwrap();
    assert!(linked_terms(&lift("id:: value", &doc("note.md"), &mapping.profile)).is_empty());
}

#[test]
fn property_values_exclude_a_recognized_block_address() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let graph = lift("key:: v ^x\n\nempty:: ^empty", &doc("note.md"), &profile);
    assert_eq!(
        ask(
            &graph,
            "SELECT ?key ?value ?id WHERE {
            ?p a md:Property ; md:key ?key ; md:value ?value ; md:block ?block .
            ?block md:blockId ?id .
        } ORDER BY ?key"
        ),
        vec![row(&["empty", "", "empty"]), row(&["key", "v", "x"])]
    );
}

#[test]
fn property_values_exclude_backslash_hard_breaks_but_keep_literal_backslashes() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    for newline in ["\n", "\r\n", "\r"] {
        let source = format!("hard:: v\\{newline}continuation{newline}{newline}literal:: v\\");
        let graph = lift(&source, &doc("note.md"), &profile);
        assert_eq!(
            ask(&graph, "SELECT ?key ?value WHERE { ?p a md:Property ; md:key ?key ; md:value ?value } ORDER BY ?key"),
            vec![row(&["hard", "v"]), row(&["literal", "v\\"])],
            "{newline:?}"
        );
    }
}

#[test]
fn earlier_backslash_breaks_before_a_property_are_skipped() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let graph = lift("`a\nb` x\\\nk:: v\\\nend", &doc("note.md"), &profile);
    assert_eq!(
        ask(
            &graph,
            "SELECT ?key ?value WHERE { ?p a md:Property ; md:key ?key ; md:value ?value }"
        ),
        vec![row(&["k", "v"])]
    );
}

#[test]
fn bracketed_references_omit_empty_fragments_and_labels() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let graph = lift(
        "[[Name#]] [[Name|]] ![[Name# | ]]",
        &doc("note.md"),
        &profile,
    );
    assert_eq!(
        ask(&graph, "SELECT ?name WHERE { ?n md:targetName ?name }"),
        vec![row(&["Name"]); 3]
    );
    assert!(ask(
        &graph,
        "SELECT ?empty WHERE { { ?n md:fragment ?empty } UNION { ?n md:label ?empty } }"
    )
    .is_empty());
}

#[test]
fn each_block_has_at_most_one_address_and_a_trailing_caret_wins() {
    let profile = Mapping::parse(NOTE_MAPPING, "urn:ex:mapping")
        .unwrap()
        .profile;
    let graph = lift(
        "id:: one\nTrailing ^two\n\nid:: three\nid:: four\n\nid:: five ^six",
        &doc("note.md"),
        &profile,
    );
    assert_eq!(
        ask(
            &graph,
            "SELECT ?id WHERE { ?block md:blockId ?id ; md:order ?order } ORDER BY ?order ?id"
        ),
        vec![row(&["two"]), row(&["three"]), row(&["six"])]
    );
}
