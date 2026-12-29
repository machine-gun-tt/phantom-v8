//! On-demand CSS Flexbox/Block box layout engine backed by `taffy`
//! for deterministic `getBoundingClientRect()` / `offsetWidth` / `offsetHeight`.

use std::collections::HashMap;

use taffy::prelude::*;

use crate::dom::{DomArena, NodeData, NodeKey};

/// Computed layout box for a DOM element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Computes `taffy` layout over the `DomArena` for a given viewport size.
pub fn compute_dom_layout(
    arena: &DomArena,
    viewport_w: f32,
    viewport_h: f32,
) -> HashMap<NodeKey, LayoutBox> {
    let mut tree: TaffyTree<()> = TaffyTree::new();
    let mut key_to_node: HashMap<NodeKey, NodeId> = HashMap::new();

    // Build nodes bottom-up or recursively with explicit stack.
    let mut order = Vec::new();
    let mut stack = vec![arena.document];
    while let Some(k) = stack.pop() {
        order.push(k);
        let mut children = Vec::new();
        let mut cur = arena.nodes.get(k).and_then(|n| n.first_child);
        while let Some(c) = cur {
            children.push(c);
            cur = arena.nodes.get(c).and_then(|cn| cn.next_sibling);
        }
        for c in children.into_iter().rev() {
            stack.push(c);
        }
    }

    for &k in order.iter().rev() {
        let mut child_ids = Vec::new();
        let mut cur = arena.nodes.get(k).and_then(|n| n.first_child);
        while let Some(c) = cur {
            if let Some(&tid) = key_to_node.get(&c) {
                child_ids.push(tid);
            }
            cur = arena.nodes.get(c).and_then(|cn| cn.next_sibling);
        }

        let style = style_for_node(arena, k, viewport_w, viewport_h);
        if let Ok(tid) = tree.new_with_children(style, &child_ids) {
            key_to_node.insert(k, tid);
        }
    }

    if let Some(&root_tid) = key_to_node.get(&arena.document) {
        let _ = tree.compute_layout(
            root_tid,
            Size {
                width: AvailableSpace::Definite(viewport_w),
                height: AvailableSpace::Definite(viewport_h),
            },
        );
    }

    let mut out = HashMap::new();
    for (dom_key, tid) in key_to_node {
        if let Ok(layout) = tree.layout(tid) {
            out.insert(
                dom_key,
                LayoutBox {
                    x: layout.location.x,
                    y: layout.location.y,
                    width: layout.size.width,
                    height: layout.size.height,
                },
            );
        }
    }
    out
}

fn style_for_node(arena: &DomArena, key: NodeKey, viewport_w: f32, viewport_h: f32) -> Style {
    let Some(node) = arena.nodes.get(key) else {
        return Style::default();
    };
    match &node.data {
        NodeData::Document => Style {
            display: Display::Block,
            size: Size {
                width: Dimension::Length(viewport_w),
                height: Dimension::Length(viewport_h),
            },
            ..Default::default()
        },
        NodeData::Element { tag_name, .. } => {
            let mut s = Style {
                display: match tag_name.as_str() {
                    "script" | "style" | "meta" | "head" | "link" | "title" => Display::None,
                    "span" | "a" | "b" | "i" | "em" | "strong" => Display::Flex,
                    _ => Display::Block,
                },
                ..Default::default()
            };
            if let Some(w_str) = arena.get_attribute(key, "width") {
                if let Ok(w) = w_str.trim_end_matches("px").parse::<f32>() {
                    s.size.width = Dimension::Length(w);
                }
            }
            if let Some(h_str) = arena.get_attribute(key, "height") {
                if let Ok(h) = h_str.trim_end_matches("px").parse::<f32>() {
                    s.size.height = Dimension::Length(h);
                }
            }
            if matches!(s.size.height, Dimension::Auto)
                && !matches!(s.display, Display::None)
                && matches!(tag_name.as_str(), "div" | "p" | "section" | "button" | "input")
            {
                s.min_size.height = Dimension::Length(18.0);
            }
            s
        }
        NodeData::Text(t) => Style {
            size: Size {
                width: Dimension::Length((t.chars().count() as f32 * 8.0).min(viewport_w)),
                height: Dimension::Length(if t.trim().is_empty() { 0.0 } else { 16.0 }),
            },
            ..Default::default()
        },
        NodeData::Comment(_) | NodeData::ShadowRoot { .. } => Style {
            display: Display::None,
            ..Default::default()
        },
    }
}
