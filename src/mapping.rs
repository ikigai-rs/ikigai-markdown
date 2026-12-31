//! The mapping resource: a lift profile plus the CONSTRUCTs that interpret the
//! structural graph.
//!
//! A mapping is Turtle, so it is itself a graph — queryable, diffable, and
//! validatable like anything else in the system. Exactly one subject is typed
//! `md:Mapping`; it carries statements like these:
//!
//! ```turtle
//! @prefix md: <https://ikigai-rs.dev/ns/md#> .
//! <#m> a md:Mapping ;
//!     md:split    [ md:key "tags" ; md:delimiter "," ] ;
//!     md:citation [ md:name "issue" ; md:pattern "#(?P<v>[0-9]+)" ] ;
//!     md:construct """PREFIX md: <https://ikigai-rs.dev/ns/md#>
//!                     CONSTRUCT { ?d <urn:ex:title> ?t }
//!                     WHERE { ?h a md:Heading ; md:document ?d ; md:level 1 ; md:text ?t }""" .
//! ```
//!
//! - **`md:split`** — a frontmatter key whose value is a delimited list. Stage 1
//!   splits it on the `md:delimiter` regex (default `,`) and emits each trimmed,
//!   non-empty piece as an `md:Token`. This exists because SPARQL 1.1 cannot turn
//!   one string into several rows, so a reference to an entity that does not exist
//!   could never be seen without it.
//! - **`md:citation`** — a named regex scanned over every line of the source. Each
//!   match becomes an `md:Match` carrying the whole match (`md:text`), its
//!   `md:value` — the named group `v`, else group 1, else the whole match — its
//!   line, and the innermost block and nearest section it falls in. The pattern is a
//!   Rust `regex`; the constructs are SPARQL, whose REGEX is XPath-flavored.
//! - **`md:wikilink`, `md:tag`, `md:blockAddress`, `md:property`, `md:embed`** —
//!   independent booleans enabling linked-note syntax. Absent means false.
//! - **`md:construct`** — one or more SPARQL CONSTRUCT queries, run independently
//!   over the document's structural graph. Their union is the document's domain
//!   graph. They must not emit blank nodes: build IRIs with `IRI(CONCAT(…))`.
//!
//! ⚠ TRUST. A mapping decides how someone's documents are INTERPRETED. It cannot
//! execute anything — a regex and a SPARQL query over one in-memory document — so
//! reading one from a cloned repository risks misinterpretation, not compromise.
//! Treat a stranger's mapping as a claim about meaning, not as configuration.

use std::collections::HashSet;

use oxigraph::io::{RdfFormat, RdfParser};
use oxigraph::model::{NamedOrBlankNode, Term, Triple};
use oxigraph::store::Store;
use regex::Regex;

use crate::vocab::{md, RDF_TYPE, XSD_BOOLEAN};

/// A frontmatter key to split into tokens.
#[derive(Debug, Clone)]
pub struct Split {
    /// The frontmatter key, as written (nested keys are dot-joined).
    pub key: String,
    /// The delimiter, a regex.
    pub delimiter: Regex,
}

/// A named pattern whose matches become `md:Match` nodes.
#[derive(Debug, Clone)]
pub struct Citation {
    /// The name a mapping's CONSTRUCT filters matches by (`md:matchedBy`).
    pub name: String,
    /// The regex. The named group `v`, else group 1, is the match's `md:value`.
    pub pattern: Regex,
}

/// The data-driven half of stage 1. Empty by default: no mapping still lifts.
#[derive(Debug, Clone, Default)]
pub struct Profile {
    /// Frontmatter keys to split.
    pub splits: Vec<Split>,
    /// Patterns to scan for.
    pub citations: Vec<Citation>,
    /// Opt-in linked-note syntax.
    pub linked_notes: LinkedNotes,
}

/// Independent linked-note syntax switches. All are off by default.
#[derive(Debug, Clone, Copy, Default)]
pub struct LinkedNotes {
    /// Recognize double-bracket links.
    pub wikilink: bool,
    /// Recognize tags in running text.
    pub tag: bool,
    /// Recognize block addresses.
    pub block_id: bool,
    /// Recognize property lines.
    pub property: bool,
    /// Recognize double-bracket embeds.
    pub embed: bool,
}

type Switch = fn(&mut LinkedNotes) -> &mut bool;

impl LinkedNotes {
    // One ordered list drives both the mapping reader and expectations.
    const SWITCHES: [(&str, Switch); 5] = [
        ("wikilink", |p| &mut p.wikilink),
        ("tag", |p| &mut p.tag),
        ("blockAddress", |p| &mut p.block_id),
        ("property", |p| &mut p.property),
        ("embed", |p| &mut p.embed),
    ];

    pub(crate) fn enabled(mut self) -> impl Iterator<Item = &'static str> {
        Self::SWITCHES
            .into_iter()
            .filter_map(move |(name, switch)| (*switch(&mut self)).then_some(name))
    }
}

/// A parsed mapping resource.
#[derive(Debug, Clone, Default)]
pub struct Mapping {
    /// The lift profile stage 1 applies.
    pub profile: Profile,
    /// The CONSTRUCT queries stage 2 runs, as written.
    pub constructs: Vec<String>,
}

impl Mapping {
    /// Parse a mapping from Turtle, resolving relative IRIs against `base`.
    ///
    /// Refuses — naming the problem — a mapping with no or several `md:Mapping`
    /// subjects, a split or citation missing its required field, a regex that does
    /// not compile, and a `md:construct` that is not a CONSTRUCT query.
    ///
    /// ```
    /// let ttl = r##"@prefix md: <https://ikigai-rs.dev/ns/md#> .
    /// <#m> a md:Mapping ; md:split [ md:key "tags" ] ;
    ///     md:citation [ md:name "issue" ; md:pattern "#(?P<v>[0-9]+)" ] ."##;
    /// let m = ikigai_markdown::Mapping::parse(ttl, "urn:ex:mapping").unwrap();
    /// assert_eq!(m.profile.splits[0].key, "tags");
    /// assert_eq!(m.profile.splits[0].delimiter.as_str(), ",");
    /// assert_eq!(m.profile.citations[0].name, "issue");
    /// assert!(m.constructs.is_empty());
    /// ```
    pub fn parse(turtle: &str, base: &str) -> Result<Mapping, String> {
        let capability = crate::sparql::no_grants();
        let allowance = crate::sparql::Allowance::new(
            crate::sparql::uncalled(),
            &capability,
            crate::sparql::Clock::host(),
        );
        Mapping::parse_checked(turtle, base, &allowance).map_err(crate::sparql::detail)
    }

    /// [`Mapping::parse`] with its refusals typed: an [`ikigai_core::Error::InvalidArgument`]
    /// on `mapping` for anything wrong with the mapping, and whatever else running a
    /// construct can fail with (a thread that could not be started is
    /// [`ikigai_core::Error::Unavailable`], a transient condition, not a bad mapping, and
    /// running past `allowance` is [`ikigai_core::Error::Timeout`]).
    pub(crate) fn parse_checked(
        turtle: &str,
        base: &str,
        allowance: &crate::sparql::Allowance<'_>,
    ) -> ikigai_core::Result<Mapping> {
        let (profile, texts) = read(turtle, base).map_err(crate::sparql::refuse)?;
        // Syntax, then form: evaluated over an empty store, a CONSTRUCT answers with a
        // graph and anything else does not. Caller text, so through the bounds (ledger #963).
        let empty =
            Store::new().map_err(|e| crate::sparql::refuse(format!("in-memory store: {e}")))?;
        let mut constructs = Vec::new();
        for (index, text) in texts.into_iter().enumerate() {
            let what = format!("mapping <{base}> md:construct {}", index + 1);
            if crate::sparql::construct(&text, &empty, &what, allowance)?.is_none() {
                return Err(crate::sparql::refuse(format!(
                    "{what} must be a CONSTRUCT query"
                )));
            }
            constructs.push(text);
        }
        constructs.sort();
        Ok(Mapping {
            profile,
            constructs,
        })
    }
}

/// The mapping's Turtle read into its profile and its constructs' text, unchecked.
/// The first problem [`read_raw`] found, if any, is the refusal.
fn read(turtle: &str, base: &str) -> Result<(Profile, Vec<String>), String> {
    let raw = read_raw(turtle, base)?;
    if let Some(first) = raw.problems.into_iter().next() {
        return Err(first);
    }
    Ok((raw.profile, raw.constructs))
}

/// A mapping read as far as it CAN be read: what the lift would refuse is collected in
/// [`RawMapping::problems`], in the order the strict reader meets it, instead of stopping
/// at the first. The linter reports every one; the lift refuses on the first.
#[derive(Debug)]
pub(crate) struct RawMapping {
    /// Every triple of the mapping's Turtle, for anything else it states (its shapes).
    pub triples: Vec<Triple>,
    /// The one subject typed `md:Mapping`.
    pub subject: NamedOrBlankNode,
    /// The profile entries that compiled, sorted as the lift sorts them.
    pub profile: Profile,
    /// The constructs' text, in the file's order.
    pub constructs: Vec<String>,
    /// What the lift would refuse, one message each.
    pub problems: Vec<String>,
    /// The Turtle's `@prefix` declarations, (prefix, namespace), for display.
    pub prefixes: Vec<(String, String)>,
}

/// Read `turtle` leniently. An `Err` is a mapping with nothing to read: Turtle that does
/// not parse, or no single `md:Mapping` subject.
pub(crate) fn read_raw(turtle: &str, base: &str) -> Result<RawMapping, String> {
    let parser = RdfParser::from_format(RdfFormat::Turtle)
        .with_base_iri(base)
        .map_err(|e| format!("mapping base IRI `{base}`: {e}"))?;
    let mut triples: Vec<Triple> = Vec::new();
    let mut seen = HashSet::new();
    let mut quads = parser.for_slice(turtle.as_bytes());
    for quad in &mut quads {
        let quad = quad.map_err(|e| format!("mapping is not valid Turtle: {e}"))?;
        let triple = Triple::new(quad.subject, quad.predicate, quad.object);
        // RDF graphs are sets: repeating a statement does not add a second
        // mapping, profile value, or construct. Keep first-seen order for reports.
        if seen.insert(triple.clone()) {
            triples.push(triple);
        }
    }
    let prefixes = quads
        .prefixes()
        .map(|(p, ns)| (p.to_string(), ns.to_string()))
        .collect();

    let mapping_class = Term::from(md("Mapping"));
    let subjects: Vec<&NamedOrBlankNode> = triples
        .iter()
        .filter(|t| t.predicate.as_str() == RDF_TYPE && t.object == mapping_class)
        .map(|t| &t.subject)
        .collect();
    let subject = match subjects.as_slice() {
        [one] => (*one).clone(),
        [] => return Err("mapping declares no subject typed md:Mapping".to_string()),
        many => {
            return Err(format!(
                "mapping declares {} subjects typed md:Mapping; exactly one is allowed",
                many.len()
            ))
        }
    };

    let objects = |s: &NamedOrBlankNode, p: &str| -> Vec<Term> {
        let p = md(p);
        triples
            .iter()
            .filter(|t| &t.subject == s && t.predicate == p)
            .map(|t| t.object.clone())
            .collect()
    };
    let literal = |s: &NamedOrBlankNode, p: &str| -> Result<Option<String>, String> {
        match objects(s, p).as_slice() {
            [] => Ok(None),
            [Term::Literal(l)] => Ok(Some(l.value().to_string())),
            [_] => Err(format!("md:{p} must be a literal")),
            _ => Err(format!("md:{p} is given more than once")),
        }
    };
    let node = |t: Term, p: &str| -> Result<NamedOrBlankNode, String> {
        match t {
            Term::NamedNode(n) => Ok(n.into()),
            Term::BlankNode(b) => Ok(b.into()),
            _ => Err(format!("md:{p} must point at a node, not a literal")),
        }
    };

    let mut problems = Vec::new();
    let mut profile = Profile::default();
    for t in objects(&subject, "split") {
        let split = (|| {
            let s = node(t, "split")?;
            let key = literal(&s, "key")?.ok_or("an md:split has no md:key")?;
            let delimiter = literal(&s, "delimiter")?.unwrap_or_else(|| ",".to_string());
            let delimiter = Regex::new(&delimiter)
                .map_err(|e| format!("md:split `{key}`: delimiter is not a regex: {e}"))?;
            Ok::<_, String>(Split { key, delimiter })
        })();
        match split {
            Ok(split) => profile.splits.push(split),
            Err(problem) => problems.push(problem),
        }
    }
    for t in objects(&subject, "citation") {
        let citation = (|| {
            let s = node(t, "citation")?;
            let name = literal(&s, "name")?.ok_or("an md:citation has no md:name")?;
            let pattern = literal(&s, "pattern")?
                .ok_or_else(|| format!("md:citation `{name}` has no md:pattern"))?;
            let pattern = Regex::new(&pattern)
                .map_err(|e| format!("md:citation `{name}`: pattern is not a regex: {e}"))?;
            Ok::<_, String>(Citation { name, pattern })
        })();
        match citation {
            Ok(citation) => profile.citations.push(citation),
            Err(problem) => problems.push(problem),
        }
    }
    for (term, switch) in LinkedNotes::SWITCHES {
        match objects(&subject, term).as_slice() {
            [] => {}
            [Term::Literal(l)] if l.datatype().as_str() == XSD_BOOLEAN => match l.value() {
                "true" | "1" => *switch(&mut profile.linked_notes) = true,
                "false" | "0" => {}
                _ => problems.push(format!("md:{term} must be a boolean")),
            },
            [_] => problems.push(format!("md:{term} must be a boolean")),
            _ => problems.push(format!("md:{term} is given more than once")),
        }
    }
    // Parse order is the file's order; sort so the lift's node numbering does
    // not depend on how the author arranged the Turtle.
    profile.splits.sort_by(|a, b| a.key.cmp(&b.key));
    profile.citations.sort_by(|a, b| a.name.cmp(&b.name));

    let mut constructs = Vec::new();
    for t in objects(&subject, "construct") {
        match t {
            Term::Literal(l) => constructs.push(l.value().to_string()),
            _ => problems.push("md:construct must be a literal holding a query".to_string()),
        }
    }
    Ok(RawMapping {
        triples,
        subject,
        profile,
        constructs,
        problems,
        prefixes,
    })
}
