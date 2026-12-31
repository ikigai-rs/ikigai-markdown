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
    let mut backslash_breaks = block.backslash_breaks.iter().copied().peekable();
    let mut property_id = None;
    let mut caret_id = None;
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

            let mut property_end = end;
            if options.block_id && i + 1 == block.raw.len() && next == run.end {
                if let Some((caret, value)) = address(&source[cursor..end], last_hidden - cursor) {
                    caret_id = Some(value);
                    property_end = cursor + caret;
                }
            }

            // A property key (including its colons) must be visible. Its value
            // is a source literal and may quote inline code.
            if property_line && first_visible == cursor {
                while backslash_breaks
                    .next_if(|&offset| offset < cursor)
                    .is_some()
                {}
                if let Some(offset) = backslash_breaks.next_if(|&offset| offset < property_end) {
                    property_end = offset;
                }
                let line = &source[cursor..property_end];
                let mut content = line.trim_start();
                // A continuation in a block quote can include the quote
                // markers between the first and last inline event of a run.
                while let Some(rest) = content.strip_prefix('>') {
                    content = rest.trim_start();
                }
                let address = scanner.property(content, property_end - content.len(), first_hidden);
                property_id = property_id.or(address);
            }
            cursor = next;
        }
    }
    if let Some(value) = caret_id.or(property_id) {
        scanner.out.text(block.node.clone(), "blockId", value);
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
                if self.options.tag && tag_start(self.source, start) && !number(tag.as_str()) {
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
        if let Some(fragment) = fragment.map(str::trim).filter(|s| !s.is_empty()) {
            self.out.text(node.clone(), "fragment", &unescape(fragment));
        }
        if let Some(label) = label.map(str::trim).filter(|s| !s.is_empty()) {
            self.out.text(node, "label", &unescape(label));
        }
    }

    fn property<'s>(
        &mut self,
        text: &'s str,
        start: usize,
        first_hidden: usize,
    ) -> Option<&'s str> {
        if !(self.options.block_id || self.options.property) {
            return None;
        }
        let (key, value) = property_parts(text, first_hidden.saturating_sub(start))?;
        let value = value.trim();
        if key == "id" {
            return (self.options.block_id && id(value)).then_some(value);
        }
        if self.options.property && KEY.is_match(key) {
            let node = self.node(start, "Property");
            self.out.text(node.clone(), "key", key);
            self.out.text(node, "value", value);
        }
        None
    }
}

fn address(text: &str, visible_suffix_start: usize) -> Option<(usize, &str)> {
    let (before, value) = text.trim_end().rsplit_once('^')?;
    (before.len() >= visible_suffix_start
        && (before.is_empty() || before.ends_with(char::is_whitespace))
        && id(value))
    .then_some((before.len(), value))
}

/// The scanner supplies the visible prefix of the line in bytes. The property
/// delimiter must be visible, even though the value can include opaque spans.
fn property_parts(text: &str, visible_prefix: usize) -> Option<(&str, &str)> {
    let (key, value) = text.split_once("::")?;
    if key.len() + 2 > visible_prefix || value.starts_with(|c: char| !c.is_whitespace()) {
        return None;
    }
    Some((key.trim_end(), value))
}

/// `#123` is an issue or a ranking, not a tag.
fn number(tag: &str) -> bool {
    tag.chars().all(char::is_numeric)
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

#[cfg(test)]
mod tests {
    use super::{address, property_parts};

    #[test]
    fn a_caret_address_cannot_begin_in_an_opaque_suffix() {
        assert_eq!(address("text ^id", 8), None);
        assert_eq!(address("text ^id", 5), Some((5, "id")));
    }

    #[test]
    fn a_property_cannot_begin_in_visible_text_and_finish_its_key_in_an_opaque_span() {
        assert_eq!(property_parts("key:: value", 2), None);
        assert_eq!(property_parts("key:: value", 4), None);
        assert_eq!(property_parts("key:: value", 5), Some(("key", " value")));
    }
}
