//! Read linked-note syntax from the original bytes of a block's own inline
//! runs. CommonMark still owns the block tree and tells us what is opaque.

use std::{ops::Range, sync::LazyLock};

use oxigraph::model::NamedNode;
use regex::Regex;

use super::{DocRef, Frame, Kind, LineIndex, Out};
use crate::{
    vocab::{md, RDF_TYPE},
    LinkedNotes,
};

// Scan URLs and bracketed references as whole tokens. In particular, the
// fragment in a reference or URL is not a tag, even with only md:tag enabled.
static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i:(?:[a-z][a-z0-9+.-]*://|www\.|mailto:))[^\s<>"]+"#,
        r"|(?P<bang>!)?\[\[(?P<reference>(?:\\[^\r\n]|[^\\\[\]\r\n])+)\]\]",
        r"|#(?P<tag>[\p{L}\p{N}_-]+(?:/[\p{L}\p{N}_-]+)*)",
    ))
    .expect("linked-note inline pattern")
});

static KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_-]+$").expect("property key pattern"));

fn id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn scan(
    source: &str,
    body_start: usize,
    doc: &DocRef,
    options: LinkedNotes,
    lines: &LineIndex,
    out: &mut Out,
    block: &Frame,
) {
    let mut scanner = Scanner {
        source,
        doc,
        options,
        lines,
        out,
        block: &block.node,
    };
    let mut opaque = block.opaque.iter().peekable();
    let property_line = matches!(block.kind, Kind::Paragraph | Kind::ListItem);
    // The runs and opaque events of a frame are in source order. Walk them
    // together so a block with many inline code spans needs just one pass.
    for (i, run) in block.raw.iter().enumerate() {
        if !run.own || run.end <= body_start {
            continue;
        }
        let (start, end) = (run.start.max(body_start), run.end);
        let mut cursor = start;
        let mut hidden_end = start;
        for line in source[start..end].split_inclusive(['\r', '\n']) {
            let next = cursor + line.len();
            let end = cursor + line.trim_end_matches(['\r', '\n']).len();
            let mut visible = cursor.max(hidden_end).min(end);
            let first_visible = visible;
            let mut first_hidden = end;
            let mut last_hidden = visible;
            while let Some(range) = opaque.next_if(|r| r.start < end) {
                if range.end <= visible {
                    continue;
                }
                first_hidden = first_hidden.min(range.start);
                if range.start > visible {
                    scanner.inline(visible..range.start);
                }
                hidden_end = range.end;
                visible = hidden_end.min(end);
                last_hidden = visible;
            }
            scanner.inline(visible..end);

            // A property key (including its colons) must be visible. Its value
            // is a source literal and may quote inline code.
            if property_line && first_visible == cursor {
                let line = &source[cursor..end];
                let mut content = line.trim_start();
                // A continuation in a block quote can include the quote
                // markers between the first and last inline event of a run.
                while let Some(rest) = content.strip_prefix('>') {
                    content = rest.trim_start();
                }
                scanner.property(content, end - content.len(), first_hidden);
            }
            if options.block_id && i + 1 == block.raw.len() && next == run.end {
                scanner.address(&source[cursor..end], cursor, last_hidden);
            }
            cursor = next;
        }
    }
}

struct Scanner<'a> {
    source: &'a str,
    doc: &'a DocRef,
    options: LinkedNotes,
    lines: &'a LineIndex,
    out: &'a mut Out,
    block: &'a NamedNode,
}

impl Scanner<'_> {
    fn node(&mut self, start: usize, class: &str) -> NamedNode {
        let node = self.out.node(&format!("note-{start}"));
        self.out.add(node.clone(), RDF_TYPE, md(class));
        self.out.rel(node.clone(), "document", self.doc.iri.clone());
        self.out.rel(node.clone(), "block", self.block.clone());
        self.out
            .int(node.clone(), "line", self.lines.line(start) as i64);
        node
    }

    fn inline(&mut self, visible: Range<usize>) {
        if !(self.options.wikilink || self.options.embed || self.options.tag) {
            return;
        }
        for token in INLINE.captures_iter(&self.source[visible.clone()]) {
            let start = visible.start + token.get(0).unwrap().start();
            if escaped(self.source, start) {
                continue;
            }
            if let Some(reference) = token.name("reference") {
                self.reference(start, reference.as_str(), token.name("bang").is_some());
            } else if let Some(tag) = token.name("tag") {
                if self.options.tag && tag_start(self.source, start) {
                    let node = self.node(start, "Tag");
                    self.out.text(node, "value", tag.as_str());
                }
            }
        }
    }

    fn reference(&mut self, start: usize, source: &str, embed: bool) {
        if (embed && !self.options.embed) || (!embed && !self.options.wikilink) {
            return;
        }
        let (target, label) = split_unescaped(source, '|');
        let (name, fragment) = split_unescaped(target, '#');
        if name.trim().is_empty() {
            return;
        }
        let node = self.node(start, if embed { "Embed" } else { "Wikilink" });
        self.out
            .text(node.clone(), "targetName", &unescape(name.trim()));
        if let Some(fragment) = fragment {
            self.out
                .text(node.clone(), "fragment", &unescape(fragment.trim()));
        }
        if let Some(label) = label {
            self.out.text(node, "label", &unescape(label.trim()));
        }
    }

    fn property(&mut self, text: &str, start: usize, first_hidden: usize) {
        if !(self.options.block_id || self.options.property) {
            return;
        }
        let Some((key, value)) = text.split_once("::") else {
            return;
        };
        if start + key.len() + 2 > first_hidden {
            return;
        }
        let key = key.trim_end();
        let value = value.trim();
        if key == "id" {
            if self.options.block_id && id(value) {
                self.out.text(self.block.clone(), "blockId", value);
            }
        } else if self.options.property && KEY.is_match(key) {
            let node = self.node(start, "Property");
            self.out.text(node.clone(), "key", key);
            self.out.text(node, "value", value);
        }
    }

    fn address(&mut self, text: &str, start: usize, last_hidden: usize) {
        let Some((before, value)) = text.trim_end().rsplit_once('^') else {
            return;
        };
        if start + before.len() >= last_hidden
            && (before.is_empty() || before.ends_with(char::is_whitespace))
            && id(value)
        {
            self.out.text(self.block.clone(), "blockId", value);
        }
    }
}

fn tag_start(source: &str, offset: usize) -> bool {
    source[..offset].chars().next_back().is_none_or(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '(' | '[' | '{' | '"' | '\'' | '“' | '‘' | ',' | ';' | '!' | '?' | '*' | '~'
            )
    })
}

fn escaped(source: &str, offset: usize) -> bool {
    source.as_bytes()[..offset]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        != 0
}

fn split_unescaped(text: &str, delimiter: char) -> (&str, Option<&str>) {
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == delimiter {
            return (&text[..i], Some(&text[i + c.len_utf8()..]));
        }
    }
    (text, None)
}

fn unescape(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut value = String::with_capacity(text.len());
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(char::is_ascii_punctuation) {
            value.push(chars.next().unwrap());
        } else {
            value.push(c);
        }
    }
    value
}
