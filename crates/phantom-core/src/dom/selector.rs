use super::{DomArena, NodeData, NodeKey};

/// Simple, fast CSS3 selector matcher supporting tag, `#id`, `.class`, `[attr]`, `[attr=val]`,
/// descendant (` `), and child (`>`) combinators.
pub fn query_selector(arena: &DomArena, root: NodeKey, selector: &str) -> Option<NodeKey> {
    query_selector_all(arena, root, selector).into_iter().next()
}

/// Return all matching descendant `NodeKey`s in document order.
pub fn query_selector_all(arena: &DomArena, root: NodeKey, selector: &str) -> Vec<NodeKey> {
    let groups: Vec<Vec<SimpleSelector>> = selector
        .split(',')
        .map(|s| parse_complex_selector(s.trim()))
        .filter(|g| !g.is_empty())
        .collect();
    if groups.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    collect_matches(arena, root, &groups, &mut out);
    out
}

fn collect_matches(
    arena: &DomArena,
    node: NodeKey,
    groups: &[Vec<SimpleSelector>],
    out: &mut Vec<NodeKey>,
) {
    let mut cur = arena.nodes.get(node).and_then(|n| n.first_child);
    while let Some(child) = cur {
        if matches!(
            arena.nodes.get(child).map(|n| &n.data),
            Some(NodeData::Element { .. })
        ) && groups.iter().any(|g| matches_chain(arena, child, g))
        {
            out.push(child);
        }
        collect_matches(arena, child, groups, out);
        cur = arena.nodes.get(child).and_then(|n| n.next_sibling);
    }
}

#[derive(Debug, Clone)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
    direct_child: bool,
}

fn parse_complex_selector(input: &str) -> Vec<SimpleSelector> {
    let mut parts = Vec::new();
    let mut next_direct = false;
    for token in input.split_whitespace() {
        if token == ">" {
            next_direct = true;
            continue;
        }
        let mut sel = parse_compound(token);
        sel.direct_child = next_direct;
        next_direct = false;
        parts.push(sel);
    }
    parts
}

fn parse_compound(token: &str) -> SimpleSelector {
    let mut sel = SimpleSelector {
        tag: None,
        id: None,
        classes: Vec::new(),
        attrs: Vec::new(),
        direct_child: false,
    };
    let mut rest = token;
    while !rest.is_empty() {
        if let Some(after_hash) = rest.strip_prefix('#') {
            let end = after_hash
                .find(['.', '[', '#'])
                .unwrap_or(after_hash.len());
            sel.id = Some(after_hash[..end].to_string());
            rest = &after_hash[end..];
        } else if let Some(after_dot) = rest.strip_prefix('.') {
            let end = after_dot.find(['.', '[', '#']).unwrap_or(after_dot.len());
            sel.classes.push(after_dot[..end].to_string());
            rest = &after_dot[end..];
        } else if let Some(after_br) = rest.strip_prefix('[') {
            if let Some(close) = after_br.find(']') {
                let inner = &after_br[..close];
                if let Some((k, v)) = inner.split_once('=') {
                    let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
                    sel.attrs.push((k.trim().to_string(), Some(val)));
                } else {
                    sel.attrs.push((inner.trim().to_string(), None));
                }
                rest = &after_br[close + 1..];
            } else {
                break;
            }
        } else {
            let end = rest.find(['.', '[', '#']).unwrap_or(rest.len());
            let tag = &rest[..end];
            if tag != "*" && !tag.is_empty() {
                sel.tag = Some(tag.to_ascii_lowercase());
            }
            rest = &rest[end..];
        }
    }
    sel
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
    if last.direct_child {
        if let Some(parent) = arena.nodes.get(node).and_then(|n| n.parent) {
            return matches_chain(arena, parent, prefix);
        }
        return false;
    }
    let mut cur = arena.nodes.get(node).and_then(|n| n.parent);
    while let Some(p) = cur {
        if matches_chain(arena, p, prefix) {
            return true;
        }
        cur = arena.nodes.get(p).and_then(|n| n.parent);
    }
    false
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
        if t != tag_name {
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
    for (k, expected) in &sel.attrs {
        match attributes
            .iter()
            .find(|(ak, _)| ak.eq_ignore_ascii_case(k))
        {
            None => return false,
            Some((_, actual)) => {
                if let Some(exp) = expected {
                    if actual != exp {
                        return false;
                    }
                }
            }
        }
    }
    true
}

use super::DomNode;
