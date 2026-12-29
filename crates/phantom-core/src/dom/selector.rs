use super::{DomArena, DomNode, NodeData, NodeKey};

/// Query the first matching descendant element in document order.
pub fn query_selector(arena: &DomArena, root: NodeKey, selector: &str) -> Option<NodeKey> {
    query_selector_all(arena, root, selector).into_iter().next()
}

/// Query all matching descendant elements in document order.
/// Supports tag, `#id`, `.class`, `[attr]`, `[attr=val]`, `[attr^=val]`, `[attr$=val]`,
/// `[attr*=val]`, `:not(...)`, `:nth-child(...)`, and ` `, `>`, `+`, `~` combinators.
pub fn query_selector_all(arena: &DomArena, root: NodeKey, selector: &str) -> Vec<NodeKey> {
    let groups: Vec<Vec<SimpleSelector>> = split_quote_aware(selector, ',')
        .into_iter()
        .map(|s| parse_complex_selector(s.trim()))
        .filter(|g| !g.is_empty())
        .collect();
    if groups.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stack = Vec::new();
    push_children_rev(arena, root, &mut stack);
    while let Some(node) = stack.pop() {
        if matches!(
            arena.nodes.get(node).map(|n| &n.data),
            Some(NodeData::Element { .. })
        ) && groups.iter().any(|g| matches_chain(arena, node, g))
        {
            out.push(node);
        }
        push_children_rev(arena, node, &mut stack);
    }
    out
}

fn push_children_rev(arena: &DomArena, parent: NodeKey, stack: &mut Vec<NodeKey>) {
    let mut children = Vec::new();
    let mut cur = arena.nodes.get(parent).and_then(|n| n.first_child);
    while let Some(c) = cur {
        children.push(c);
        cur = arena.nodes.get(c).and_then(|cn| cn.next_sibling);
    }
    for c in children.into_iter().rev() {
        stack.push(c);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
    AdjacentSibling,
    GeneralSibling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttrOp {
    Exists,
    Equals,
    StartsWith,
    EndsWith,
    Contains,
}

#[derive(Debug, Clone)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, AttrOp, String)>,
    not_inner: Vec<SimpleSelector>,
    nth_child: Option<usize>,
    combinator: Combinator,
}

fn split_quote_aware(input: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for ch in input.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '(' => {
                paren_depth += 1;
                cur.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                cur.push(ch);
            }
            '[' => {
                bracket_depth += 1;
                cur.push(ch);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                cur.push(ch);
            }
            c if c == delim && paren_depth == 0 && bracket_depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn tokenize_complex(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;

    for ch in input.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '(' => {
                paren_depth += 1;
                cur.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                cur.push(ch);
            }
            '[' => {
                bracket_depth += 1;
                cur.push(ch);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                cur.push(ch);
            }
            c if (c.is_whitespace() || matches!(c, '>' | '+' | '~'))
                && paren_depth == 0
                && bracket_depth == 0 =>
            {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
                if !c.is_whitespace() {
                    tokens.push(c.to_string());
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn parse_complex_selector(input: &str) -> Vec<SimpleSelector> {
    let mut parts = Vec::new();
    let mut next_comb = Combinator::Descendant;
    for token in tokenize_complex(input) {
        match token.as_str() {
            ">" => next_comb = Combinator::Child,
            "+" => next_comb = Combinator::AdjacentSibling,
            "~" => next_comb = Combinator::GeneralSibling,
            t => {
                let mut sel = parse_compound(t);
                sel.combinator = next_comb;
                next_comb = Combinator::Descendant;
                parts.push(sel);
            }
        }
    }
    parts
}

fn parse_compound(token: &str) -> SimpleSelector {
    let mut sel = SimpleSelector {
        tag: None,
        id: None,
        classes: Vec::new(),
        attrs: Vec::new(),
        not_inner: Vec::new(),
        nth_child: None,
        combinator: Combinator::Descendant,
    };
    let mut rest = token;
    while !rest.is_empty() {
        if let Some(after_hash) = rest.strip_prefix('#') {
            let end = after_hash
                .find(['.', '[', '#', ':'])
                .unwrap_or(after_hash.len());
            sel.id = Some(after_hash[..end].to_string());
            rest = &after_hash[end..];
        } else if let Some(after_dot) = rest.strip_prefix('.') {
            let end = after_dot
                .find(['.', '[', '#', ':'])
                .unwrap_or(after_dot.len());
            sel.classes.push(after_dot[..end].to_string());
            rest = &after_dot[end..];
        } else if let Some(after_br) = rest.strip_prefix('[') {
            if let Some(close) = find_matching_delim(after_br, '[', ']') {
                let inner = &after_br[..close];
                if let Some((k, op, v)) = parse_attr_expr(inner) {
                    sel.attrs.push((k, op, v));
                }
                rest = &after_br[close + 1..];
            } else {
                break;
            }
        } else if let Some(after_colon) = rest.strip_prefix(':') {
            if let Some(inner_start) = after_colon.strip_prefix("not(") {
                if let Some(close) = find_matching_delim(inner_start, '(', ')') {
                    sel.not_inner.push(parse_compound(&inner_start[..close]));
                    rest = &inner_start[close + 1..];
                    continue;
                }
            }
            if let Some(inner_start) = after_colon.strip_prefix("nth-child(") {
                if let Some(close) = find_matching_delim(inner_start, '(', ')') {
                    if let Ok(n) = inner_start[..close].trim().parse::<usize>() {
                        sel.nth_child = Some(n);
                    }
                    rest = &inner_start[close + 1..];
                    continue;
                }
            }
            let end = after_colon
                .find(['.', '[', '#', ':'])
                .unwrap_or(after_colon.len());
            rest = &after_colon[end..];
        } else {
            let end = rest.find(['.', '[', '#', ':']).unwrap_or(rest.len());
            let tag = &rest[..end];
            if tag != "*" && !tag.is_empty() {
                sel.tag = Some(tag.to_ascii_lowercase());
            }
            rest = &rest[end..];
        }
    }
    sel
}

fn find_matching_delim(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn parse_attr_expr(inner: &str) -> Option<(String, AttrOp, String)> {
    for (sep, op) in [
        ("^=", AttrOp::StartsWith),
        ("$=", AttrOp::EndsWith),
        ("*=", AttrOp::Contains),
        ("=", AttrOp::Equals),
    ] {
        if let Some((k, v)) = inner.split_once(sep) {
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            return Some((k.trim().to_string(), op, val));
        }
    }
    Some((inner.trim().to_string(), AttrOp::Exists, String::new()))
}

fn matches_chain(arena: &DomArena, node: NodeKey, chain: &[SimpleSelector]) -> bool {
    let Some((last, prefix)) = chain.split_last() else {
        return false;
    };
    if !matches_simple(arena, node, last) {
        return false;
    }
    if prefix.is_empty() {
        return true;
    }
    match last.combinator {
        Combinator::Child => arena
            .nodes
            .get(node)
            .and_then(|n| n.parent)
            .is_some_and(|p| matches_chain(arena, p, prefix)),
        Combinator::Descendant => {
            let mut cur = arena.nodes.get(node).and_then(|n| n.parent);
            while let Some(p) = cur {
                if matches_chain(arena, p, prefix) {
                    return true;
                }
                cur = arena.nodes.get(p).and_then(|n| n.parent);
            }
            false
        }
        Combinator::AdjacentSibling => {
            prev_element_sibling(arena, node).is_some_and(|p| matches_chain(arena, p, prefix))
        }
        Combinator::GeneralSibling => {
            let mut cur = prev_element_sibling(arena, node);
            while let Some(p) = cur {
                if matches_chain(arena, p, prefix) {
                    return true;
                }
                cur = prev_element_sibling(arena, p);
            }
            false
        }
    }
}

fn prev_element_sibling(arena: &DomArena, node: NodeKey) -> Option<NodeKey> {
    let mut cur = arena.nodes.get(node).and_then(|n| n.prev_sibling);
    while let Some(k) = cur {
        if matches!(
            arena.nodes.get(k).map(|n| &n.data),
            Some(NodeData::Element { .. })
        ) {
            return Some(k);
        }
        cur = arena.nodes.get(k).and_then(|n| n.prev_sibling);
    }
    None
}

fn element_child_index(arena: &DomArena, node: NodeKey) -> usize {
    let mut idx = 1usize;
    let mut cur = prev_element_sibling(arena, node);
    while let Some(p) = cur {
        idx += 1;
        cur = prev_element_sibling(arena, p);
    }
    idx
}

fn matches_simple(arena: &DomArena, node: NodeKey, sel: &SimpleSelector) -> bool {
    let Some(DomNode {
        data:
            NodeData::Element {
                tag_name,
                attributes,
            },
        ..
    }) = arena.nodes.get(node)
    else {
        return false;
    };
    if let Some(t) = &sel.tag {
        if t != "*" && t != tag_name {
            return false;
        }
    }
    if let Some(id) = &sel.id {
        if arena.get_attribute(node, "id") != Some(id.as_str()) {
            return false;
        }
    }
    if !sel.classes.is_empty() {
        let class_attr = arena.get_attribute(node, "class").unwrap_or("");
        for cls in &sel.classes {
            if !class_attr.split_whitespace().any(|c| c == cls) {
                return false;
            }
        }
    }
    for (k, op, expected) in &sel.attrs {
        let actual = attributes
            .iter()
            .find(|(ak, _)| ak.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str());
        let matched = match (actual, op) {
            (None, _) => false,
            (Some(_), AttrOp::Exists) => true,
            (Some(a), AttrOp::Equals) => a == expected,
            (Some(a), AttrOp::StartsWith) => a.starts_with(expected.as_str()),
            (Some(a), AttrOp::EndsWith) => a.ends_with(expected.as_str()),
            (Some(a), AttrOp::Contains) => a.contains(expected.as_str()),
        };
        if !matched {
            return false;
        }
    }
    if let Some(n) = sel.nth_child {
        if element_child_index(arena, node) != n {
            return false;
        }
    }
    for neg in &sel.not_inner {
        if matches_simple(arena, node, neg) {
            return false;
        }
    }
    true
}
