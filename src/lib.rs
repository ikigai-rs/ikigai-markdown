//! `ikigai-markdown` — markdown as a graph.
//!
//! A standalone **ikigai module crate**: a host links it in and mounts [`space`].
//! It binds `urn:markdown:lift`, `urn:markdown:vocabulary` — the terms the lift
//! writes in — and, on native hosts, `urn:markdown:mapping:{name}`: a mapping found by
//! name in the config home (see [`MappingHome`]), read through the kernel from the file
//! mount the host binds at [`FILE_TEMPLATE`]. The crate opens no file itself.
//!
//! ```text
//! source urn:file:docs/notes/0007.md | urn:markdown:lift mapping=urn:file:notes.mapping.ttl
//! source urn:markdown:lift src=urn:file:notes/today.md as=application/trig
//! source urn:file:notes/0007.md | urn:markdown:lift mapping=urn:markdown:mapping:notes
//! ```
//!
//! ## Two stages, and only the first is code
//!
//! **Stage 1, the structural lift** ([`lift`]), is the only code, written once. It
//! turns markdown into a graph of what the document IS: frontmatter fields,
//! headings as sections with order and containment, list items with their text,
//! paragraphs, links, code blocks, tables. **It does not know what any document is
//! about** — no word of any project's vocabulary appears in it.
//!
//! **Stage 2, the mapping** ([`Mapping`]), is a resource. It carries a **lift
//! profile** — data telling stage 1 which frontmatter keys are delimited lists,
//! which regexes are citations, and which linked-note syntax to recognize — and
//! one or more **SPARQL CONSTRUCTs** that read the structural graph and write the domain model. Three teams with three document
//! conventions are three mapping files and zero lines of code.
//!
//! The profile exists because of one wall: SPARQL 1.1 cannot split a string into
//! rows, so a reference to something that does NOT exist could never be seen by a
//! query — a regex join only ever tests candidates that exist. Stage 1 therefore
//! emits each split piece and each pattern match as a node, driven entirely by the
//! profile, and dangling references become queryable data.
//!
//! ## The linter
//!
//! [`lint`] answers what a spec author asks when a document format changes: is the mapping
//! itself sound (`urn:markdown:lint:mapping`), what does it depend on in a document
//! (`urn:markdown:lint:expects`), and what no longer lifts the way it did at a saved
//! snapshot (`urn:markdown:lint:snapshot`, `urn:markdown:lint:corpus`). Each is a resource
//! with a text face and a Turtle face.
//!
//! ## Caching: two golden threads
//!
//! A lift is a pure function of **(document bytes, mapping bytes)**. `src` and
//! `mapping` are each either a resource IRI, resolved through the kernel, or the
//! thing itself by value. By reference, the kernel folds the resource's golden
//! thread into the result, so a lift over a watched file and a watched mapping is
//! `.cacheable()` and recomputes when EITHER is cut — editing the mapping re-lifts
//! every document under it, with no rebuild. Get this wrong and every derived graph
//! is silently stale the moment someone tunes the mapping.
//!
//! ## Capabilities: none of its own
//!
//! The lift reads nothing but its arguments and what it resolves through the
//! kernel, and every sub-resolution runs under the caller's capability — so the
//! caller needs whatever reading `src` and `mapping` needs, enforced where they are
//! served, and nothing more.
//!
//! ## Time: the caller's budget
//!
//! A mapping's constructs are caller text, and so is the document they run over, so
//! a lift's SPARQL runs within a time budget (ledger #1344): the space's
//! [`EvaluationBudget`], chosen per caller exactly as `ikigai-store`'s doors choose
//! it — the base for everyone (5 s unless the host says otherwise), raised by a
//! `urn:cap:store:budget:<ms>` grant, the ceiling for root. It covers ALL of one
//! lift's constructs together. Past it the caller gets a typed `Timeout`; see
//! [`space_with_budget`] for what a host sets.

#![forbid(unsafe_code)]

mod analyze;
mod compare;
mod corpus;
mod lift;
pub mod lint;
mod map;
mod mapping;
#[cfg(not(target_family = "wasm"))]
mod named;
mod shape;
mod sparql;
mod vocab;

pub use corpus::{
    LINT_CORPUS_ID, LINT_CORPUS_IRI, LINT_EXPECTS_ID, LINT_EXPECTS_IRI, LINT_MAPPING_ID,
    LINT_MAPPING_IRI, MAX_CORPUS_BYTES, MAX_DOCUMENTS, MAX_DOCUMENT_BYTES, MAX_LIST_BYTES,
    MAX_SNAPSHOT_BYTES, SNAPSHOT_ID, SNAPSHOT_IRI,
};
/// The time budget a lift's SPARQL runs under, re-exported so a host can set one with
/// [`space_with_budget`] without naming `ikigai-store` itself.
pub use ikigai_store::{EvaluationBudget, TimeBudget};
pub use lift::{lift, DocRef};
pub use map::{apply, serialize};
pub use mapping::{Citation, LinkedNotes, Mapping, Profile, Split};
#[cfg(not(target_family = "wasm"))]
pub use named::{
    mapping_endpoint, MappingEndpoint, MappingHome, FILE_PREFIX, FILE_TEMPLATE, MAPPING_ID,
    MAPPING_TEMPLATE,
};
pub use vocab::MD;

use async_trait::async_trait;
use ikigai_core::{
    ArgSpec, Description, Endpoint, EndpointSpace, Error, Exact, FnEndpoint, Invocation, Iri,
    ReprType, Representation, Result, Verb,
};
use oxigraph::model::NamedNode;

/// The lift's IRI.
pub const LIFT_IRI: &str = "urn:markdown:lift";
/// The lift's description id.
pub const LIFT_ID: &str = "markdown-lift";
/// The default output: one named graph per document, line-oriented and sortable.
pub const NQUADS: &str = "application/n-quads";
/// The other output, for reading.
pub const TRIG: &str = "application/trig";
/// The IRI prefix of a document lifted by value under a `path`.
pub const DOC_PREFIX: &str = "urn:markdown:doc:";

const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

/// The vocabulary's IRI.
pub const VOCABULARY_IRI: &str = "urn:markdown:vocabulary";
/// The vocabulary's description id.
pub const VOCABULARY_ID: &str = "markdown-vocabulary";
/// The structural vocabulary, as Turtle: every `md:` term the lift or a mapping uses.
pub const VOCABULARY: &str = include_str!("vocabulary.ttl");

/// The module's space over **this machine's** config home: `urn:markdown:lift` and
/// `urn:markdown:vocabulary` everywhere, plus `urn:markdown:mapping:{name}` on native
/// hosts, which reads from the file mount the host binds at [`FILE_TEMPLATE`]. Mount this in a host kernel's root. Its lifts run under
/// the default [`EvaluationBudget`]: 5 s for every caller, up to 120 s by a grant, 120 s
/// for root.
///
/// On wasm the named-mapping endpoint is absent rather than present-and-failing:
/// an action in the manifold that cannot succeed is worse than one not offered.
pub fn space() -> EndpointSpace {
    space_under_budget(EvaluationBudget::default())
}

/// [`space`], with the lift's SPARQL running under `budget` (ledger #1344), on EVERY target:
/// natively it is [`space_with_budget`] over this machine's config home, and on wasm, where
/// there is no [`MappingHome`] to name, it is how a host sets a budget at all (ledger #2197).
/// There a lift is timed on the kernel's injected clock, `inv.operational_now()`. A host that
/// injects no clock gets no deadline.
///
/// ```
/// use std::time::Duration;
/// use ikigai_markdown::{EvaluationBudget, TimeBudget};
///
/// let budget = EvaluationBudget::new(TimeBudget::new(Duration::from_millis(500)));
/// let space = ikigai_markdown::space_under_budget(budget);
/// # let _ = space;
/// ```
pub fn space_under_budget(budget: EvaluationBudget) -> EndpointSpace {
    #[cfg(target_family = "wasm")]
    {
        base_space(budget)
    }
    #[cfg(not(target_family = "wasm"))]
    {
        space_with_budget(std::sync::Arc::new(MappingHome::ambient()), budget)
    }
}

/// The module's space with named mappings looked up under a config home the caller
/// states — what a host serving another home mounts, and what a test mounts so the
/// mappings it reads are ones it wrote.
///
/// A named mapping is read by request from [`FILE_TEMPLATE`], so the host also binds a
/// file module there over [`MappingHome::root`] (see [`MappingHome`] for the wiring);
/// without one, every named mapping is a not-found that says so.
#[cfg(not(target_family = "wasm"))]
pub fn space_with(home: std::sync::Arc<MappingHome>) -> EndpointSpace {
    space_with_budget(home, EvaluationBudget::default())
}

/// [`space_with`], with the lift's SPARQL running under `budget` (ledger #1344).
///
/// A caller gets the budget's base, raised by the largest `urn:cap:store:budget:<ms>`
/// grant its capability holds and never above the ceiling; root gets the ceiling. All
/// of one lift's constructs share that one allowance, and past it the caller is
/// answered with a typed `Timeout`. An evaluation oxigraph cannot stop (a cross product
/// over rows in memory) runs on after its caller was answered; while the budget's
/// `max_overdue` are, a lift is refused at once with a transient `Unavailable`. Every
/// lift through this space shares `budget`'s count, so pass one per host, not one per
/// space you mount for the same callers.
///
/// ```
/// use std::sync::Arc;
/// use std::time::Duration;
/// use ikigai_markdown::{EvaluationBudget, MappingHome, TimeBudget};
///
/// // An anonymous door: half a second for everyone, ten seconds at most by a grant.
/// let budget = EvaluationBudget::new(
///     TimeBudget::new(Duration::from_millis(500)).with_ceiling(Duration::from_secs(10)),
/// );
/// let space = ikigai_markdown::space_with_budget(Arc::new(MappingHome::ambient()), budget);
/// # let _ = space;
/// ```
#[cfg(not(target_family = "wasm"))]
pub fn space_with_budget(
    home: std::sync::Arc<MappingHome>,
    budget: EvaluationBudget,
) -> EndpointSpace {
    base_space(budget).bind(
        ikigai_core::UriTemplate::parse(MAPPING_TEMPLATE)
            .expect("MAPPING_TEMPLATE is a valid template"),
        mapping_endpoint(home),
    )
}

fn base_space(budget: EvaluationBudget) -> EndpointSpace {
    EndpointSpace::new()
        .bind(
            Exact::new(SNAPSHOT_IRI),
            corpus::SnapshotEndpoint {
                budget: budget.clone(),
            },
        )
        .bind(Exact::new(LINT_CORPUS_IRI), corpus::LintCorpusEndpoint)
        .bind(Exact::new(LINT_EXPECTS_IRI), corpus::LintExpectsEndpoint)
        .bind(Exact::new(LINT_MAPPING_IRI), corpus::LintMappingEndpoint)
        .bind(Exact::new(LIFT_IRI), LiftEndpoint { budget })
        .bind(Exact::new(VOCABULARY_IRI), vocabulary_endpoint())
}

/// The vocabulary the lift's graph is written in, served so the terms are defined
/// where they are used rather than invented.
fn vocabulary_endpoint() -> FnEndpoint {
    FnEndpoint::new(VOCABULARY_ID, |_: &Invocation<'_>| {
        Ok(
            Representation::new(ReprType::new("text/turtle"), VOCABULARY.as_bytes().to_vec())
                .cacheable(),
        )
    })
    .with_description(
        Description::new(VOCABULARY_ID)
            .title("Markdown structural vocabulary")
            .summary(
                "The md: vocabulary (https://ikigai-rs.dev/ns/md#): the classes and properties \
                 of a lifted markdown document and of a mapping resource.",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .output("text/turtle"),
    )
}

struct LiftEndpoint {
    /// Shared by every lift through this space, so the overdue count caps cores.
    budget: EvaluationBudget,
}

#[async_trait]
impl Endpoint for LiftEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        // The document: `src` as a reference or by value, else `content` by value.
        let (markdown, source) = match inv.optional_str("src")? {
            Some(src) if is_reference(src) => {
                let iri = parse_iri("src", src)?;
                (text(inv.source(&iri).await?, "src")?, Some(src.to_string()))
            }
            Some(src) => (src.to_string(), None),
            None => match inv.optional_str("content")? {
                Some(content) => (content.to_string(), None),
                None => {
                    return Err(Error::InvalidArgument {
                        name: "src".to_string(),
                        detail: "urn:markdown:lift needs `src` (a resource IRI or the markdown \
                                 itself) or a piped document"
                            .to_string(),
                    })
                }
            },
        };

        // The mapping: optional; a reference or Turtle by value.
        let mapping_text = match inv.optional_str("mapping")? {
            None => None,
            Some(m) => Some(mapping_text(inv, m).await?),
        };

        // The caller's time budget, for every construct of this lift together (ledger
        // #1344). It starts once `src` and `mapping` have resolved: it bounds the SPARQL,
        // not the reading of the inputs, which their own endpoints answer for.
        // On wasm its clock is the kernel's, `inv.operational_now()` (ledger #2197).
        let now = || inv.operational_now();
        let allowance =
            sparql::Allowance::new(&self.budget, inv.capability, sparql::Clock::of(&now));
        let mapping = match mapping_text {
            None => Mapping::default(),
            Some((turtle, base)) => Mapping::parse_checked(&turtle, &base, &allowance)?,
        };

        let trig = match inv.optional_str("as")?.map(str::trim) {
            None | Some(NQUADS) => false,
            Some(TRIG) => true,
            Some(other) => {
                return Err(Error::InvalidArgument {
                    name: "as".to_string(),
                    detail: format!("expected {NQUADS} or {TRIG}, got {other:?}"),
                })
            }
        };

        let doc = doc_ref(inv.optional_str("path")?, source.as_deref())?;
        let mut quads = lift(&markdown, &doc, &mapping.profile);
        let domain = map::apply_checked(&quads, &doc.iri, &mapping.constructs, &allowance)?;
        quads.extend(domain);
        let bytes = serialize(&quads, trig).map_err(Error::Endpoint)?;
        let media = if trig { TRIG } else { NQUADS };
        // Cacheable: a function of the arguments, plus whatever `src` and `mapping`
        // resolved to — the kernel folds in their threads and expiry.
        Ok(Representation::new(ReprType::new(media), bytes).cacheable())
    }

    fn name(&self) -> &str {
        LIFT_ID
    }

    fn describe(&self) -> Description {
        Description::new(LIFT_ID)
            .title("Markdown lift")
            .summary(
                "Lift markdown into RDF: a generic structural graph (frontmatter, sections, \
                 lists, links, code), plus the domain triples a mapping resource's lift \
                 profile and SPARQL CONSTRUCTs derive from it. One named graph per document.",
            )
            .verb(Verb::Source)
            .verb(Verb::Meta)
            .input(
                ArgSpec::new("src")
                    .summary(
                        "the document: a resolvable resource IRI (its golden thread is kept), \
                         or the markdown itself — pipe it in. A value that is one token shaped \
                         like an absolute IRI is read as a reference; pass `content=` to force \
                         by-value.",
                    )
                    .class(XSD_STRING),
            )
            .input(
                ArgSpec::new("content")
                    .summary("the markdown by value; `src` takes precedence when both are given")
                    .class(XSD_STRING)
                    .optional(),
            )
            .input(
                ArgSpec::new("mapping")
                    .summary(
                        "the mapping resource: an IRI (its golden thread is kept) or Turtle by \
                         value — one md:Mapping with an optional lift profile and md:construct queries. \
                         urn:markdown:mapping:{name} names one installed in the config home. \
                         Omitted, only the structural graph is produced.",
                    )
                    .class(XSD_STRING)
                    .optional(),
            )
            .input(
                ArgSpec::new("path")
                    .summary(
                        "the document's logical path (md:path); names the graph \
                         urn:markdown:doc:{path}. Omitted, a by-reference document's graph is \
                         its own IRI.",
                    )
                    .class(XSD_STRING)
                    .optional(),
            )
            .input(
                ArgSpec::new("as")
                    .summary("output media type")
                    .class(XSD_STRING)
                    .one_of([NQUADS, TRIG])
                    .default_value(NQUADS)
                    .optional(),
            )
            .output(NQUADS)
            .output(TRIG)
    }
}

/// A `mapping` argument's Turtle and the base IRI to read it against: by reference, the
/// resource's text and its IRI (its golden thread is kept); by value, the text itself.
pub(crate) async fn mapping_text(inv: &Invocation<'_>, value: &str) -> Result<(String, String)> {
    if is_reference(value) {
        let iri = parse_iri("mapping", value)?;
        Ok((text(inv.source(&iri).await?, "mapping")?, value.to_string()))
    } else {
        Ok((value.to_string(), "urn:markdown:mapping:inline".to_string()))
    }
}

/// Whether an argument value is a reference rather than the thing itself: a single
/// token with a URI scheme. Markdown or Turtle that happens to be exactly one such
/// token is misread; `content=` (for markdown) is the explicit by-value form.
pub(crate) fn is_reference(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once(':') else {
        return false;
    };
    !rest.is_empty()
        && !value.chars().any(char::is_whitespace)
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

pub(crate) fn parse_iri(name: &str, value: &str) -> Result<Iri> {
    Iri::parse(value).map_err(|e| Error::InvalidArgument {
        name: name.to_string(),
        detail: format!("`{value}` is not a valid IRI: {e}"),
    })
}

fn text(repr: Representation, role: &str) -> Result<String> {
    String::from_utf8(repr.bytes).map_err(|e| Error::InvalidArgument {
        name: role.to_string(),
        detail: format!("{role} is not valid UTF-8: {e}"),
    })
}

/// Name the document: `urn:markdown:doc:{path}` when a path is given, else the IRI
/// it was resolved from, else `urn:markdown:doc:anonymous`.
pub(crate) fn doc_ref(path: Option<&str>, source: Option<&str>) -> Result<DocRef> {
    let invalid = |detail: String| Error::InvalidArgument {
        name: "path".to_string(),
        detail,
    };
    let source_node = source
        .map(|s| NamedNode::new(s).map_err(|e| invalid(format!("`{s}`: {e}"))))
        .transpose()?;
    let (iri, path) = match (path.map(str::trim).filter(|p| !p.is_empty()), source) {
        (Some(p), _) => (format!("{DOC_PREFIX}{}", escape_path(p)), p.to_string()),
        (None, Some(s)) => (s.to_string(), s.to_string()),
        (None, None) => (format!("{DOC_PREFIX}anonymous"), String::new()),
    };
    let iri = NamedNode::new(&iri).map_err(|e| invalid(format!("`{iri}`: {e}")))?;
    Ok(DocRef {
        iri,
        path,
        source: source_node,
    })
}

/// Percent-encode everything in a path that is not safe in an IRI path segment
/// (keeping `/`).
fn escape_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=:@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_one_token_with_a_scheme() {
        assert!(is_reference("urn:file:docs/a.md"));
        assert!(is_reference("https://example.org/a.md"));
        assert!(!is_reference("# Title\n\nurn:file:x"));
        assert!(!is_reference("plain words"));
        assert!(!is_reference("no-scheme"));
        assert!(!is_reference("2026:x y"));
        assert!(!is_reference("@prefix md: <x> ."));
    }

    #[test]
    fn a_path_names_the_graph_and_is_escaped() {
        let d = doc_ref(Some("docs/a b.md"), Some("urn:file:x")).unwrap();
        assert_eq!(d.iri.as_str(), "urn:markdown:doc:docs/a%20b.md");
        assert_eq!(d.path, "docs/a b.md");
        assert_eq!(d.source.unwrap().as_str(), "urn:file:x");
        let d = doc_ref(None, Some("urn:file:x.md")).unwrap();
        assert_eq!(d.iri.as_str(), "urn:file:x.md");
        let d = doc_ref(None, None).unwrap();
        assert_eq!(d.iri.as_str(), "urn:markdown:doc:anonymous");
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod invocation_budget_tests {
    use super::*;
    use futures::executor::block_on;
    use ikigai_core::{ArgRef, Capability, FixedClock, FnEndpoint, Kernel, Request, Scope, Time};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    // Every read advances by the whole test budget, without sleeps or wall time.
    struct SteppingClock(AtomicU64);

    impl ikigai_core::Clock for SteppingClock {
        fn now(&self) -> Time {
            Time::from_millis(self.0.fetch_add(1_000, Ordering::Relaxed))
        }
    }

    const DOC: &str = "urn:test:budget:document";

    fn budget_space(duration: Duration) -> EndpointSpace {
        base_space(EvaluationBudget::new(TimeBudget::new(duration))).bind(
            Exact::new(DOC),
            FnEndpoint::new("budget-test-document", |_| {
                Ok(
                    Representation::new(ReprType::new("text/markdown"), b"# Title".to_vec())
                        .cacheable(),
                )
            }),
        )
    }

    fn requests() -> [Request; 2] {
        let mapping = br#"@prefix md: <https://ikigai-rs.dev/ns/md#> .
            <#m> a md:Mapping ;
                md:construct "CONSTRUCT { <urn:test:s> <urn:test:p> true } WHERE {}" ."#;
        [(LIFT_IRI, "src"), (SNAPSHOT_IRI, "docs")].map(|(iri, arg)| {
            Request::new(Verb::Source, Iri::parse(iri).unwrap())
                .with_arg(arg, ArgRef::Inline(DOC.as_bytes().to_vec()))
                .with_arg("mapping", ArgRef::Inline(mapping.to_vec()))
        })
    }

    fn assert_timeout_with_pinned_world_time(request: Request, detail: &str) {
        sparql::TEST_INVOCATION_CLOCK.set(true);
        let kernel = Kernel::new(Arc::new(budget_space(Duration::from_secs(1))))
            .with_clock(Arc::new(SteppingClock(AtomicU64::new(10_000))));
        let caller = Capability::scoped(["urn:cap:test:read"]);
        let scope = Scope::empty().with_named_at(
            Iri::parse("urn:test:budget:pinned").unwrap(),
            Arc::new(EndpointSpace::new()),
            Arc::new(FixedClock::at(1_000)),
        );
        let result = block_on(kernel.issue_in(request, &caller, scope));
        match result {
            Err(Error::Timeout(message)) => assert!(message.contains(detail), "{message}"),
            Err(error) => panic!("expected {detail} to time out, got {error}"),
            Ok(_) => panic!("expected {detail} to time out, but it answered"),
        }
    }

    #[test]
    fn lift_budget_expires_even_when_world_time_is_pinned() {
        let [lift, _] = requests();
        assert_timeout_with_pinned_world_time(lift, "construct");
    }

    #[test]
    fn snapshot_budget_expires_even_when_world_time_is_pinned() {
        let [_, snapshot] = requests();
        assert_timeout_with_pinned_world_time(snapshot, "the snapshot");
    }

    #[test]
    fn invocation_clock_budgets_leave_lift_and_snapshot_cacheable() {
        sparql::TEST_INVOCATION_CLOCK.set(true);
        let kernel = Kernel::new(Arc::new(budget_space(Duration::from_secs(60))))
            .with_clock(Arc::new(FixedClock::at(10_000)));
        let caller = Capability::scoped(["urn:cap:test:read"]);
        for request in requests() {
            assert!(!kernel.is_cached(&request, &caller));
            let first = block_on(kernel.issue(request.clone(), &caller)).unwrap();
            assert!(kernel.is_cached(&request, &caller), "{}", request.target);
            let second = block_on(kernel.issue(request, &caller)).unwrap();
            assert_eq!(first.bytes, second.bytes);
        }
    }
}

#[cfg(test)]
mod optional_argument_tests {
    use super::*;
    use ikigai_core::{ArgRef, Bindings, Capability, ContentId, Request};

    #[test]
    fn unreadable_optional_arguments_are_refused_when_they_reach_the_endpoint() {
        let lift = LiftEndpoint {
            budget: EvaluationBudget::default(),
        };
        let snapshot = corpus::SnapshotEndpoint {
            budget: EvaluationBudget::default(),
        };
        let mapping = corpus::LintMappingEndpoint;
        let expects = corpus::LintExpectsEndpoint;
        let corpus = corpus::LintCorpusEndpoint;
        let cases: [(&dyn Endpoint, &str); 13] = [
            (&lift, "src"),
            (&lift, "content"),
            (&lift, "mapping"),
            (&lift, "as"),
            (&lift, "path"),
            (&snapshot, "root"),
            (&snapshot, "mapping"),
            (&mapping, "as"),
            (&expects, "as"),
            (&corpus, "as"),
            (&corpus, "root"),
            (&corpus, "ignore"),
            (&corpus, "baseline"),
        ];
        for (endpoint, name) in cases {
            for arg in [
                ArgRef::Reference(Iri::parse("urn:test:ref").unwrap()),
                ArgRef::Content(ContentId::of(b"body")),
            ] {
                let mut request =
                    Request::new(Verb::Source, Iri::parse("urn:test:endpoint").unwrap())
                        .with_arg("docs", ArgRef::Inline(b"urn:test:doc".to_vec()))
                        .with_arg(
                            "mapping",
                            ArgRef::Inline(
                                include_bytes!("../mappings/example/mapping.ttl").to_vec(),
                            ),
                        );
                if name != "src" && name != "content" {
                    request = request.with_arg("src", ArgRef::Inline(b"# Hi".to_vec()));
                }
                request = request.with_arg(name, arg);
                let bindings = Bindings::new();
                let capability = Capability::root();
                let inv = Invocation::detached(&request, &bindings, &capability);
                let result = futures::executor::block_on(endpoint.invoke(&inv));
                match result {
                    Err(Error::InvalidArgument {
                        name: actual,
                        detail,
                    }) => {
                        assert_eq!(actual, name, "{}", endpoint.name());
                        assert!(detail.contains("inline"), "{detail}");
                    }
                    other => panic!(
                        "{} {name}: expected refusal, got {other:?}",
                        endpoint.name()
                    ),
                }
            }
        }
    }
}
