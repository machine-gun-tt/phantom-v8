pub mod parser;
pub mod selector;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use slotmap::{SecondaryMap, SlotMap, new_key_type};

new_key_type! {
    /// Arena node handle for O(1) generational DOM access.
    pub struct NodeKey;
}

/// Clock mode controlling `Date.now()`, `performance.now()`, and virtual timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockMode {
    /// Deterministic virtual clock starting at a fixed epoch (e.g. for offline cassette replay).
    DeterministicVirtual { start_epoch_ms: u64 },
    /// Real wall clock with monotonic performance counter.
    WallClock,
}

impl Default for ClockMode {
    fn default() -> Self {
        Self::DeterministicVirtual {
            start_epoch_ms: 1_700_000_000_000,
        }
    }
}

/// Virtual/wall clock state for a session.
#[derive(Debug)]
pub struct SessionClock {
    mode: ClockMode,
    virtual_ms: AtomicU64,
}

impl SessionClock {
    pub fn new(mode: ClockMode) -> Self {
        let start = match mode {
            ClockMode::DeterministicVirtual { start_epoch_ms } => start_epoch_ms,
            ClockMode::WallClock => 0,
        };
        Self {
            mode,
            virtual_ms: AtomicU64::new(start),
        }
    }

    /// Advance virtual clock by `delta_ms` (no-op in `WallClock` mode).
    pub fn advance(&self, delta_ms: u64) {
        if matches!(self.mode, ClockMode::DeterministicVirtual { .. }) {
            self.virtual_ms.fetch_add(delta_ms, Ordering::Relaxed);
        }
    }

    /// Current epoch milliseconds (`Date.now()`).
    pub fn now_ms(&self) -> u64 {
        match self.mode {
            ClockMode::DeterministicVirtual { .. } => self.virtual_ms.load(Ordering::Relaxed),
            ClockMode::WallClock => {
                use std::time::{SystemTime, UNIX_EPOCH};
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0)
            }
        }
    }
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

/// Node payload inside the Arena DOM.
#[derive(Debug, Clone)]
pub enum NodeData {
    Document,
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
            local_storage: StorageQuota::new(5 * 1024 * 1024),
            session_storage: StorageQuota::new(5 * 1024 * 1024),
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

    /// Collect concatenated text content of a node's descendants.
    pub fn text_content(&self, node: NodeKey) -> String {
        let mut out = String::new();
        self.collect_text(node, &mut out);
        out
    }

    fn collect_text(&self, node: NodeKey, out: &mut String) {
        if let Some(n) = self.nodes.get(node) {
            if let NodeData::Text(t) = &n.data {
                out.push_str(t);
            }
            let mut cur = n.first_child;
            while let Some(c) = cur {
                self.collect_text(c, out);
                cur = self.nodes.get(c).and_then(|cn| cn.next_sibling);
            }
        }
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
