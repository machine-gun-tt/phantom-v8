pub mod behavior;
pub mod parser;
pub mod selector;

use std::collections::HashMap;

use slotmap::{new_key_type, SecondaryMap, SlotMap};

pub use crate::clock::{ClockMode, SessionClock};

new_key_type! {
    /// Arena node handle for O(1) generational DOM access.
    pub struct NodeKey;
}

/// Completion policy for page/script execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionPolicy {
    Immediate,
    DomContentLoaded,
    Load,
    NetworkIdle { quiet_ms: u64 },
    CustomFlag(String),
}

/// Shadow DOM encapsulation mode (`open` / `closed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowMode {
    Open,
    Closed,
}

/// Node payload inside the Arena DOM.
#[derive(Debug, Clone)]
pub enum NodeData {
    Document,
    ShadowRoot {
        mode: ShadowMode,
        host: NodeKey,
    },
    Element {
        tag_name: String,
        attributes: Vec<(String, String)>,
    },
    Text(String),
    Comment(String),
}

/// A single DOM node stored in `SlotMap`.
#[derive(Debug, Clone)]
pub struct DomNode {
    pub data: NodeData,
    pub parent: Option<NodeKey>,
    pub first_child: Option<NodeKey>,
    pub last_child: Option<NodeKey>,
    pub prev_sibling: Option<NodeKey>,
    pub next_sibling: Option<NodeKey>,
}

impl DomNode {
    fn new(data: NodeData) -> Self {
        Self {
            data,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
        }
    }
}

/// Per-origin Web Storage (`localStorage` / `sessionStorage`) with 5MB quota.
#[derive(Debug, Default)]
pub struct StorageQuota {
    entries: HashMap<String, String>,
    used_bytes: usize,
    max_bytes: usize,
}

impl StorageQuota {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            used_bytes: 0,
            max_bytes,
        }
    }

    pub fn set_item(&mut self, key: String, value: String) -> Result<(), &'static str> {
        let old_len = self
            .entries
            .get(&key)
            .map(|v| key.len() + v.len())
            .unwrap_or(0);
        let new_len = key.len() + value.len();
        let next_used = self.used_bytes.saturating_sub(old_len) + new_len;
        if next_used > self.max_bytes {
            return Err("QuotaExceededError");
        }
        self.used_bytes = next_used;
        self.entries.insert(key, value);
        Ok(())
    }

    pub fn get_item(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|s| s.as_str())
    }

    pub fn remove_item(&mut self, key: &str) {
        if let Some(v) = self.entries.remove(key) {
            self.used_bytes = self.used_bytes.saturating_sub(key.len() + v.len());
        }
    }
}

/// Arena DOM + document lifecycle state.
pub struct DomArena {
    pub nodes: SlotMap<NodeKey, DomNode>,
    pub document: NodeKey,
    pub ready_state: String,
    pub current_script: Option<NodeKey>,
    pub wrappers: SecondaryMap<NodeKey, v8::Global<v8::Object>>,
    pub shadow_roots: SecondaryMap<NodeKey, NodeKey>,
    pub local_storage: StorageQuota,
    pub session_storage: StorageQuota,
}

impl DomArena {
    pub fn new() -> Self {
        let mut nodes = SlotMap::with_key();
        let document = nodes.insert(DomNode::new(NodeData::Document));
        Self {
            nodes,
            document,
            ready_state: "loading".to_string(),
            current_script: None,
            wrappers: SecondaryMap::new(),
            shadow_roots: SecondaryMap::new(),
            local_storage: StorageQuota::new(5 * 1024 * 1024),
            session_storage: StorageQuota::new(5 * 1024 * 1024),
        }
    }

    /// Attaches a ShadowRoot (`open` or `closed`) to `host`, returning `Err` if already attached.
    pub fn attach_shadow(&mut self, host: NodeKey, mode: ShadowMode) -> Result<NodeKey, &'static str> {
        if self.shadow_roots.contains_key(host) {
            return Err("NotSupportedError: Shadow root already attached");
        }
        if !matches!(self.nodes.get(host).map(|n| &n.data), Some(NodeData::Element { .. })) {
            return Err("NotSupportedError: Only Element nodes can host a ShadowRoot");
        }
        let sr = self.nodes.insert(DomNode::new(NodeData::ShadowRoot { mode, host }));
        self.shadow_roots.insert(host, sr);
        Ok(sr)
    }

    /// Returns the public `ShadowRoot` if `mode == ShadowMode::Open`.
    pub fn open_shadow_root(&self, host: NodeKey) -> Option<NodeKey> {
        let sr = *self.shadow_roots.get(host)?;
        match self.nodes.get(sr)?.data {
            NodeData::ShadowRoot {
                mode: ShadowMode::Open,
                ..
            } => Some(sr),
            _ => None,
        }
    }

    pub fn create_element(&mut self, tag_name: &str, attributes: Vec<(String, String)>) -> NodeKey {
        self.nodes.insert(DomNode::new(NodeData::Element {
            tag_name: tag_name.to_ascii_lowercase(),
            attributes,
        }))
    }

    pub fn create_text(&mut self, text: &str) -> NodeKey {
        self.nodes
            .insert(DomNode::new(NodeData::Text(text.to_string())))
    }

    pub fn create_comment(&mut self, text: &str) -> NodeKey {
        self.nodes
            .insert(DomNode::new(NodeData::Comment(text.to_string())))
    }

    pub fn append_child(&mut self, parent: NodeKey, child: NodeKey) {
        self.detach(child);
        let prev_last = self.nodes.get(parent).and_then(|n| n.last_child);
        if let Some(c) = self.nodes.get_mut(child) {
            c.parent = Some(parent);
            c.prev_sibling = prev_last;
            c.next_sibling = None;
        }
        if let Some(prev) = prev_last {
            if let Some(p_node) = self.nodes.get_mut(prev) {
                p_node.next_sibling = Some(child);
            }
        } else if let Some(p) = self.nodes.get_mut(parent) {
            p.first_child = Some(child);
        }
        if let Some(p) = self.nodes.get_mut(parent) {
            p.last_child = Some(child);
        }
    }

    pub fn detach(&mut self, node: NodeKey) {
        let (parent, prev, next) = match self.nodes.get(node) {
            Some(n) => (n.parent, n.prev_sibling, n.next_sibling),
            None => return,
        };
        if let Some(p) = parent {
            if let Some(prev_k) = prev {
                if let Some(pn) = self.nodes.get_mut(prev_k) {
                    pn.next_sibling = next;
                }
            } else if let Some(parent_n) = self.nodes.get_mut(p) {
                parent_n.first_child = next;
            }
            if let Some(next_k) = next {
                if let Some(nn) = self.nodes.get_mut(next_k) {
                    nn.prev_sibling = prev;
                }
            } else if let Some(parent_n) = self.nodes.get_mut(p) {
                parent_n.last_child = prev;
            }
        }
        if let Some(n) = self.nodes.get_mut(node) {
            n.parent = None;
            n.prev_sibling = None;
            n.next_sibling = None;
        }
    }

    /// Collect concatenated text content of a node's descendants iteratively (no stack recursion).
    pub fn text_content(&self, node: NodeKey) -> String {
        let mut out = String::new();
        let mut stack = vec![node];
        while let Some(cur_key) = stack.pop() {
            if let Some(n) = self.nodes.get(cur_key) {
                if let NodeData::Text(t) = &n.data {
                    out.push_str(t);
                }
                // Push children in reverse order so first_child is popped first.
                let mut children = Vec::new();
                let mut c = n.first_child;
                while let Some(ck) = c {
                    children.push(ck);
                    c = self.nodes.get(ck).and_then(|cn| cn.next_sibling);
                }
                for ck in children.into_iter().rev() {
                    stack.push(ck);
                }
            }
        }
        out
    }

    pub fn get_attribute(&self, node: NodeKey, name: &str) -> Option<&str> {
        match self.nodes.get(node)?.data {
            NodeData::Element { ref attributes, .. } => attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str()),
            _ => None,
        }
    }

    pub fn set_attribute(&mut self, node: NodeKey, name: &str, value: &str) {
        if let Some(DomNode {
            data: NodeData::Element { attributes, .. },
            ..
        }) = self.nodes.get_mut(node)
        {
            if let Some((_, v)) = attributes
                .iter_mut()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
            {
                *v = value.to_string();
            } else {
                attributes.push((name.to_ascii_lowercase(), value.to_string()));
            }
        }
    }
}

impl Default for DomArena {
    fn default() -> Self {
        Self::new()
    }
}
